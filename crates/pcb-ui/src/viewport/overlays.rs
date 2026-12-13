//! Canvas background, CAD grid, feature/netlist/diff highlights, snap & ruler overlays.

use egui::epaint::{Mesh, PathShape, Vertex};
use egui::{Color32, FontId, Painter, Pos2, Rect, Shape, Stroke, Vec2};
use lyon_tessellation::{
    BuffersBuilder, FillOptions, FillRule, FillTessellator, FillVertex, VertexBuffers,
    geom::point as lyon_point, path::Path as LyonPath,
};
use pcb_geom::{
    EdgeGapResult, NetlistSpatialIndex, SnapTarget, compute_net_mst, compute_primitive_bbox,
    linearize_contour, normalize_region_contours, regular_polygon_ring,
};
use pcb_ir::{
    ApertureShape, ApertureTransform, BBoxNm, Board, CapStyle, ContourSegment, Layer, LayerDisplay,
    PointNm, PolygonNm, Primitive, PrimitiveKind, ResolvedLayer,
};
use pcb_render::Camera2D;

use crate::config::{
    AppearanceConfig, CanvasBackgroundMode, CanvasBgPreset, DisplayUnit, UnitsConfig,
};

use super::input::{screen_to_world, world_bbox_to_screen_rect, world_to_screen};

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

/// Highlight a list of `(layer_index, primitive_index)` features by brightening each
/// element's exact geometry and stroking its outer (and hole) edges.
#[allow(clippy::too_many_arguments)]
pub fn paint_feature_highlights(
    painter: &Painter,
    board: &Board,
    layer_displays: &[LayerDisplay],
    features: &[(usize, usize)],
    camera: &Camera2D,
    rect: Rect,
    ppp: f32,
    stroke_color: Color32,
) {
    let edge_stroke = Stroke::new(1.75, stroke_color);

    for &(layer_idx, prim_idx) in features.iter().take(2048) {
        let Some(layer) = board.layers.get(layer_idx) else {
            continue;
        };
        let Some(prim) = layer.primitives.get(prim_idx) else {
            continue;
        };
        if let Some(bbox) = compute_primitive_bbox(prim, layer) {
            let r = world_bbox_to_screen_rect(bbox, camera, rect, ppp).expand(4.0);
            if !r.intersects(rect) {
                continue;
            }
        }
        let base_rgb = layer_displays
            .get(layer_idx)
            .map_or(layer.display.color_rgb, |d| d.color_rgb);
        let fill_color = brighten_layer_color(base_rgb, 118);

        paint_primitive_highlight(
            painter,
            layer,
            prim,
            ApertureTransform::IDENTITY,
            PointNm::ZERO,
            camera,
            rect,
            ppp,
            fill_color,
            edge_stroke,
            0,
        );
    }
}

/// Produce a brightened translucent wash from a layer's base RGB color so overlaying it
/// visibly brightens the selected element while preserving its layer hue.
#[inline]
fn brighten_layer_color(rgb: [u8; 3], alpha: u8) -> Color32 {
    let lift = |c: u8| -> u8 {
        let lifted = c as u16 + ((255 - c as u16) * 70) / 100;
        lifted.min(255) as u8
    };
    Color32::from_rgba_unmultiplied(lift(rgb[0]), lift(rgb[1]), lift(rgb[2]), alpha)
}

