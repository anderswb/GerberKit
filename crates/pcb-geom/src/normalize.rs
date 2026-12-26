//! Arc linearization and two-step `i_overlay` region normalization with `i64 <-> i32` rebasing.

use i_overlay::core::fill_rule::FillRule;
use i_overlay::core::overlay::{IntOverlayOptions, Overlay};
use i_overlay::core::overlay_rule::OverlayRule;
use i_overlay::core::simplify::Simplify;
use i_overlay::i_float::int::point::IntPoint;
use i_overlay::i_shape::int::shape::{IntContour, IntShape, IntShapes};
use pcb_ir::{BBoxNm, Contour, ContourSegment, PointNm, PolygonNm};
use thiserror::Error;

/// Default arc chordal tolerance for GPU rendering (`0.5 µm = 500 nm`).
pub const RENDER_ARC_TOL_NM: i64 = 500;
/// Tight arc chordal tolerance for DRC/clearance evaluation (`50 nm`).
pub const DRC_ARC_TOL_NM: i64 = 50;

/// Safe coordinate limit for `i_overlay`'s `i32` engine (`2^30 - 1`, ~1.07 m from local origin).
pub(crate) const MAX_I32_OVERLAY_COORD: i128 = (1_i128 << 30) - 1;

#[derive(Debug, Error)]
pub enum NormalizeError {
    #[error("contour span exceeds i32 rebasing range ({span_nm} nm)")]
    SpanOverflow { span_nm: i128 },
}

/// Linearize a lossless [`Contour`] (lines + circular arcs) into integer polygon vertices
/// within `chord_tol_nm` maximum chord error.
pub fn linearize_contour(contour: &Contour, chord_tol_nm: i64) -> Vec<PointNm> {
    let tol = (chord_tol_nm.max(1)) as f64;
    let mut pts = Vec::with_capacity(contour.segments.len() * 2);

    for seg in &contour.segments {
        match *seg {
            ContourSegment::Line { start, end } => {
                if pts.last().copied() != Some(start) {
                    pts.push(start);
                }
                if end != start {
                    pts.push(end);
                }
            }
            ContourSegment::Arc {
                start,
                end,
                center,
                clockwise,
                full_circle,
            } => {
                if pts.last().copied() != Some(start) {
                    pts.push(start);
                }
                if !full_circle && start == end {
                    continue;
                }
                let r = (((start.x - center.x) as f64).hypot((start.y - center.y) as f64)).max(1.0);
                let start_ang = ((start.y - center.y) as f64).atan2((start.x - center.x) as f64);
                let end_ang = ((end.y - center.y) as f64).atan2((end.x - center.x) as f64);

                let sweep = if full_circle {
                    if clockwise {
                        -std::f64::consts::TAU
                    } else {
                        std::f64::consts::TAU
                    }
                } else {
                    let mut delta = end_ang - start_ang;
                    if clockwise {
                        if delta >= 0.0 {
                            delta -= std::f64::consts::TAU;
                        }
                    } else if delta <= 0.0 {
                        delta += std::f64::consts::TAU;
                    }
                    delta
                };

                let cos_half = (1.0 - tol / r).clamp(-1.0, 1.0);
                let max_step = (2.0 * cos_half.acos()).max(1e-4);
                let steps = ((sweep.abs() / max_step).ceil() as usize).max(1);

                for i in 1..steps {
                    let t = (i as f64) / (steps as f64);
                    let ang = start_ang + sweep * t;
                    let (sin, cos) = ang.sin_cos();
                    let px = center.x + (r * cos).round() as i64;
                    let py = center.y + (r * sin).round() as i64;
                    let p = PointNm::new(px, py);
                    if pts.last().copied() != Some(p) {
                        pts.push(p);
                    }
                }
                if pts.last().copied() != Some(end) {
                    pts.push(end);
                }
            }
        }
    }

    if pts.len() > 1 && pts.first() == pts.last() {
        pts.pop();
    }
    pts
}

