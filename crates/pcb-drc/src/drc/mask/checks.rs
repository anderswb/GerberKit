//! Solder mask expansion (`DRC020`, `DRC021`) and exposed non-pad copper (`DRC022`) checks.

use std::collections::HashSet;

use pcb_geom::{flatten_primitive, point_in_polygon, polygon_bbox};
use pcb_ir::{
    ApertureTransform, BBoxNm, Layer, LayerRole, PhysicalNetId, PointNm, Polarity, PolygonNm,
    Primitive, PrimitiveKind, Side,
};
use rstar::RTree;

use crate::drc::mask::{MAX_BLOCK_DEPTH, MaskOpening, PreparedMaskSide};
use crate::drc::{
    DrcContext, DrcError, DrcRuleId, DrcViolation, IndexedBox, RuleResult, bbox_axis_distance_nm,
    bbox_to_aabb, check_cancelled, midpoint_nm, point_to_polygon_boundary_witness,
    polygon_to_polygon_witness_within, push_violation, segment_to_polygon_witness,
    segment_to_segment_exact, sort_violations,
};
use crate::rules::DrcCategory;

/// Chord-sagitta linearization tolerance (`0.5 µm`) for curved/tessellated pads and openings.
const MASK_CHORD_TOL_NM: i64 = 500;

/// Integer-grid rotation quantization tolerance (`10 nm`) for non-axis-aligned straight-sided pads.
const MASK_ROTATED_QUANT_TOL_NM: i64 = 10;

/// Non-pad copper trace/arc polygon used when a mask opening contains no pads at all.
struct TracePoly {
    polygon: PolygonNm,
    bbox: BBoxNm,
    prim_idx: usize,
}

// ---------------------------------------------------------------------------
// DRC020: Minimum solder mask expansion
// ---------------------------------------------------------------------------

