//! Exact pairwise feature-to-feature minimum edge-to-edge gap computation.

use pcb_ir::{
    ApertureShape, ApertureTransform, CapStyle, Contour, ContourSegment, Layer, PointNm, PolygonNm,
    Primitive, PrimitiveKind,
};

use crate::normalize::{DRC_ARC_TOL_NM, linearize_contour, normalize_region_contours};
use crate::predicates::{
    closest_point_on_segment, point_in_polygon, point_to_arc_closest, segment_to_segment_closest,
};
use crate::spatial::{get_aperture, regular_polygon_ring};

/// Result of computing the shortest edge-to-edge clearance between two features.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EdgeGapResult {
    /// Closest point on feature A boundary.
    pub point_a: PointNm,
    /// Closest point on feature B boundary.
    pub point_b: PointNm,
    /// Euclidean clearance in nanometers (`0.0` if touching or overlapping).
    pub gap_nm: f64,
    pub overlapping: bool,
}

/// Result of measuring exact center-to-center distance between two Flash or DrillHit features.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CenterToCenterResult {
    pub center_a: PointNm,
    pub center_b: PointNm,
    pub dx_nm: i64,
    pub dy_nm: i64,
    pub distance_nm: f64,
    pub angle_deg: f64,
    pub edge_gap: Option<EdgeGapResult>,
}

/// Compute exact center-to-center distance, delta, angle, and edge-to-edge gap between two
/// `Flash` or `DrillHit` primitives (possibly on different layers).
pub fn center_to_center_distance(
    layer_a: &Layer,
    prim_a: usize,
    layer_b: &Layer,
    prim_b: usize,
) -> Option<CenterToCenterResult> {
    let center_a = crate::spatial::flash_or_drill_center(layer_a, prim_a)?;
    let center_b = crate::spatial::flash_or_drill_center(layer_b, prim_b)?;
    let dx_i128 = i128::from(center_b.x) - i128::from(center_a.x);
    let dy_i128 = i128::from(center_b.y) - i128::from(center_a.y);
    let dx_f = dx_i128 as f64;
    let dy_f = dy_i128 as f64;
    let distance_nm = dx_f.hypot(dy_f);
    let angle_deg = dy_f.atan2(dx_f).to_degrees();
    let edge_gap = min_edge_gap(layer_a, prim_a, layer_b, prim_b);
    Some(CenterToCenterResult {
        center_a,
        center_b,
        dx_nm: dx_i128.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64,
        dy_nm: dy_i128.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64,
        distance_nm,
        angle_deg,
        edge_gap,
    })
}

/// Atomic convex/polygonal shape extracted from a [`Primitive`] for exact clearance queries.
#[derive(Debug, Clone)]
enum GeomAtom {
    Circle {
        center: PointNm,
        radius_nm: f64,
    },
    Capsule {
        start: PointNm,
        end: PointNm,
        radius_nm: f64,
    },
    ArcStroke {
        start: PointNm,
        end: PointNm,
        center: PointNm,
        clockwise: bool,
        full_circle: bool,
        radius_nm: f64,
    },
    Polygon(PolygonNm),
}

/// Compute the shortest edge-to-edge vector between two primitives (possibly on different layers).
pub fn min_edge_gap(
    layer_a: &Layer,
    prim_a: usize,
    layer_b: &Layer,
    prim_b: usize,
) -> Option<EdgeGapResult> {
    let pa = layer_a.primitives.get(prim_a)?;
    let pb = layer_b.primitives.get(prim_b)?;

    let mut atoms_a = Vec::new();
    let mut atoms_b = Vec::new();
    extract_atoms(
        pa,
        layer_a,
        PointNm::ZERO,
        ApertureTransform::IDENTITY,
        &mut atoms_a,
    );
    extract_atoms(
        pb,
        layer_b,
        PointNm::ZERO,
        ApertureTransform::IDENTITY,
        &mut atoms_b,
    );

    if atoms_a.is_empty() || atoms_b.is_empty() {
        return None;
    }

    let mut best: Option<EdgeGapResult> = None;
    for a in &atoms_a {
        for b in &atoms_b {
            let res = atom_pair_gap(a, b);
            if res.overlapping {
                return Some(res);
            }
            if best.is_none_or(|cur| res.gap_nm < cur.gap_nm) {
                best = Some(res);
            }
        }
    }
    best
}

