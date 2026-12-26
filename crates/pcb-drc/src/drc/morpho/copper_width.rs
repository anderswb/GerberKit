//! Copper conductor width (`DRC050`) and copper sliver (`DRC051`) morphological DRC checks.

use pcb_geom::{flatten_primitive, point_in_polygon, polygon_bbox};
use pcb_ir::{
    AperFunction, ApertureTransform, BBoxNm, FeatureKind, FilePolarity, Layer, PointNm, Polarity,
    PolygonNm, Primitive, PrimitiveKind,
};
use rayon::prelude::*;

use crate::drc::morpho::{
    MAX_BLOCK_DEPTH, arc_width_witness, finalize_rule_result, measure_residual_thickness_in_parent,
    morpho_residuals, stroke_width_witness,
};
use crate::drc::{
    DrcContext, DrcError, DrcRuleId, DrcViolation, PreparedCopperLayer, RuleResult, bbox_to_aabb,
    check_cancelled, midpoint_nm, point_in_poly_entry, push_violation,
};
use crate::rules::{CopperDistanceRule, DistanceRule, DrcCategory};

/// Extracted dark copper trace candidate from raw primitives.
struct ExplicitTrace {
    prim_idx: usize,
    width_nm: i64,
    midpoint: PointNm,
    witness: Option<(PointNm, PointNm)>,
    polys: Vec<(PolygonNm, BBoxNm)>,
}

/// Flattened region/flash polygon used for excluding copper text and intact pad flashes
/// from `DRC050` morphological neck analysis.
struct MaskingPoly {
    poly: PolygonNm,
    bbox: BBoxNm,
}

// ---------------------------------------------------------------------------
// DRC050: Minimum copper trace / conductor width
// ---------------------------------------------------------------------------

pub(super) fn check_min_trace_width(
    ctx: &DrcContext<'_>,
    rule: CopperDistanceRule,
) -> Result<RuleResult, DrcError> {
    let cap = ctx.deck.options.max_violations_per_rule;
    let arc_tol = ctx.arc_tol_nm();

    let per_layer: Vec<(Vec<DrcViolation>, bool)> = ctx
        .copper_layers
        .par_iter()
        .map(|cu_layer| {
            check_cancelled(ctx.cancel)?;
            let req_nm = rule.effective_nm(cu_layer.is_inner);
            if req_nm <= 0 || cu_layer.polys.is_empty() {
                return Ok((Vec::new(), false));
            }
            check_layer_min_trace_width(ctx, cu_layer, rule, req_nm, cap, arc_tol)
        })
        .collect::<Result<Vec<_>, DrcError>>()?;

    Ok(finalize_rule_result(
        DrcRuleId::Drc050MinTraceWidth,
        per_layer,
        cap,
    ))
}