pub(super) fn check_min_mask_expansion(
    ctx: &DrcContext<'_>,
    sides: &[PreparedMaskSide<'_>],
) -> Result<RuleResult, DrcError> {
    let rule = ctx.deck.solder_mask.min_mask_expansion;
    let req_nm = rule.value_nm;
    let ignore_tented_vias = ctx.deck.solder_mask.ignore_tented_vias;
    let cap = ctx.deck.options.max_violations_per_rule;

    if req_nm <= 0 || sides.is_empty() {
        return Ok(RuleResult {
            rule_id: DrcRuleId::Drc020MinMaskExpansion,
            violations: Vec::new(),
            capped: false,
        });
    }

    let mut violations = Vec::new();
    let mut capped = false;
    let mut candidates: Vec<usize> = Vec::new();

    'sides: for side_data in sides {
        check_cancelled(ctx.cancel)?;
        let side_label = match side_data.side {
            Side::Top => "Top",
            Side::Bottom => "Bottom",
        };
        let fallback_mask_layer_idx =
            side_data.openings.first().map(|o| o.layer_idx).or_else(|| {
                ctx.board.layers.iter().position(|l| {
                    matches!(l.role, LayerRole::SolderMask { side, .. } if side == side_data.side)
                })
            });

        for (i, pad) in side_data.pads.iter().enumerate() {
            if i & 63 == 0 {
                check_cancelled(ctx.cancel)?;
            }
            if pad.is_sm_def {
                continue;
            }

            let query = bbox_to_aabb(pad.bbox);
            candidates.clear();
            for hit in side_data
                .opening_tree
                .locate_in_envelope_intersecting(&query)
            {
                candidates.push(hit.idx);
            }
            candidates.sort_unstable();

            let mut best_eval: Option<(&MaskOpening, i64, PointNm, PointNm, bool)> = None;
            for &idx in &candidates {
                let open = &side_data.openings[idx];
                let covers_or_overlaps = (open.bbox.contains_point(pad.center)
                    && point_in_polygon(pad.center, &open.polygon))
                    || polygon_to_polygon_witness_within(
                        &pad.polygon,
                        pad.bbox,
                        &open.polygon,
                        open.bbox,
                        0,
                    )
                    .is_some();
                if !covers_or_overlaps {
                    continue;
                }
                let (exp_nm, pt_pad, pt_open, encroached) =
                    pad_in_opening_min_expansion(&pad.polygon, &open.polygon);
                let is_better = match best_eval {
                    None => true,
                    Some((_, best_exp, _, _, best_enc)) => {
                        (best_enc && !encroached) || (best_enc == encroached && exp_nm > best_exp)
                    }
                };
                if is_better {
                    best_eval = Some((open, exp_nm, pt_pad, pt_open, encroached));
                }
                if !encroached && exp_nm >= req_nm {
                    break;
                }
            }

            let Some((open, expansion_nm, pt_pad, pt_open, encroached)) = best_eval else {
                if pad.is_via_pad && ignore_tented_vias {
                    continue;
                }
                let pushed = push_violation(
                    &mut violations,
                    &mut capped,
                    cap,
                    DrcViolation::new(
                        DrcRuleId::Drc020MinMaskExpansion,
                        DrcCategory::SolderMask,
                        rule.severity,
                        format!("Missing solder mask opening ({side_label})"),
                        format!(
                            "No solder mask opening covers copper pad on {}",
                            side_data.cu_layer.name
                        ),
                        Some(0),
                        Some(req_nm),
                        fallback_mask_layer_idx.or(Some(pad.layer_idx)),
                        pad.center,
                        None,
                        vec![(pad.layer_idx, pad.prim_idx)],
                    )
                    .with_nets(ctx.net_label(pad.net_id), None),
                );
                if !pushed {
                    break 'sides;
                }
                continue;
            };

            let chord_tol_nm = if !encroached && expansion_nm > 0 {
                if pad.is_curved || open.polygon.outer.len() > 8 {
                    MASK_CHORD_TOL_NM.min(req_nm / 4)
                } else if !is_axis_aligned_ring(&pad.polygon.outer)
                    || !is_axis_aligned_ring(&open.polygon.outer)
                {
                    MASK_ROTATED_QUANT_TOL_NM.min(req_nm / 4)
                } else {
                    0
                }
            } else {
                0
            };
            if expansion_nm.saturating_add(chord_tol_nm) < req_nm {
                let detail = if encroached {
                    format!(
                        "Solder mask encroaches onto copper pad on {} ({})",
                        side_data.cu_layer.name, open.layer_name
                    )
                } else {
                    format!(
                        "Solder mask expansion around copper pad is below minimum on {}",
                        open.layer_name
                    )
                };
                let pushed = push_violation(
                    &mut violations,
                    &mut capped,
                    cap,
                    DrcViolation::new(
                        DrcRuleId::Drc020MinMaskExpansion,
                        DrcCategory::SolderMask,
                        rule.severity,
                        format!("Minimum mask expansion on {}", open.layer_name),
                        detail,
                        Some(expansion_nm),
                        Some(req_nm),
                        Some(open.layer_idx),
                        midpoint_nm(pt_pad, pt_open),
                        Some((pt_pad, pt_open)),
                        vec![(pad.layer_idx, pad.prim_idx)],
                    )
                    .with_nets(ctx.net_label(pad.net_id), None),
                );
                if !pushed {
                    break 'sides;
                }
            }
        }
    }

    sort_violations(&mut violations);
    if cap > 0 && violations.len() > cap {
        violations.truncate(cap);
        capped = true;
    }

    Ok(RuleResult {
        rule_id: DrcRuleId::Drc020MinMaskExpansion,
        violations,
        capped,
    })
}

#[inline]
fn is_axis_aligned_ring(ring: &[PointNm]) -> bool {
    let n = ring.len();
    if n < 2 {
        return true;
    }
    for i in 0..n {
        let a = ring[i];
        let b = ring[(i + 1) % n];
        if a.x != b.x && a.y != b.y {
            return false;
        }
    }
    true
}