#[allow(clippy::too_many_arguments)]
fn paint_primitive_highlight(
    painter: &Painter,
    layer: &Layer,
    prim: &Primitive,
    parent_xform: ApertureTransform,
    parent_offset: PointNm,
    camera: &Camera2D,
    rect: Rect,
    ppp: f32,
    fill_color: Color32,
    edge_stroke: Stroke,
    depth: usize,
) {
    if depth > 8 {
        return;
    }
    let px_per_nm = 1.0 / (camera.nm_per_pixel * (ppp as f64));
    let xform_pt = |p: PointNm| -> Pos2 {
        let w = parent_xform.apply_point_with_offset(p, parent_offset);
        world_to_screen(w, camera, rect, ppp)
    };

    match &prim.kind {
        PrimitiveKind::TraceSegment {
            start,
            end,
            width_nm,
            cap_style,
        } => {
            let p0 = xform_pt(*start);
            let p1 = xform_pt(*end);
            let r_px = (parent_xform.scale_dim(*width_nm) as f64 * 0.5 * px_per_nm) as f32;
            paint_segment_highlight(painter, p0, p1, r_px, *cap_style, fill_color, edge_stroke);
        }

        PrimitiveKind::TraceArc {
            start,
            end,
            center,
            clockwise,
            full_circle,
            width_nm,
        } => {
            let ws = parent_xform.apply_point_with_offset(*start, parent_offset);
            let we = parent_xform.apply_point_with_offset(*end, parent_offset);
            let wc = parent_xform.apply_point_with_offset(*center, parent_offset);
            let eff_cw = if parent_xform.is_odd_mirror() {
                !*clockwise
            } else {
                *clockwise
            };
            let r_px = (parent_xform.scale_dim(*width_nm) as f64 * 0.5 * px_per_nm) as f32;
            paint_arc_highlight(
                painter,
                ws,
                we,
                wc,
                eff_cw,
                *full_circle,
                r_px,
                camera,
                rect,
                ppp,
                fill_color,
                edge_stroke,
            );
        }

        PrimitiveKind::DrillHit {
            center,
            finished_diameter_nm,
            ..
        } => {
            let c = xform_pt(*center);
            let r_px = ((parent_xform.scale_dim(*finished_diameter_nm) as f64 * 0.5 * px_per_nm)
                as f32)
                .max(2.0);
            painter.circle_filled(c, r_px, fill_color);
            painter.circle_stroke(c, r_px, edge_stroke);
        }

        PrimitiveKind::DrillSlot { path, width_nm, .. } => {
            let r_px = (parent_xform.scale_dim(*width_nm) as f64 * 0.5 * px_per_nm) as f32;
            for seg in path {
                match *seg {
                    ContourSegment::Line { start, end } => {
                        let p0 = xform_pt(start);
                        let p1 = xform_pt(end);
                        paint_segment_highlight(
                            painter,
                            p0,
                            p1,
                            r_px,
                            CapStyle::Round,
                            fill_color,
                            edge_stroke,
                        );
                    }
                    ContourSegment::Arc {
                        start,
                        end,
                        center,
                        clockwise,
                        full_circle,
                    } => {
                        let ws = parent_xform.apply_point_with_offset(start, parent_offset);
                        let we = parent_xform.apply_point_with_offset(end, parent_offset);
                        let wc = parent_xform.apply_point_with_offset(center, parent_offset);
                        let eff_cw = if parent_xform.is_odd_mirror() {
                            !clockwise
                        } else {
                            clockwise
                        };
                        paint_arc_highlight(
                            painter,
                            ws,
                            we,
                            wc,
                            eff_cw,
                            full_circle,
                            r_px,
                            camera,
                            rect,
                            ppp,
                            fill_color,
                            edge_stroke,
                        );
                    }
                }
            }
        }

        PrimitiveKind::Flash {
            aperture_id,
            position,
            transform,
        } => {
            let Some(ap) = layer.apertures.get(aperture_id.0 as usize) else {
                return;
            };
            let eff_xform = parent_xform.compose(*transform);
            let eff_pos = parent_xform.apply_point_with_offset(*position, parent_offset);
            paint_aperture_highlight(
                painter,
                &ap.shape,
                eff_pos,
                eff_xform,
                camera,
                rect,
                ppp,
                fill_color,
                edge_stroke,
            );
        }

        PrimitiveKind::Region { contours } => {
            let raw_tol = (camera.nm_per_pixel * 0.75).clamp(1_000.0, 50_000.0) as u64;
            let tol_nm = raw_tol.next_power_of_two().clamp(1_024, 65_536) as i64;
            let cache_key = (contours.as_ptr() as usize, contours.len(), tol_nm);
            let polys: Vec<PolygonNm> = cached_region_polys(cache_key, || {
                match normalize_region_contours(contours, tol_nm) {
                    Ok(p) if !p.is_empty() => p,
                    _ => contours
                        .iter()
                        .filter_map(|c| {
                            let ring = linearize_contour(c, tol_nm);
                            (ring.len() >= 3).then_some(PolygonNm {
                                outer: ring,
                                holes: Vec::new(),
                            })
                        })
                        .collect(),
                }
            });
            for poly in &polys {
                let outer_screen: Vec<Pos2> = poly.outer.iter().copied().map(xform_pt).collect();
                let holes_screen: Vec<Vec<Pos2>> = poly
                    .holes
                    .iter()
                    .map(|h| h.iter().copied().map(xform_pt).collect())
                    .collect();
                paint_polygon_with_holes_highlight(
                    painter,
                    &outer_screen,
                    &holes_screen,
                    fill_color,
                    edge_stroke,
                );
            }
        }

        PrimitiveKind::BlockInstance {
            block_id,
            offset,
            transform,
            ..
        } => {
            let Some(block) = layer.blocks.get(block_id.0 as usize) else {
                return;
            };
            let eff_xform = parent_xform.compose(*transform);
            let eff_offset = parent_xform.apply_point_with_offset(*offset, parent_offset);
            for child in &block.primitives {
                paint_primitive_highlight(
                    painter,
                    layer,
                    child,
                    eff_xform,
                    eff_offset,
                    camera,
                    rect,
                    ppp,
                    fill_color,
                    edge_stroke,
                    depth + 1,
                );
            }
        }
    }
}

