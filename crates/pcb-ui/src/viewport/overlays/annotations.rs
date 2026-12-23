use egui::{Color32, FontId, Painter, Pos2, Rect, Stroke, Vec2};
use pcb_geom::compute_primitive_bbox;
use pcb_ir::{BBoxNm, Board, LayerDisplay, PointNm, PrimitiveKind};
use pcb_render::Camera2D;

use super::super::input::{world_bbox_to_screen_rect, world_to_screen};

/// Draw a crisp highlight box (for active `DiffRegion`) or target crosshair (for `DrillDiffItem`)
/// on top of the Diff Mode canvas.
pub fn paint_diff_highlight(
    painter: &Painter,
    rect: Rect,
    camera: &Camera2D,
    ppp: f32,
    bbox: Option<BBoxNm>,
    point: Option<PointNm>,
) {
    let accent = Color32::from_rgb(250, 204, 21);
    if let Some(bb) = bbox {
        let p0 = world_to_screen(bb.min, camera, rect, ppp);
        let p1 = world_to_screen(bb.max, camera, rect, ppp);
        let r = Rect::from_two_pos(p0, p1).expand(6.0);
        painter.rect_stroke(r, 2.0, Stroke::new(2.0, accent), egui::StrokeKind::Outside);
        painter.rect_filled(r, 2.0, Color32::from_rgba_unmultiplied(250, 204, 21, 28));
    }
    if let Some(pt) = point {
        let sp = world_to_screen(pt, camera, rect, ppp);
        painter.circle_stroke(sp, 12.0, Stroke::new(2.0, accent));
        painter.line_segment(
            [Pos2::new(sp.x - 16.0, sp.y), Pos2::new(sp.x + 16.0, sp.y)],
            Stroke::new(1.5, accent),
        );
        painter.line_segment(
            [Pos2::new(sp.x, sp.y - 16.0), Pos2::new(sp.x, sp.y + 16.0)],
            Stroke::new(1.5, accent),
        );
    }
}

/// Draw a dashed axis-aligned rectangle in screen space.
fn paint_dashed_rect(painter: &Painter, r: Rect, stroke: Stroke, dash_len: f32, gap_len: f32) {
    let corners = [
        r.left_top(),
        r.right_top(),
        r.right_bottom(),
        r.left_bottom(),
    ];
    for i in 0..4 {
        let a = corners[i];
        let b = corners[(i + 1) % 4];
        let delta = b - a;
        let len = delta.length();
        if len < 0.5 {
            continue;
        }
        let dir = delta / len;
        let mut t = 0.0;
        while t < len {
            let seg_end = (t + dash_len).min(len);
            painter.line_segment([a + dir * t, a + dir * seg_end], stroke);
            t += dash_len + gap_len;
        }
    }
}

/// Paint canvas visual markers for the currently selected Pre-Flight finding (`CAM-03`):
/// - Pulsing high-contrast ring + crosshair at `location_nm` with a rule code callout (`PF003`)
/// - Optional dashed bounding-box comparison of the board profile vs. offending layer extents
#[allow(clippy::too_many_arguments)]
pub fn paint_preflight_marker(
    painter: &Painter,
    rect: Rect,
    camera: &Camera2D,
    ppp: f32,
    location_nm: Option<PointNm>,
    rule_code: &str,
    severity_is_error: bool,
    profile_bbox: Option<BBoxNm>,
    offending_bbox: Option<BBoxNm>,
    time_secs: f64,
    canvas_dark: bool,
) {
    let accent = match (severity_is_error, canvas_dark) {
        (true, true) => Color32::from_rgb(255, 92, 92),
        (true, false) => Color32::from_rgb(200, 24, 24),
        (false, true) => Color32::from_rgb(255, 200, 70),
        (false, false) => Color32::from_rgb(168, 76, 10),
    };
    let profile_col = if canvas_dark {
        Color32::from_rgb(90, 210, 145)
    } else {
        Color32::from_rgb(18, 128, 64)
    };

    // Dashed bounding-box comparison for PF003 / PF004 registration & extent findings
    if let Some(pb) = profile_bbox {
        let pr = world_bbox_to_screen_rect(pb, camera, rect, ppp);
        paint_dashed_rect(painter, pr, Stroke::new(1.5, profile_col), 6.0, 4.0);
    }
    if let Some(ob) = offending_bbox {
        let or = world_bbox_to_screen_rect(ob, camera, rect, ppp);
        paint_dashed_rect(painter, or, Stroke::new(1.8, accent), 8.0, 4.0);
    }

    // Pulsing ring + crosshair + callout tag at location_nm
    if let Some(pt) = location_nm {
        let sp = world_to_screen(pt, camera, rect, ppp);
        let pulse = ((time_secs * 3.5).sin() * 0.5 + 0.5) as f32;
        let outer_r = 14.0 + pulse * 8.0;
        let outer_alpha = (180.0 - pulse * 110.0).clamp(50.0, 200.0) as u8;
        let halo_col =
            Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), outer_alpha);

        painter.circle_stroke(sp, outer_r, Stroke::new(2.0, halo_col));
        painter.circle_stroke(sp, 10.0, Stroke::new(2.2, accent));

        // Crosshair lines
        painter.line_segment(
            [Pos2::new(sp.x - 16.0, sp.y), Pos2::new(sp.x - 5.0, sp.y)],
            Stroke::new(1.6, accent),
        );
        painter.line_segment(
            [Pos2::new(sp.x + 5.0, sp.y), Pos2::new(sp.x + 16.0, sp.y)],
            Stroke::new(1.6, accent),
        );
        painter.line_segment(
            [Pos2::new(sp.x, sp.y - 16.0), Pos2::new(sp.x, sp.y - 5.0)],
            Stroke::new(1.6, accent),
        );
        painter.line_segment(
            [Pos2::new(sp.x, sp.y + 5.0), Pos2::new(sp.x, sp.y + 16.0)],
            Stroke::new(1.6, accent),
        );

        // Callout tag (e.g. "PF003")
        let galley = painter.layout_no_wrap(
            rule_code.to_owned(),
            FontId::monospace(11.0),
            Color32::WHITE,
        );
        let tag_pos = Pos2::new(sp.x + 14.0, sp.y - 22.0);
        let tag_rect = Rect::from_min_size(tag_pos, galley.size() + Vec2::new(10.0, 4.0));
        let tag_bg = Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 235);
        painter.rect_filled(tag_rect, 3.0, tag_bg);
        painter.galley(tag_pos + Vec2::new(5.0, 2.0), galley, Color32::WHITE);
    }
}

