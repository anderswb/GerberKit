//! Copper conductor width (`DRC050`) and copper sliver (`DRC051`) morphological DRC checks.

use pcb_geom::{
    boolean_diff_polygons, flatten_primitive, morph_open_polygons, point_in_polygon, polygon_bbox,
};
use pcb_ir::{
    AperFunction, ApertureTransform, BBoxNm, FeatureKind, FilePolarity, Layer, PointNm, Polarity,
    PolygonNm, Primitive, PrimitiveKind,
};
use rayon::prelude::*;
use rstar::RTree;

use crate::drc::morpho::{
    MAX_BLOCK_DEPTH, arc_width_witness, finalize_rule_result, measure_residual_thickness_in_parent,
    morpho_residuals, stroke_width_witness,
};
use crate::drc::{
    DrcContext, DrcError, DrcRuleId, DrcViolation, IndexedBox, PreparedCopperLayer, RuleResult,
    bbox_to_aabb, check_cancelled, midpoint_nm, point_in_poly_entry, push_violation,
};
use crate::rules::{CopperDistanceRule, DistanceRule, DrcCategory};

/// Maximum `i_overlay` local `i32` half-span (`2^30 - 1` nm) from `pcb_geom::offset`.
const MAX_I32_OVERLAY_HALF_SPAN: i128 = (1_i128 << 30) - 1;

/// Threshold above which polygon/bbox masking sets build an `RTree` for `O(log N)` lookups.
const MASK_RTREE_THRESHOLD: usize = 32;

/// Threshold above which residual lists inside a single copper pour evaluate thickness in parallel.
const PAR_RESIDUAL_THRESHOLD: usize = 8;

struct CopperResidualHit {
    measured_nm: i64,
    loc: PointNm,
    pt_a: PointNm,
    pt_b: PointNm,
}

struct SliverResidualHit {
    is_whole_island: bool,
    measured_nm: i64,
    pt_a: PointNm,
    pt_b: PointNm,
}

/// Lightweight reference to a world-placed primitive whose flattening is deferred until needed.
#[derive(Clone, Copy)]
struct DeferredPrim<'a> {
    prim: &'a Primitive,
    offset: PointNm,
    transform: ApertureTransform,
    depth: usize,
}

/// Extracted dark copper trace candidate from raw primitives.
struct ExplicitTrace<'a> {
    prim_idx: usize,
    width_nm: i64,
    midpoint: PointNm,
    witness: Option<(PointNm, PointNm)>,
    deferred: DeferredPrim<'a>,
}

/// Flattened region/flash polygon used for excluding copper text, intact pad flashes,
/// and Phase-1-flagged traces from `DRC050` morphological neck analysis.
struct MaskingPoly {
    poly: PolygonNm,
    bbox: BBoxNm,
}

struct MaskingPolySet {
    polys: Vec<MaskingPoly>,
    tree: Option<RTree<IndexedBox>>,
}

impl MaskingPolySet {
    fn build(polys: Vec<MaskingPoly>) -> Self {
        let tree = (polys.len() >= MASK_RTREE_THRESHOLD).then(|| {
            let boxes = polys
                .iter()
                .enumerate()
                .map(|(idx, m)| IndexedBox::new(m.bbox, idx))
                .collect();
            RTree::bulk_load(boxes)
        });
        Self { polys, tree }
    }

    #[inline]
    fn contains(&self, p: PointNm) -> bool {
        if self.polys.is_empty() {
            return false;
        }
        if let Some(ref tree) = self.tree {
            let query = bbox_to_aabb(BBoxNm::from_point(p));
            for hit in tree.locate_in_envelope_intersecting(&query) {
                let m = &self.polys[hit.idx];
                if m.bbox.contains_point(p) && point_in_polygon(p, &m.poly) {
                    return true;
                }
            }
            false
        } else {
            self.polys
                .iter()
                .any(|m| m.bbox.contains_point(p) && point_in_polygon(p, &m.poly))
        }
    }
}

enum CachedOpened {
    /// Wide axis-aligned rectangle where `open(poly, r) == poly` and `residuals == []`.
    WholeParent,
    /// Explicitly computed morphological opening polygons and their precomputed bboxes.
    Polys {
        polys: Vec<PolygonNm>,
        bboxes: Vec<Option<BBoxNm>>,
    },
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