fn pad_in_opening_min_expansion(
    pad: &PolygonNm,
    opening: &PolygonNm,
) -> (i64, PointNm, PointNm, bool) {
    for &v in &pad.outer {
        if !point_in_polygon(v, opening) {
            let pt_open = point_to_polygon_boundary_witness(v, opening).map_or(v, |(_, pt)| pt);
            return (0, v, pt_open, true);
        }
    }

    let n_pad = pad.outer.len();
    let mut best: Option<(i64, PointNm, PointNm)> = None;

    for i in 0..n_pad {
        let p0 = pad.outer[i];
        let p1 = pad.outer[(i + 1) % n_pad];
        let pb = BBoxNm::from_point(p0).expand_point(p1);

        for ring in std::iter::once(&opening.outer).chain(opening.holes.iter()) {
            let m = ring.len();
            if m < 2 {
                continue;
            }
            for j in 0..m {
                let o0 = ring[j];
                let o1 = ring[(j + 1) % m];
                if let Some((bd, _, _)) = best {
                    let ob = BBoxNm::from_point(o0).expand_point(o1);
                    if bbox_axis_distance_nm(pb, ob) >= bd {
                        continue;
                    }
                }
                let (d, pp, po, hit) = segment_to_segment_exact(p0, p1, o0, o1);
                if hit || d == 0 {
                    return (0, pp, po, true);
                }
                if best.is_none_or(|(bd, _, _)| d < bd) {
                    best = Some((d, pp, po));
                }
            }
        }
    }

    match best {
        Some((d, pp, po)) => (d, pp, po, false),
        None => (0, pad.outer[0], pad.outer[0], true),
    }
}

// ---------------------------------------------------------------------------
// DRC021: Maximum solder mask expansion
// ---------------------------------------------------------------------------

pub(super) fn check_max_mask_expansion(
    ctx: &DrcContext<'_>,
    sides: &[PreparedMaskSide<'_>],
) -> Result<RuleResult, DrcError> {
    let rule = ctx.deck.solder_mask.max_mask_expansion;
    let max_nm = rule.value_nm;
    let cap = ctx.deck.options.max_violations_per_rule;

    if max_nm <= 0 || sides.is_empty() {
        return Ok(RuleResult {
            rule_id: DrcRuleId::Drc021MaxMaskExpansion,
            violations: Vec::new(),
            capped: false,
        });
    }

    let mut violations = Vec::new();
    let mut capped = false;
    let mut pad_candidates: Vec<usize> = Vec::new();

    'sides: for side_data in sides {
        check_cancelled(ctx.cancel)?;
        for (i, open) in side_data.openings.iter().enumerate() {
            if i & 63 == 0 {
                check_cancelled(ctx.cancel)?;
            }
            let query = bbox_to_aabb(open.bbox);
            pad_candidates.clear();
            for hit in side_data.pad_tree.locate_in_envelope_intersecting(&query) {
                let pad = &side_data.pads[hit.idx];
                if polygon_to_polygon_witness_within(
                    &open.polygon,
                    open.bbox,
                    &pad.polygon,
                    pad.bbox,
                    0,
                )
                .is_some()
                {
                    pad_candidates.push(hit.idx);
                }
            }
            if pad_candidates.is_empty() {
                continue;
            }
            pad_candidates.sort_unstable();

            let n = open.polygon.outer.len();
            let mut worst_edge: Option<(i64, PointNm, PointNm, usize)> = None;
            for k in 0..n {
                let e0 = open.polygon.outer[k];
                let e1 = open.polygon.outer[(k + 1) % n];

                let mut nearest_pad_for_edge: Option<(i64, PointNm, PointNm, usize)> = None;
                for &pidx in &pad_candidates {
                    let pad = &side_data.pads[pidx];
                    let (d, pt_edge, pt_pad, _) = segment_to_polygon_witness(e0, e1, &pad.polygon);
                    if nearest_pad_for_edge.is_none_or(|(bd, _, _, _)| d < bd) {
                        nearest_pad_for_edge = Some((d, pt_pad, pt_edge, pidx));
                        if d == 0 {
                            break;
                        }
                    }
                }

                if let Some(edge_res) = nearest_pad_for_edge
                    && worst_edge.is_none_or(|(wd, _, _, _)| edge_res.0 > wd)
                {
                    worst_edge = Some(edge_res);
                }
            }

            if let Some((meas_nm, pt_pad, pt_edge, pidx)) = worst_edge
                && meas_nm > max_nm
            {
                let pad = &side_data.pads[pidx];
                let pushed = push_violation(
                    &mut violations,
                    &mut capped,
                    cap,
                    DrcViolation::new(
                        DrcRuleId::Drc021MaxMaskExpansion,
                        DrcCategory::SolderMask,
                        rule.severity,
                        format!("Oversized mask opening on {}", open.layer_name),
                        format!(
                            "Solder mask opening expansion exceeds maximum limit on {}",
                            open.layer_name
                        ),
                        Some(meas_nm),
                        Some(max_nm),
                        Some(open.layer_idx),
                        midpoint_nm(pt_pad, pt_edge),
                        Some((pt_pad, pt_edge)),
                        vec![(pad.layer_idx, pad.prim_idx)],
                    )
                    .with_nets(ctx.net_label(pad.net_id), None),
                );
                if !pushed {
                    break 'sides;
                }
            }
        }
    }

    sort_violations(&mut violations);
    if cap > 0 && violations.len() > cap {
        violations.truncate(cap);
        capped = true;
    }

    Ok(RuleResult {
        rule_id: DrcRuleId::Drc021MaxMaskExpansion,
        violations,
        capped,
    })
}

