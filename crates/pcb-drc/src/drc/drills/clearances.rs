//! Drill-to-copper, drill-to-drill, drill-to-board-edge, and backdrill clearance checks
//! (`DRC014`–`DRC018`).

use pcb_geom::{point_in_polygon, point_in_ring};
use pcb_ir::{BBoxNm, PointNm, PolygonNm};
use rayon::prelude::*;
use rstar::RTree;

use crate::drc::drills::{
    DrillFeature, backdrill_matches_drill, drill_to_drill_witness, drill_to_polygon_witness,
    drill_to_ring_witness, finalize_rule_result, find_enclosing_island_net,
};
use crate::drc::{
    DrcContext, DrcError, DrcRuleId, DrcViolation, IndexedBox, RuleResult, bbox_axis_distance_nm,
    bbox_expanded, bbox_to_aabb, check_cancelled, midpoint_nm, push_violation, ring_to_bbox,
    sort_violations,
};
use crate::rules::DrcCategory;

// ---------------------------------------------------------------------------
// DRC014: Plated drill (PTH / via) to non-connected copper clearance
// ---------------------------------------------------------------------------

pub(super) fn check_pth_to_copper(
    ctx: &DrcContext<'_>,
    drills: &[DrillFeature],
) -> Result<RuleResult, DrcError> {
    let rule = ctx.deck.drills.pth_to_copper;
    let cap = ctx.deck.options.max_violations_per_rule;
    let same_net_filtering = ctx.deck.options.same_net_filtering;

    let plated: Vec<&DrillFeature> = drills
        .iter()
        .filter(|d| d.plated && !d.is_backdrill && d.trimmed_span.is_some())
        .collect();

    if plated.is_empty() || ctx.copper_layers.is_empty() {
        return Ok(RuleResult {
            rule_id: DrcRuleId::Drc014PthToCopper,
            violations: Vec::new(),
            capped: false,
        });
    }

    let per_layer: Vec<(Vec<DrcViolation>, bool)> = ctx
        .copper_layers
        .par_iter()
        .map(|cu_layer| {
            check_cancelled(ctx.cancel)?;
            let req_nm = rule.effective_nm(cu_layer.is_inner);
            if req_nm <= 0 || cu_layer.polys.is_empty() {
                return Ok((Vec::new(), false));
            }

            let mut out = Vec::new();
            let mut capped = false;
            let mut candidates: Vec<usize> = Vec::new();

            'drills: for (i, drill) in plated.iter().enumerate() {
                if i & 63 == 0 {
                    check_cancelled(ctx.cancel)?;
                }
                if !drill.spans_copper(cu_layer.copper_layer_index) {
                    continue;
                }

                let query = bbox_to_aabb(bbox_expanded(drill.bbox, req_nm));
                candidates.clear();
                for hit in cu_layer.tree.locate_in_envelope_intersecting(&query) {
                    candidates.push(hit.idx);
                }
                if candidates.is_empty() {
                    continue;
                }
                candidates.sort_unstable();

                let drill_net = drill
                    .net_id
                    .or_else(|| find_enclosing_island_net(cu_layer, drill.center));

                for &idx in &candidates {
                    let entry = &cu_layer.polys[idx];

                    if drill_center_inside_poly(drill, &entry.polygon, entry.bbox) {
                        continue;
                    }
                    if same_net_filtering
                        && let (Some(dn), Some(cn)) = (drill_net, entry.net_id)
                        && dn == cn
                    {
                        continue;
                    }

                    let (wall_dist, pt_wall, pt_cu, overlapping) =
                        drill_to_polygon_witness(drill, &entry.polygon);
                    if wall_dist < req_nm {
                        let mut affected_features = vec![(drill.layer_idx, drill.prim_idx)];
                        if let Some(cu_prim) = entry.source_prim {
                            affected_features.push((cu_layer.layer_idx, cu_prim));
                        }
                        let detail = if overlapping {
                            format!(
                                "Plated hole wall touches or overlaps unrelated copper on {}",
                                cu_layer.name
                            )
                        } else {
                            format!(
                                "Plated hole wall clearance to copper is below {} minimum on {}",
                                if cu_layer.is_inner { "inner" } else { "outer" },
                                cu_layer.name
                            )
                        };
                        let pushed = push_violation(
                            &mut out,
                            &mut capped,
                            cap,
                            DrcViolation::new(
                                DrcRuleId::Drc014PthToCopper,
                                DrcCategory::Drills,
                                rule.severity,
                                format!("PTH to copper on {}", cu_layer.name),
                                detail,
                                Some(wall_dist),
                                Some(req_nm),
                                Some(cu_layer.layer_idx),
                                midpoint_nm(pt_wall, pt_cu),
                                Some((pt_wall, pt_cu)),
                                affected_features,
                            )
                            .with_nets(ctx.net_label(drill_net), ctx.net_label(entry.net_id)),
                        );
                        if !pushed {
                            break 'drills;
                        }
                    }
                }
            }
            Ok((out, capped))
        })
        .collect::<Result<Vec<_>, DrcError>>()?;

    Ok(finalize_rule_result(
        DrcRuleId::Drc014PthToCopper,
        per_layer,
        cap,
    ))
}