/// Paint crisp, non-overlapping component RefDes text labels (`U1`, `R12`, `C33`, ...) for
/// each `LayerRole::Component` layer enabled in `refdes_visible` (independent of the layer's
/// eye toggle, which controls origin markers).
#[allow(clippy::too_many_arguments)]
pub fn paint_component_refdes_overlay(
    painter: &Painter,
    board: &Board,
    layer_displays: &[LayerDisplay],
    refdes_visible: &std::collections::HashSet<pcb_ir::LayerId>,
    camera: &Camera2D,
    rect: Rect,
    ppp: f32,
    canvas_dark: bool,
) {
    if refdes_visible.is_empty() {
        return;
    }
    let mut occupied: Vec<Rect> = Vec::new();
    let font = FontId::monospace(10.5);
    let pad = Vec2::new(3.0, 1.0);

    for (li, layer) in board.layers.iter().enumerate() {
        if !matches!(layer.role, pcb_ir::LayerRole::Component { .. }) {
            continue;
        }
        if !refdes_visible.contains(&layer.id) {
            continue;
        }
        let Some(disp) = layer_displays.get(li) else {
            continue;
        };

        // Deduplicate by SymbolId per layer so 2-arm PnP crosshairs emit one label at their center
        let mut seen: std::collections::HashSet<pcb_ir::SymbolId> =
            std::collections::HashSet::new();

        let [lr, lg, lb] = disp.color_rgb;
        let (bg_col, text_col, border_col) = if canvas_dark {
            (
                Color32::from_rgba_unmultiplied(10, 14, 22, 195),
                Color32::from_rgb(
                    lr.saturating_add(70),
                    lg.saturating_add(70),
                    lb.saturating_add(70),
                ),
                Color32::from_rgba_unmultiplied(lr, lg, lb, 150),
            )
        } else {
            (
                Color32::from_rgba_unmultiplied(252, 253, 255, 220),
                Color32::from_rgb(22, 28, 38),
                Color32::from_rgba_unmultiplied(lr / 2, lg / 2, lb / 2, 160),
            )
        };

        for prim in &layer.primitives {
            if prim.meta_id.is_none() {
                continue;
            }
            let meta = board.meta.get(prim.meta_id);
            let Some(ref_sym) = meta.component_ref else {
                continue;
            };
            if !seen.insert(ref_sym) {
                continue;
            }
            let Some(refdes) = board.interner.resolve(ref_sym) else {
                continue;
            };

            let origin = match &prim.kind {
                PrimitiveKind::Flash { position, .. } => *position,
                PrimitiveKind::TraceSegment { start, end, .. } => {
                    PointNm::new(start.x / 2 + end.x / 2, start.y / 2 + end.y / 2)
                }
                PrimitiveKind::TraceArc { center, .. } => *center,
                PrimitiveKind::DrillHit { center, .. } => *center,
                _ => match compute_primitive_bbox(prim, layer) {
                    Some(bb) => bb.center(),
                    None => continue,
                },
            };

            let sp = world_to_screen(origin, camera, rect, ppp);
            if !rect.expand(40.0).contains(sp) {
                continue;
            }

            let galley = painter.layout_no_wrap(refdes.to_owned(), font.clone(), text_col);
            let box_size = galley.size() + pad * 2.0;
            let label_pos = Pos2::new(sp.x - box_size.x * 0.5, sp.y - box_size.y - 3.0);
            let label_rect = Rect::from_min_size(label_pos, box_size);

            if !rect.intersects(label_rect) {
                continue;
            }
            let padded_check = label_rect.expand(1.5);
            if occupied.iter().any(|r| r.intersects(padded_check)) {
                continue;
            }
            occupied.push(label_rect);

            painter.rect(
                label_rect,
                2.0,
                bg_col,
                Stroke::new(0.8, border_col),
                egui::StrokeKind::Inside,
            );
            painter.galley(label_pos + pad, galley, text_col);
        }
    }
}