fn extract_atoms(
    prim: &Primitive,
    layer: &Layer,
    offset: PointNm,
    transform: ApertureTransform,
    out: &mut Vec<GeomAtom>,
) {
    let xform = |p: PointNm| transform.apply_point_with_offset(p, offset);
    let scale = transform.scale_f64();

    match &prim.kind {
        PrimitiveKind::Flash {
            aperture_id,
            position,
            transform: f_xf,
        } => {
            let Some(ap) = get_aperture(layer, *aperture_id) else {
                return;
            };
            let combined_off = xform(*position);
            let combined_xf = transform.compose(*f_xf);
            extract_aperture_atoms(&ap.shape, combined_off, combined_xf, out);
        }
        PrimitiveKind::TraceSegment {
            start,
            end,
            width_nm,
            cap_style,
        } => {
            let s = xform(*start);
            let e = xform(*end);
            let half_w = (*width_nm as f64) * 0.5 * scale;
            match cap_style {
                CapStyle::Round => out.push(GeomAtom::Capsule {
                    start: s,
                    end: e,
                    radius_nm: half_w.max(0.0),
                }),
                CapStyle::Square => {
                    if let Some(poly) = square_cap_polygon(s, e, half_w.max(0.0)) {
                        out.push(GeomAtom::Polygon(poly));
                    }
                }
            }
        }
        PrimitiveKind::TraceArc {
            start,
            end,
            center,
            clockwise,
            full_circle,
            width_nm,
        } => {
            let cw = if transform.is_odd_mirror() {
                !*clockwise
            } else {
                *clockwise
            };
            out.push(GeomAtom::ArcStroke {
                start: xform(*start),
                end: xform(*end),
                center: xform(*center),
                clockwise: cw,
                full_circle: *full_circle,
                radius_nm: ((*width_nm as f64) * 0.5 * scale).max(0.0),
            });
        }
        PrimitiveKind::Region { contours } => {
            if let Ok(polys) = normalize_region_contours(contours, DRC_ARC_TOL_NM) {
                for poly in polys {
                    out.push(GeomAtom::Polygon(transform_polygon(
                        &poly, offset, transform,
                    )));
                }
            }
        }
        PrimitiveKind::DrillHit {
            center,
            finished_diameter_nm,
            ..
        } => {
            out.push(GeomAtom::Circle {
                center: xform(*center),
                radius_nm: ((*finished_diameter_nm as f64) * 0.5 * scale).max(0.0),
            });
        }
        PrimitiveKind::DrillSlot { path, width_nm, .. } => {
            let r = ((*width_nm as f64) * 0.5 * scale).max(0.0);
            for seg in path {
                match *seg {
                    ContourSegment::Line { start, end } => out.push(GeomAtom::Capsule {
                        start: xform(start),
                        end: xform(end),
                        radius_nm: r,
                    }),
                    ContourSegment::Arc {
                        start,
                        end,
                        center,
                        clockwise,
                        full_circle,
                    } => {
                        let cw = if transform.is_odd_mirror() {
                            !clockwise
                        } else {
                            clockwise
                        };
                        out.push(GeomAtom::ArcStroke {
                            start: xform(start),
                            end: xform(end),
                            center: xform(center),
                            clockwise: cw,
                            full_circle,
                            radius_nm: r,
                        });
                    }
                }
            }
        }
        PrimitiveKind::BlockInstance {
            block_id,
            offset: b_off,
            transform: b_xf,
            ..
        } => {
            if let Some(block) = layer.blocks.get(block_id.0 as usize) {
                let combined_off = xform(*b_off);
                let combined_xf = transform.compose(*b_xf);
                for child in &block.primitives {
                    extract_atoms(child, layer, combined_off, combined_xf, out);
                }
            }
        }
    }
}