/// Normalize a `G36/G37` region's lossless contours into clean disjoint outer+hole polygons.
///
/// Implementation performs:
/// 1. Local `i64` bbox rebasing to `i32` before calling `i_overlay` (safe for far-origin boards).
/// 2. Individual `FillRule::NonZero` simplification per `D02`-separated contour (resolving cut-ins).
/// 3. Union across all contours (matching Ucamco §4.10 / Example 4.10.4.3).
/// 4. Offset restoration back to world `i64` nm coordinates.
pub fn normalize_region_contours(
    contours: &[Contour],
    chord_tol_nm: i64,
) -> Result<Vec<PolygonNm>, NormalizeError> {
    if contours.is_empty() {
        return Ok(Vec::new());
    }

    let rings: Vec<Vec<PointNm>> = contours
        .iter()
        .map(|c| linearize_contour(c, chord_tol_nm))
        .filter(|r| r.len() >= 3)
        .collect();

    if rings.is_empty() {
        return Ok(Vec::new());
    }

    let origin = compute_rings_origin(&rings)?;
    let options = IntOverlayOptions::<u64>::default();

    // Step 1: Simplify each D02-separated contour individually with FillRule::NonZero.
    // This resolves cut-in holes and self-touching bridges into canonical CCW outer / CW hole shapes.
    let mut simplified_sets: Vec<IntShapes<i32>> = Vec::with_capacity(rings.len());
    for ring in &rings {
        let local_ring = rebase_ring_to_i32(ring, origin)?;
        let shapes = local_ring.simplify(FillRule::NonZero, options);
        if !shapes.is_empty() {
            simplified_sets.push(shapes);
        }
    }

    if simplified_sets.is_empty() {
        return Ok(Vec::new());
    }

    // Step 2: Union across all simplified contour sets (Ucamco §4.10.4.3).
    // Because every shape from Step 1 has canonical CCW outer + CW hole winding,
    // opposite-wound overlapping contours from the input now union cleanly instead of cancelling.
    let final_shapes = if simplified_sets.len() == 1 {
        simplified_sets.into_iter().next().unwrap()
    } else {
        let mut iter = simplified_sets.into_iter();
        let mut acc = iter.next().unwrap();
        for next in iter {
            acc = Overlay::<i32>::from_subj_and_clip(&acc, &next)
                .overlay(OverlayRule::Union, FillRule::NonZero);
        }
        acc
    };

    Ok(restore_shapes_from_i32(final_shapes, origin))
}

/// Simplify a single raw polygon ring via `i_overlay` (`FillRule::NonZero`) with `i64 <-> i32` rebasing.
pub fn simplify_ring(ring: &[PointNm]) -> Result<Vec<PolygonNm>, NormalizeError> {
    if ring.len() < 3 {
        return Ok(Vec::new());
    }
    let origin = compute_slice_origin(ring)?;
    let local = rebase_ring_to_i32(ring, origin)?;
    let shapes = local.simplify(FillRule::NonZero, IntOverlayOptions::<u64>::default());
    Ok(restore_shapes_from_i32(shapes, origin))
}

/// Boolean union of two polygon sets (`a ∪ b`) with `i64 <-> i32` rebasing.
///
/// Also resolves overlaps within `a` (or `b`) when the other slice is empty.
pub fn boolean_union_polygons(
    a: &[PolygonNm],
    b: &[PolygonNm],
) -> Result<Vec<PolygonNm>, NormalizeError> {
    if a.is_empty() && b.is_empty() {
        return Ok(Vec::new());
    }
    if a.is_empty() && b.len() == 1 {
        return Ok(b.to_vec());
    }
    if b.is_empty() && a.len() == 1 {
        return Ok(a.to_vec());
    }
    boolean_op_polygons(a, b, OverlayRule::Union)
}