fn check_layer_min_trace_width(
    ctx: &DrcContext<'_>,
    cu_layer: &PreparedCopperLayer,
    rule: CopperDistanceRule,
    req_nm: i64,
    cap: usize,
    arc_tol: i64,
) -> Result<(Vec<DrcViolation>, bool), DrcError> {
    let raw_layer = &ctx.board.layers[cu_layer.layer_idx];
    let is_negative_copper = raw_layer.image_polarity == Polarity::Clear
        || raw_layer.file_polarity == FilePolarity::Negative;

    let mut narrow_traces: Vec<ExplicitTrace> = Vec::new();
    let mut text_polys: Vec<MaskingPoly> = Vec::new();
    let mut intact_pad_polys: Vec<MaskingPoly> = Vec::new();
    let mut clear_bboxes: Vec<BBoxNm> = Vec::new();

    // On negative copper planes (`%IPNEG%` / `FilePolarity::Negative`), `Dark` primitives are
    // voids/antipads/split lines rather than positive copper traces or pads. Skip Phase 1 raw
    // primitive collection and rely on Phase 2 morphological analysis of flattened positive copper.
    if !is_negative_copper {
        collect_copper_primitives(
            ctx,
            raw_layer,
            &raw_layer.primitives,
            PointNm::ZERO,
            ApertureTransform::IDENTITY,
            false,
            0,
            None,
            req_nm,
            arc_tol,
            &mut narrow_traces,
            &mut text_polys,
            &mut intact_pad_polys,
            &mut clear_bboxes,
        )?;
    }

    // Keep only pad flashes that are NOT touched by any Clear cutout so notched pads are still caught.
    if !clear_bboxes.is_empty() {
        intact_pad_polys.retain(|p| {
            !clear_bboxes
                .iter()
                .any(|&cb| bboxes_overlap_local(p.bbox, cb))
        });
    }

    // Precompute morphological opening & residuals once per flattened copper island.
    let mut island_morph: Vec<(Vec<PolygonNm>, Vec<PolygonNm>)> =
        Vec::with_capacity(cu_layer.polys.len());
    for (i, entry) in cu_layer.polys.iter().enumerate() {
        if i & 31 == 0 {
            check_cancelled(ctx.cancel)?;
        }
        island_morph.push(morpho_residuals(
            &entry.polygon,
            entry.bbox,
            req_nm,
            arc_tol,
        )?);
    }

    let mut out = Vec::new();
    let mut capped = false;
    let mut flagged_trace_polys: Vec<(PolygonNm, BBoxNm)> = Vec::new();

    // Phase 1: Explicit dark copper TraceSegment / TraceArc primitives below threshold.
    for trace in &narrow_traces {
        check_cancelled(ctx.cancel)?;
        let Some(island_idx) = find_containing_island(cu_layer, trace.midpoint) else {
            // Completely erased by a Clear cutout — no physical copper exists here.
            continue;
        };
        let (ref opened, _) = island_morph[island_idx];
        // If buried inside a wider surviving copper pour/pad core, it is not a narrow conductor.
        if point_in_any_poly(trace.midpoint, opened) {
            continue;
        }

        let entry = &cu_layer.polys[island_idx];
        let pushed = push_violation(
            &mut out,
            &mut capped,
            cap,
            DrcViolation::new(
                DrcRuleId::Drc050MinTraceWidth,
                DrcCategory::Copper,
                rule.severity,
                format!("Minimum trace width on {}", cu_layer.name),
                format!(
                    "Copper trace width is below the {} minimum on {}",
                    if cu_layer.is_inner { "inner" } else { "outer" },
                    cu_layer.name
                ),
                Some(trace.width_nm),
                Some(req_nm),
                Some(cu_layer.layer_idx),
                trace.midpoint,
                trace.witness,
                vec![(cu_layer.layer_idx, trace.prim_idx)],
            )
            .with_nets(ctx.net_label(entry.net_id), None),
        );
        flagged_trace_polys.extend(trace.polys.iter().cloned());
        if !pushed {
            return Ok((out, capped));
        }
    }

    // Phase 2: Flattened positive copper necks / narrowed conductors after clear/negative cutouts.
    'islands: for (island_idx, entry) in cu_layer.polys.iter().enumerate() {
        if island_idx & 31 == 0 {
            check_cancelled(ctx.cancel)?;
        }
        let (ref opened, ref residuals) = island_morph[island_idx];
        let is_whole_island = opened.is_empty();

        for residual in residuals {
            let Some((measured_nm, pt_a, pt_b)) = measure_residual_thickness_in_parent(
                residual,
                &entry.polygon,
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

            // Deduplicate against Phase 1 explicit traces.
            if point_in_any_bbox_poly(loc, &flagged_trace_polys) {
                continue;
            }
            // Exclude copper legend text and intact un-notched pad flashes.
            if point_in_masking_polys(loc, &text_polys)
                || point_in_masking_polys(loc, &intact_pad_polys)
            {
                continue;
            }

            let affected = entry
                .source_prim
                .map_or_else(Vec::new, |p| vec![(cu_layer.layer_idx, p)]);
            let pushed = push_violation(
                &mut out,
                &mut capped,
                cap,
                DrcViolation::new(
                    DrcRuleId::Drc050MinTraceWidth,
                    DrcCategory::Copper,
                    rule.severity,
                    format!("Narrow copper conductor on {}", cu_layer.name),
                    format!(
                        "Flattened copper conductor width is below the {} minimum on {}",
                        if cu_layer.is_inner { "inner" } else { "outer" },
                        cu_layer.name
                    ),
                    Some(measured_nm),
                    Some(req_nm),
                    Some(cu_layer.layer_idx),
                    loc,
                    Some((pt_a, pt_b)),
                    affected,
                )
                .with_nets(ctx.net_label(entry.net_id), None),
            );
            if !pushed {
                break 'islands;
            }
        }
    }

    Ok((out, capped))
}