fn extract_aperture_atoms(
    shape: &ApertureShape,
    offset: PointNm,
    transform: ApertureTransform,
    out: &mut Vec<GeomAtom>,
) {
    let scale = transform.scale_f64();
    match shape {
        ApertureShape::Circle { diameter_nm, .. } => {
            out.push(GeomAtom::Circle {
                center: offset,
                radius_nm: ((*diameter_nm as f64) * 0.5 * scale).max(0.0),
            });
        }
        ApertureShape::Rectangle {
            width_nm,
            height_nm,
            ..
        } => {
            let hx = *width_nm / 2;
            let hy = *height_nm / 2;
            let corners = [
                PointNm::new(-hx, -hy),
                PointNm::new(hx, -hy),
                PointNm::new(hx, hy),
                PointNm::new(-hx, hy),
            ];
            let outer = corners
                .into_iter()
                .map(|c| transform.apply_point_with_offset(c, offset))
                .collect();
            out.push(GeomAtom::Polygon(PolygonNm {
                outer,
                holes: Vec::new(),
            }));
        }
        ApertureShape::Obround {
            width_nm,
            height_nm,
            ..
        } => {
            let w = *width_nm;
            let h = *height_nm;
            let r = (w.min(h) as f64) * 0.5 * scale;
            let (s_loc, e_loc) = if w >= h {
                let half = (w - h) / 2;
                (PointNm::new(-half, 0), PointNm::new(half, 0))
            } else {
                let half = (h - w) / 2;
                (PointNm::new(0, -half), PointNm::new(0, half))
            };
            out.push(GeomAtom::Capsule {
                start: transform.apply_point_with_offset(s_loc, offset),
                end: transform.apply_point_with_offset(e_loc, offset),
                radius_nm: r.max(0.0),
            });
        }
        ApertureShape::Polygon {
            outer_diameter_nm,
            vertices,
            rotation_udeg,
            ..
        } => {
            let ring = regular_polygon_ring(*outer_diameter_nm, *vertices, *rotation_udeg);
            let outer = ring
                .into_iter()
                .map(|p| transform.apply_point_with_offset(p, offset))
                .collect();
            out.push(GeomAtom::Polygon(PolygonNm {
                outer,
                holes: Vec::new(),
            }));
        }
        ApertureShape::Macro(m) => {
            for poly in &m.polygons {
                out.push(GeomAtom::Polygon(transform_polygon(
                    poly, offset, transform,
                )));
            }
        }
    }
}

fn transform_polygon(poly: &PolygonNm, offset: PointNm, transform: ApertureTransform) -> PolygonNm {
    let mut outer: Vec<PointNm> = poly
        .outer
        .iter()
        .map(|&p| transform.apply_point_with_offset(p, offset))
        .collect();
    if transform.is_odd_mirror() {
        outer.reverse();
    }
    let holes = poly
        .holes
        .iter()
        .map(|h| {
            let mut nh: Vec<PointNm> = h
                .iter()
                .map(|&p| transform.apply_point_with_offset(p, offset))
                .collect();
            if transform.is_odd_mirror() {
                nh.reverse();
            }
            nh
        })
        .collect();
    PolygonNm { outer, holes }
}

fn square_cap_polygon(start: PointNm, end: PointNm, half_w: f64) -> Option<PolygonNm> {
    let dx = (end.x - start.x) as f64;
    let dy = (end.y - start.y) as f64;
    let len = dx.hypot(dy);
    let (ux, uy) = if len > 0.0 {
        (dx / len, dy / len)
    } else {
        (1.0, 0.0)
    };
    let nx = -uy * half_w;
    let ny = ux * half_w;
    let ex = ux * half_w;
    let ey = uy * half_w;
    let pt = |base: PointNm, ox: f64, oy: f64| {
        PointNm::new(base.x + ox.round() as i64, base.y + oy.round() as i64)
    };
    Some(PolygonNm {
        outer: vec![
            pt(start, -ex - nx, -ey - ny),
            pt(end, ex - nx, ey - ny),
            pt(end, ex + nx, ey + ny),
            pt(start, -ex + nx, -ey + ny),
        ],
        holes: Vec::new(),
    })
}

fn offset_point_toward(from: PointNm, toward: PointNm, dist: f64) -> PointNm {
    if dist <= 0.0 {
        return from;
    }
    let dx = (toward.x - from.x) as f64;
    let dy = (toward.y - from.y) as f64;
    let len = dx.hypot(dy);
    if len <= 1e-9 {
        return from;
    }
    PointNm::new(
        from.x + (dx / len * dist).round() as i64,
        from.y + (dy / len * dist).round() as i64,
    )
}