/// Boolean difference of two polygon sets (`subject \ clip`) with `i64 <-> i32` rebasing.
///
/// Used by `%AM%` macro evaluation to resolve internal `exposure == 0` cutouts cleanly.
pub fn boolean_diff_polygons(
    subject: &[PolygonNm],
    clip: &[PolygonNm],
) -> Result<Vec<PolygonNm>, NormalizeError> {
    if subject.is_empty() || clip.is_empty() {
        return Ok(subject.to_vec());
    }
    boolean_op_polygons(subject, clip, OverlayRule::Difference)
}

/// Boolean symmetric difference / XOR of two polygon sets (`a ⊕ b`) with `i64 <-> i32` rebasing.
///
/// Used by `%AM%` macro evaluation to resolve `exposure == 2` (toggle/invert) primitives.
pub fn boolean_xor_polygons(
    a: &[PolygonNm],
    b: &[PolygonNm],
) -> Result<Vec<PolygonNm>, NormalizeError> {
    if a.is_empty() {
        return Ok(b.to_vec());
    }
    if b.is_empty() {
        return Ok(a.to_vec());
    }
    boolean_op_polygons(a, b, OverlayRule::Xor)
}

/// Compute the axis-aligned bounding box of a [`PolygonNm`].
pub fn polygon_bbox(poly: &PolygonNm) -> Option<BBoxNm> {
    let first = *poly.outer.first()?;
    let mut bbox = BBoxNm::from_point(first);
    for &p in &poly.outer[1..] {
        bbox = bbox.expand_point(p);
    }
    Some(bbox)
}

fn boolean_op_polygons(
    subject: &[PolygonNm],
    clip: &[PolygonNm],
    rule: OverlayRule,
) -> Result<Vec<PolygonNm>, NormalizeError> {
    let mut bbox: Option<BBoxNm> = None;
    for poly in subject.iter().chain(clip.iter()) {
        for &p in &poly.outer {
            bbox = Some(match bbox {
                Some(b) => b.expand_point(p),
                None => BBoxNm::from_point(p),
            });
        }
        for hole in &poly.holes {
            for &p in hole {
                bbox = Some(match bbox {
                    Some(b) => b.expand_point(p),
                    None => BBoxNm::from_point(p),
                });
            }
        }
    }
    let Some(bbox) = bbox else {
        return Ok(Vec::new());
    };
    let origin = validate_and_center(bbox)?;
    let subj_shapes = rebase_polygons_to_i32(subject, origin)?;
    let clip_shapes = rebase_polygons_to_i32(clip, origin)?;
    let out = Overlay::<i32>::from_subj_and_clip(&subj_shapes, &clip_shapes)
        .overlay(rule, FillRule::NonZero);
    Ok(restore_shapes_from_i32(out, origin))
}

fn compute_rings_origin(rings: &[Vec<PointNm>]) -> Result<PointNm, NormalizeError> {
    let mut bbox: Option<BBoxNm> = None;
    for ring in rings {
        for &p in ring {
            bbox = Some(match bbox {
                Some(b) => b.expand_point(p),
                None => BBoxNm::from_point(p),
            });
        }
    }
    match bbox {
        Some(b) => validate_and_center(b),
        None => Ok(PointNm::ZERO),
    }
}

fn compute_slice_origin(ring: &[PointNm]) -> Result<PointNm, NormalizeError> {
    let mut bbox = BBoxNm::from_point(ring[0]);
    for &p in &ring[1..] {
        bbox = bbox.expand_point(p);
    }
    validate_and_center(bbox)
}

pub(crate) fn validate_and_center(bbox: BBoxNm) -> Result<PointNm, NormalizeError> {
    let half_w = bbox.width() / 2 + 1;
    let half_h = bbox.height() / 2 + 1;
    let max_half = half_w.max(half_h);
    if max_half > MAX_I32_OVERLAY_COORD {
        return Err(NormalizeError::SpanOverflow {
            span_nm: bbox.width().max(bbox.height()),
        });
    }
    Ok(bbox.center())
}