// ---------------------------------------------------------------------------
// DRC051: Minimum copper sliver / surviving island width
// ---------------------------------------------------------------------------

pub(super) fn check_min_copper_sliver(
    ctx: &DrcContext<'_>,
    rule: DistanceRule,
) -> Result<RuleResult, DrcError> {
    let req_nm = rule.value_nm;
    let cap = ctx.deck.options.max_violations_per_rule;
    let arc_tol = ctx.arc_tol_nm();

    if req_nm <= 0 {
        return Ok(RuleResult {
            rule_id: DrcRuleId::Drc051CopperSliver,
            violations: Vec::new(),
            capped: false,
        });
    }

    let per_layer: Vec<(Vec<DrcViolation>, bool)> = ctx
        .copper_layers
        .par_iter()
        .map(|cu_layer| {
            check_cancelled(ctx.cancel)?;
            if cu_layer.polys.is_empty() {
                return Ok((Vec::new(), false));
            }
            let mut out = Vec::new();
            let mut capped = false;

            'islands: for (i, entry) in cu_layer.polys.iter().enumerate() {
                if i & 31 == 0 {
                    check_cancelled(ctx.cancel)?;
                }
                let (opened, residuals) =
                    morpho_residuals(&entry.polygon, entry.bbox, req_nm, arc_tol)?;
                let is_whole_island = opened.is_empty();

                for residual in &residuals {
                    let Some((measured_nm, pt_a, pt_b)) = measure_residual_thickness_in_parent(
                        residual,
                        &entry.polygon,
                        req_nm,
                        arc_tol,
                        is_whole_island,
                    ) else {
                        continue;
                    };
                    if measured_nm >= req_nm {
                        continue;
                    }
                    let affected = entry
                        .source_prim
                        .map_or_else(Vec::new, |p| vec![(cu_layer.layer_idx, p)]);
                    let detail = if is_whole_island {
                        format!(
                            "Isolated copper sliver/island width is below minimum on {}",
                            cu_layer.name
                        )
                    } else {
                        format!(
                            "Copper pour web/sliver width is below minimum on {}",
                            cu_layer.name
                        )
                    };
                    let pushed = push_violation(
                        &mut out,
                        &mut capped,
                        cap,
                        DrcViolation::new(
                            DrcRuleId::Drc051CopperSliver,
                            DrcCategory::Copper,
                            rule.severity,
                            format!("Copper sliver on {}", cu_layer.name),
                            detail,
                            Some(measured_nm),
                            Some(req_nm),
                            Some(cu_layer.layer_idx),
                            midpoint_nm(pt_a, pt_b),
                            Some((pt_a, pt_b)),
                            affected,
                        )
                        .with_nets(ctx.net_label(entry.net_id), None),
                    );
                    if !pushed {
                        break 'islands;
                    }
                }
            }
            Ok((out, capped))
        })
        .collect::<Result<Vec<_>, DrcError>>()?;

    Ok(finalize_rule_result(
        DrcRuleId::Drc051CopperSliver,
        per_layer,
        cap,
    ))
}