fn atom_pair_gap(a: &GeomAtom, b: &GeomAtom) -> EdgeGapResult {
    match (a, b) {
        (
            GeomAtom::Circle {
                center: ca,
                radius_nm: ra,
            },
            GeomAtom::Circle {
                center: cb,
                radius_nm: rb,
            },
        ) => {
            let d = (ca.dist_sq(*cb) as f64).sqrt();
            let gap = d - (ra + rb);
            if gap <= 0.0 {
                let mid = offset_point_toward(*ca, *cb, (d * 0.5).min(*ra));
                EdgeGapResult {
                    point_a: mid,
                    point_b: mid,
                    gap_nm: 0.0,
                    overlapping: true,
                }
            } else {
                EdgeGapResult {
                    point_a: offset_point_toward(*ca, *cb, *ra),
                    point_b: offset_point_toward(*cb, *ca, *rb),
                    gap_nm: gap,
                    overlapping: false,
                }
            }
        }
        (
            GeomAtom::Circle {
                center: ca,
                radius_nm: ra,
            },
            GeomAtom::Capsule {
                start,
                end,
                radius_nm: rb,
            },
        ) => {
            let (cb, d2) = closest_point_on_segment(*ca, *start, *end);
            let d = d2.sqrt();
            let gap = d - (ra + rb);
            if gap <= 0.0 {
                EdgeGapResult {
                    point_a: cb,
                    point_b: cb,
                    gap_nm: 0.0,
                    overlapping: true,
                }
            } else {
                EdgeGapResult {
                    point_a: offset_point_toward(*ca, cb, *ra),
                    point_b: offset_point_toward(cb, *ca, *rb),
                    gap_nm: gap,
                    overlapping: false,
                }
            }
        }
        (GeomAtom::Capsule { .. }, GeomAtom::Circle { .. }) => swap_result(atom_pair_gap(b, a)),
        (
            GeomAtom::Capsule {
                start: a0,
                end: a1,
                radius_nm: ra,
            },
            GeomAtom::Capsule {
                start: b0,
                end: b1,
                radius_nm: rb,
            },
        ) => {
            let (pa, pb, d, hit) = segment_to_segment_closest(*a0, *a1, *b0, *b1);
            let gap = d - (ra + rb);
            if hit || gap <= 0.0 {
                EdgeGapResult {
                    point_a: pa,
                    point_b: pb,
                    gap_nm: 0.0,
                    overlapping: true,
                }
            } else {
                EdgeGapResult {
                    point_a: offset_point_toward(pa, pb, *ra),
                    point_b: offset_point_toward(pb, pa, *rb),
                    gap_nm: gap,
                    overlapping: false,
                }
            }
        }
        (
            GeomAtom::Circle {
                center: ca,
                radius_nm: ra,
            },
            GeomAtom::ArcStroke {
                start,
                end,
                center,
                clockwise,
                full_circle,
                radius_nm: rb,
            },
        ) => {
            let (pb, d) =
                point_to_arc_closest(*ca, *start, *end, *center, *clockwise, *full_circle);
            let gap = d - (ra + rb);
            if gap <= 0.0 {
                EdgeGapResult {
                    point_a: pb,
                    point_b: pb,
                    gap_nm: 0.0,
                    overlapping: true,
                }
            } else {
                EdgeGapResult {
                    point_a: offset_point_toward(*ca, pb, *ra),
                    point_b: offset_point_toward(pb, *ca, *rb),
                    gap_nm: gap,
                    overlapping: false,
                }
            }
        }
        (GeomAtom::ArcStroke { .. }, GeomAtom::Circle { .. }) => swap_result(atom_pair_gap(b, a)),
        (
            GeomAtom::Circle {
                center,
                radius_nm: ra,
            },
            GeomAtom::Polygon(poly),
        ) => {
            if point_in_polygon(*center, poly) {
                return EdgeGapResult {
                    point_a: *center,
                    point_b: *center,
                    gap_nm: 0.0,
                    overlapping: true,
                };
            }
            let (pb, d) = closest_point_on_polygon_boundary(*center, poly);
            let gap = d - ra;
            if gap <= 0.0 {
                EdgeGapResult {
                    point_a: pb,
                    point_b: pb,
                    gap_nm: 0.0,
                    overlapping: true,
                }
            } else {
                EdgeGapResult {
                    point_a: offset_point_toward(*center, pb, *ra),
                    point_b: pb,
                    gap_nm: gap,
                    overlapping: false,
                }
            }
        }
        (GeomAtom::Polygon(_), GeomAtom::Circle { .. }) => swap_result(atom_pair_gap(b, a)),
        (
            GeomAtom::Capsule {
                start,
                end,
                radius_nm: ra,
            },
            GeomAtom::Polygon(poly),
        ) => {
            if point_in_polygon(*start, poly) || point_in_polygon(*end, poly) {
                let p = if point_in_polygon(*start, poly) {
                    *start
                } else {
                    *end
                };
                return EdgeGapResult {
                    point_a: p,
                    point_b: p,
                    gap_nm: 0.0,
                    overlapping: true,
                };
            }
            let (pa, pb, d, hit) = segment_to_polygon_closest(*start, *end, poly);
            let gap = d - ra;
            if hit || gap <= 0.0 {
                EdgeGapResult {
                    point_a: pa,
                    point_b: pb,
                    gap_nm: 0.0,
                    overlapping: true,
                }
            } else {
                EdgeGapResult {
                    point_a: offset_point_toward(pa, pb, *ra),
                    point_b: pb,
                    gap_nm: gap,
                    overlapping: false,
                }
            }
        }
        (GeomAtom::Polygon(_), GeomAtom::Capsule { .. }) => swap_result(atom_pair_gap(b, a)),
        (GeomAtom::Polygon(pa), GeomAtom::Polygon(pb)) => polygon_to_polygon_gap(pa, pb),
        // General fallback for ArcStroke vs Capsule/ArcStroke/Polygon: linearize arc at tight DRC tol
        (
            GeomAtom::ArcStroke {
                start,
                end,
                center,
                clockwise,
                full_circle,
                radius_nm,
            },
            other,
        ) => {
            let pts = linearize_contour(
                &Contour {
                    segments: vec![ContourSegment::Arc {
                        start: *start,
                        end: *end,
                        center: *center,
                        clockwise: *clockwise,
                        full_circle: *full_circle,
                    }],
                },
                DRC_ARC_TOL_NM,
            );
            let mut best: Option<EdgeGapResult> = None;
            let seg_count = if *full_circle {
                pts.len()
            } else {
                pts.len().saturating_sub(1)
            };
            for i in 0..seg_count {
                let s = pts[i];
                let e = pts[(i + 1) % pts.len()];
                let cap = GeomAtom::Capsule {
                    start: s,
                    end: e,
                    radius_nm: *radius_nm,
                };
                let res = atom_pair_gap(&cap, other);
                if res.overlapping {
                    return res;
                }
                if best.is_none_or(|cur| res.gap_nm < cur.gap_nm) {
                    best = Some(res);
                }
            }
            best.unwrap_or(EdgeGapResult {
                point_a: *start,
                point_b: *start,
                gap_nm: 0.0,
                overlapping: false,
            })
        }
        (other, arc @ GeomAtom::ArcStroke { .. }) => swap_result(atom_pair_gap(arc, other)),
    }
}