fn paint_segment_highlight(
    painter: &Painter,
    p0: Pos2,
    p1: Pos2,
    r_px: f32,
    cap_style: CapStyle,
    fill_color: Color32,
    edge_stroke: Stroke,
) {
    let diff = p1 - p0;
    let len = diff.length();

    if r_px < 1.25 {
        if len < 0.5 {
            painter.circle_filled(p0, 2.5, fill_color);
            painter.circle_stroke(p0, 2.5, edge_stroke);
        } else {
            painter.line_segment([p0, p1], Stroke::new((r_px * 2.0).max(3.0), fill_color));
            painter.line_segment([p0, p1], Stroke::new(1.5, edge_stroke.color));
        }
        return;
    }

    if len < 0.25 {
        match cap_style {
            CapStyle::Round => {
                painter.circle_filled(p0, r_px, fill_color);
                painter.circle_stroke(p0, r_px, edge_stroke);
            }
            CapStyle::Square => {
                let r = Rect::from_center_size(p0, Vec2::splat(r_px * 2.0));
                painter.rect_filled(r, 0.0, fill_color);
                painter.rect_stroke(r, 0.0, edge_stroke, egui::StrokeKind::Middle);
            }
        }
        return;
    }

    let pts = match cap_style {
        CapStyle::Round => build_capsule_points(p0, p1, r_px, 16),
        CapStyle::Square => {
            let dir = diff / len;
            let perp = Vec2::new(-dir.y, dir.x);
            let a = p0 - dir * r_px;
            let b = p1 + dir * r_px;
            vec![
                a + perp * r_px,
                b + perp * r_px,
                b - perp * r_px,
                a - perp * r_px,
            ]
        }
    };
    painter.add(Shape::convex_polygon(pts.clone(), fill_color, Stroke::NONE));
    painter.add(Shape::Path(PathShape::closed_line(pts, edge_stroke)));
}

fn build_capsule_points(p0: Pos2, p1: Pos2, r: f32, cap_steps: usize) -> Vec<Pos2> {
    let diff = p1 - p0;
    let base_angle = diff.y.atan2(diff.x);
    let mut pts = Vec::with_capacity((cap_steps + 1) * 2);

    // Semicircle around p1 from base_angle - pi/2 to base_angle + pi/2
    for i in 0..=cap_steps {
        let t = i as f32 / cap_steps as f32;
        let a = base_angle - std::f32::consts::FRAC_PI_2 + t * std::f32::consts::PI;
        pts.push(p1 + Vec2::new(a.cos() * r, a.sin() * r));
    }
    // Semicircle around p0 from base_angle + pi/2 to base_angle + 3*pi/2
    for i in 0..=cap_steps {
        let t = i as f32 / cap_steps as f32;
        let a = base_angle + std::f32::consts::FRAC_PI_2 + t * std::f32::consts::PI;
        pts.push(p0 + Vec2::new(a.cos() * r, a.sin() * r));
    }
    pts
}

