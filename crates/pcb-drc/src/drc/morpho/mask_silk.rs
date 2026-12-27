//! Solder mask bridge/dam width (`DRC053`) and silkscreen line width (`DRC054`) DRC checks.

use pcb_geom::{flatten_layer, flatten_primitive, point_in_polygon, polygon_bbox};
use pcb_ir::{
    AperFunction, ApertureShape, ApertureTransform, BBoxNm, Layer, LayerRole, PointNm, Polarity,
    PolygonNm, Primitive, PrimitiveKind, Side,
};
use rayon::prelude::*;
use rstar::RTree;

use crate::drc::mask::collect_side_mask_openings;
use crate::drc::morpho::{
    MAX_BLOCK_DEPTH, arc_width_witness, finalize_rule_result, measure_residual_thickness_in_parent,
    morpho_residuals, stroke_width_witness,
};
use crate::drc::{
    DrcContext, DrcError, DrcRuleId, DrcViolation, IndexedBox, RuleResult, bbox_expanded,
    bbox_to_aabb, check_cancelled, midpoint_nm, polygon_to_polygon_witness_within, push_violation,
};
use crate::rules::{DistanceRule, DrcCategory};

// ---------------------------------------------------------------------------
// DRC053: Minimum solder mask bridge / dam width between distinct openings
// ---------------------------------------------------------------------------

pub(super) fn check_min_mask_bridge(
    ctx: &DrcContext<'_>,
    rule: DistanceRule,
) -> Result<RuleResult, DrcError> {
    let req_nm = rule.value_nm;
    let cap = ctx.deck.options.max_violations_per_rule;

    if req_nm <= 0 {
        return Ok(RuleResult {
            rule_id: DrcRuleId::Drc053MinMaskBridge,
            violations: Vec::new(),
            capped: false,
        });
    }

    let per_side: Vec<(Vec<DrcViolation>, bool)> = [Side::Top, Side::Bottom]
        .par_iter()
        .map(|&side| {
            check_cancelled(ctx.cancel)?;
            let Some(mask_side) = collect_side_mask_openings(ctx, side)? else {
                return Ok((Vec::new(), false));
            };
            if mask_side.openings.len() < 2 {
                return Ok((Vec::new(), false));
            }

            let mut out = Vec::new();
            let mut capped = false;
            let mut candidates: Vec<usize> = Vec::new();

            'outer: for (i, open_a) in mask_side.openings.iter().enumerate() {
                if i & 63 == 0 {
                    check_cancelled(ctx.cancel)?;
                }
                let query = bbox_to_aabb(bbox_expanded(open_a.bbox, req_nm));
                candidates.clear();
                for hit in mask_side.tree.locate_in_envelope_intersecting(&query) {
                    if hit.idx > i {
                        candidates.push(hit.idx);
                    }
                }
                candidates.sort_unstable();

                for &j in &candidates {
                    let open_b = &mask_side.openings[j];
                    let Some((dist_nm, pt_a, pt_b, overlapping)) =
                        polygon_to_polygon_witness_within(
                            &open_a.polygon,
                            open_a.bbox,
                            &open_b.polygon,
                            open_b.bbox,
                            req_nm,
                        )
                    else {
                        continue;
                    };

                    // Intentionally merged/ganged openings touch or overlap (`dist_nm == 0`):
                    // only flag strictly positive thin solder mask dams (`0 < gap < req_nm`).
                    if overlapping || dist_nm <= 0 || dist_nm >= req_nm {
                        continue;
                    }

                    let pushed = push_violation(
                        &mut out,
                        &mut capped,
                        cap,
                        DrcViolation::new(
                            DrcRuleId::Drc053MinMaskBridge,
                            DrcCategory::SolderMask,
                            rule.severity,
                            format!("Narrow solder mask bridge on {}", open_a.layer_name),
                            format!(
                                "Solder mask dam width between adjacent openings is below minimum on {}",
                                open_a.layer_name
                            ),
                            Some(dist_nm),
                            Some(req_nm),
                            Some(open_a.layer_idx),
                            midpoint_nm(pt_a, pt_b),
                            Some((pt_a, pt_b)),
                            Vec::new(),
                        ),
                    );
                    if !pushed {
                        break 'outer;
                    }
                }
            }
            Ok((out, capped))
        })
        .collect::<Result<Vec<_>, DrcError>>()?;

    Ok(finalize_rule_result(
        DrcRuleId::Drc053MinMaskBridge,
        per_side,
        cap,
    ))
}