fn swap_result(r: EdgeGapResult) -> EdgeGapResult {
    EdgeGapResult {
        point_a: r.point_b,
        point_b: r.point_a,
        gap_nm: r.gap_nm,
        overlapping: r.overlapping,
    }
}

fn closest_point_on_ring(p: PointNm, ring: &[PointNm]) -> (PointNm, f64) {
    let n = ring.len();
    let mut best_pt = ring[0];
    let mut best_d2 = f64::INFINITY;
    let mut j = n - 1;
    for i in 0..n {
        let (pt, d2) = closest_point_on_segment(p, ring[j], ring[i]);
        if d2 < best_d2 {
            best_d2 = d2;
            best_pt = pt;
        }
        j = i;
    }
    (best_pt, best_d2.sqrt())
}

fn closest_point_on_polygon_boundary(p: PointNm, poly: &PolygonNm) -> (PointNm, f64) {
    let mut best = closest_point_on_ring(p, &poly.outer);
    for hole in &poly.holes {
        if hole.len() >= 2 {
            let cand = closest_point_on_ring(p, hole);
            if cand.1 < best.1 {
                best = cand;
            }
        }
    }
    best
}

fn segment_to_polygon_closest(
    a0: PointNm,
    a1: PointNm,
    poly: &PolygonNm,
) -> (PointNm, PointNm, f64, bool) {
    let mut best = (a0, poly.outer[0], f64::INFINITY, false);
    for ring in std::iter::once(&poly.outer).chain(poly.holes.iter()) {
        let n = ring.len();
        if n < 2 {
            continue;
        }
        let mut j = n - 1;
        for i in 0..n {
            let cand = segment_to_segment_closest(a0, a1, ring[j], ring[i]);
            if cand.3 {
                return cand;
            }
            if cand.2 < best.2 {
                best = cand;
            }
            j = i;
        }
    }
    best
}