pub(crate) fn rebase_ring_to_i32(
    ring: &[PointNm],
    origin: PointNm,
) -> Result<IntContour<i32>, NormalizeError> {
    let mut out = Vec::with_capacity(ring.len());
    for &p in ring {
        let dx = i128::from(p.x) - i128::from(origin.x);
        let dy = i128::from(p.y) - i128::from(origin.y);
        if dx.abs() > MAX_I32_OVERLAY_COORD || dy.abs() > MAX_I32_OVERLAY_COORD {
            return Err(NormalizeError::SpanOverflow {
                span_nm: dx.abs().max(dy.abs()) * 2,
            });
        }
        out.push(IntPoint::new(dx as i32, dy as i32));
    }
    Ok(out)
}

fn rebase_polygons_to_i32(
    polys: &[PolygonNm],
    origin: PointNm,
) -> Result<IntShapes<i32>, NormalizeError> {
    let mut shapes = Vec::with_capacity(polys.len());
    for poly in polys {
        if poly.outer.len() < 3 {
            continue;
        }
        let mut shape: IntShape<i32> = Vec::with_capacity(1 + poly.holes.len());
        shape.push(rebase_ring_to_i32(&poly.outer, origin)?);
        for hole in &poly.holes {
            if hole.len() >= 3 {
                shape.push(rebase_ring_to_i32(hole, origin)?);
            }
        }
        shapes.push(shape);
    }
    Ok(shapes)
}

