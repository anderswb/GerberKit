//! Deterministic integer polygon offsetting and morphological opening via `i_overlay`.
//!
//! All coordinates stay in exact integer nanometers (`i64` world space rebased to
//! local `i32` `i_overlay` space, validated against `±(2^30 - 1)` before construction).

use std::f64::consts::TAU;

use i_overlay::i_float::int::angle::Angle;
use i_overlay::i_shape::int::shape::{IntShape, IntShapes};
use i_overlay::mesh::int::arc::ArcOptions;
use i_overlay::mesh::int::outline::offset::IntOutlineOffset;
use i_overlay::mesh::int::style::{IntLineJoin, IntOutlineStyle};
use i_overlay::mesh::math::MathMode;
use pcb_ir::{BBoxNm, PointNm, PolygonNm};

use crate::normalize::{
    MAX_I32_OVERLAY_COORD, NormalizeError, rebase_ring_to_i32, restore_shapes_from_i32,
};
use crate::predicates::ring_signed_area2_i128;

/// Corner join style for integer polygon offsetting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OffsetJoin {
    /// Flat chamfer at reflex/convex offset corners.
    Bevel,
    /// Mitered join clipped at 60° minimum interior angle so 90°/45° PCB corners restore
    /// cleanly while acute slivers stay bounded against miter blowup.
    Miter,
    /// Circular arc join linearized within the caller's chordal tolerance.
    Round,
}

/// 60° miter cutoff (`1/6` of a full 2^32 turn): preserves exact 90° and 135° corners
/// while bevel-clipping acute spikes below 60°.
const MITER_MIN_INTERIOR_ANGLE: Angle = Angle::from_bits(u32::MAX / 6);

