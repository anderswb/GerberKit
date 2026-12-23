use egui::epaint::{Mesh, Vertex};
use egui::{Color32, Painter, Pos2, Rect, Shape, Stroke};
use pcb_geom::{EdgeGapResult, SnapTarget};
use pcb_ir::PointNm;
use pcb_render::Camera2D;

use crate::config::{
    AppearanceConfig, CanvasBackgroundMode, CanvasBgPreset, DisplayUnit, UnitsConfig,
};

use super::super::input::{screen_to_world, world_to_screen};
use super::netlist::paint_hud_pill;

/// Paint the viewport canvas background (AutoTheme or Custom solid/vertical gradient).
pub fn paint_canvas_background(
    painter: &Painter,
    rect: Rect,
    appearance: &AppearanceConfig,
    ui_dark_mode: bool,
) {
    match appearance.canvas_bg_preset {
        CanvasBgPreset::AutoTheme => {
            if ui_dark_mode {
                paint_vertical_gradient(
                    painter,
                    rect,
                    Color32::from_rgb(8, 10, 14),
                    Color32::from_rgb(16, 28, 48),
                );
            } else {
                paint_vertical_gradient(
                    painter,
                    rect,
                    Color32::from_rgb(244, 245, 247),
                    Color32::from_rgb(230, 233, 238),
                );
            }
        }
        CanvasBgPreset::Custom => match appearance.canvas_bg_mode {
            CanvasBackgroundMode::Solid => {
                let [r, g, b] = appearance.canvas_bg_solid;
                painter.rect_filled(rect, 0.0, Color32::from_rgb(r, g, b));
            }
            CanvasBackgroundMode::VerticalGradient => {
                let [tr, tg, tb] = appearance.canvas_bg_top;
                let [br, bg, bb] = appearance.canvas_bg_bottom;
                paint_vertical_gradient(
                    painter,
                    rect,
                    Color32::from_rgb(tr, tg, tb),
                    Color32::from_rgb(br, bg, bb),
                );
            }
        },
    }
}

/// Paint a hardware-interpolated top-to-bottom vertical gradient quad into `rect`.
pub fn paint_vertical_gradient(painter: &Painter, rect: Rect, top: Color32, bottom: Color32) {
    let mut mesh = Mesh::default();
    let uv = Pos2::ZERO;
    mesh.vertices.push(Vertex {
        pos: rect.left_top(),
        uv,
        color: top,
    });
    mesh.vertices.push(Vertex {
        pos: rect.right_top(),
        uv,
        color: top,
    });
    mesh.vertices.push(Vertex {
        pos: rect.right_bottom(),
        uv,
        color: bottom,
    });
    mesh.vertices.push(Vertex {
        pos: rect.left_bottom(),
        uv,
        color: bottom,
    });
    mesh.indices.extend_from_slice(&[0, 1, 2, 0, 2, 3]);
    painter.add(Shape::mesh(mesh));
}

/// Returns `true` when the active canvas background is dark (for picking contrasting grid lines & overlays).
pub fn canvas_bg_is_dark(appearance: &AppearanceConfig, ui_dark_mode: bool) -> bool {
    if appearance.canvas_bg_preset == CanvasBgPreset::AutoTheme {
        return ui_dark_mode;
    }
    let lum = |rgb: [u8; 3]| -> f32 {
        (0.2126 * rgb[0] as f32 + 0.7152 * rgb[1] as f32 + 0.0722 * rgb[2] as f32) / 255.0
    };
    let avg = match appearance.canvas_bg_mode {
        CanvasBackgroundMode::Solid => lum(appearance.canvas_bg_solid),
        CanvasBackgroundMode::VerticalGradient => {
            0.5 * (lum(appearance.canvas_bg_top) + lum(appearance.canvas_bg_bottom))
        }
    };
    avg < 0.5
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
        DisplayUnit::Inch => 25_400_000.0,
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
    units: &UnitsConfig,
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
        "D: {} | dX: {}, dY: {} | {:.1}°",
        units.format_len(dist_nm),
        units.format_len(dx_nm),
        units.format_len(dy_nm),
        angle_deg
    );
    paint_hud_pill(
        painter,
        Pos2::new(0.5 * (p0.x + p1.x), 0.5 * (p0.y + p1.y) - 18.0),
        &label,
        col,
    );
}

/// Paint Minimum Edge-to-Edge Gap vector and HUD readout.
pub fn paint_edge_gap_ruler(
    painter: &Painter,
    gap: EdgeGapResult,
    camera: &Camera2D,
    rect: Rect,
    ppp: f32,
    units: &UnitsConfig,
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
        format!("Min Edge Gap: {} (OVERLAPPING)", units.format_len(0))
    } else {
        format!("Min Edge Gap: {}", units.format_len(gap_nm))
    };
    paint_hud_pill(
        painter,
        Pos2::new(0.5 * (p0.x + p1.x), 0.5 * (p0.y + p1.y) - 18.0),
        &label,
        col,
    );
}
