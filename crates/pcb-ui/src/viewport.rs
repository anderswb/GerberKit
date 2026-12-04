//! `egui-wgpu` GPU viewport callback, coordinate transforms, grid, highlight, and ruler overlays.

use std::sync::Arc;

use egui::{Color32, FontId, Painter, Pos2, Rect, Stroke};
use pcb_geom::{EdgeGapResult, SnapTarget, compute_primitive_bbox};
use pcb_ir::coords::{nm_to_mil, nm_to_mm};
use pcb_ir::{BBoxNm, Board, LayerDisplay, PointNm};
use pcb_render::{BoardRenderer, Camera2D, RealisticStyle, RenderMode};

use crate::config::DisplayUnit;

/// Shared GPU renderer state stored inside `egui_wgpu::CallbackResources`.
pub struct PcbGpuResource {
    pub renderer: BoardRenderer,
    pub synced_board_gen: u64,
    pub synced_layer_revs: Vec<u64>,
}

/// Per-frame `egui-wgpu` paint callback rendering the active [`Board`] via [`BoardRenderer`].
pub struct BoardViewportCallback {
    pub board: Arc<Board>,
    pub board_gen: u64,
    pub layer_revs: Vec<u64>,
    pub layer_displays: Vec<LayerDisplay>,
    pub camera: Camera2D,
    pub viewport_px: (u32, u32),
    pub use_msaa: bool,
    pub render_mode: RenderMode,
    pub realistic_style: RealisticStyle,
}

impl egui_wgpu::CallbackTrait for BoardViewportCallback {
    fn prepare(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        _screen_descriptor: &egui_wgpu::ScreenDescriptor,
        egui_encoder: &mut wgpu::CommandEncoder,
        callback_resources: &mut egui_wgpu::CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        let Some(res) = callback_resources.get_mut::<PcbGpuResource>() else {
            return Vec::new();
        };

        res.renderer.resize(self.viewport_px.0, self.viewport_px.1);

        if res.synced_board_gen != self.board_gen
            || res.synced_layer_revs.len() != self.layer_revs.len()
        {
            res.renderer.sync_board(device, &self.board);
            res.synced_board_gen = self.board_gen;
            res.synced_layer_revs = self.layer_revs.clone();
        } else {
            for (idx, (&want, cur)) in self
                .layer_revs
                .iter()
                .zip(res.synced_layer_revs.iter_mut())
                .enumerate()
            {
                if want != *cur {
                    res.renderer.sync_layer(device, &self.board, idx);
                    *cur = want;
                }
            }
        }

        res.renderer.prepare_frame_with_mode(
            device,
            queue,
            egui_encoder,
            &self.camera,
            &self.board,
            Some(&self.layer_displays),
            self.use_msaa,
            self.render_mode,
            self.realistic_style,
        );

        Vec::new()
    }

    fn paint(
        &self,
        _info: egui::PaintCallbackInfo,
        render_pass: &mut wgpu::RenderPass<'static>,
        callback_resources: &egui_wgpu::CallbackResources,
    ) {
        if let Some(res) = callback_resources.get::<PcbGpuResource>() {
            res.renderer.composite_into_pass(render_pass);
        }
    }
}

/// Initialize [`PcbGpuResource`] inside `eframe`'s `wgpu` render state, returning adapter info.
pub fn init_gpu_resource(cc: &eframe::CreationContext<'_>) -> Option<wgpu::AdapterInfo> {
    let Some(wgpu_state) = &cc.wgpu_render_state else {
        tracing::warn!("wgpu_render_state unavailable; GPU viewport disabled");
        return None;
    };
    let info = wgpu_state.adapter.get_info();
    let renderer = BoardRenderer::new(
        &wgpu_state.device,
        &wgpu_state.queue,
        wgpu_state.target_format,
    );
    wgpu_state
        .renderer
        .write()
        .callback_resources
        .insert(PcbGpuResource {
            renderer,
            synced_board_gen: 0,
            synced_layer_revs: Vec::new(),
        });
    Some(info)
}

/// Convert an `egui` screen position inside `rect` to world [`PointNm`].
#[inline]
pub fn screen_to_world(pos: Pos2, camera: &Camera2D, rect: Rect, ppp: f32) -> PointNm {
    let sx = ((pos.x - rect.left()) * ppp) as f64;
    let sy = ((pos.y - rect.top()) * ppp) as f64;
    let w_px = (rect.width() * ppp).max(1.0) as f64;
    let h_px = (rect.height() * ppp).max(1.0) as f64;
    camera.screen_to_world(sx, sy, w_px, h_px)
}

