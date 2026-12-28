//! Solder mask bridge/dam width (`DRC053`) and silkscreen line width (`DRC054`) DRC checks.

use pcb_geom::{
    boolean_diff_polygons, flatten_layer, flatten_primitive, morph_open_polygons, point_in_polygon,
    polygon_bbox,
};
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

/// Maximum `i_overlay` local `i32` half-span (`2^30 - 1` nm) from `pcb_geom::offset`.
const MAX_I32_OVERLAY_HALF_SPAN: i128 = (1_i128 << 30) - 1;

/// Threshold above which polygon mask sets build an `RTree` for `O(log N)` point queries.
const MASK_RTREE_THRESHOLD: usize = 32;

/// Threshold above which residual lists inside a single island evaluate thickness in parallel.
const PAR_RESIDUAL_THRESHOLD: usize = 8;

struct MaskBridgeHit {
    dist_nm: i64,
    pt_a: PointNm,
    pt_b: PointNm,
}

struct SilkResidualHit {
    measured_nm: i64,
    loc: PointNm,
    pt_a: PointNm,
    pt_b: PointNm,
}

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

            let per_opening: Vec<Vec<MaskBridgeHit>> = mask_side
                .openings
                .par_iter()
                .enumerate()
                .map(|(i, open_a)| {
                    if i & 31 == 0 {
                        check_cancelled(ctx.cancel)?;
                    }
                    let query = bbox_to_aabb(bbox_expanded(open_a.bbox, req_nm));
                    let mut candidates: Vec<usize> = mask_side
                        .tree
                        .locate_in_envelope_intersecting(&query)
                        .filter_map(|hit| (hit.idx > i).then_some(hit.idx))
                        .collect();
                    if candidates.is_empty() {
                        return Ok(Vec::new());
                    }
                    candidates.sort_unstable();

                    let mut hits = Vec::new();
                    for j in candidates {
                        let open_b = &mask_side.openings[j];
                        if bbox_min_dist_gt_nm(open_a.bbox, open_b.bbox, req_nm) {
                            continue;
                        }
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
                        hits.push(MaskBridgeHit {
                            dist_nm,
                            pt_a,
                            pt_b,
                        });
                    }
                    Ok(hits)
                })
                .collect::<Result<Vec<_>, DrcError>>()?;

            let mut out = Vec::new();
            let mut capped = false;
            'outer: for (i, hits) in per_opening.into_iter().enumerate() {
                if hits.is_empty() {
                    continue;
                }
                let open_a = &mask_side.openings[i];
                for hit in hits {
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
                            Some(hit.dist_nm),
                            Some(req_nm),
                            Some(open_a.layer_idx),
                            midpoint_nm(hit.pt_a, hit.pt_b),
                            Some((hit.pt_a, hit.pt_b)),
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

struct ExplicitSilkFeature<'a> {
    prim_idx: usize,
    width_nm: i64,
    location: PointNm,
    witness: Option<(PointNm, PointNm)>,
    prim: &'a Primitive,
    offset: PointNm,
    transform: ApertureTransform,
    depth: usize,
}