    let mut narrow_traces: Vec<ExplicitTrace<'_>> = Vec::new();
    let mut text_refs: Vec<DeferredPrim<'_>> = Vec::new();
    let mut pad_refs: Vec<DeferredPrim<'_>> = Vec::new();
    let mut clear_refs: Vec<DeferredPrim<'_>> = Vec::new();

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
            &mut narrow_traces,
            &mut text_refs,
            &mut pad_refs,
            &mut clear_refs,
        )?;
    }

    let mut opened_cache: Vec<Option<CachedOpened>> = Vec::with_capacity(cu_layer.polys.len());
    opened_cache.resize_with(cu_layer.polys.len(), || None);
    let mut out = Vec::new();
    let mut capped = false;
    let mut flagged_trace_indices: Vec<usize> = Vec::new();

    // Phase 1: Explicit dark copper TraceSegment / TraceArc primitives below threshold.
    // Evaluated lazily in deterministic batches so hitting `cap` returns immediately without
    // flattening pad/text/clear primitives or running Phase 2 on untouched islands.
    if !narrow_traces.is_empty() {
        let trace_islands: Vec<Option<usize>> = if narrow_traces.len() >= 128 {
            narrow_traces
                .par_iter()
                .map(|tr| find_containing_island(cu_layer, tr.midpoint))
                .collect()
        } else {
            narrow_traces
                .iter()
                .map(|tr| find_containing_island(cu_layer, tr.midpoint))
                .collect()
        };

        let chunk_len = if cap > 0 {
            cap.saturating_add(128)
        } else {
            narrow_traces.len()
        };

        let mut start = 0usize;
        while start < narrow_traces.len() {
            check_cancelled(ctx.cancel)?;
            let end = (start + chunk_len).min(narrow_traces.len());

            let mut needed: Vec<usize> = trace_islands[start..end]
                .iter()
                .filter_map(|&opt| opt.filter(|&idx| opened_cache[idx].is_none()))
                .collect();
            needed.sort_unstable();
            needed.dedup();

            if !needed.is_empty() {
                let computed: Vec<(usize, CachedOpened)> = needed
                    .into_par_iter()
                    .map(|island_idx| {
                        check_cancelled(ctx.cancel)?;
                        let entry = &cu_layer.polys[island_idx];
                        let co =
                            compute_cached_opened(&entry.polygon, entry.bbox, req_nm, arc_tol)?;
                        Ok((island_idx, co))
                    })
                    .collect::<Result<Vec<_>, DrcError>>()?;
                for (island_idx, co) in computed {
                    opened_cache[island_idx] = Some(co);
                }
            }

            for trace_idx in start..end {
                if trace_idx & 63 == 0 {
                    check_cancelled(ctx.cancel)?;
                }
                let Some(island_idx) = trace_islands[trace_idx] else {
                    // Completely erased by a Clear cutout — no physical copper exists here.
                    continue;
                };
                let trace = &narrow_traces[trace_idx];
                let entry = &cu_layer.polys[island_idx];
                let co = opened_cache[island_idx]
                    .as_ref()
                    .expect("opened_cache populated for batch");
                // If buried inside a wider surviving copper pour/pad core, it is not a narrow conductor.
                if point_in_cached_opened(trace.midpoint, entry.bbox, co) {
                    continue;
                }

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
                if !pushed {
                    return Ok((out, capped));
                }
                flagged_trace_indices.push(trace_idx);
            }

            start = end;
        }
    }

    // Build Phase 2 masking sets in parallel (only reached when Phase 1 did not saturate `cap`).
    let clear_bboxes: Vec<BBoxNm> = flatten_deferred_bboxes(raw_layer, &clear_refs, arc_tol);
    let text_polys: Vec<MaskingPoly> = flatten_deferred_masking(raw_layer, &text_refs, arc_tol);
    let mut intact_pad_polys: Vec<MaskingPoly> =
        flatten_deferred_masking(raw_layer, &pad_refs, arc_tol);

    // Keep only pad flashes that are NOT touched by any Clear cutout so notched pads are still caught.
    if !clear_bboxes.is_empty() {
        if clear_bboxes.len() >= MASK_RTREE_THRESHOLD {
            let clear_tree = RTree::bulk_load(
                clear_bboxes
                    .iter()
                    .enumerate()
                    .map(|(idx, &cb)| IndexedBox::new(cb, idx))
                    .collect(),
            );
            intact_pad_polys.retain(|p| {
                let query = bbox_to_aabb(p.bbox);
                clear_tree
                    .locate_in_envelope_intersecting(&query)
                    .next()
                    .is_none()
            });
        } else {
            intact_pad_polys.retain(|p| {
                !clear_bboxes
                    .iter()
                    .any(|&cb| bboxes_overlap_local(p.bbox, cb))
            });
        }
    }

    let flagged_refs: Vec<DeferredPrim<'_>> = flagged_trace_indices
        .iter()
        .map(|&idx| narrow_traces[idx].deferred)
        .collect();
    let flagged_trace_set =
        MaskingPolySet::build(flatten_deferred_masking(raw_layer, &flagged_refs, arc_tol));
    let text_set = MaskingPolySet::build(text_polys);
    let intact_pad_set = MaskingPolySet::build(intact_pad_polys);

    // Phase 2: Flattened positive copper necks / narrowed conductors after clear/negative cutouts,
    // parallelized across islands and large pour residual lists.
    let per_island: Vec<Vec<CopperResidualHit>> = cu_layer
        .polys
        .par_iter()
        .zip(opened_cache.par_iter())
        .enumerate()
        .map(|(island_idx, (entry, cached_opt))| {
            if island_idx & 15 == 0 {
                check_cancelled(ctx.cancel)?;
            }
            evaluate_drc050_island_phase2(
                ctx,
                &entry.polygon,
                entry.bbox,
                cached_opt.as_ref(),
                req_nm,
                arc_tol,
                &flagged_trace_set,
                &text_set,
                &intact_pad_set,
            )
        })
        .collect::<Result<Vec<_>, DrcError>>()?;

    'islands: for (island_idx, island_hits) in per_island.into_iter().enumerate() {
        if island_hits.is_empty() {
            continue;
        }
        let entry = &cu_layer.polys[island_idx];
        for hit in island_hits {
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
                    Some(hit.measured_nm),
                    Some(req_nm),
                    Some(cu_layer.layer_idx),
                    hit.loc,
                    Some((hit.pt_a, hit.pt_b)),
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

            let per_island: Vec<Vec<SliverResidualHit>> = cu_layer
                .polys
                .par_iter()
                .enumerate()
                .map(|(i, entry)| {
                    if i & 15 == 0 {
                        check_cancelled(ctx.cancel)?;
                    }
                    evaluate_drc051_island(ctx, &entry.polygon, entry.bbox, req_nm, arc_tol)
                })
                .collect::<Result<Vec<_>, DrcError>>()?;

            let mut out = Vec::new();
            let mut capped = false;

            'islands: for (island_idx, island_hits) in per_island.into_iter().enumerate() {
                if island_hits.is_empty() {
                    continue;
                }
                let entry = &cu_layer.polys[island_idx];
                for hit in island_hits {
                    let affected = entry
                        .source_prim
                        .map_or_else(Vec::new, |p| vec![(cu_layer.layer_idx, p)]);
                    let detail = if hit.is_whole_island {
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
                            Some(hit.measured_nm),
                            Some(req_nm),
                            Some(cu_layer.layer_idx),
                            midpoint_nm(hit.pt_a, hit.pt_b),
                            Some((hit.pt_a, hit.pt_b)),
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
// Island-level morphological evaluation helpers
// ---------------------------------------------------------------------------

fn compute_cached_opened(
    poly: &PolygonNm,
    bbox: BBoxNm,
    req_nm: i64,
    arc_tol: i64,
) -> Result<CachedOpened, DrcError> {
    if bbox.width() < i128::from(req_nm) || bbox.height() < i128::from(req_nm) {
        return Ok(CachedOpened::Polys {
            polys: Vec::new(),
            bboxes: Vec::new(),
        });
    }
    if is_wide_axis_aligned_rect(poly, bbox, req_nm) {
        return Ok(CachedOpened::WholeParent);
    }
    let erode_r = (req_nm.saturating_add(1) / 2).max(1);
    let polys = morph_open_polygons(std::slice::from_ref(poly), erode_r, arc_tol)
        .map_err(|e| DrcError::Geometry(e.to_string()))?;
    let bboxes = polys.iter().map(polygon_bbox).collect();
    Ok(CachedOpened::Polys { polys, bboxes })
}

#[inline]
fn point_in_cached_opened(pt: PointNm, parent_bbox: BBoxNm, co: &CachedOpened) -> bool {
    match co {
        CachedOpened::WholeParent => parent_bbox.contains_point(pt),
        CachedOpened::Polys { polys, bboxes } => polys.iter().zip(bboxes).any(|(poly, bb)| {
            bb.is_some_and(|b| b.contains_point(pt)) && point_in_polygon(pt, poly)
        }),
    }
}

#[allow(clippy::too_many_arguments)]
fn evaluate_drc050_island_phase2(
    ctx: &DrcContext<'_>,
    poly: &PolygonNm,
    bbox: BBoxNm,
    cached_opt: Option<&CachedOpened>,
    req_nm: i64,
    arc_tol: i64,
    flagged_trace_set: &MaskingPolySet,
    text_set: &MaskingPolySet,
    intact_pad_set: &MaskingPolySet,
) -> Result<Vec<CopperResidualHit>, DrcError> {
    if bbox.width() < i128::from(req_nm) || bbox.height() < i128::from(req_nm) {
        return Ok(eval_single_drc050_residual(
            poly,
            poly,
            req_nm,
            arc_tol,
            true,
            flagged_trace_set,
            text_set,
            intact_pad_set,
        )
        .into_iter()
        .collect());
    }

    match cached_opt {
        Some(CachedOpened::WholeParent) => Ok(Vec::new()),
        Some(CachedOpened::Polys { polys: opened, .. }) => {
            if opened.is_empty() {
                return Ok(eval_single_drc050_residual(
                    poly,
                    poly,
                    req_nm,
                    arc_tol,
                    true,
                    flagged_trace_set,
                    text_set,
                    intact_pad_set,
                )
                .into_iter()
                .collect());
            }
            if poly.holes.is_empty()
                && opened.len() == 1
                && opened[0].holes.is_empty()
                && rings_equal_cyclic(&poly.outer, &opened[0].outer)
            {
                return Ok(Vec::new());
            }
            let residuals = boolean_diff_polygons(std::slice::from_ref(poly), opened)
                .map_err(|e| DrcError::Geometry(e.to_string()))?;
            eval_drc050_residuals_slice(
                ctx,
                &residuals,
                poly,
                req_nm,
                arc_tol,
                false,
                flagged_trace_set,
                text_set,
                intact_pad_set,
            )
        }
        None => {
            if is_wide_axis_aligned_rect(poly, bbox, req_nm) {
                return Ok(Vec::new());
            }
            if !poly.holes.is_empty() {
                let (opened, residuals) = morpho_residuals(poly, bbox, req_nm, arc_tol)?;
                let is_whole_island = opened.is_empty();
                return eval_drc050_residuals_slice(
                    ctx,
                    &residuals,
                    poly,
                    req_nm,
                    arc_tol,
                    is_whole_island,
                    flagged_trace_set,
                    text_set,
                    intact_pad_set,
                );
            }
            let erode_r = (req_nm.saturating_add(1) / 2).max(1);
            let opened = morph_open_polygons(std::slice::from_ref(poly), erode_r, arc_tol)
                .map_err(|e| DrcError::Geometry(e.to_string()))?;
            if opened.is_empty() {
                return Ok(eval_single_drc050_residual(
                    poly,
                    poly,
                    req_nm,
                    arc_tol,
                    true,
                    flagged_trace_set,
                    text_set,
                    intact_pad_set,
                )
                .into_iter()
                .collect());
            }
            if opened.len() == 1
                && opened[0].holes.is_empty()
                && rings_equal_cyclic(&poly.outer, &opened[0].outer)
            {
                return Ok(Vec::new());
            }
            let residuals = boolean_diff_polygons(std::slice::from_ref(poly), &opened)
                .map_err(|e| DrcError::Geometry(e.to_string()))?;
            eval_drc050_residuals_slice(
                ctx,
                &residuals,
                poly,
                req_nm,
                arc_tol,
                false,
                flagged_trace_set,
                text_set,
                intact_pad_set,
            )
        }
    }
}

#[inline]
#[allow(clippy::too_many_arguments)]
fn eval_single_drc050_residual(
    residual: &PolygonNm,
    parent: &PolygonNm,
    req_nm: i64,
    arc_tol: i64,
    is_whole_island: bool,
    flagged_trace_set: &MaskingPolySet,
    text_set: &MaskingPolySet,
    intact_pad_set: &MaskingPolySet,
) -> Option<CopperResidualHit> {
    let (measured_nm, pt_a, pt_b) =
        measure_residual_thickness_in_parent(residual, parent, req_nm, arc_tol, is_whole_island)?;
    if measured_nm >= req_nm {
        return None;
    }
    let loc = midpoint_nm(pt_a, pt_b);
    if flagged_trace_set.contains(loc) || text_set.contains(loc) || intact_pad_set.contains(loc) {
        return None;
    }
    Some(CopperResidualHit {
        measured_nm,
        loc,
        pt_a,
        pt_b,
    })
}

#[allow(clippy::too_many_arguments)]
fn eval_drc050_residuals_slice(
    ctx: &DrcContext<'_>,
    residuals: &[PolygonNm],
    parent: &PolygonNm,
    req_nm: i64,
    arc_tol: i64,
    is_whole_island: bool,
    flagged_trace_set: &MaskingPolySet,
    text_set: &MaskingPolySet,
    intact_pad_set: &MaskingPolySet,
) -> Result<Vec<CopperResidualHit>, DrcError> {
    if residuals.is_empty() {
        return Ok(Vec::new());
    }
    if residuals.len() >= PAR_RESIDUAL_THRESHOLD {
        let items: Vec<Option<CopperResidualHit>> = residuals
            .par_iter()
            .enumerate()
            .map(|(idx, residual)| {
                if idx & 31 == 0 {
                    check_cancelled(ctx.cancel)?;
                }
                Ok(eval_single_drc050_residual(
                    residual,
                    parent,
                    req_nm,
                    arc_tol,
                    is_whole_island,
                    flagged_trace_set,
                    text_set,
                    intact_pad_set,
                ))
            })
            .collect::<Result<Vec<_>, DrcError>>()?;
        Ok(items.into_iter().flatten().collect())
    } else {
        let mut out = Vec::new();
        for residual in residuals {
            if let Some(hit) = eval_single_drc050_residual(
                residual,
                parent,
                req_nm,
                arc_tol,
                is_whole_island,
                flagged_trace_set,
                text_set,
                intact_pad_set,
            ) {
                out.push(hit);
            }
        }
        Ok(out)
    }
}

fn evaluate_drc051_island(
    ctx: &DrcContext<'_>,
    poly: &PolygonNm,
    bbox: BBoxNm,
    req_nm: i64,
    arc_tol: i64,
) -> Result<Vec<SliverResidualHit>, DrcError> {
    if bbox.width() < i128::from(req_nm) || bbox.height() < i128::from(req_nm) {
        return Ok(
            eval_single_drc051_residual(poly, poly, req_nm, arc_tol, true)
                .into_iter()
                .collect(),
        );
    }
    if is_wide_axis_aligned_rect(poly, bbox, req_nm) {
        return Ok(Vec::new());
    }
    if !poly.holes.is_empty() {
        let (opened, residuals) = morpho_residuals(poly, bbox, req_nm, arc_tol)?;
        let is_whole_island = opened.is_empty();
        return eval_drc051_residuals_slice(
            ctx,
            &residuals,
            poly,
            req_nm,
            arc_tol,
            is_whole_island,
        );
    }

    let erode_r = (req_nm.saturating_add(1) / 2).max(1);
    let opened = morph_open_polygons(std::slice::from_ref(poly), erode_r, arc_tol)
        .map_err(|e| DrcError::Geometry(e.to_string()))?;
    if opened.is_empty() {
        return Ok(
            eval_single_drc051_residual(poly, poly, req_nm, arc_tol, true)
                .into_iter()
                .collect(),
        );
    }
    if opened.len() == 1
        && opened[0].holes.is_empty()
        && rings_equal_cyclic(&poly.outer, &opened[0].outer)
    {
        return Ok(Vec::new());
    }
    let residuals = boolean_diff_polygons(std::slice::from_ref(poly), &opened)
        .map_err(|e| DrcError::Geometry(e.to_string()))?;
    eval_drc051_residuals_slice(ctx, &residuals, poly, req_nm, arc_tol, false)
}

#[inline]
fn eval_single_drc051_residual(
    residual: &PolygonNm,
    parent: &PolygonNm,
    req_nm: i64,
    arc_tol: i64,
    is_whole_island: bool,
) -> Option<SliverResidualHit> {
    let (measured_nm, pt_a, pt_b) =
        measure_residual_thickness_in_parent(residual, parent, req_nm, arc_tol, is_whole_island)?;
    if measured_nm >= req_nm {
        return None;
    }
    Some(SliverResidualHit {
        is_whole_island,
        measured_nm,
        pt_a,
        pt_b,
    })
}

fn eval_drc051_residuals_slice(
    ctx: &DrcContext<'_>,
    residuals: &[PolygonNm],
    parent: &PolygonNm,
    req_nm: i64,
    arc_tol: i64,
    is_whole_island: bool,
) -> Result<Vec<SliverResidualHit>, DrcError> {
    if residuals.is_empty() {
        return Ok(Vec::new());
    }
    if residuals.len() >= PAR_RESIDUAL_THRESHOLD {
        let items: Vec<Option<SliverResidualHit>> = residuals
            .par_iter()
            .enumerate()
            .map(|(idx, residual)| {
                if idx & 31 == 0 {
                    check_cancelled(ctx.cancel)?;
                }
                Ok(eval_single_drc051_residual(
                    residual,
                    parent,
                    req_nm,
                    arc_tol,
                    is_whole_island,
                ))
            })
            .collect::<Result<Vec<_>, DrcError>>()?;
        Ok(items.into_iter().flatten().collect())
    } else {
        let mut out = Vec::new();
        for residual in residuals {
            if let Some(hit) =
                eval_single_drc051_residual(residual, parent, req_nm, arc_tol, is_whole_island)
            {
                out.push(hit);
            }
        }
        Ok(out)
    }
}

// ---------------------------------------------------------------------------
// Raw primitive extraction & spatial helpers
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn collect_copper_primitives<'a>(
    ctx: &DrcContext<'_>,
    layer: &'a Layer,
    primitives: &'a [Primitive],
    offset: PointNm,
    transform: ApertureTransform,
    invert_polarity: bool,
    depth: usize,
    parent_prim_idx: Option<usize>,
    req_nm: i64,
    narrow_traces: &mut Vec<ExplicitTrace<'a>>,
    text_refs: &mut Vec<DeferredPrim<'a>>,
    pad_refs: &mut Vec<DeferredPrim<'a>>,
    clear_refs: &mut Vec<DeferredPrim<'a>>,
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
                    narrow_traces,
                    text_refs,
                    pad_refs,
                    clear_refs,
                )?;
            }
            continue;
        }

        let deferred = DeferredPrim {
            prim,
            offset,
            transform,
            depth,
        };

        if eff_pol == Polarity::Clear {
            clear_refs.push(deferred);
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
            text_refs.push(deferred);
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
                narrow_traces.push(ExplicitTrace {
                    prim_idx,
                    width_nm: eff_w,
                    midpoint: mid,
                    witness,
                    deferred,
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
                narrow_traces.push(ExplicitTrace {
                    prim_idx,
                    width_nm: eff_w,
                    midpoint: mid,
                    witness,
                    deferred,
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
                    text_refs.push(deferred);
                    continue;
                }
                pad_refs.push(deferred);
            }
            PrimitiveKind::Region { .. }
            | PrimitiveKind::DrillHit { .. }
            | PrimitiveKind::DrillSlot { .. }
            | PrimitiveKind::BlockInstance { .. } => {}
        }
    }

    Ok(())
}

