//! World-space BoardProfile overlay and interactive DefineOutline tool previews.

use egui::{Color32, Painter, Pos2, Rect, Stroke};
use pcb_geom::linearize_contour;
use pcb_ir::{BoardProfile, Contour, PointNm, ProfileSource};
use pcb_render::Camera2D;

use crate::config::UnitsConfig;
use crate::viewport::world_to_screen;

use super::netlist::paint_hud_pill;

/// Optional interactive preview data rendered while `InputMode::DefineOutline` is active.
pub struct OutlineOverlayPreview<'a> {
    pub hovered_loop: Option<(&'a Contour, String)>,
    pub hovered_anchor_world: Option<PointNm>,
    pub from_lines_closed_loop: Option<&'a Contour>,
    pub from_lines_open_endpoints: &'a [PointNm],
    pub draw_rect_preview: Option<(PointNm, PointNm)>,
    pub status_hint: Option<(&'a str, PointNm)>,
}

/// Render the active [`BoardProfile`] (`outer` + `cutouts`) in world space over the GPU canvas.
pub fn paint_board_profile_overlay(
    painter: &Painter,
    profile: &BoardProfile,
    camera: &Camera2D,
    rect: Rect,
    ppp: f32,
    canvas_dark: bool,
    edit_mode: bool,
) {
    let chord_tol_nm = (camera.nm_per_pixel * 0.5).clamp(1_000.0, 100_000.0) as i64;
    let halo_col = if canvas_dark {
        Color32::from_rgba_unmultiplied(0, 0, 0, 115)
    } else {
        Color32::from_rgba_unmultiplied(255, 255, 255, 150)
    };
    let width = if edit_mode { 2.0 } else { 1.5 };
    let halo_stroke = Stroke::new(width + 2.0, halo_col);

    // Outer boundary
    let outer_pts = contour_to_screen(&profile.outer, chord_tol_nm, camera, rect, ppp);
    if outer_pts.len() >= 2 {
        let is_guessed = matches!(profile.source, ProfileSource::Guessed { .. });
        let outer_col = if is_guessed {
            if canvas_dark {
                Color32::from_rgb(245, 158, 11) // #F59E0B
            } else {
                Color32::from_rgb(180, 83, 9) // #B45309
            }
        } else if canvas_dark {
            Color32::from_rgb(34, 211, 238) // #22D3EE
        } else {
            Color32::from_rgb(2, 132, 199) // #0284C7
        };

        if is_guessed {
            paint_dashed_polyline(painter, &outer_pts, true, halo_stroke, 7.0, 5.0);
            paint_dashed_polyline(
                painter,
                &outer_pts,
                true,
                Stroke::new(width, outer_col),
                7.0,
                5.0,
            );
        } else {
            paint_closed_polyline(painter, &outer_pts, halo_stroke);
            paint_closed_polyline(painter, &outer_pts, Stroke::new(width, outer_col));
        }
    }

    // Internal cutouts
    let cutout_col = if canvas_dark {
        Color32::from_rgb(232, 121, 249) // #E879F9
    } else {
        Color32::from_rgb(162, 28, 175) // #A21CAF
    };
    for cutout in &profile.cutouts {
        let pts = contour_to_screen(cutout, chord_tol_nm, camera, rect, ppp);
        if pts.len() < 2 {
            continue;
        }
        paint_dashed_polyline(painter, &pts, true, halo_stroke, 6.0, 4.5);
        paint_dashed_polyline(
            painter,
            &pts,
            true,
            Stroke::new(width, cutout_col),
            6.0,
            4.5,
        );
        if edit_mode {
            for &pt in &pts {
                painter.circle_filled(pt, 2.2, cutout_col);
            }
        }
    }
}

/// Render interactive `DefineOutline` mode previews (hovered Pick Loop, From Lines, Draw Rect).
pub fn paint_outline_tool_preview(
    painter: &Painter,
    preview: &OutlineOverlayPreview<'_>,
    camera: &Camera2D,
    rect: Rect,
    ppp: f32,
    units: &UnitsConfig,
    canvas_dark: bool,
) {
    let chord_tol_nm = (camera.nm_per_pixel * 0.5).clamp(1_000.0, 100_000.0) as i64;
    let halo_col = if canvas_dark {
        Color32::from_rgba_unmultiplied(0, 0, 0, 140)
    } else {
        Color32::from_rgba_unmultiplied(255, 255, 255, 170)
    };

    // 1. Pick Loop hovered candidate
    if let Some((contour, tooltip)) = &preview.hovered_loop {
        let pts = contour_to_screen(contour, chord_tol_nm, camera, rect, ppp);
        if pts.len() >= 2 {
            let hl = if canvas_dark {
                Color32::from_rgb(103, 232, 249)
            } else {
                Color32::from_rgb(3, 105, 161)
            };
            paint_closed_polyline(painter, &pts, Stroke::new(4.5, halo_col));
            paint_closed_polyline(painter, &pts, Stroke::new(2.5, hl));
            if let Some(anchor) = preview.hovered_anchor_world {
                let sp = world_to_screen(anchor, camera, rect, ppp);
                paint_hud_pill(painter, Pos2::new(sp.x, sp.y - 24.0), tooltip, hl);
            }
        }
    }

    // 2. From Lines closed loop preview (green)
    if let Some(contour) = preview.from_lines_closed_loop {
        let pts = contour_to_screen(contour, chord_tol_nm, camera, rect, ppp);
        if pts.len() >= 2 {
            let green = if canvas_dark {
                Color32::from_rgb(74, 222, 128)
            } else {
                Color32::from_rgb(21, 128, 61)
            };
            paint_closed_polyline(painter, &pts, Stroke::new(4.5, halo_col));
            paint_closed_polyline(painter, &pts, Stroke::new(2.5, green));
        }
    }

    // 3. From Lines open endpoint markers (amber)
    if !preview.from_lines_open_endpoints.is_empty() {
        let amber = if canvas_dark {
            Color32::from_rgb(245, 158, 11)
        } else {
            Color32::from_rgb(180, 83, 9)
        };
        for &pt in preview.from_lines_open_endpoints {
            let sp = world_to_screen(pt, camera, rect, ppp);
            if rect.contains(sp) {
                painter.circle_filled(sp, 5.5, halo_col);
                painter.circle_stroke(sp, 5.0, Stroke::new(2.2, amber));
            }
        }
    }

    // 4. Draw Rect live dashed preview + WxH readout
    if let Some((p0, p1)) = preview.draw_rect_preview {
        let s0 = world_to_screen(p0, camera, rect, ppp);
        let s1 = world_to_screen(p1, camera, rect, ppp);
        let rect_pts = [s0, Pos2::new(s1.x, s0.y), s1, Pos2::new(s0.x, s1.y)];
        let col = if canvas_dark {
            Color32::from_rgb(56, 189, 248)
        } else {
            Color32::from_rgb(2, 132, 199)
        };
        paint_dashed_polyline(
            painter,
            &rect_pts,
            true,
            Stroke::new(3.5, halo_col),
            6.0,
            4.0,
        );
        paint_dashed_polyline(painter, &rect_pts, true, Stroke::new(1.8, col), 6.0, 4.0);
        painter.circle_filled(s0, 3.5, col);

        let w_nm = (p1.x - p0.x).abs();
        let h_nm = (p1.y - p0.y).abs();
        let label = format!("{} × {}", units.format_len(w_nm), units.format_len(h_nm));
        let mid = Pos2::new(0.5 * (s0.x + s1.x), s0.y.min(s1.y) - 18.0);
        paint_hud_pill(painter, mid, &label, col);
    }

    // 5. Optional inline status hint
    if let Some((hint, world_pt)) = preview.status_hint {
        let sp = world_to_screen(world_pt, camera, rect, ppp);
        let amber = if canvas_dark {
            Color32::from_rgb(255, 195, 80)
        } else {
            Color32::from_rgb(146, 64, 14)
        };
        paint_hud_pill(painter, Pos2::new(sp.x, sp.y - 24.0), hint, amber);
    }
}

fn contour_to_screen(
    contour: &Contour,
    chord_tol_nm: i64,
    camera: &Camera2D,
    rect: Rect,
    ppp: f32,
) -> Vec<Pos2> {
    let pts = linearize_contour(contour, chord_tol_nm);
    pts.into_iter()
        .map(|p| world_to_screen(p, camera, rect, ppp))
        .collect()
}

fn paint_closed_polyline(painter: &Painter, pts: &[Pos2], stroke: Stroke) {
    for i in 0..pts.len() {
        let a = pts[i];
        let b = pts[(i + 1) % pts.len()];
        painter.line_segment([a, b], stroke);
    }
}

fn paint_dashed_polyline(
    painter: &Painter,
    pts: &[Pos2],
    closed: bool,
    stroke: Stroke,
    dash_px: f32,
    gap_px: f32,
) {
    if pts.len() < 2 {
        return;
    }
    let count = if closed { pts.len() } else { pts.len() - 1 };
    let period = (dash_px + gap_px).max(1.0);
    let mut dist_accum = 0.0_f32;

    for i in 0..count {
        let a = pts[i];
        let b = pts[(i + 1) % pts.len()];
        let seg_vec = b - a;
        let seg_len = seg_vec.length();
        if seg_len < 0.25 {
            continue;
        }
        let dir = seg_vec / seg_len;
        let mut cursor = 0.0_f32;
        while cursor < seg_len {
            let phase = (dist_accum + cursor) % period;
            if phase < dash_px {
                let draw_len = (dash_px - phase).min(seg_len - cursor);
                let p0 = a + dir * cursor;
                let p1 = a + dir * (cursor + draw_len);
                painter.line_segment([p0, p1], stroke);
                cursor += draw_len;
            } else {
                let skip_len = (period - phase).min(seg_len - cursor);
                cursor += skip_len;
            }
        }
        dist_accum += seg_len;
    }
}