/// Convert a world [`PointNm`] to an `egui` screen position inside `rect`.
#[inline]
pub fn world_to_screen(pt: PointNm, camera: &Camera2D, rect: Rect, ppp: f32) -> Pos2 {
    let w_px = (rect.width() * ppp).max(1.0) as f64;
    let h_px = (rect.height() * ppp).max(1.0) as f64;
    let mut dx_px = (pt.x as f64 - camera.center_x_nm) / camera.nm_per_pixel;
    if camera.flipped_x {
        dx_px = -dx_px;
    }
    let dy_px = (pt.y as f64 - camera.center_y_nm) / camera.nm_per_pixel;
    let sx = (w_px * 0.5 + dx_px) / (ppp as f64);
    let sy = (h_px * 0.5 - dy_px) / (ppp as f64);
    Pos2::new(rect.left() + sx as f32, rect.top() + sy as f32)
}

/// Convert a world [`BBoxNm`] to an `egui::Rect` in screen points.
pub fn world_bbox_to_screen_rect(bbox: BBoxNm, camera: &Camera2D, rect: Rect, ppp: f32) -> Rect {
    let a = world_to_screen(bbox.min, camera, rect, ppp);
    let b = world_to_screen(bbox.max, camera, rect, ppp);
    Rect::from_two_pos(a, b)
}

/// Draw an auto-scaling 1-2-5 CAD grid in `mm` or `mil` over the viewport.
pub fn paint_grid(
    painter: &Painter,
    rect: Rect,
    camera: &Camera2D,
    ppp: f32,
    unit: DisplayUnit,
    dark_mode: bool,
) {
    let unit_nm: f64 = match unit {
        DisplayUnit::Mm => 1_000_000.0,
        DisplayUnit::Mil => 25_400.0,
    };
    let min_px_spacing = 36.0 * (ppp as f64);
    let raw_units = (min_px_spacing * camera.nm_per_pixel) / unit_nm;
    let exp = raw_units.log10().floor();
    let base = 10.0_f64.powf(exp);
    let norm = raw_units / base;
    let mult = if norm <= 1.0 {
        1.0
    } else if norm <= 2.0 {
        2.0
    } else if norm <= 5.0 {
        5.0
    } else {
        10.0
    };
    let step_nm = (mult * base * unit_nm).max(1.0);
    let major_every = 5_i64;

    let tl = screen_to_world(rect.left_top(), camera, rect, ppp);
    let br = screen_to_world(rect.right_bottom(), camera, rect, ppp);
    let min_x = tl.x.min(br.x) as f64;
    let max_x = tl.x.max(br.x) as f64;
    let min_y = tl.y.min(br.y) as f64;
    let max_y = tl.y.max(br.y) as f64;

    let ix0 = (min_x / step_nm).floor() as i64;
    let ix1 = (max_x / step_nm).ceil() as i64;
    let iy0 = (min_y / step_nm).floor() as i64;
    let iy1 = (max_y / step_nm).ceil() as i64;

    let (minor_col, major_col, axis_col) = if dark_mode {
        (
            Color32::from_rgba_unmultiplied(255, 255, 255, 14),
            Color32::from_rgba_unmultiplied(255, 255, 255, 30),
            Color32::from_rgba_unmultiplied(100, 180, 255, 70),
        )
    } else {
        (
            Color32::from_rgba_unmultiplied(0, 0, 0, 14),
            Color32::from_rgba_unmultiplied(0, 0, 0, 32),
            Color32::from_rgba_unmultiplied(30, 110, 220, 80),
        )
    };

    if (ix1 - ix0).abs() <= 400 {
        for ix in ix0..=ix1 {
            let x_nm = (ix as f64 * step_nm).round() as i64;
            let sx = world_to_screen(PointNm::new(x_nm, 0), camera, rect, ppp).x;
            if sx < rect.left() || sx > rect.right() {
                continue;
            }
            let col = if ix == 0 {
                axis_col
            } else if ix.rem_euclid(major_every) == 0 {
                major_col
            } else {
                minor_col
            };
            painter.line_segment(
                [Pos2::new(sx, rect.top()), Pos2::new(sx, rect.bottom())],
                Stroke::new(1.0, col),
            );
        }
    }

    if (iy1 - iy0).abs() <= 400 {
        for iy in iy0..=iy1 {
            let y_nm = (iy as f64 * step_nm).round() as i64;
            let sy = world_to_screen(PointNm::new(0, y_nm), camera, rect, ppp).y;
            if sy < rect.top() || sy > rect.bottom() {
                continue;
            }
            let col = if iy == 0 {
                axis_col
            } else if iy.rem_euclid(major_every) == 0 {
                major_col
            } else {
                minor_col
            };
            painter.line_segment(
                [Pos2::new(rect.left(), sy), Pos2::new(rect.right(), sy)],
                Stroke::new(1.0, col),
            );
        }
    }
}