// ---------------------------------------------------------------------------
// DRC054: Minimum silkscreen line / feature width
// ---------------------------------------------------------------------------

struct ExplicitSilkFeature {
    prim_idx: usize,
    width_nm: i64,
    location: PointNm,
    witness: Option<(PointNm, PointNm)>,
    polys: Vec<(PolygonNm, BBoxNm)>,
}

pub(super) fn check_min_silk_line_width(
    ctx: &DrcContext<'_>,
    rule: DistanceRule,
) -> Result<RuleResult, DrcError> {
    let req_nm = rule.value_nm;
    let cap = ctx.deck.options.max_violations_per_rule;
    let arc_tol = ctx.arc_tol_nm();

    if req_nm <= 0 {
        return Ok(RuleResult {
            rule_id: DrcRuleId::Drc054MinSilkWidth,
            violations: Vec::new(),
            capped: false,
        });
    }

    let silk_layers: Vec<usize> = ctx
        .board
        .layers
        .iter()
        .enumerate()
        .filter_map(|(idx, l)| matches!(l.role, LayerRole::Silkscreen { .. }).then_some(idx))
        .collect();

    if silk_layers.is_empty() {
        return Ok(RuleResult {
            rule_id: DrcRuleId::Drc054MinSilkWidth,
            violations: Vec::new(),
            capped: false,
        });
    }

    let per_layer: Vec<(Vec<DrcViolation>, bool)> = silk_layers
        .par_iter()
        .map(|&layer_idx| {
            check_cancelled(ctx.cancel)?;
            check_single_silk_layer(ctx, layer_idx, rule, req_nm, cap, arc_tol)
        })
        .collect::<Result<Vec<_>, DrcError>>()?;

    Ok(finalize_rule_result(
        DrcRuleId::Drc054MinSilkWidth,
        per_layer,
        cap,
    ))
}