enum FilteredSilkPoly {
    Keep(PolygonNm, BBoxNm),
    ExcludedOutside,
    Degenerate,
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

struct FlaggedPolySet {
    polys: Vec<(PolygonNm, BBoxNm)>,
    tree: Option<RTree<IndexedBox>>,
}

impl FlaggedPolySet {
    fn build(polys: Vec<(PolygonNm, BBoxNm)>) -> Self {
        let tree = (polys.len() >= MASK_RTREE_THRESHOLD).then(|| {
            let boxes = polys
                .iter()
                .enumerate()
                .map(|(idx, &(_, bb))| IndexedBox::new(bb, idx))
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
                let (ref poly, bb) = self.polys[hit.idx];
                if bb.contains_point(p) && point_in_polygon(p, poly) {
                    return true;
                }
            }
            false
        } else {
            self.polys
                .iter()
                .any(|(fp, fbb)| fbb.contains_point(p) && point_in_polygon(p, fp))
        }
    }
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

fn filter_silk_poly(
    ctx: &DrcContext<'_>,
    poly: PolygonNm,
    filter_outside: bool,
) -> FilteredSilkPoly {
    if poly.outer.len() < 3 {
        return FilteredSilkPoly::Degenerate;
    }
    let Some(bbox) = polygon_bbox(&poly) else {
        return FilteredSilkPoly::Degenerate;
    };
    if filter_outside && ctx.is_poly_completely_outside_outer(bbox, &poly) {
        return FilteredSilkPoly::ExcludedOutside;
    }
    FilteredSilkPoly::Keep(poly, bbox)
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

    let filter_outside = ctx.filter_outside_profile();
    let classified: Vec<FilteredSilkPoly> = if flattened.len() >= 64 {
        flattened
            .into_par_iter()
            .map(|poly| filter_silk_poly(ctx, poly, filter_outside))
            .collect()
    } else {
        flattened
            .into_iter()
            .map(|poly| filter_silk_poly(ctx, poly, filter_outside))
            .collect()
    };

    let mut silk_polys: Vec<(PolygonNm, BBoxNm)> = Vec::with_capacity(classified.len());
    let mut boxes: Vec<IndexedBox> = Vec::with_capacity(classified.len());
    let mut skipped = 0usize;
    for item in classified {
        match item {
            FilteredSilkPoly::Keep(poly, bbox) => {
                let idx = silk_polys.len();
                boxes.push(IndexedBox::new(bbox, idx));
                silk_polys.push((poly, bbox));
            }
            FilteredSilkPoly::ExcludedOutside => skipped += 1,
            FilteredSilkPoly::Degenerate => {}
        }
    }
    ctx.record_excluded_outside_profile(skipped);
    if silk_polys.is_empty() {
        return Ok((Vec::new(), false));
    }
    let tree = RTree::bulk_load(boxes);

    let mut explicit_narrow: Vec<ExplicitSilkFeature<'_>> = Vec::new();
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
            &mut explicit_narrow,
        )?;
    }

    let mut opened_cache: Vec<Option<CachedOpened>> = Vec::with_capacity(silk_polys.len());
    opened_cache.resize_with(silk_polys.len(), || None);
    let mut out = Vec::new();
    let mut capped = false;
    let mut flagged_feat_indices: Vec<usize> = Vec::new();

