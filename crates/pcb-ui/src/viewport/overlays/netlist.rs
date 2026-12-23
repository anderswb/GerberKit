use egui::{Color32, FontId, Painter, Pos2, Rect, Stroke, Vec2};
use pcb_geom::{NetlistSpatialIndex, compute_net_mst};
use pcb_ir::{BBoxNm, Board, PointNm, PolygonNm, ResolvedLayer};
use pcb_render::Camera2D;

use super::super::input::{screen_to_world, world_to_screen};

/// Paint toggleable IPC-D-356 test-point markers, selected-net node halos, and MST ratsnest flylines.
#[allow(clippy::too_many_arguments)]
pub fn paint_netlist_overlay(
    painter: &Painter,
    board: &Board,
    netlist_index: Option<&NetlistSpatialIndex>,
    show_all_test_points: bool,
    selected_net: Option<u32>,
    show_ratsnest: bool,
    camera: &Camera2D,
    rect: Rect,
    ppp: f32,
) {
    let Some(nl) = &board.netlist else {
        return;
    };

    // 1. Optional all-test-points overlay (culled to viewport via R-tree)
    if show_all_test_points {
        let min_w = screen_to_world(Pos2::new(rect.min.x, rect.max.y), camera, rect, ppp);
        let max_w = screen_to_world(Pos2::new(rect.max.x, rect.min.y), camera, rect, ppp);
        let view_bb = BBoxNm {
            min: PointNm::new(min_w.x.min(max_w.x), min_w.y.min(max_w.y)),
            max: PointNm::new(min_w.x.max(max_w.x), min_w.y.max(max_w.y)),
        };

        let visible_indices: Vec<usize> = match netlist_index {
            Some(idx) => idx.padstacks_in_bbox(view_bb),
            None => (0..nl.padstacks.len()).collect(),
        };
        let dense = visible_indices.len() > 1500;

        for ps_idx in visible_indices {
            let Some(ps) = nl.padstacks.get(ps_idx) else {
                continue;
            };
            let pos = world_to_screen(nl.registered_position(ps), camera, rect, ppp);
            if !rect.contains(pos) {
                continue;
            }
            let is_npth = ps.hole.is_some_and(|h| !h.plated);
            let is_pth = ps.hole.is_some_and(|h| h.plated);
            let is_bot = ps
                .points
                .first()
                .is_some_and(|p| p.resolved_layer == ResolvedLayer::Bottom);

            let col = if is_npth {
                Color32::from_rgba_unmultiplied(210, 170, 90, 200)
            } else if is_pth {
                Color32::from_rgba_unmultiplied(80, 220, 255, 200)
            } else if is_bot {
                Color32::from_rgba_unmultiplied(140, 175, 255, 195)
            } else {
                Color32::from_rgba_unmultiplied(255, 130, 130, 195)
            };

            if dense {
                painter.circle_filled(pos, 2.0, col);
            } else if is_npth {
                let r = 4.5;
                let st = Stroke::new(1.3, col);
                painter.line_segment([pos + Vec2::new(-r, -r), pos + Vec2::new(r, r)], st);
                painter.line_segment([pos + Vec2::new(-r, r), pos + Vec2::new(r, -r)], st);
            } else if is_pth {
                let r = 4.5;
                let st = Stroke::new(1.2, col);
                painter.circle_stroke(pos, r, st);
                painter.line_segment(
                    [
                        pos + Vec2::new(-r - 1.5, 0.0),
                        pos + Vec2::new(r + 1.5, 0.0),
                    ],
                    st,
                );
                painter.line_segment(
                    [
                        pos + Vec2::new(0.0, -r - 1.5),
                        pos + Vec2::new(0.0, r + 1.5),
                    ],
                    st,
                );
            } else {
                let r = 3.5;
                painter.rect_stroke(
                    Rect::from_center_size(pos, Vec2::splat(r * 2.0)),
                    0.0,
                    Stroke::new(1.2, col),
                    egui::StrokeKind::Middle,
                );
            }
        }
    }

    // 2. Selected net highlight + MST ratsnest flylines
    if let Some(net_idx) = selected_net
        && let Some(net) = nl.nets.get(net_idx as usize)
    {
        let pts_world: Vec<PointNm> = net
            .padstack_indices
            .iter()
            .filter_map(|&pi| nl.padstacks.get(pi as usize))
            .map(|ps| nl.registered_position(ps))
            .collect();
        let pts_screen: Vec<Pos2> = pts_world
            .iter()
            .map(|&w| world_to_screen(w, camera, rect, ppp))
            .collect();

        if show_ratsnest && pts_world.len() >= 2 {
            let reg = nl.registration;
            let mst_key = MstCacheKey {
                netlist_ptr: nl as *const pcb_ir::LogicalNetlist as usize,
                net_idx,
                point_count: pts_world.len(),
                offset_x: reg.offset_nm.x,
                offset_y: reg.offset_nm.y,
                rotation_cw_deg: reg.rotation_cw_deg,
                mirror_y: reg.mirror_y,
                scale_num: reg.scale_num,
                scale_den: reg.scale_den,
            };
            let edges = cached_net_mst(mst_key, || compute_net_mst(&pts_world));
            let fly_stroke = Stroke::new(1.4, Color32::from_rgba_unmultiplied(255, 225, 70, 185));
            for (a, b) in edges {
                painter.line_segment([pts_screen[a], pts_screen[b]], fly_stroke);
            }
        }

        let halo_col = Color32::from_rgb(255, 230, 75);
        let core_col = Color32::from_rgb(65, 235, 255);
        for &sp in &pts_screen {
            if rect.expand(16.0).contains(sp) {
                painter.circle_stroke(sp, 7.5, Stroke::new(2.0, halo_col));
                painter.circle_filled(sp, 3.0, core_col);
            }
        }
    }
}