#[allow(clippy::too_many_arguments)]
fn paint_arc_highlight(
    painter: &Painter,
    start: PointNm,
    end: PointNm,
    center: PointNm,
    clockwise: bool,
    full_circle: bool,
    r_px: f32,
    camera: &Camera2D,
    rect: Rect,
    ppp: f32,
    fill_color: Color32,
    edge_stroke: Stroke,
) {
    // Valid 0-degree G74 arc
    if !full_circle && start == end {
        let p = world_to_screen(start, camera, rect, ppp);
        let r = r_px.max(2.0);
        painter.circle_filled(p, r, fill_color);
        painter.circle_stroke(p, r, edge_stroke);
        return;
    }

    let c_screen = world_to_screen(center, camera, rect, ppp);
    let radius_nm = ((start.x - center.x) as f64).hypot((start.y - center.y) as f64);
    let arc_r_px = (radius_nm / (camera.nm_per_pixel * (ppp as f64))) as f32;

    if arc_r_px < 0.5 {
        let r = r_px.max(2.0);
        painter.circle_filled(c_screen, r, fill_color);
        painter.circle_stroke(c_screen, r, edge_stroke);
        return;
    }

    let a0 = ((start.y - center.y) as f64).atan2((start.x - center.x) as f64);
    let sweep = if full_circle {
        if clockwise {
            -std::f64::consts::TAU
        } else {
            std::f64::consts::TAU
        }
    } else {
        let a1 = ((end.y - center.y) as f64).atan2((end.x - center.x) as f64);
        let mut d = a1 - a0;
        if clockwise {
            if d > 0.0 {
                d -= std::f64::consts::TAU;
            }
        } else if d < 0.0 {
            d += std::f64::consts::TAU;
        }
        d
    };

    let steps = ((sweep.abs() * (arc_r_px as f64).max(12.0) / 4.0).ceil() as usize).clamp(16, 96);

    // Thin centerline fallback when zoomed far out
    if r_px < 1.25 {
        let pts: Vec<Pos2> = (0..=steps)
            .map(|i| {
                let a = a0 + sweep * (i as f64 / steps as f64);
                let wx = center.x + (a.cos() * radius_nm).round() as i64;
                let wy = center.y + (a.sin() * radius_nm).round() as i64;
                world_to_screen(PointNm::new(wx, wy), camera, rect, ppp)
            })
            .collect();
        painter.add(Shape::Path(PathShape::line(
            pts.clone(),
            Stroke::new((r_px * 2.0).max(3.0), fill_color),
        )));
        painter.add(Shape::Path(PathShape::line(
            pts,
            Stroke::new(1.5, edge_stroke.color),
        )));
        return;
    }

    let r_out = arc_r_px + r_px;
    let r_in = (arc_r_px - r_px).max(0.0);

    // Sample outer & inner screen points along the arc (respecting flipped_x via world_to_screen)
    let mut outer_pts = Vec::with_capacity(steps + 1);
    let mut inner_pts = Vec::with_capacity(steps + 1);
    let px_to_nm = camera.nm_per_pixel * (ppp as f64);
    let r_out_nm = (r_out as f64) * px_to_nm;
    let r_in_nm = (r_in as f64) * px_to_nm;

    for i in 0..=steps {
        let a = a0 + sweep * (i as f64 / steps as f64);
        let (sa, ca) = a.sin_cos();
        outer_pts.push(world_to_screen(
            PointNm::new(
                center.x + (ca * r_out_nm).round() as i64,
                center.y + (sa * r_out_nm).round() as i64,
            ),
            camera,
            rect,
            ppp,
        ));
        inner_pts.push(world_to_screen(
            PointNm::new(
                center.x + (ca * r_in_nm).round() as i64,
                center.y + (sa * r_in_nm).round() as i64,
            ),
            camera,
            rect,
            ppp,
        ));
    }

    // Quad-strip mesh fill for the thick arc body
    let mut mesh = Mesh::default();
    for i in 0..=steps {
        mesh.vertices.push(Vertex {
            pos: outer_pts[i],
            uv: Pos2::ZERO,
            color: fill_color,
        });
        mesh.vertices.push(Vertex {
            pos: inner_pts[i],
            uv: Pos2::ZERO,
            color: fill_color,
        });
    }
    for i in 0..steps {
        let base = (i * 2) as u32;
        mesh.indices
            .extend_from_slice(&[base, base + 1, base + 2, base + 1, base + 3, base + 2]);
    }

    if full_circle {
        painter.add(Shape::mesh(mesh));
        painter.circle_stroke(c_screen, r_out, edge_stroke);
        if r_in > 0.5 {
            painter.circle_stroke(c_screen, r_in, edge_stroke);
        }
    } else {
        // Add round endcap triangle fans and build single closed outer perimeter stroke
        let cap_steps = 12usize;
        let p_end = world_to_screen(end, camera, rect, ppp);
        let p_start = world_to_screen(start, camera, rect, ppp);

        let end_outward = outer_pts[steps] - outer_pts[steps - 1];
        let start_outward = outer_pts[0] - outer_pts[1];

        let outer_last = *outer_pts.last().unwrap();
        let inner_last = *inner_pts.last().unwrap();
        let end_cap = build_endcap_arc(p_end, outer_last, end_outward, r_px, cap_steps);
        let start_cap = build_endcap_arc(p_start, inner_pts[0], start_outward, r_px, cap_steps);

        append_fan_to_mesh(
            &mut mesh, p_end, outer_last, &end_cap, inner_last, fill_color,
        );
        append_fan_to_mesh(
            &mut mesh,
            p_start,
            inner_pts[0],
            &start_cap,
            outer_pts[0],
            fill_color,
        );
        painter.add(Shape::mesh(mesh));

        let mut outline = Vec::with_capacity(outer_pts.len() + inner_pts.len() + cap_steps * 2);
        outline.extend_from_slice(&outer_pts);
        outline.extend_from_slice(&end_cap);
        outline.extend(inner_pts.iter().rev().copied());
        outline.extend_from_slice(&start_cap);
        painter.add(Shape::Path(PathShape::closed_line(outline, edge_stroke)));
    }
}