// ---------------------------------------------------------------------------
// DRC022: Exposed non-pad copper of a different net inside a mask opening
// ---------------------------------------------------------------------------

pub(super) fn check_exposed_non_pad_copper(
    ctx: &DrcContext<'_>,
    sides: &[PreparedMaskSide<'_>],
) -> Result<RuleResult, DrcError> {
    let rule = ctx.deck.solder_mask.exposed_non_pad_copper;
    let cap = ctx.deck.options.max_violations_per_rule;
    let same_net_filtering = ctx.deck.options.same_net_filtering;
    let arc_tol = ctx.arc_tol_nm();

    if sides.is_empty() {
        return Ok(RuleResult {
            rule_id: DrcRuleId::Drc022ExposedNonPadCopper,
            violations: Vec::new(),
            capped: false,
        });
    }

    let mut violations = Vec::new();
    let mut capped = false;

    'sides: for side_data in sides {
        check_cancelled(ctx.cancel)?;
        let cu_layer = side_data.cu_layer;
        if cu_layer.polys.is_empty() {
            continue;
        }

        let mut traces: Option<(Vec<TracePoly>, RTree<IndexedBox>)> = None;

        let mut pad_candidates: Vec<usize> = Vec::new();
        let mut cu_candidates: Vec<usize> = Vec::new();

        for (i, open) in side_data.openings.iter().enumerate() {
            if i & 63 == 0 {
                check_cancelled(ctx.cancel)?;
            }
            let query = bbox_to_aabb(open.bbox);

            pad_candidates.clear();
            for hit in side_data.pad_tree.locate_in_envelope_intersecting(&query) {
                let pad = &side_data.pads[hit.idx];
                if polygon_to_polygon_witness_within(
                    &open.polygon,
                    open.bbox,
                    &pad.polygon,
                    pad.bbox,
                    0,
                )
                .is_some()
                {
                    pad_candidates.push(hit.idx);
                }
            }

            if !pad_candidates.is_empty() {
                let mut pad_islands: HashSet<usize> = HashSet::new();
                let mut pad_nets: HashSet<PhysicalNetId> = HashSet::new();
                for &pidx in &pad_candidates {
                    let pad = &side_data.pads[pidx];
                    if let Some(net) = pad.net_id {
                        pad_nets.insert(net);
                    }
                    let pq = bbox_to_aabb(pad.bbox);
                    for cu_hit in cu_layer.tree.locate_in_envelope_intersecting(&pq) {
                        let entry = &cu_layer.polys[cu_hit.idx];
                        if entry.bbox.contains_point(pad.center)
                            && point_in_polygon(pad.center, &entry.polygon)
                        {
                            pad_islands.insert(entry.idx);
                            if let Some(net) = entry.net_id {
                                pad_nets.insert(net);
                            }
                        }
                    }
                }
                let primary_pad_net = pad_nets.iter().min().copied();

                cu_candidates.clear();
                for cu_hit in cu_layer.tree.locate_in_envelope_intersecting(&query) {
                    cu_candidates.push(cu_hit.idx);
                }
                cu_candidates.sort_unstable();

                for &cu_idx in &cu_candidates {
                    let entry = &cu_layer.polys[cu_idx];
                    if pad_islands.contains(&entry.idx) {
                        continue;
                    }
                    if same_net_filtering
                        && let Some(net) = entry.net_id
                        && pad_nets.contains(&net)
                    {
                        continue;
                    }
                    if let Some((_, pt_open, _, true)) = polygon_to_polygon_witness_within(
                        &open.polygon,
                        open.bbox,
                        &entry.polygon,
                        entry.bbox,
                        0,
                    ) {
                        let affected_features = entry
                            .source_prim
                            .map_or_else(Vec::new, |p| vec![(cu_layer.layer_idx, p)]);
                        let pushed = push_violation(
                            &mut violations,
                            &mut capped,
                            cap,
                            DrcViolation::new(
                                DrcRuleId::Drc022ExposedNonPadCopper,
                                DrcCategory::SolderMask,
                                rule.severity,
                                format!("Exposed non-pad copper on {}", open.layer_name),
                                format!(
                                    "Solder mask opening exposes unrelated copper on {}",
                                    cu_layer.name
                                ),
                                None,
                                None,
                                Some(open.layer_idx),
                                pt_open,
                                None,
                                affected_features,
                            )
                            .with_nets(ctx.net_label(primary_pad_net), ctx.net_label(entry.net_id)),
                        );
                        if !pushed {
                            break 'sides;
                        }
                    }
                }
            } else {
                let (trace_polys, trace_tree) = traces.get_or_insert_with(|| {
                    let collected =
                        collect_trace_polys(&ctx.board.layers[cu_layer.layer_idx], arc_tol);
                    let tree = RTree::bulk_load(
                        collected
                            .iter()
                            .enumerate()
                            .map(|(k, t)| IndexedBox::new(t.bbox, k))
                            .collect(),
                    );
                    (collected, tree)
                });
                let mut trace_hits: Vec<usize> = trace_tree
                    .locate_in_envelope_intersecting(&query)
                    .map(|h| h.idx)
                    .collect();
                trace_hits.sort_unstable();
                for tidx in trace_hits {
                    let tr = &trace_polys[tidx];
                    if let Some((_, pt_open, _, true)) = polygon_to_polygon_witness_within(
                        &open.polygon,
                        open.bbox,
                        &tr.polygon,
                        tr.bbox,
                        0,
                    ) {
                        let pushed = push_violation(
                            &mut violations,
                            &mut capped,
                            cap,
                            DrcViolation::new(
                                DrcRuleId::Drc022ExposedNonPadCopper,
                                DrcCategory::SolderMask,
                                rule.severity,
                                format!("Exposed trace copper on {}", open.layer_name),
                                format!(
                                    "Solder mask opening exposes copper trace on {}",
                                    cu_layer.name
                                ),
                                None,
                                None,
                                Some(open.layer_idx),
                                pt_open,
                                None,
                                vec![(cu_layer.layer_idx, tr.prim_idx)],
                            ),
                        );
                        if !pushed {
                            break 'sides;
                        }
                    }
                }
            }
        }
    }

    sort_violations(&mut violations);
    if cap > 0 && violations.len() > cap {
        violations.truncate(cap);
        capped = true;
    }

    Ok(RuleResult {
        rule_id: DrcRuleId::Drc022ExposedNonPadCopper,
        violations,
        capped,
    })
}