/// Offset (expand if `offset_nm > 0`, erode/shrink if `offset_nm < 0`) a set of polygons
/// using `i_overlay`'s deterministic integer offsetting engine with `i64 <-> i32` rebasing.
///
/// Outer rings are normalized to CCW and hole rings to CW before offsetting so arbitrary
/// `PolygonNm` inputs behave consistently.
pub fn offset_polygons(
    polys: &[PolygonNm],
    offset_nm: i64,
    join: OffsetJoin,
    arc_tol_nm: i64,
) -> Result<Vec<PolygonNm>, NormalizeError> {
    if polys.is_empty() {
        return Ok(Vec::new());
    }
    if offset_nm == 0 {
        return Ok(polys.to_vec());
    }

    let offset_abs = i128::from(offset_nm).abs();
    if offset_abs > MAX_I32_OVERLAY_COORD {
        return Err(NormalizeError::SpanOverflow {
            span_nm: offset_abs * 2,
        });
    }

    let mut bbox: Option<BBoxNm> = None;
    for poly in polys {
        if poly.outer.len() < 3 {
            continue;
        }
        for &p in &poly.outer {
            bbox = Some(match bbox {
                Some(b) => b.expand_point(p),
                None => BBoxNm::from_point(p),
            });
        }
        for hole in &poly.holes {
            if hole.len() < 3 {
                continue;
            }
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

    // Account for worst-case expansion (miter at 60° has factor 1/sin(30°) = 2x).
    let expansion_margin = if offset_nm > 0 {
        match join {
            OffsetJoin::Miter => offset_abs * 2 + 4,
            OffsetJoin::Bevel | OffsetJoin::Round => offset_abs + 4,
        }
    } else {
        4
    };
    let max_half = (bbox.width() / 2 + 1)
        .max(bbox.height() / 2 + 1)
        .saturating_add(expansion_margin);
    if max_half > MAX_I32_OVERLAY_COORD {
        return Err(NormalizeError::SpanOverflow {
            span_nm: max_half * 2,
        });
    }

    let origin = bbox.center();
    let shapes = rebase_canonical_polygons(polys, origin)?;
    if shapes.is_empty() {
        return Ok(Vec::new());
    }

    let line_join = match join {
        OffsetJoin::Bevel => IntLineJoin::Bevel,
        OffsetJoin::Miter => IntLineJoin::Miter(MITER_MIN_INTERIOR_ANGLE),
        OffsetJoin::Round => IntLineJoin::Round(arc_options_for_radius(offset_nm, arc_tol_nm)),
    };

    let style = IntOutlineStyle::new(offset_nm as i32)
        .line_join(line_join)
        .math(MathMode::Integer);

    shapes
        .validate_outline(&style)
        .map_err(|_| NormalizeError::SpanOverflow {
            span_nm: max_half * 2,
        })?;

    let out = shapes
        .outline(&style)
        .map_err(|_| NormalizeError::SpanOverflow {
            span_nm: max_half * 2,
        })?;

    Ok(restore_shapes_from_i32(out, origin))
}

/// Morphological opening `open(P, r) = dilate(erode(P, r), r)` with radius `radius_nm`.
///
/// Uses `OffsetJoin::Round` for erosion (so concave corners maintain exact Euclidean
/// clearance `r` without `sqrt(2)` over-erosion at L-bends/T-junctions) and
/// `OffsetJoin::Miter` for dilation (so standard 90° and 45° corners restore cleanly
/// without rounded corner-cap artifacts).
pub fn morph_open_polygons(
    polys: &[PolygonNm],
    radius_nm: i64,
    arc_tol_nm: i64,
) -> Result<Vec<PolygonNm>, NormalizeError> {
    if polys.is_empty() || radius_nm <= 0 {
        return Ok(polys.to_vec());
    }
    let eroded = offset_polygons(polys, -radius_nm, OffsetJoin::Round, arc_tol_nm)?;
    if eroded.is_empty() {
        return Ok(Vec::new());
    }
    offset_polygons(&eroded, radius_nm, OffsetJoin::Miter, arc_tol_nm)
}

/// Compute `ArcOptions` whose chordal sagitta error on a circle of radius `|offset_nm|`
/// stays within `arc_tol_nm`.
fn arc_options_for_radius(offset_nm: i64, arc_tol_nm: i64) -> ArcOptions {
    let r = (offset_nm.unsigned_abs().max(1)) as f64;
    let tol = (arc_tol_nm.max(10)) as f64;
    let cos_half = (1.0 - tol / r).clamp(-1.0, 1.0);
    let max_step_rad = (2.0 * cos_half.acos()).max(1e-4);
    let full_turn = (u32::MAX as f64) + 1.0;
    let raw_bits = ((max_step_rad / TAU) * full_turn).floor();
    let bits = (raw_bits as u64).clamp(
        u64::from(ArcOptions::MIN_STEP.bits()),
        u64::from(ArcOptions::MAX_STEP.bits()),
    ) as u32;
    ArcOptions {
        max_step: Angle::from_bits(bits),
        rotation_precision: 16,
    }
}

/// Rebase polygons to local `i32` coordinates while enforcing canonical CCW outer / CW hole
/// winding required by `i_overlay::mesh::int::outline::offset::IntOutlineOffset`.
fn rebase_canonical_polygons(
    polys: &[PolygonNm],
    origin: PointNm,
) -> Result<IntShapes<i32>, NormalizeError> {
    let mut shapes = Vec::with_capacity(polys.len());
    for poly in polys {
        if poly.outer.len() < 3 {
            continue;
        }
        let area2 = ring_signed_area2_i128(&poly.outer);
        if area2 == 0 {
            continue;
        }
        let mut shape: IntShape<i32> = Vec::with_capacity(1 + poly.holes.len());
        let mut outer_i32 = rebase_ring_to_i32(&poly.outer, origin)?;
        if area2 < 0 {
            outer_i32.reverse();
        }
        shape.push(outer_i32);

        for hole in &poly.holes {
            if hole.len() < 3 {
                continue;
            }
            let h_area2 = ring_signed_area2_i128(hole);
            if h_area2 == 0 {
                continue;
            }
            let mut hole_i32 = rebase_ring_to_i32(hole, origin)?;
            if h_area2 > 0 {
                hole_i32.reverse();
            }
            shape.push(hole_i32);
        }
        shapes.push(shape);
    }
    Ok(shapes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::normalize::{DRC_ARC_TOL_NM, boolean_diff_polygons, polygon_bbox};
    use crate::predicates::point_in_polygon;
    use pcb_ir::MM_NM;

    fn rect(x0: i64, y0: i64, x1: i64, y1: i64) -> PolygonNm {
        PolygonNm {
            outer: vec![
                PointNm::new(x0, y0),
                PointNm::new(x1, y0),
                PointNm::new(x1, y1),
                PointNm::new(x0, y1),
            ],
            holes: Vec::new(),
        }
    }

    #[test]
    fn erode_eliminates_narrow_strip_and_preserves_wide_strip() {
        let narrow = rect(0, 0, 1_000_000, 80_000);
        let eroded_narrow =
            offset_polygons(&[narrow], -50_000, OffsetJoin::Round, DRC_ARC_TOL_NM).unwrap();
        assert!(eroded_narrow.is_empty());

        let exact = rect(0, 0, 1_000_000, 100_000);
        let eroded_exact =
            offset_polygons(&[exact], -50_000, OffsetJoin::Round, DRC_ARC_TOL_NM).unwrap();
        assert!(eroded_exact.is_empty());

        let wide = rect(0, 0, 1_000_000, 120_000);
        let eroded_wide =
            offset_polygons(&[wide], -50_000, OffsetJoin::Round, DRC_ARC_TOL_NM).unwrap();
        assert_eq!(eroded_wide.len(), 1);
        let bb = polygon_bbox(&eroded_wide[0]).unwrap();
        assert_eq!(bb.width(), 900_000);
        assert_eq!(bb.height(), 20_000);
    }

    #[test]
    fn morph_open_restores_90_deg_rectangle_with_zero_corner_artifacts() {
        let pad = rect(0, 0, 1_000_000, 1_000_000);
        let opened = morph_open_polygons(std::slice::from_ref(&pad), 50_000, DRC_ARC_TOL_NM)
            .expect("morph open");
        assert_eq!(opened.len(), 1);
        let residuals = boolean_diff_polygons(&[pad], &opened).expect("diff");
        assert!(
            residuals.is_empty(),
            "90-degree square pad should have zero opening residual, got {residuals:?}"
        );
    }

    #[test]
    fn morph_open_isolates_narrow_neck_between_wide_pads() {
        // Two 1mm x 1mm pads connected by a 60um wide neck.
        let left = rect(0, 0, 1_000_000, 1_000_000);
        let right = rect(2_000_000, 0, 3_000_000, 1_000_000);
        let neck = rect(1_000_000, 470_000, 2_000_000, 530_000);
        let combined = crate::boolean_union_polygons(&[left, right], &[neck]).unwrap();
        assert_eq!(combined.len(), 1);

        let opened = morph_open_polygons(&combined, 50_000, DRC_ARC_TOL_NM).unwrap();
        assert_eq!(opened.len(), 2, "neck should be severed by opening");

        let residuals = boolean_diff_polygons(&combined, &opened).unwrap();
        assert_eq!(residuals.len(), 1, "only the narrow neck should remain");
        let bb = polygon_bbox(&residuals[0]).unwrap();
        assert_eq!(bb.height(), 60_000);
        assert!(point_in_polygon(
            PointNm::new(1_500_000, 500_000),
            &residuals[0]
        ));
    }

    #[test]
    fn offset_rebases_far_origin_coordinates() {
        let base = 5_000 * MM_NM;
        let pad = rect(base, base, base + MM_NM, base + MM_NM);
        let dilated = offset_polygons(&[pad], 100_000, OffsetJoin::Miter, DRC_ARC_TOL_NM).unwrap();
        assert_eq!(dilated.len(), 1);
        let bb = polygon_bbox(&dilated[0]).unwrap();
        assert_eq!(bb.min, PointNm::new(base - 100_000, base - 100_000));
        assert_eq!(
            bb.max,
            PointNm::new(base + MM_NM + 100_000, base + MM_NM + 100_000)
        );
    }

    #[test]
    fn offset_normalizes_cw_outer_winding() {
        let cw_rect = PolygonNm {
            outer: vec![
                PointNm::new(0, 0),
                PointNm::new(0, 1_000_000),
                PointNm::new(1_000_000, 1_000_000),
                PointNm::new(1_000_000, 0),
            ],
            holes: Vec::new(),
        };
        let eroded =
            offset_polygons(&[cw_rect], -100_000, OffsetJoin::Round, DRC_ARC_TOL_NM).unwrap();
        assert_eq!(eroded.len(), 1);
        let bb = polygon_bbox(&eroded[0]).unwrap();
        assert_eq!(bb.width(), 800_000);
        assert_eq!(bb.height(), 800_000);
    }

    #[test]
    fn morph_open_handles_polygon_with_hole() {
        // 4mm x 4mm pour with a 2mm x 2mm hole leaving a 1mm rim (well above 100um).
        let pour = PolygonNm {
            outer: vec![
                PointNm::new(0, 0),
                PointNm::new(4 * MM_NM, 0),
                PointNm::new(4 * MM_NM, 4 * MM_NM),
                PointNm::new(0, 4 * MM_NM),
            ],
            holes: vec![vec![
                PointNm::new(MM_NM, MM_NM),
                PointNm::new(MM_NM, 3 * MM_NM),
                PointNm::new(3 * MM_NM, 3 * MM_NM),
                PointNm::new(3 * MM_NM, MM_NM),
            ]],
        };
        let opened = morph_open_polygons(std::slice::from_ref(&pour), 50_000, DRC_ARC_TOL_NM)
            .expect("open pour");
        assert_eq!(opened.len(), 1);
        assert_eq!(opened[0].holes.len(), 1);
        assert!(point_in_polygon(
            PointNm::new(500_000, 2 * MM_NM),
            &opened[0]
        ));
        assert!(!point_in_polygon(
            PointNm::new(2 * MM_NM, 2 * MM_NM),
            &opened[0]
        ));
    }
}