fn check_single_silk_layer(
    ctx: &DrcContext<'_>,
    layer_idx: usize,
    rule: DistanceRule,
    req_nm: i64,
    cap: usize,
    arc_tol: i64,
) -> Result<(Vec<DrcViolation>, bool), DrcError> {
    let layer = &ctx.board.layers[layer_idx];
    let flattened = flatten_layer(
        layer,
        ctx.board.profile.as_ref(),
        ctx.board.bbox.or(layer.bbox),
        arc_tol,
        ctx.cancel,
    )?;

    let mut silk_polys: Vec<(PolygonNm, BBoxNm)> = Vec::with_capacity(flattened.len());
    let mut boxes: Vec<IndexedBox> = Vec::with_capacity(flattened.len());
    let mut skipped = 0usize;
    for poly in flattened {
        if poly.outer.len() < 3 {
            continue;
        }
        let Some(bbox) = polygon_bbox(&poly) else {
            continue;
        };
        if ctx.filter_outside_profile() && ctx.is_poly_completely_outside_outer(bbox, &poly) {
            skipped += 1;
            continue;
        }
        let idx = silk_polys.len();
        boxes.push(IndexedBox::new(bbox, idx));
        silk_polys.push((poly, bbox));
    }
    ctx.record_excluded_outside_profile(skipped);
    if silk_polys.is_empty() {
        return Ok((Vec::new(), false));
    }
    let tree = RTree::bulk_load(boxes);

    let mut explicit_narrow: Vec<ExplicitSilkFeature> = Vec::new();
    // On negative-image silkscreen layers (`%IPNEG%`), `Dark` primitives are cutouts rather than
    // silkscreen ink; let Phase 2 check the flattened positive silkscreen polygons directly.
    if layer.image_polarity != Polarity::Clear {
        collect_silk_primitives(
            ctx,
            layer,
            &layer.primitives,
            PointNm::ZERO,
            ApertureTransform::IDENTITY,
            false,
            0,
            None,
            req_nm,
            arc_tol,
            &mut explicit_narrow,
        )?;
    }

    // Compute morphological opening & residuals once per flattened silk island.
    let mut island_morph: Vec<(Vec<PolygonNm>, Vec<PolygonNm>)> =
        Vec::with_capacity(silk_polys.len());
    for (i, (poly, bbox)) in silk_polys.iter().enumerate() {
        if i & 31 == 0 {
            check_cancelled(ctx.cancel)?;
        }
        island_morph.push(morpho_residuals(poly, *bbox, req_nm, arc_tol)?);
    }

    let mut out = Vec::new();
    let mut capped = false;
    let mut flagged_polys: Vec<(PolygonNm, BBoxNm)> = Vec::new();

    // Phase 1: Explicit dark silkscreen strokes (TraceSegment / TraceArc) and narrow flashes.
    for feat in &explicit_narrow {
        check_cancelled(ctx.cancel)?;
        let Some(island_idx) = find_silk_island(&silk_polys, &tree, feat.location) else {
            // Erased by a Clear cutout.
            continue;
        };
        let (ref opened, _) = island_morph[island_idx];
        // Skip if buried inside a wider surviving silkscreen block.
        if point_in_any_poly(feat.location, opened) {
            continue;
        }

        let pushed = push_violation(
            &mut out,
            &mut capped,
            cap,
            DrcViolation::new(
                DrcRuleId::Drc054MinSilkWidth,
                DrcCategory::Silkscreen,
                rule.severity,
                format!("Minimum silkscreen width on {}", layer.name),
                format!(
                    "Silkscreen stroke width is below minimum line width on {}",
                    layer.name
                ),
                Some(feat.width_nm),
                Some(req_nm),
                Some(layer_idx),
                feat.location,
                feat.witness,
                vec![(layer_idx, feat.prim_idx)],
            ),
        );
        flagged_polys.extend(feat.polys.iter().cloned());
        if !pushed {
            return Ok((out, capped));
        }
    }

    // Phase 2: Flattened silkscreen polygons (G36/G37 region fonts/logos and clear-notched strokes).
    'islands: for (island_idx, (poly, _)) in silk_polys.iter().enumerate() {
        if island_idx & 31 == 0 {
            check_cancelled(ctx.cancel)?;
        }
        let (ref opened, ref residuals) = island_morph[island_idx];
        let is_whole_island = opened.is_empty();

        for residual in residuals {
            let Some((measured_nm, pt_a, pt_b)) = measure_residual_thickness_in_parent(
                residual,
                poly,
                req_nm,
                arc_tol,
                is_whole_island,
            ) else {
                continue;
            };
            if measured_nm >= req_nm {
                continue;
            }
            let loc = midpoint_nm(pt_a, pt_b);
            if flagged_polys
                .iter()
                .any(|(fp, fbb)| fbb.contains_point(loc) && point_in_polygon(loc, fp))
            {
                continue;
            }

            let pushed = push_violation(
                &mut out,
                &mut capped,
                cap,
                DrcViolation::new(
                    DrcRuleId::Drc054MinSilkWidth,
                    DrcCategory::Silkscreen,
                    rule.severity,
                    format!("Narrow silkscreen feature on {}", layer.name),
                    format!(
                        "Silkscreen feature width is below minimum line width on {}",
                        layer.name
                    ),
                    Some(measured_nm),
                    Some(req_nm),
                    Some(layer_idx),
                    loc,
                    Some((pt_a, pt_b)),
                    Vec::new(),
                ),
            );
            if !pushed {
                break 'islands;
            }
        }
    }

    Ok((out, capped))
}