/// Sample a semicircle endcap centered at `center` starting from `from` and bowing in `outward_dir`.
fn build_endcap_arc(
    center: Pos2,
    from: Pos2,
    outward_dir: Vec2,
    r: f32,
    steps: usize,
) -> Vec<Pos2> {
    let a_from = (from.y - center.y).atan2(from.x - center.x);
    let mid_pos_a = a_from + std::f32::consts::FRAC_PI_2;
    let mid_vec = Vec2::new(mid_pos_a.cos(), mid_pos_a.sin());
    let sweep = if mid_vec.dot(outward_dir) >= 0.0 {
        std::f32::consts::PI
    } else {
        -std::f32::consts::PI
    };
    (1..steps)
        .map(|i| {
            let a = a_from + sweep * (i as f32 / steps as f32);
            center + Vec2::new(a.cos() * r, a.sin() * r)
        })
        .collect()
}

fn append_fan_to_mesh(
    mesh: &mut Mesh,
    center: Pos2,
    from: Pos2,
    arc_pts: &[Pos2],
    to: Pos2,
    color: Color32,
) {
    let center_idx = mesh.vertices.len() as u32;
    mesh.vertices.push(Vertex {
        pos: center,
        uv: Pos2::ZERO,
        color,
    });
    let first_idx = mesh.vertices.len() as u32;
    mesh.vertices.push(Vertex {
        pos: from,
        uv: Pos2::ZERO,
        color,
    });
    for &p in arc_pts {
        mesh.vertices.push(Vertex {
            pos: p,
            uv: Pos2::ZERO,
            color,
        });
    }
    mesh.vertices.push(Vertex {
        pos: to,
        uv: Pos2::ZERO,
        color,
    });
    let count = (arc_pts.len() + 2) as u32;
    for i in 0..(count - 1) {
        mesh.indices
            .extend_from_slice(&[center_idx, first_idx + i, first_idx + i + 1]);
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_aperture_highlight(
    painter: &Painter,
    shape: &ApertureShape,
    position: PointNm,
    xform: ApertureTransform,
    camera: &Camera2D,
    rect: Rect,
    ppp: f32,
    fill_color: Color32,
    edge_stroke: Stroke,
) {
    let px_per_nm = 1.0 / (camera.nm_per_pixel * (ppp as f64));
    let to_screen = |local: PointNm| -> Pos2 {
        let w = xform.apply_point_with_offset(local, position);
        world_to_screen(w, camera, rect, ppp)
    };

    match shape {
        ApertureShape::Circle {
            diameter_nm,
            hole_diameter_nm,
        } => {
            let c = world_to_screen(position, camera, rect, ppp);
            let r_px = ((xform.scale_dim(*diameter_nm) as f64 * 0.5 * px_per_nm) as f32).max(2.0);
            let hole_r = hole_diameter_nm
                .filter(|&d| d > 0)
                .map(|d| (xform.scale_dim(d) as f64 * 0.5 * px_per_nm) as f32)
                .unwrap_or(0.0);

            if hole_r > 0.5 && hole_r < r_px {
                let outer = circle_ring_screen(c, r_px, 40);
                let hole = circle_ring_screen(c, hole_r, 32);
                paint_polygon_with_holes_highlight(
                    painter,
                    &outer,
                    &[hole],
                    fill_color,
                    edge_stroke,
                );
            } else {
                painter.circle_filled(c, r_px, fill_color);
                painter.circle_stroke(c, r_px, edge_stroke);
            }
        }

        ApertureShape::Rectangle {
            width_nm,
            height_nm,
            hole_diameter_nm,
        } => {
            let hw = *width_nm / 2;
            let hh = *height_nm / 2;
            let outer = vec![
                to_screen(PointNm::new(-hw, -hh)),
                to_screen(PointNm::new(hw, -hh)),
                to_screen(PointNm::new(hw, hh)),
                to_screen(PointNm::new(-hw, hh)),
            ];
            let holes = hole_ring_if_any(
                world_to_screen(position, camera, rect, ppp),
                *hole_diameter_nm,
                xform,
                px_per_nm,
            );
            paint_convex_or_holed_highlight(painter, &outer, &holes, fill_color, edge_stroke);
        }

        ApertureShape::Obround {
            width_nm,
            height_nm,
            hole_diameter_nm,
        } => {
            let outer_local = build_obround_local_ring(*width_nm, *height_nm, 16);
            let outer: Vec<Pos2> = outer_local.into_iter().map(to_screen).collect();
            let holes = hole_ring_if_any(
                world_to_screen(position, camera, rect, ppp),
                *hole_diameter_nm,
                xform,
                px_per_nm,
            );
            paint_convex_or_holed_highlight(painter, &outer, &holes, fill_color, edge_stroke);
        }

        ApertureShape::Polygon {
            outer_diameter_nm,
            vertices,
            rotation_udeg,
            hole_diameter_nm,
        } => {
            let ring_local = regular_polygon_ring(*outer_diameter_nm, *vertices, *rotation_udeg);
            let outer: Vec<Pos2> = ring_local.into_iter().map(to_screen).collect();
            let holes = hole_ring_if_any(
                world_to_screen(position, camera, rect, ppp),
                *hole_diameter_nm,
                xform,
                px_per_nm,
            );
            paint_convex_or_holed_highlight(painter, &outer, &holes, fill_color, edge_stroke);
        }

        ApertureShape::Macro(macro_geom) => {
            for poly in &macro_geom.polygons {
                let outer: Vec<Pos2> = poly.outer.iter().copied().map(to_screen).collect();
                let holes: Vec<Vec<Pos2>> = poly
                    .holes
                    .iter()
                    .map(|h| h.iter().copied().map(to_screen).collect())
                    .collect();
                paint_polygon_with_holes_highlight(
                    painter,
                    &outer,
                    &holes,
                    fill_color,
                    edge_stroke,
                );
            }
        }
    }
}

fn circle_ring_screen(center: Pos2, radius: f32, steps: usize) -> Vec<Pos2> {
    (0..steps)
        .map(|i| {
            let a = (i as f32 / steps as f32) * std::f32::consts::TAU;
            center + Vec2::new(a.cos() * radius, a.sin() * radius)
        })
        .collect()
}

fn hole_ring_if_any(
    center: Pos2,
    hole_diameter_nm: Option<i64>,
    xform: ApertureTransform,
    px_per_nm: f64,
) -> Vec<Vec<Pos2>> {
    let Some(d) = hole_diameter_nm.filter(|&d| d > 0) else {
        return Vec::new();
    };
    let r = (xform.scale_dim(d) as f64 * 0.5 * px_per_nm) as f32;
    if r <= 0.5 {
        return Vec::new();
    }
    vec![circle_ring_screen(center, r, 32)]
}

fn build_obround_local_ring(width_nm: i64, height_nm: i64, cap_steps: usize) -> Vec<PointNm> {
    let mut pts = Vec::with_capacity((cap_steps + 1) * 2);
    if width_nm >= height_nm {
        let r = height_nm as f64 * 0.5;
        let dx = (width_nm - height_nm) as f64 * 0.5;
        for i in 0..=cap_steps {
            let a =
                -std::f64::consts::FRAC_PI_2 + (i as f64 / cap_steps as f64) * std::f64::consts::PI;
            pts.push(PointNm::new(
                (dx + a.cos() * r).round() as i64,
                (a.sin() * r).round() as i64,
            ));
        }
        for i in 0..=cap_steps {
            let a =
                std::f64::consts::FRAC_PI_2 + (i as f64 / cap_steps as f64) * std::f64::consts::PI;
            pts.push(PointNm::new(
                (-dx + a.cos() * r).round() as i64,
                (a.sin() * r).round() as i64,
            ));
        }
    } else {
        let r = width_nm as f64 * 0.5;
        let dy = (height_nm - width_nm) as f64 * 0.5;
        for i in 0..=cap_steps {
            let a = (i as f64 / cap_steps as f64) * std::f64::consts::PI;
            pts.push(PointNm::new(
                (a.cos() * r).round() as i64,
                (dy + a.sin() * r).round() as i64,
            ));
        }
        for i in 0..=cap_steps {
            let a = std::f64::consts::PI + (i as f64 / cap_steps as f64) * std::f64::consts::PI;
            pts.push(PointNm::new(
                (a.cos() * r).round() as i64,
                (-dy + a.sin() * r).round() as i64,
            ));
        }
    }
    pts
}

fn paint_convex_or_holed_highlight(
    painter: &Painter,
    outer: &[Pos2],
    holes: &[Vec<Pos2>],
    fill_color: Color32,
    edge_stroke: Stroke,
) {
    if outer.len() < 3 {
        return;
    }
    if holes.is_empty() {
        painter.add(Shape::convex_polygon(
            outer.to_vec(),
            fill_color,
            Stroke::NONE,
        ));
        painter.add(Shape::Path(PathShape::closed_line(
            outer.to_vec(),
            edge_stroke,
        )));
    } else {
        paint_polygon_with_holes_highlight(painter, outer, holes, fill_color, edge_stroke);
    }
}

fn paint_polygon_with_holes_highlight(
    painter: &Painter,
    outer: &[Pos2],
    holes: &[Vec<Pos2>],
    fill_color: Color32,
    edge_stroke: Stroke,
) {
    if outer.len() < 3 {
        return;
    }

    let mut path_builder = LyonPath::builder();
    path_builder.begin(lyon_point(outer[0].x, outer[0].y));
    for &p in &outer[1..] {
        path_builder.line_to(lyon_point(p.x, p.y));
    }
    path_builder.close();

    for hole in holes {
        if hole.len() >= 3 {
            path_builder.begin(lyon_point(hole[0].x, hole[0].y));
            for &p in &hole[1..] {
                path_builder.line_to(lyon_point(p.x, p.y));
            }
            path_builder.close();
        }
    }

    let path = path_builder.build();
    let mut buffers: VertexBuffers<Pos2, u32> = VertexBuffers::new();
    let mut tessellator = FillTessellator::new();
    let opts = FillOptions::default()
        .with_fill_rule(FillRule::EvenOdd)
        .with_tolerance(0.25);

    if tessellator
        .tessellate_path(
            &path,
            &opts,
            &mut BuffersBuilder::new(&mut buffers, |v: FillVertex| {
                let p = v.position();
                Pos2::new(p.x, p.y)
            }),
        )
        .is_ok()
        && !buffers.indices.is_empty()
    {
        let mesh = Mesh {
            vertices: buffers
                .vertices
                .into_iter()
                .map(|pos| Vertex {
                    pos,
                    uv: Pos2::ZERO,
                    color: fill_color,
                })
                .collect(),
            indices: buffers.indices,
            ..Default::default()
        };
        painter.add(Shape::mesh(mesh));
    }

    painter.add(Shape::Path(PathShape::closed_line(
        outer.to_vec(),
        edge_stroke,
    )));
    for hole in holes {
        if hole.len() >= 3 {
            painter.add(Shape::Path(PathShape::closed_line(
                hole.clone(),
                edge_stroke,
            )));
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

fn paint_hud_pill(painter: &Painter, center: Pos2, text: &str, border: Color32) {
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

fn cached_region_polys(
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