pub(super) fn paint_hud_pill(painter: &Painter, center: Pos2, text: &str, border: Color32) {
    let galley = painter.layout_no_wrap(text.to_owned(), FontId::monospace(12.0), Color32::WHITE);
    let size = galley.size() + egui::vec2(12.0, 6.0);
    let pill_rect = Rect::from_center_size(center, size);
    painter.rect_filled(
        pill_rect,
        4.0,
        Color32::from_rgba_unmultiplied(15, 18, 24, 225),
    );
    painter.rect_stroke(
        pill_rect,
        4.0,
        Stroke::new(1.0, border),
        egui::StrokeKind::Outside,
    );
    painter.galley(pill_rect.min + egui::vec2(6.0, 3.0), galley, Color32::WHITE);
}

type RegionCacheKey = (usize, usize, i64);

#[derive(Clone, Copy, PartialEq, Eq)]
struct MstCacheKey {
    netlist_ptr: usize,
    net_idx: u32,
    point_count: usize,
    offset_x: i64,
    offset_y: i64,
    rotation_cw_deg: u16,
    mirror_y: bool,
    scale_num: i64,
    scale_den: i64,
}

type MstCacheEntry = (MstCacheKey, Vec<(usize, usize)>);

thread_local! {
    static REGION_HIGHLIGHT_CACHE: std::cell::RefCell<Vec<(RegionCacheKey, Vec<PolygonNm>)>> =
        const { std::cell::RefCell::new(Vec::new()) };
    static NET_MST_CACHE: std::cell::RefCell<Option<MstCacheEntry>> =
        const { std::cell::RefCell::new(None) };
}

/// Clear cached normalized region highlight polygons and net MST flylines
/// (call on board close, reload, or merge to avoid stale pointer-keyed entries and free memory).
pub fn clear_viewport_overlay_caches() {
    REGION_HIGHLIGHT_CACHE.with(|cell| cell.borrow_mut().clear());
    NET_MST_CACHE.with(|cell| *cell.borrow_mut() = None);
}

pub(super) fn cached_region_polys(
    key: RegionCacheKey,
    compute: impl FnOnce() -> Vec<PolygonNm>,
) -> Vec<PolygonNm> {
    REGION_HIGHLIGHT_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        if let Some((_, polys)) = cache.iter().find(|(k, _)| *k == key) {
            return polys.clone();
        }
        let polys = compute();
        if cache.len() >= 16 {
            cache.remove(0);
        }
        cache.push((key, polys.clone()));
        polys
    })
}

fn cached_net_mst(
    key: MstCacheKey,
    compute: impl FnOnce() -> Vec<(usize, usize)>,
) -> Vec<(usize, usize)> {
    NET_MST_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        if let Some((k, edges)) = cache.as_ref()
            && *k == key
        {
            return edges.clone();
        }
        let edges = compute();
        *cache = Some((key, edges.clone()));
        edges
    })
}