#[allow(clippy::too_many_arguments)]
fn collect_silk_primitives(
    ctx: &DrcContext<'_>,
    layer: &Layer,
    primitives: &[Primitive],
    offset: PointNm,
    transform: ApertureTransform,
    invert_polarity: bool,
    depth: usize,
    parent_prim_idx: Option<usize>,
    req_nm: i64,
    arc_tol: i64,
    out: &mut Vec<ExplicitSilkFeature>,
) -> Result<(), DrcError> {
    if depth > MAX_BLOCK_DEPTH {
        return Ok(());
    }
    let xform_pt = |p: PointNm| -> PointNm {
        let lp = transform.apply_point(p);
        PointNm::new(lp.x.saturating_add(offset.x), lp.y.saturating_add(offset.y))
    };

    for (i, prim) in primitives.iter().enumerate() {
        if i & 127 == 0 {
            check_cancelled(ctx.cancel)?;
        }
        let eff_pol = if invert_polarity {
            prim.polarity.toggled()
        } else {
            prim.polarity
        };
        let prim_idx = parent_prim_idx.unwrap_or(i);

        if let PrimitiveKind::BlockInstance {
            block_id,
            offset: block_off,
            transform: block_xf,
            invert_polarity: inst_inv,
        } = &prim.kind
        {
            if let Some(block) = layer.blocks.iter().find(|b| b.id == *block_id) {
                let next_off = xform_pt(*block_off);
                let next_xf = transform.compose(*block_xf);
                collect_silk_primitives(
                    ctx,
                    layer,
                    &block.primitives,
                    next_off,
                    next_xf,
                    invert_polarity ^ *inst_inv,
                    depth + 1,
                    Some(prim_idx),
                    req_nm,
                    arc_tol,
                    out,
                )?;
            }
            continue;
        }

        if eff_pol == Polarity::Clear {
            continue;
        }

        let meta = ctx.board.meta.get(prim.meta_id);
        if matches!(
            meta.aper_function,
            Some(AperFunction::Profile | AperFunction::ComponentPin | AperFunction::ComponentMain)
        ) {
            continue;
        }

        match &prim.kind {
            PrimitiveKind::TraceSegment {
                start,
                end,
                width_nm,
                ..
            } => {
                let eff_w = scale_nm_exact(*width_nm, transform.scale_ppm);
                if eff_w <= 0 || eff_w >= req_nm {
                    continue;
                }
                let ws = xform_pt(*start);
                let we = xform_pt(*end);
                let (mid, witness) = stroke_width_witness(ws, we, eff_w);
                let polys = flatten_world_silk_prim(layer, prim, offset, transform, depth, arc_tol);
                out.push(ExplicitSilkFeature {
                    prim_idx,
                    width_nm: eff_w,
                    location: mid,
                    witness,
                    polys,
                });
            }
            PrimitiveKind::TraceArc {
                start,
                end,
                center,
                clockwise,
                full_circle,
                width_nm,
            } => {
                let eff_w = scale_nm_exact(*width_nm, transform.scale_ppm);
                if eff_w <= 0 || eff_w >= req_nm {
                    continue;
                }
                let ws = xform_pt(*start);
                let we = xform_pt(*end);
                let wc = xform_pt(*center);
                let cw = *clockwise ^ transform.is_odd_mirror();
                let (mid, witness) = arc_width_witness(ws, we, wc, cw, *full_circle, eff_w);
                let polys = flatten_world_silk_prim(layer, prim, offset, transform, depth, arc_tol);
                out.push(ExplicitSilkFeature {
                    prim_idx,
                    width_nm: eff_w,
                    location: mid,
                    witness,
                    polys,
                });
            }
            PrimitiveKind::Flash {
                aperture_id,
                position,
                transform: flash_xf,
            } => {
                let Some(ap) = layer.apertures.get(aperture_id.0 as usize) else {
                    continue;
                };
                if ap.shape.is_zero_size() {
                    continue;
                }
                let combined = transform.compose(*flash_xf);
                let Some(min_dim) = flash_min_dimension_nm(&ap.shape, combined.scale_ppm) else {
                    continue;
                };
                if min_dim <= 0 || min_dim >= req_nm {
                    continue;
                }
                let pos = xform_pt(*position);
                let half = min_dim / 2;
                let witness = Some((
                    PointNm::new(pos.x.saturating_sub(half), pos.y),
                    PointNm::new(pos.x.saturating_add(min_dim - half), pos.y),
                ));
                let polys = flatten_world_silk_prim(layer, prim, offset, transform, depth, arc_tol);
                out.push(ExplicitSilkFeature {
                    prim_idx,
                    width_nm: min_dim,
                    location: pos,
                    witness,
                    polys,
                });
            }
            PrimitiveKind::Region { .. }
            | PrimitiveKind::DrillHit { .. }
            | PrimitiveKind::DrillSlot { .. }
            | PrimitiveKind::BlockInstance { .. } => {}
        }
    }

    Ok(())
}