    // Phase 1: Explicit dark silkscreen strokes (TraceSegment / TraceArc) and narrow flashes.
    // Computed lazily in deterministic batches so hitting `cap` exits without opening untouched
    // islands, running boolean diffs, or flattening unused stroke polygons.
    if !explicit_narrow.is_empty() {
        let feat_islands: Vec<Option<usize>> = if explicit_narrow.len() >= 128 {
            explicit_narrow
                .par_iter()
                .map(|feat| find_silk_island(&silk_polys, &tree, feat.location))
                .collect()
        } else {
            explicit_narrow
                .iter()
                .map(|feat| find_silk_island(&silk_polys, &tree, feat.location))
                .collect()
        };

        let chunk_len = if cap > 0 {
            cap.saturating_add(128)
        } else {
            explicit_narrow.len()
        };

        let mut start = 0usize;
        while start < explicit_narrow.len() {
            check_cancelled(ctx.cancel)?;
            let end = (start + chunk_len).min(explicit_narrow.len());

            let mut needed: Vec<usize> = feat_islands[start..end]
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
                        let (ref poly, bbox) = silk_polys[island_idx];
                        let co = compute_cached_opened(poly, bbox, req_nm, arc_tol)?;
                        Ok((island_idx, co))
                    })
                    .collect::<Result<Vec<_>, DrcError>>()?;
                for (island_idx, co) in computed {
                    opened_cache[island_idx] = Some(co);
                }
            }

            for feat_idx in start..end {
                if feat_idx & 63 == 0 {
                    check_cancelled(ctx.cancel)?;
                }
                let Some(island_idx) = feat_islands[feat_idx] else {
                    // Erased by a Clear cutout.
                    continue;
                };
                let feat = &explicit_narrow[feat_idx];
                let (_, parent_bbox) = silk_polys[island_idx];
                let co = opened_cache[island_idx]
                    .as_ref()
                    .expect("opened_cache populated for batch");
                // Skip if buried inside a wider surviving silkscreen block.
                if point_in_cached_opened(feat.location, parent_bbox, co) {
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
                if !pushed {
                    return Ok((out, capped));
                }
                flagged_feat_indices.push(feat_idx);
            }

            start = end;
        }
    }

    // Flatten only the explicit narrow primitives that actually emitted Phase 1 findings.
    let flagged_polys: Vec<(PolygonNm, BBoxNm)> = if flagged_feat_indices.len() >= 32 {
        flagged_feat_indices
            .par_iter()
            .flat_map_iter(|&idx| {
                let f = &explicit_narrow[idx];
                flatten_world_silk_prim(layer, f.prim, f.offset, f.transform, f.depth, arc_tol)
            })
            .collect()
    } else {
        flagged_feat_indices
            .iter()
            .flat_map(|&idx| {
                let f = &explicit_narrow[idx];
                flatten_world_silk_prim(layer, f.prim, f.offset, f.transform, f.depth, arc_tol)
            })
            .collect()
    };
    let flagged_set = FlaggedPolySet::build(flagged_polys);

    // Phase 2: Flattened silkscreen polygons (G36/G37 region fonts/logos and clear-notched strokes),
    // parallelized at the island (and large residual-list) level while reusing Phase 1 openings.
    let per_island: Vec<Vec<SilkResidualHit>> = silk_polys
        .par_iter()
        .zip(opened_cache.par_iter())
        .enumerate()
        .map(|(island_idx, ((poly, bbox), cached_opt))| {
            if island_idx & 15 == 0 {
                check_cancelled(ctx.cancel)?;
            }
            evaluate_silk_island_phase2(
                ctx,
                poly,
                *bbox,
                cached_opt.as_ref(),
                req_nm,
                arc_tol,
                &flagged_set,
            )
        })
        .collect::<Result<Vec<_>, DrcError>>()?;

    'islands: for island_hits in per_island {
        for hit in island_hits {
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
                    Some(hit.measured_nm),
                    Some(req_nm),
                    Some(layer_idx),
                    hit.loc,
                    Some((hit.pt_a, hit.pt_b)),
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

fn evaluate_silk_island_phase2(
    ctx: &DrcContext<'_>,
    poly: &PolygonNm,
    bbox: BBoxNm,
    cached_opt: Option<&CachedOpened>,
    req_nm: i64,
    arc_tol: i64,
    flagged_set: &FlaggedPolySet,
) -> Result<Vec<SilkResidualHit>, DrcError> {
    if bbox.width() < i128::from(req_nm) || bbox.height() < i128::from(req_nm) {
        return Ok(
            eval_single_silk_residual(poly, poly, req_nm, arc_tol, true, flagged_set)
                .into_iter()
                .collect(),
        );
    }

    match cached_opt {
        Some(CachedOpened::WholeParent) => Ok(Vec::new()),
        Some(CachedOpened::Polys { polys: opened, .. }) => {
            if opened.is_empty() {
                return Ok(eval_single_silk_residual(
                    poly,
                    poly,
                    req_nm,
                    arc_tol,
                    true,
                    flagged_set,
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
            eval_silk_residuals_slice(ctx, &residuals, poly, req_nm, arc_tol, false, flagged_set)
        }
        None => {
            if is_wide_axis_aligned_rect(poly, bbox, req_nm) {
                return Ok(Vec::new());
            }
            if !poly.holes.is_empty() {
                let (opened, residuals) = morpho_residuals(poly, bbox, req_nm, arc_tol)?;
                let is_whole_island = opened.is_empty();
                return eval_silk_residuals_slice(
                    ctx,
                    &residuals,
                    poly,
                    req_nm,
                    arc_tol,
                    is_whole_island,
                    flagged_set,
                );
            }
            let erode_r = (req_nm.saturating_add(1) / 2).max(1);
            let opened = morph_open_polygons(std::slice::from_ref(poly), erode_r, arc_tol)
                .map_err(|e| DrcError::Geometry(e.to_string()))?;
            if opened.is_empty() {
                return Ok(eval_single_silk_residual(
                    poly,
                    poly,
                    req_nm,
                    arc_tol,
                    true,
                    flagged_set,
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
            eval_silk_residuals_slice(ctx, &residuals, poly, req_nm, arc_tol, false, flagged_set)
        }
    }
}

#[inline]
fn eval_single_silk_residual(
    residual: &PolygonNm,
    parent: &PolygonNm,
    req_nm: i64,
    arc_tol: i64,
    is_whole_island: bool,
    flagged_set: &FlaggedPolySet,
) -> Option<SilkResidualHit> {
    let (measured_nm, pt_a, pt_b) =
        measure_residual_thickness_in_parent(residual, parent, req_nm, arc_tol, is_whole_island)?;
    if measured_nm >= req_nm {
        return None;
    }
    let loc = midpoint_nm(pt_a, pt_b);
    if flagged_set.contains(loc) {
        return None;
    }
    Some(SilkResidualHit {
        measured_nm,
        loc,
        pt_a,
        pt_b,
    })
}

fn eval_silk_residuals_slice(
    ctx: &DrcContext<'_>,
    residuals: &[PolygonNm],
    parent: &PolygonNm,
    req_nm: i64,
    arc_tol: i64,
    is_whole_island: bool,
    flagged_set: &FlaggedPolySet,
) -> Result<Vec<SilkResidualHit>, DrcError> {
    if residuals.is_empty() {
        return Ok(Vec::new());
    }
    if residuals.len() >= PAR_RESIDUAL_THRESHOLD {
        let items: Vec<Option<SilkResidualHit>> = residuals
            .par_iter()
            .enumerate()
            .map(|(idx, residual)| {
                if idx & 31 == 0 {
                    check_cancelled(ctx.cancel)?;
                }
                Ok(eval_single_silk_residual(
                    residual,
                    parent,
                    req_nm,
                    arc_tol,
                    is_whole_island,
                    flagged_set,
                ))
            })
            .collect::<Result<Vec<_>, DrcError>>()?;
        Ok(items.into_iter().flatten().collect())
    } else {
        let mut out = Vec::new();
        for residual in residuals {
            if let Some(hit) = eval_single_silk_residual(
                residual,
                parent,
                req_nm,
                arc_tol,
                is_whole_island,
                flagged_set,
            ) {
                out.push(hit);
            }
        }
        Ok(out)
    }
}

#[allow(clippy::too_many_arguments)]
fn collect_silk_primitives<'a>(
    ctx: &DrcContext<'_>,
    layer: &'a Layer,
    primitives: &'a [Primitive],
    offset: PointNm,
    transform: ApertureTransform,
    invert_polarity: bool,
    depth: usize,
    parent_prim_idx: Option<usize>,
    req_nm: i64,
    out: &mut Vec<ExplicitSilkFeature<'a>>,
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
                out.push(ExplicitSilkFeature {
                    prim_idx,
                    width_nm: eff_w,
                    location: mid,
                    witness,
                    prim,
                    offset,
                    transform,
                    depth,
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
                out.push(ExplicitSilkFeature {
                    prim_idx,
                    width_nm: eff_w,
                    location: mid,
                    witness,
                    prim,
                    offset,
                    transform,
                    depth,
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
                out.push(ExplicitSilkFeature {
                    prim_idx,
                    width_nm: min_dim,
                    location: pos,
                    witness,
                    prim,
                    offset,
                    transform,
                    depth,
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

/// Overflow-proof check for whether the minimum Euclidean distance between two bounding
/// boxes strictly exceeds `threshold_nm`.
#[inline]
fn bbox_min_dist_gt_nm(a: BBoxNm, b: BBoxNm, threshold_nm: i64) -> bool {
    if threshold_nm < 0 {
        return true;
    }
    let req = threshold_nm as u128;
    let dx = if a.max.x < b.min.x {
        (i128::from(b.min.x) - i128::from(a.max.x)) as u128
    } else if b.max.x < a.min.x {
        (i128::from(a.min.x) - i128::from(b.max.x)) as u128
    } else {
        0
    };
    if dx > req {
        return true;
    }
    let dy = if a.max.y < b.min.y {
        (i128::from(b.min.y) - i128::from(a.max.y)) as u128
    } else if b.max.y < a.min.y {
        (i128::from(a.min.y) - i128::from(b.max.y)) as u128
    } else {
        0
    };
    if dy > req {
        return true;
    }
    dx * dx + dy * dy > req * req
}