pub(crate) fn restore_shapes_from_i32(shapes: IntShapes<i32>, origin: PointNm) -> Vec<PolygonNm> {
    let mut out = Vec::with_capacity(shapes.len());
    for shape in shapes {
        let mut contours = shape.into_iter();
        let Some(outer_i32) = contours.next() else {
            continue;
        };
        let outer: Vec<PointNm> = outer_i32
            .into_iter()
            .map(|p| PointNm::new(origin.x + i64::from(p.x), origin.y + i64::from(p.y)))
            .collect();
        if outer.len() < 3 {
            continue;
        }
        let holes: Vec<Vec<PointNm>> = contours
            .map(|h| {
                h.into_iter()
                    .map(|p| PointNm::new(origin.x + i64::from(p.x), origin.y + i64::from(p.y)))
                    .collect::<Vec<_>>()
            })
            .filter(|h| h.len() >= 3)
            .collect();
        out.push(PolygonNm { outer, holes });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::predicates::point_in_polygon;
    use pcb_ir::MM_NM;

    fn rect_contour(x0: i64, y0: i64, x1: i64, y1: i64, ccw: bool) -> Contour {
        let pts = if ccw {
            [
                PointNm::new(x0, y0),
                PointNm::new(x1, y0),
                PointNm::new(x1, y1),
                PointNm::new(x0, y1),
            ]
        } else {
            [
                PointNm::new(x0, y0),
                PointNm::new(x0, y1),
                PointNm::new(x1, y1),
                PointNm::new(x1, y0),
            ]
        };
        Contour {
            segments: vec![
                ContourSegment::Line {
                    start: pts[0],
                    end: pts[1],
                },
                ContourSegment::Line {
                    start: pts[1],
                    end: pts[2],
                },
                ContourSegment::Line {
                    start: pts[2],
                    end: pts[3],
                },
                ContourSegment::Line {
                    start: pts[3],
                    end: pts[0],
                },
            ],
        }
    }

    #[test]
    fn opposite_wound_overlapping_contours_union_not_cancel() {
        // Ucamco §4.10.4.3: two overlapping D02 contours with opposite winding must union.
        let c1 = rect_contour(0, 0, 2 * MM_NM, 2 * MM_NM, true);
        let c2 = rect_contour(MM_NM, 0, 3 * MM_NM, 2 * MM_NM, false);
        let polys = normalize_region_contours(&[c1, c2], RENDER_ARC_TOL_NM).unwrap();
        assert_eq!(polys.len(), 1);
        assert!(polys[0].holes.is_empty());
        // Center of overlap (1.5 mm, 1 mm) MUST be inside!
        assert!(point_in_polygon(PointNm::new(1_500_000, MM_NM), &polys[0]));
    }

    #[test]
    fn cut_in_hole_contour_produces_hole() {
        // Classic Gerber G36/G37 cut-in: outer CCW square (0..10), cut-in bridge to CW inner hole (3..7).
        let pts = [
            PointNm::new(0, 0),
            PointNm::new(10 * MM_NM, 0),
            PointNm::new(10 * MM_NM, 10 * MM_NM),
            PointNm::new(0, 10 * MM_NM),
            PointNm::new(0, 5 * MM_NM),
            PointNm::new(3 * MM_NM, 5 * MM_NM),
            PointNm::new(3 * MM_NM, 7 * MM_NM),
            PointNm::new(7 * MM_NM, 7 * MM_NM),
            PointNm::new(7 * MM_NM, 3 * MM_NM),
            PointNm::new(3 * MM_NM, 3 * MM_NM),
            PointNm::new(3 * MM_NM, 5 * MM_NM),
            PointNm::new(0, 5 * MM_NM),
        ];
        let mut segments = Vec::new();
        for i in 0..pts.len() {
            segments.push(ContourSegment::Line {
                start: pts[i],
                end: pts[(i + 1) % pts.len()],
            });
        }
        let polys = normalize_region_contours(&[Contour { segments }], RENDER_ARC_TOL_NM).unwrap();
        assert_eq!(polys.len(), 1);
        assert_eq!(polys[0].holes.len(), 1);
        // Center of hole (5, 5) is outside; rim (1, 1) is inside.
        assert!(!point_in_polygon(
            PointNm::new(5 * MM_NM, 5 * MM_NM),
            &polys[0]
        ));
        assert!(point_in_polygon(PointNm::new(MM_NM, MM_NM), &polys[0]));
    }

    #[test]
    fn far_origin_rebasing_works_at_plus_5000mm() {
        let offset = 5_000 * MM_NM; // 5 meters > i32::MAX nm!
        let c = rect_contour(
            offset,
            offset,
            offset + 10 * MM_NM,
            offset + 10 * MM_NM,
            true,
        );
        let polys = normalize_region_contours(&[c], RENDER_ARC_TOL_NM).unwrap();
        assert_eq!(polys.len(), 1);
        assert!(point_in_polygon(
            PointNm::new(offset + 5 * MM_NM, offset + 5 * MM_NM),
            &polys[0]
        ));
    }

    #[test]
    fn boolean_diff_cuts_hole_for_macro_clear() {
        let outer = PolygonNm {
            outer: vec![
                PointNm::new(-5 * MM_NM, -5 * MM_NM),
                PointNm::new(5 * MM_NM, -5 * MM_NM),
                PointNm::new(5 * MM_NM, 5 * MM_NM),
                PointNm::new(-5 * MM_NM, 5 * MM_NM),
            ],
            holes: vec![],
        };
        let cutout = PolygonNm {
            outer: vec![
                PointNm::new(-2 * MM_NM, -2 * MM_NM),
                PointNm::new(2 * MM_NM, -2 * MM_NM),
                PointNm::new(2 * MM_NM, 2 * MM_NM),
                PointNm::new(-2 * MM_NM, 2 * MM_NM),
            ],
            holes: vec![],
        };
        let res = boolean_diff_polygons(&[outer], &[cutout]).unwrap();
        assert_eq!(res.len(), 1);
        assert_eq!(res[0].holes.len(), 1);
        assert!(!point_in_polygon(PointNm::ZERO, &res[0]));
        assert!(point_in_polygon(PointNm::new(4 * MM_NM, 0), &res[0]));
    }
}