fn drill_center_inside_poly(drill: &DrillFeature, poly: &PolygonNm, bbox: BBoxNm) -> bool {
    if !drill.is_slot || drill.slot_segments.is_empty() {
        bbox.contains_point(drill.center) && point_in_polygon(drill.center, poly)
    } else {
        drill.slot_segments.iter().any(|&(a, b)| {
            (bbox.contains_point(a) && point_in_polygon(a, poly))
                || (bbox.contains_point(b) && point_in_polygon(b, poly))
        })
    }
}

// ---------------------------------------------------------------------------
// DRC015: Non-plated drill (NPTH) to any copper clearance
// ---------------------------------------------------------------------------

pub(super) fn check_npth_to_copper(
    ctx: &DrcContext<'_>,
    drills: &[DrillFeature],
) -> Result<RuleResult, DrcError> {
    let rule = ctx.deck.drills.npth_to_copper;
    let req_nm = rule.value_nm;
    let cap = ctx.deck.options.max_violations_per_rule;

    let npth: Vec<&DrillFeature> = drills
        .iter()
        .filter(|d| !d.plated && !d.is_backdrill && d.copper_span != (0, 0))
        .collect();

    if req_nm <= 0 || npth.is_empty() || ctx.copper_layers.is_empty() {
        return Ok(RuleResult {
            rule_id: DrcRuleId::Drc015NpthToCopper,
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
            let mut candidates: Vec<usize> = Vec::new();

            'drills: for (i, drill) in npth.iter().enumerate() {
                if i & 63 == 0 {
                    check_cancelled(ctx.cancel)?;
                }
                if !drill.spans_copper(cu_layer.copper_layer_index) {
                    continue;
                }

                let query = bbox_to_aabb(bbox_expanded(drill.bbox, req_nm));
                candidates.clear();
                for hit in cu_layer.tree.locate_in_envelope_intersecting(&query) {
                    candidates.push(hit.idx);
                }
                if candidates.is_empty() {
                    continue;
                }
                candidates.sort_unstable();

                for &idx in &candidates {
                    let entry = &cu_layer.polys[idx];
                    let (wall_dist, pt_wall, pt_cu, overlapping) =
                        drill_to_polygon_witness(drill, &entry.polygon);
                    if wall_dist < req_nm {
                        let mut affected_features = vec![(drill.layer_idx, drill.prim_idx)];
                        if let Some(cu_prim) = entry.source_prim {
                            affected_features.push((cu_layer.layer_idx, cu_prim));
                        }
                        let detail = if overlapping {
                            format!(
                                "Non-plated hole intersects or touches copper on {}",
                                cu_layer.name
                            )
                        } else {
                            format!(
                                "Non-plated hole clearance to copper is below minimum on {}",
                                cu_layer.name
                            )
                        };
                        let pushed = push_violation(
                            &mut out,
                            &mut capped,
                            cap,
                            DrcViolation::new(
                                DrcRuleId::Drc015NpthToCopper,
                                DrcCategory::Drills,
                                rule.severity,
                                format!("NPTH to copper on {}", cu_layer.name),
                                detail,
                                Some(wall_dist),
                                Some(req_nm),
                                Some(cu_layer.layer_idx),
                                midpoint_nm(pt_wall, pt_cu),
                                Some((pt_wall, pt_cu)),
                                affected_features,
                            )
                            .with_nets(ctx.net_label(entry.net_id), None),
                        );
                        if !pushed {
                            break 'drills;
                        }
                    }
                }
            }
            Ok((out, capped))
        })
        .collect::<Result<Vec<_>, DrcError>>()?;

    Ok(finalize_rule_result(
        DrcRuleId::Drc015NpthToCopper,
        per_layer,
        cap,
    ))
}