#[inline]
fn scale_nm_exact(val_nm: i64, scale_ppm: u32) -> i64 {
    if val_nm <= 0 {
        return 0;
    }
    ((i128::from(val_nm) * i128::from(scale_ppm) + 500_000) / 1_000_000).min(i128::from(i64::MAX))
        as i64
}

fn flash_min_dimension_nm(shape: &ApertureShape, scale_ppm: u32) -> Option<i64> {
    let raw = match *shape {
        ApertureShape::Circle {
            diameter_nm,
            hole_diameter_nm,
        } => match hole_diameter_nm {
            Some(hole) if hole > 0 && hole < diameter_nm => (diameter_nm - hole) / 2,
            _ => diameter_nm,
        },
        ApertureShape::Rectangle {
            width_nm,
            height_nm,
            hole_diameter_nm,
        }
        | ApertureShape::Obround {
            width_nm,
            height_nm,
            hole_diameter_nm,
        } => {
            let min_d = width_nm.min(height_nm);
            match hole_diameter_nm {
                Some(hole) if hole > 0 && hole < min_d => (min_d - hole) / 2,
                _ => min_d,
            }
        }
        ApertureShape::Polygon {
            outer_diameter_nm,
            hole_diameter_nm,
            ..
        } => match hole_diameter_nm {
            Some(hole) if hole > 0 && hole < outer_diameter_nm => (outer_diameter_nm - hole) / 2,
            _ => outer_diameter_nm,
        },
        ApertureShape::Macro(_) => return None,
    };
    Some(scale_nm_exact(raw, scale_ppm))
}

fn flatten_world_silk_prim(
    layer: &Layer,
    prim: &Primitive,
    offset: PointNm,
    transform: ApertureTransform,
    depth: usize,
    arc_tol: i64,
) -> Vec<(PolygonNm, BBoxNm)> {
    let mut polys = flatten_primitive(layer, prim, arc_tol);
    let need_xform = depth > 0 || offset != PointNm::ZERO || !transform.is_identity();
    if need_xform {
        let xform_pt = |p: PointNm| -> PointNm {
            let lp = transform.apply_point(p);
            PointNm::new(lp.x.saturating_add(offset.x), lp.y.saturating_add(offset.y))
        };
        for poly in &mut polys {
            for pt in &mut poly.outer {
                *pt = xform_pt(*pt);
            }
            for hole in &mut poly.holes {
                for pt in hole {
                    *pt = xform_pt(*pt);
                }
            }
        }
    }
    polys
        .into_iter()
        .filter_map(|p| polygon_bbox(&p).map(|b| (p, b)))
        .collect()
}

fn find_silk_island(
    polys: &[(PolygonNm, BBoxNm)],
    tree: &RTree<IndexedBox>,
    pt: PointNm,
) -> Option<usize> {
    let query = bbox_to_aabb(BBoxNm::from_point(pt));
    for hit in tree.locate_in_envelope_intersecting(&query) {
        let (ref poly, bbox) = polys[hit.idx];
        if bbox.contains_point(pt) && point_in_polygon(pt, poly) {
            return Some(hit.idx);
        }
    }
    None
}

fn point_in_any_poly(p: PointNm, polys: &[PolygonNm]) -> bool {
    polys.iter().any(|poly| {
        polygon_bbox(poly).is_some_and(|bb| bb.contains_point(p)) && point_in_polygon(p, poly)
    })
}