/// Highlight a list of `(layer_index, primitive_index)` features with crisp bounding boxes.
#[allow(clippy::too_many_arguments)]
pub fn paint_feature_highlights(
    painter: &Painter,
    board: &Board,
    features: &[(usize, usize)],
    camera: &Camera2D,
    rect: Rect,
    ppp: f32,
    stroke_color: Color32,
    fill_color: Color32,
) {
    for &(layer_idx, prim_idx) in features.iter().take(2048) {
        let Some(layer) = board.layers.get(layer_idx) else {
            continue;
        };
        let Some(prim) = layer.primitives.get(prim_idx) else {
            continue;
        };
        let Some(bbox) = compute_primitive_bbox(prim, layer) else {
            continue;
        };
        let r = world_bbox_to_screen_rect(bbox, camera, rect, ppp).expand(2.0);
        if !r.intersects(rect) {
            continue;
        }
        painter.rect_filled(r, 2.0, fill_color);
        painter.rect_stroke(r, 2.0, Stroke::new(1.75, stroke_color), egui::StrokeKind::Outside);
    }
}

/// Paint magnetic snap indicator diamond/circle at the active snap target.
pub fn paint_snap_indicator(
    painter: &Painter,
    snap: SnapTarget,
    camera: &Camera2D,
    rect: Rect,
    ppp: f32,
) {
    let p = world_to_screen(snap.point, camera, rect, ppp);
    if !rect.contains(p) {
        return;
    }
    let col = Color32::from_rgb(255, 220, 60);
    painter.circle_stroke(p, 6.0, Stroke::new(1.5, col));
    painter.line_segment(
        [Pos2::new(p.x - 9.0, p.y), Pos2::new(p.x + 9.0, p.y)],
        Stroke::new(1.0, col),
    );
    painter.line_segment(
        [Pos2::new(p.x, p.y - 9.0), Pos2::new(p.x, p.y + 9.0)],
        Stroke::new(1.0, col),
    );
}

/// Paint Point-to-Point measurement ruler line and HUD readout.
pub fn paint_p2p_ruler(
    painter: &Painter,
    start: PointNm,
    end: PointNm,
    camera: &Camera2D,
    rect: Rect,
    ppp: f32,
) {
    let p0 = world_to_screen(start, camera, rect, ppp);
    let p1 = world_to_screen(end, camera, rect, ppp);
    let col = Color32::from_rgb(80, 230, 255);
    painter.line_segment([p0, p1], Stroke::new(2.0, col));
    painter.circle_filled(p0, 3.5, col);
    painter.circle_filled(p1, 3.5, col);

    let dx_nm = end.x - start.x;
    let dy_nm = end.y - start.y;
    let dist_nm = ((dx_nm as f64).hypot(dy_nm as f64)).round() as i64;
    let angle_deg = (dy_nm as f64).atan2(dx_nm as f64).to_degrees();

    let label = format!(
        "D: {:.3} mm ({:.2} mil) | dX: {:.3} mm, dY: {:.3} mm | {:.1}°",
        nm_to_mm(dist_nm),
        nm_to_mil(dist_nm),
        nm_to_mm(dx_nm),
        nm_to_mm(dy_nm),
        angle_deg
    );
    paint_hud_pill(painter, Pos2::new(0.5 * (p0.x + p1.x), 0.5 * (p0.y + p1.y) - 18.0), &label, col);
}

/// Paint Minimum Edge-to-Edge Gap vector and HUD readout.
pub fn paint_edge_gap_ruler(
    painter: &Painter,
    gap: EdgeGapResult,
    camera: &Camera2D,
    rect: Rect,
    ppp: f32,
) {
    let p0 = world_to_screen(gap.point_a, camera, rect, ppp);
    let p1 = world_to_screen(gap.point_b, camera, rect, ppp);
    let col = if gap.overlapping {
        Color32::from_rgb(255, 95, 95)
    } else {
        Color32::from_rgb(110, 255, 140)
    };
    painter.line_segment([p0, p1], Stroke::new(2.25, col));
    painter.circle_filled(p0, 4.0, col);
    painter.circle_filled(p1, 4.0, col);

    let gap_nm = gap.gap_nm.round() as i64;
    let label = if gap.overlapping {
        "Min Edge Gap: 0.000 mm (OVERLAPPING)".to_string()
    } else {
        format!(
            "Min Edge Gap: {:.4} mm ({:.2} mil)",
            nm_to_mm(gap_nm),
            nm_to_mil(gap_nm)
        )
    };
    paint_hud_pill(painter, Pos2::new(0.5 * (p0.x + p1.x), 0.5 * (p0.y + p1.y) - 18.0), &label, col);
}

fn paint_hud_pill(painter: &Painter, center: Pos2, text: &str, border: Color32) {
    let galley = painter.layout_no_wrap(text.to_owned(), FontId::monospace(12.0), Color32::WHITE);
    let size = galley.size() + egui::vec2(12.0, 6.0);
    let pill_rect = Rect::from_center_size(center, size);
    painter.rect_filled(pill_rect, 4.0, Color32::from_rgba_unmultiplied(15, 18, 24, 225));
    painter.rect_stroke(pill_rect, 4.0, Stroke::new(1.0, border), egui::StrokeKind::Outside);
    painter.galley(pill_rect.min + egui::vec2(6.0, 3.0), galley, Color32::WHITE);
}