fn flatten_deferred_bboxes(layer: &Layer, refs: &[DeferredPrim<'_>], arc_tol: i64) -> Vec<BBoxNm> {
    if refs.len() >= 32 {
        refs.par_iter()
            .flat_map_iter(|d| {
                flatten_world_prim(layer, d.prim, d.offset, d.transform, d.depth, arc_tol)
                    .into_iter()
                    .filter_map(|p| polygon_bbox(&p))
            })
            .collect()
    } else {
        refs.iter()
            .flat_map(|d| {
                flatten_world_prim(layer, d.prim, d.offset, d.transform, d.depth, arc_tol)
                    .into_iter()
                    .filter_map(|p| polygon_bbox(&p))
            })
            .collect()
    }
}

fn flatten_deferred_masking(
    layer: &Layer,
    refs: &[DeferredPrim<'_>],
    arc_tol: i64,
) -> Vec<MaskingPoly> {
    if refs.len() >= 32 {
        refs.par_iter()
            .flat_map_iter(|d| {
                flatten_world_prim(layer, d.prim, d.offset, d.transform, d.depth, arc_tol)
                    .into_iter()
                    .filter_map(|poly| polygon_bbox(&poly).map(|bbox| MaskingPoly { poly, bbox }))
            })
            .collect()
    } else {
        refs.iter()
            .flat_map(|d| {
                flatten_world_prim(layer, d.prim, d.offset, d.transform, d.depth, arc_tol)
                    .into_iter()
                    .filter_map(|poly| polygon_bbox(&poly).map(|bbox| MaskingPoly { poly, bbox }))
            })
            .collect()
    }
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

/// Returns `true` iff `poly` is an exact hole-free axis-aligned rectangle strictly wider
/// and taller than `2 * erode_r + 2` (and within `i_overlay`'s `i32` rebasing span),
/// guaranteeing `morph_open(poly, erode_r) == [poly]` and zero opening residuals.
#[inline]
fn is_wide_axis_aligned_rect(poly: &PolygonNm, bbox: BBoxNm, req_nm: i64) -> bool {
    if !poly.holes.is_empty() || poly.outer.len() != 4 {
        return false;
    }
    if bbox.min.x >= bbox.max.x || bbox.min.y >= bbox.max.y {
        return false;
    }
    let erode_r = i128::from((req_nm.saturating_add(1) / 2).max(1));
    let w = bbox.width();
    let h = bbox.height();
    if w <= erode_r * 2 + 2 || h <= erode_r * 2 + 2 {
        return false;
    }
    let max_half = (w / 2 + 1).max(h / 2 + 1).saturating_add(erode_r * 2 + 4);
    if max_half > MAX_I32_OVERLAY_HALF_SPAN {
        return false;
    }

    let mut corner_mask = 0u8;
    for i in 0..4 {
        let p = poly.outer[i];
        let q = poly.outer[(i + 1) % 4];
        if (p.x == q.x) == (p.y == q.y) {
            return false;
        }
        let bx = if p.x == bbox.min.x {
            0
        } else if p.x == bbox.max.x {
            1
        } else {
            return false;
        };
        let by = if p.y == bbox.min.y {
            0
        } else if p.y == bbox.max.y {
            2
        } else {
            return false;
        };
        corner_mask |= 1u8 << (bx | by);
    }
    corner_mask == 0b1111
}

/// Returns `true` iff simple rings `a` and `b` have identical vertices up to cyclic shift
/// and orientation (`a == b` as closed polygon boundaries).
fn rings_equal_cyclic(a: &[PointNm], b: &[PointNm]) -> bool {
    let n = a.len();
    if n < 3 || n != b.len() {
        return false;
    }
    let a0 = a[0];
    for (start, &pt) in b.iter().enumerate() {
        if pt != a0 {
            continue;
        }
        if (1..n).all(|k| a[k] == b[(start + k) % n]) {
            return true;
        }
        if (1..n).all(|k| a[k] == b[(start + n - k) % n]) {
            return true;
        }
    }
    false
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