// ---------------------------------------------------------------------------
// Raw primitive extraction & spatial helpers
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn collect_copper_primitives(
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
    narrow_traces: &mut Vec<ExplicitTrace>,
    text_polys: &mut Vec<MaskingPoly>,
    intact_pad_polys: &mut Vec<MaskingPoly>,
    clear_bboxes: &mut Vec<BBoxNm>,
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
                collect_copper_primitives(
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
                    narrow_traces,
                    text_polys,
                    intact_pad_polys,
                    clear_bboxes,
                )?;
            }
            continue;
        }

        if eff_pol == Polarity::Clear {
            let polys = flatten_world_prim(layer, prim, offset, transform, depth, arc_tol);
            for poly in polys {
                if let Some(bb) = polygon_bbox(&poly) {
                    clear_bboxes.push(bb);
                }
            }
            continue;
        }

        let meta = ctx.board.meta.get(prim.meta_id);
        let is_text = matches!(meta.kind, Some(FeatureKind::Text))
            || matches!(meta.aper_function, Some(AperFunction::NonConductor));
        let is_cosmetic_meta = matches!(
            meta.aper_function,
            Some(
                AperFunction::Profile
                    | AperFunction::ComponentOutline
                    | AperFunction::ComponentMain
                    | AperFunction::ComponentPin
                    | AperFunction::AntiPad
            )
        );

        if is_text {
            let polys = flatten_world_prim(layer, prim, offset, transform, depth, arc_tol);
            for poly in polys {
                if let Some(bbox) = polygon_bbox(&poly) {
                    text_polys.push(MaskingPoly { poly, bbox });
                }
            }
            continue;
        }
        if is_cosmetic_meta {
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
                let polys = flatten_world_prim(layer, prim, offset, transform, depth, arc_tol)
                    .into_iter()
                    .filter_map(|p| polygon_bbox(&p).map(|b| (p, b)))
                    .collect();
                narrow_traces.push(ExplicitTrace {
                    prim_idx,
                    width_nm: eff_w,
                    midpoint: mid,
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
                let polys = flatten_world_prim(layer, prim, offset, transform, depth, arc_tol)
                    .into_iter()
                    .filter_map(|p| polygon_bbox(&p).map(|b| (p, b)))
                    .collect();
                narrow_traces.push(ExplicitTrace {
                    prim_idx,
                    width_nm: eff_w,
                    midpoint: mid,
                    witness,
                    polys,
                });
            }
            PrimitiveKind::Flash { aperture_id, .. } => {
                let Some(ap) = layer.apertures.get(aperture_id.0 as usize) else {
                    continue;
                };
                if ap.shape.is_zero_size() {
                    continue;
                }
                let ap_meta = ctx.board.meta.get(ap.meta_id);
                if matches!(ap_meta.aper_function, Some(AperFunction::NonConductor)) {
                    for poly in flatten_world_prim(layer, prim, offset, transform, depth, arc_tol) {
                        if let Some(bbox) = polygon_bbox(&poly) {
                            text_polys.push(MaskingPoly { poly, bbox });
                        }
                    }
                    continue;
                }
                for poly in flatten_world_prim(layer, prim, offset, transform, depth, arc_tol) {
                    if let Some(bbox) = polygon_bbox(&poly) {
                        intact_pad_polys.push(MaskingPoly { poly, bbox });
                    }
                }
            }
            PrimitiveKind::Region { .. }
            | PrimitiveKind::DrillHit { .. }
            | PrimitiveKind::DrillSlot { .. }
            | PrimitiveKind::BlockInstance { .. } => {}
        }
    }

    Ok(())
}

fn flatten_world_prim(
    layer: &Layer,
    prim: &Primitive,
    offset: PointNm,
    transform: ApertureTransform,
    depth: usize,
    arc_tol: i64,
) -> Vec<PolygonNm> {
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
}

fn find_containing_island(cu_layer: &PreparedCopperLayer, pt: PointNm) -> Option<usize> {
    let query = bbox_to_aabb(BBoxNm::from_point(pt));
    for hit in cu_layer.tree.locate_in_envelope_intersecting(&query) {
        if point_in_poly_entry(pt, &cu_layer.polys[hit.idx]) {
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

fn point_in_any_bbox_poly(p: PointNm, polys: &[(PolygonNm, BBoxNm)]) -> bool {
    polys
        .iter()
        .any(|(poly, bb)| bb.contains_point(p) && point_in_polygon(p, poly))
}

fn point_in_masking_polys(p: PointNm, polys: &[MaskingPoly]) -> bool {
    polys
        .iter()
        .any(|m| m.bbox.contains_point(p) && point_in_polygon(p, &m.poly))
}

#[inline]
fn scale_nm_exact(val_nm: i64, scale_ppm: u32) -> i64 {
    if val_nm <= 0 {
        return 0;
    }
    ((i128::from(val_nm) * i128::from(scale_ppm) + 500_000) / 1_000_000).min(i128::from(i64::MAX))
        as i64
}

#[inline]
fn bboxes_overlap_local(a: BBoxNm, b: BBoxNm) -> bool {
    !(a.max.x < b.min.x || a.max.y < b.min.y || b.max.x < a.min.x || b.max.y < a.min.y)
}
