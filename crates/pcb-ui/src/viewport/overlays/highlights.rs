use egui::epaint::{Mesh, PathShape, Vertex};
use egui::{Color32, Painter, Pos2, Rect, Shape, Stroke, Vec2};
use lyon_tessellation::{
    BuffersBuilder, FillOptions, FillRule, FillTessellator, FillVertex, VertexBuffers,
    geom::point as lyon_point, path::Path as LyonPath,
};
use pcb_geom::{
    compute_primitive_bbox, linearize_contour, normalize_region_contours, regular_polygon_ring,
};
use pcb_ir::{
    ApertureShape, ApertureTransform, Board, CapStyle, ContourSegment, Layer, LayerDisplay,
    PointNm, PolygonNm, Primitive, PrimitiveKind,
};
use pcb_render::Camera2D;

use super::super::input::{world_bbox_to_screen_rect, world_to_screen};
use super::netlist::cached_region_polys;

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