// ---------------------------------------------------------------------------
// DRC016: Drill-to-drill wall clearance
// ---------------------------------------------------------------------------

pub(super) fn check_drill_to_drill(
    ctx: &DrcContext<'_>,
    drills: &[DrillFeature],
) -> Result<RuleResult, DrcError> {
    let rule = ctx.deck.drills.drill_to_drill;
    let req_nm = rule.value_nm;
    let cap = ctx.deck.options.max_violations_per_rule;

    if req_nm <= 0 || drills.len() < 2 {
        return Ok(RuleResult {
            rule_id: DrcRuleId::Drc016DrillToDrill,
            violations: Vec::new(),
            capped: false,
        });
    }

    let has_copper = !ctx.all_copper_indices.is_empty();
    let tree: RTree<IndexedBox> = RTree::bulk_load(
        drills
            .iter()
            .enumerate()
            .map(|(i, d)| IndexedBox::new(d.bbox, i))
            .collect(),
    );

    let mut violations = Vec::new();
    let mut capped = false;
    let mut candidates: Vec<usize> = Vec::new();

    'outer: for (i, da) in drills.iter().enumerate() {
        if i & 63 == 0 {
            check_cancelled(ctx.cancel)?;
        }
        let query = bbox_to_aabb(bbox_expanded(da.bbox, req_nm));
        candidates.clear();
        for hit in tree.locate_in_envelope_intersecting(&query) {
            if hit.idx > i {
                candidates.push(hit.idx);
            }
        }
        candidates.sort_unstable();

        for &j in &candidates {
            let db = &drills[j];

            if da.is_backdrill != db.is_backdrill {
                let (bd, host) = if da.is_backdrill { (da, db) } else { (db, da) };
                if backdrill_matches_drill(
                    bd.center,
                    bd.radius_nm,
                    bd.bbox,
                    host.center,
                    host.radius_nm,
                    host.bbox,
                    host.is_slot,
                ) {
                    continue;
                }
            }

            if has_copper {
                let (Some((a0, a1)), Some((b0, b1))) = (da.overlap_span(), db.overlap_span())
                else {
                    continue;
                };
                if a0 > b1 || b0 > a1 {
                    continue;
                }
            }

            let (wall_dist, pt_a, pt_b, overlapping) = drill_to_drill_witness(da, db);
            if wall_dist < req_nm {
                let detail = if overlapping {
                    "Adjacent drill holes touch or overlap".to_owned()
                } else {
                    "Drill wall-to-wall clearance is below minimum".to_owned()
                };
                let pushed = push_violation(
                    &mut violations,
                    &mut capped,
                    cap,
                    DrcViolation::new(
                        DrcRuleId::Drc016DrillToDrill,
                        DrcCategory::Drills,
                        rule.severity,
                        format!("Drill-to-drill clearance on {}", da.layer_name),
                        detail,
                        Some(wall_dist),
                        Some(req_nm),
                        Some(da.layer_idx),
                        midpoint_nm(pt_a, pt_b),
                        Some((pt_a, pt_b)),
                        vec![(da.layer_idx, da.prim_idx), (db.layer_idx, db.prim_idx)],
                    )
                    .with_nets(ctx.net_label(da.net_id), ctx.net_label(db.net_id)),
                );
                if !pushed {
                    break 'outer;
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
        rule_id: DrcRuleId::Drc016DrillToDrill,
        violations,
        capped,
    })
}

// ---------------------------------------------------------------------------
// DRC017: Drill wall to board edge / cutouts
// ---------------------------------------------------------------------------

pub(super) fn check_drill_to_board_edge(
    ctx: &DrcContext<'_>,
    drills: &[DrillFeature],
) -> Result<RuleResult, DrcError> {
    let rule = ctx.deck.drills.drill_to_board_edge;
    let req_nm = rule.value_nm;
    let cap = ctx.deck.options.max_violations_per_rule;

    let outer = ctx.outer_profile.as_deref().filter(|r| r.len() >= 3);
    let cutouts: Vec<(&[PointNm], BBoxNm)> = ctx
        .cutouts
        .iter()
        .filter_map(|ring| {
            if ring.len() < 3 {
                return None;
            }
            ring_to_bbox(ring).map(|bb| (ring.as_slice(), bb))
        })
        .collect();

    if req_nm <= 0 || drills.is_empty() || (outer.is_none() && cutouts.is_empty()) {
        return Ok(RuleResult {
            rule_id: DrcRuleId::Drc017DrillToBoardEdge,
            violations: Vec::new(),
            capped: false,
        });
    }

    let outer_seg_tree: Option<RTree<IndexedBox>> = outer.map(|ring| {
        let boxes: Vec<IndexedBox> = (0..ring.len())
            .map(|i| {
                let a = ring[i];
                let b = ring[(i + 1) % ring.len()];
                IndexedBox::new(BBoxNm::from_point(a).expand_point(b), i)
            })
            .collect();
        RTree::bulk_load(boxes)
    });

    let mut violations = Vec::new();
    let mut capped = false;

    for (i, drill) in drills.iter().enumerate() {
        if i & 63 == 0 {
            check_cancelled(ctx.cancel)?;
        }

        let mut worst: Option<(i64, PointNm, PointNm, bool, bool)> = None;

        if let Some(outer_ring) = outer {
            let query = bbox_to_aabb(bbox_expanded(drill.bbox, req_nm));
            let near_edge = outer_seg_tree
                .as_ref()
                .is_some_and(|t| t.locate_in_envelope_intersecting(&query).next().is_some());
            let outside_board = !point_in_ring(drill.center, outer_ring);
            if near_edge || outside_board {
                let (d, pt_wall, pt_edge, hit) = drill_to_ring_witness(drill, outer_ring, true);
                if d < req_nm {
                    worst = Some((d, pt_wall, pt_edge, hit, false));
                }
            }
        }

        for &(cut_ring, cut_bbox) in &cutouts {
            if bbox_axis_distance_nm(drill.bbox, cut_bbox) > req_nm {
                continue;
            }
            let (d, pt_wall, pt_edge, hit) = drill_to_ring_witness(drill, cut_ring, false);
            if d < req_nm && worst.is_none_or(|(bd, _, _, _, _)| d < bd) {
                worst = Some((d, pt_wall, pt_edge, hit, true));
            }
        }

        if let Some((wall_dist, pt_wall, pt_edge, overlapping, is_cutout)) = worst {
            let edge_kind = if is_cutout {
                "internal cutout"
            } else {
                "board edge"
            };
            let detail = if overlapping {
                format!(
                    "Drill hole crosses or touches {} on {}",
                    edge_kind, drill.layer_name
                )
            } else {
                format!(
                    "Drill wall clearance to {} is below minimum on {}",
                    edge_kind, drill.layer_name
                )
            };
            let pushed = push_violation(
                &mut violations,
                &mut capped,
                cap,
                DrcViolation::new(
                    DrcRuleId::Drc017DrillToBoardEdge,
                    DrcCategory::Drills,
                    rule.severity,
                    format!("Drill to {} on {}", edge_kind, drill.layer_name),
                    detail,
                    Some(wall_dist),
                    Some(req_nm),
                    Some(drill.layer_idx),
                    midpoint_nm(pt_wall, pt_edge),
                    Some((pt_wall, pt_edge)),
                    vec![(drill.layer_idx, drill.prim_idx)],
                ),
            );
            if !pushed {
                break;
            }
        }
    }

    sort_violations(&mut violations);
    if cap > 0 && violations.len() > cap {
        violations.truncate(cap);
        capped = true;
    }

    Ok(RuleResult {
        rule_id: DrcRuleId::Drc017DrillToBoardEdge,
        violations,
        capped,
    })
}

// ---------------------------------------------------------------------------
// DRC018: Backdrill bore to non-net copper clearance
// ---------------------------------------------------------------------------

pub(super) fn check_backdrill_to_copper(
    ctx: &DrcContext<'_>,
    drills: &[DrillFeature],
) -> Result<RuleResult, DrcError> {
    let rule = ctx.deck.drills.backdrill_to_copper;
    let req_nm = rule.value_nm;
    let cap = ctx.deck.options.max_violations_per_rule;
    let same_net_filtering = ctx.deck.options.same_net_filtering;
    let arc_tol = ctx.arc_tol_nm();

    let backdrills: Vec<&DrillFeature> = drills
        .iter()
        .filter(|d| d.is_backdrill && d.copper_span != (0, 0))
        .collect();

    if req_nm <= 0 || backdrills.is_empty() || ctx.copper_layers.is_empty() {
        return Ok(RuleResult {
            rule_id: DrcRuleId::Drc018BackdrillToCopper,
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
            let mut candidates: Vec<usize> = Vec::new();

            'bd_loop: for (i, bd) in backdrills.iter().enumerate() {
                if i & 63 == 0 {
                    check_cancelled(ctx.cancel)?;
                }
                let (from, to) = bd.copper_span;
                if cu_layer.copper_layer_index < from || cu_layer.copper_layer_index > to {
                    continue;
                }

                let query = bbox_to_aabb(bbox_expanded(bd.bbox, req_nm));
                candidates.clear();
                for hit in cu_layer.tree.locate_in_envelope_intersecting(&query) {
                    candidates.push(hit.idx);
                }
                if candidates.is_empty() {
                    continue;
                }
                candidates.sort_unstable();

                let bore_reach = i128::from(bd.radius_nm.saturating_add(arc_tol));
                let bore_reach_sq = bore_reach * bore_reach;

                for &idx in &candidates {
                    let entry = &cu_layer.polys[idx];

                    if same_net_filtering
                        && let (Some(hn), Some(cn)) = (bd.net_id, entry.net_id)
                        && hn == cn
                    {
                        continue;
                    }

                    if !bd.is_slot
                        && entry
                            .polygon
                            .outer
                            .iter()
                            .all(|&pt| pt.dist_sq(bd.center) <= bore_reach_sq)
                    {
                        continue;
                    }

                    let (wall_dist, pt_wall, pt_cu, overlapping) =
                        drill_to_polygon_witness(bd, &entry.polygon);
                    if wall_dist < req_nm {
                        let mut affected_features = vec![(bd.layer_idx, bd.prim_idx)];
                        if let Some(cu_prim) = entry.source_prim {
                            affected_features.push((cu_layer.layer_idx, cu_prim));
                        }
                        let detail = if overlapping {
                            format!(
                                "Backdrill bore intersects adjacent copper on {}",
                                cu_layer.name
                            )
                        } else {
                            format!(
                                "Backdrill bore clearance to adjacent copper is below minimum on {}",
                                cu_layer.name
                            )
                        };
                        let pushed = push_violation(
                            &mut out,
                            &mut capped,
                            cap,
                            DrcViolation::new(
                                DrcRuleId::Drc018BackdrillToCopper,
                                DrcCategory::Drills,
                                rule.severity,
                                format!("Backdrill to copper on {}", cu_layer.name),
                                detail,
                                Some(wall_dist),
                                Some(req_nm),
                                Some(cu_layer.layer_idx),
                                midpoint_nm(pt_wall, pt_cu),
                                Some((pt_wall, pt_cu)),
                                affected_features,
                            )
                            .with_nets(ctx.net_label(bd.net_id), ctx.net_label(entry.net_id)),
                        );
                        if !pushed {
                            break 'bd_loop;
                        }
                    }
                }
            }
            Ok((out, capped))
        })
        .collect::<Result<Vec<_>, DrcError>>()?;

    Ok(finalize_rule_result(
        DrcRuleId::Drc018BackdrillToCopper,
        per_layer,
        cap,
    ))
}