fn polygon_to_polygon_gap(pa: &PolygonNm, pb: &PolygonNm) -> EdgeGapResult {
    // Check vertex containment for complete enclosure overlap
    if let Some(&v) = pa.outer.first()
        && point_in_polygon(v, pb)
    {
        return EdgeGapResult {
            point_a: v,
            point_b: v,
            gap_nm: 0.0,
            overlapping: true,
        };
    }
    if let Some(&v) = pb.outer.first()
        && point_in_polygon(v, pa)
    {
        return EdgeGapResult {
            point_a: v,
            point_b: v,
            gap_nm: 0.0,
            overlapping: true,
        };
    }

    let mut best = (pa.outer[0], pb.outer[0], f64::INFINITY, false);
    for ring_a in std::iter::once(&pa.outer).chain(pa.holes.iter()) {
        let na = ring_a.len();
        if na < 2 {
            continue;
        }
        let mut ja = na - 1;
        for ia in 0..na {
            let cand = segment_to_polygon_closest(ring_a[ja], ring_a[ia], pb);
            if cand.3 {
                return EdgeGapResult {
                    point_a: cand.0,
                    point_b: cand.1,
                    gap_nm: 0.0,
                    overlapping: true,
                };
            }
            if cand.2 < best.2 {
                best = cand;
            }
            ja = ia;
        }
    }

    EdgeGapResult {
        point_a: best.0,
        point_b: best.1,
        gap_nm: best.2,
        overlapping: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pcb_ir::{
        ApertureDef, ApertureId, CopperSide, LayerId, LayerRole, MM_NM, MetaId, Polarity,
    };

    #[test]
    fn circle_to_circle_edge_gap_is_exact() {
        let mut layer = Layer::new(
            LayerId(0),
            "Top".into(),
            "top.gbr".into(),
            LayerRole::Copper {
                index: 1,
                side: CopperSide::Top,
                kind: None,
            },
        );
        layer.apertures.push(ApertureDef {
            id: ApertureId(0),
            d_code: 10,
            shape: ApertureShape::Circle {
                diameter_nm: 2 * MM_NM,
                hole_diameter_nm: None,
            },
            meta_id: MetaId::NONE,
        });
        layer.primitives.push(Primitive {
            polarity: Polarity::Dark,
            draw_order: 0,
            meta_id: MetaId::NONE,
            kind: PrimitiveKind::Flash {
                aperture_id: ApertureId(0),
                position: PointNm::ZERO,
                transform: ApertureTransform::IDENTITY,
            },
        });
        layer.primitives.push(Primitive {
            polarity: Polarity::Dark,
            draw_order: 1,
            meta_id: MetaId::NONE,
            kind: PrimitiveKind::Flash {
                aperture_id: ApertureId(0),
                position: PointNm::new(5 * MM_NM, 0),
                transform: ApertureTransform::IDENTITY,
            },
        });

        // Centers 5 mm apart, each radius 1 mm -> exact gap = 3 mm
        let gap = min_edge_gap(&layer, 0, &layer, 1).unwrap();
        assert!(!gap.overlapping);
        assert!((gap.gap_nm - 3.0 * MM_NM as f64).abs() < 1.0);
        assert_eq!(gap.point_a, PointNm::new(MM_NM, 0));
        assert_eq!(gap.point_b, PointNm::new(4 * MM_NM, 0));
    }

    #[test]
    fn pad_to_trace_edge_gap_and_overlap() {
        let mut layer = Layer::new(
            LayerId(0),
            "Top".into(),
            "top.gbr".into(),
            LayerRole::Copper {
                index: 1,
                side: CopperSide::Top,
                kind: None,
            },
        );
        layer.apertures.push(ApertureDef {
            id: ApertureId(0),
            d_code: 10,
            shape: ApertureShape::Rectangle {
                width_nm: 2 * MM_NM,
                height_nm: 2 * MM_NM,
                hole_diameter_nm: None,
            },
            meta_id: MetaId::NONE,
        });
        // Rect pad at (0, 0), spans [-1mm, 1mm] x [-1mm, 1mm]
        layer.primitives.push(Primitive {
            polarity: Polarity::Dark,
            draw_order: 0,
            meta_id: MetaId::NONE,
            kind: PrimitiveKind::Flash {
                aperture_id: ApertureId(0),
                position: PointNm::ZERO,
                transform: ApertureTransform::IDENTITY,
            },
        });
        // Horizontal trace at y = 2.5 mm, width = 1 mm (edge at y = 2.0 mm)
        layer.primitives.push(Primitive {
            polarity: Polarity::Dark,
            draw_order: 1,
            meta_id: MetaId::NONE,
            kind: PrimitiveKind::TraceSegment {
                start: PointNm::new(-5 * MM_NM, 2_500_000),
                end: PointNm::new(5 * MM_NM, 2_500_000),
                width_nm: MM_NM,
                cap_style: CapStyle::Round,
            },
        });

        let gap = min_edge_gap(&layer, 0, &layer, 1).unwrap();
        assert!(!gap.overlapping);
        assert!((gap.gap_nm - 1.0 * MM_NM as f64).abs() < 1.0);
    }

    #[test]
    fn center_to_center_distance_computes_delta_angle_and_gap() {
        use pcb_ir::{
            ApertureDef, ApertureId, LayerId, LayerRole, LayerSpan, MM_NM, MetaId, Polarity,
        };

        let mut layer = Layer::new(
            LayerId(0),
            "top".into(),
            "top.gbr".into(),
            LayerRole::Unknown,
        );
        layer.apertures.push(ApertureDef {
            id: ApertureId(0),
            d_code: 10,
            shape: ApertureShape::Circle {
                diameter_nm: MM_NM,
                hole_diameter_nm: None,
            },
            meta_id: MetaId::NONE,
        });
        layer.primitives.push(Primitive {
            polarity: Polarity::Dark,
            draw_order: 0,
            meta_id: MetaId::NONE,
            kind: PrimitiveKind::Flash {
                aperture_id: ApertureId(0),
                position: PointNm::ZERO,
                transform: ApertureTransform::IDENTITY,
            },
        });
        layer.primitives.push(Primitive {
            polarity: Polarity::Dark,
            draw_order: 1,
            meta_id: MetaId::NONE,
            kind: PrimitiveKind::DrillHit {
                center: PointNm::new(3 * MM_NM, 4 * MM_NM),
                finished_diameter_nm: MM_NM,
                plated: true,
                span: LayerSpan::ThroughHole,
                is_backdrill: false,
                tool_number: Some(1),
            },
        });

        let c2c = center_to_center_distance(&layer, 0, &layer, 1).unwrap();
        assert_eq!(c2c.dx_nm, 3 * MM_NM);
        assert_eq!(c2c.dy_nm, 4 * MM_NM);
        assert!((c2c.distance_nm - 5.0 * MM_NM as f64).abs() < 1.0);
        assert!((c2c.angle_deg - 4.0_f64.atan2(3.0).to_degrees()).abs() < 1e-6);
        let gap = c2c.edge_gap.unwrap();
        assert!((gap.gap_nm - 4.0 * MM_NM as f64).abs() < 1.0);
    }
}