fn collect_trace_polys(layer: &Layer, arc_tol: i64) -> Vec<TracePoly> {
    let mut out = Vec::new();
    collect_trace_stream(
        layer,
        &layer.primitives,
        PointNm::ZERO,
        ApertureTransform::IDENTITY,
        false,
        0,
        None,
        arc_tol,
        &mut out,
    );
    out
}

#[allow(clippy::too_many_arguments)]
fn collect_trace_stream(
    layer: &Layer,
    primitives: &[Primitive],
    offset: PointNm,
    transform: ApertureTransform,
    invert_polarity: bool,
    depth: usize,
    parent_prim_idx: Option<usize>,
    arc_tol: i64,
    out: &mut Vec<TracePoly>,
) {
    if depth > MAX_BLOCK_DEPTH {
        return;
    }
    let xform_pt = |p: PointNm| -> PointNm {
        let lp = transform.apply_point(p);
        PointNm::new(lp.x.saturating_add(offset.x), lp.y.saturating_add(offset.y))
    };

    for (i, prim) in primitives.iter().enumerate() {
        let eff_pol = if invert_polarity {
            prim.polarity.toggled()
        } else {
            prim.polarity
        };
        let prim_idx = parent_prim_idx.unwrap_or(i);
        match &prim.kind {
            PrimitiveKind::BlockInstance {
                block_id,
                offset: block_offset,
                transform: block_transform,
                invert_polarity: inst_invert,
            } => {
                if let Some(block) = layer.blocks.iter().find(|b| b.id == *block_id) {
                    collect_trace_stream(
                        layer,
                        &block.primitives,
                        xform_pt(*block_offset),
                        transform.compose(*block_transform),
                        invert_polarity ^ *inst_invert,
                        depth + 1,
                        Some(prim_idx),
                        arc_tol,
                        out,
                    );
                }
            }
            PrimitiveKind::TraceSegment {
                start,
                end,
                width_nm,
                cap_style,
            } => {
                if eff_pol == Polarity::Clear || *width_nm <= 0 {
                    continue;
                }
                let scaled_w = ((*width_nm as f64) * transform.scale_f64()).round() as i64;
                let tmp = Primitive {
                    polarity: Polarity::Dark,
                    draw_order: prim.draw_order,
                    meta_id: prim.meta_id,
                    kind: PrimitiveKind::TraceSegment {
                        start: xform_pt(*start),
                        end: xform_pt(*end),
                        width_nm: scaled_w,
                        cap_style: *cap_style,
                    },
                };
                for polygon in flatten_primitive(layer, &tmp, arc_tol) {
                    if polygon.outer.len() >= 3
                        && let Some(bbox) = polygon_bbox(&polygon)
                    {
                        out.push(TracePoly {
                            polygon,
                            bbox,
                            prim_idx,
                        });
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
                if eff_pol == Polarity::Clear || *width_nm <= 0 {
                    continue;
                }
                let scaled_w = ((*width_nm as f64) * transform.scale_f64()).round() as i64;
                let cw = if transform.is_odd_mirror() {
                    !*clockwise
                } else {
                    *clockwise
                };
                let tmp = Primitive {
                    polarity: Polarity::Dark,
                    draw_order: prim.draw_order,
                    meta_id: prim.meta_id,
                    kind: PrimitiveKind::TraceArc {
                        start: xform_pt(*start),
                        end: xform_pt(*end),
                        center: xform_pt(*center),
                        clockwise: cw,
                        full_circle: *full_circle,
                        width_nm: scaled_w,
                    },
                };
                for polygon in flatten_primitive(layer, &tmp, arc_tol) {
                    if polygon.outer.len() >= 3
                        && let Some(bbox) = polygon_bbox(&polygon)
                    {
                        out.push(TracePoly {
                            polygon,
                            bbox,
                            prim_idx,
                        });
                    }
                }
            }
            _ => {}
        }
    }
}
