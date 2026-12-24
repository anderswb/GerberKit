//! Copper clearance and board/profile DRC checks (`DRC001`–`DRC003`, `DRC040`–`DRC041`).

use pcb_geom::{linearize_contour, point_in_ring};
use pcb_ir::{
    ApertureTransform, BBoxNm, Contour, ContourSegment, Layer, LayerRole, PointNm, Polarity,
    Primitive, PrimitiveKind,
};
use rayon::prelude::*;
use rstar::RTree;

use crate::drc::{
    DrcContext, DrcError, DrcRuleId, DrcViolation, IndexedBox, ProgressTracker, RuleResult,
    bbox_axis_distance_nm, bbox_expanded, bbox_to_aabb, check_cancelled, midpoint_nm,
    polygon_to_polygon_witness_within, polygon_to_polyline_witness_within, push_violation,
    ring_to_bbox, segment_to_polygon_witness, segment_to_segment_exact, sort_violations,
};
use crate::rules::DrcCategory;

/// Maximum recursion depth when expanding `%AB%` / `%SR%` blocks on V-Score layers.
const MAX_BLOCK_DEPTH: usize = 16;

/// Evaluate all enabled copper and board/profile rules (`DRC001`, `DRC002`, `DRC003`,
/// `DRC040`, `DRC041`).
pub(crate) fn check_copper_and_board(
    ctx: &DrcContext<'_>,
    progress: &ProgressTracker<'_>,
) -> Result<Vec<RuleResult>, DrcError> {
    let mut results = Vec::new();

    if ctx.deck.copper.min_clearance.enabled {
        check_cancelled(ctx.cancel)?;
        results.push(check_copper_clearance(ctx)?);
        progress.complete_check("Checked copper clearance");
    }

    if ctx.deck.copper.to_board_edge.enabled {
        check_cancelled(ctx.cancel)?;
        results.push(check_copper_to_board_edge(ctx)?);
        progress.complete_check("Checked copper to board edge");
    }

    if ctx.deck.copper.to_cutout.enabled {
        check_cancelled(ctx.cancel)?;
        results.push(check_copper_to_cutout(ctx)?);
        progress.complete_check("Checked copper to cutouts");
    }

    if ctx.deck.board.min_slot_width.enabled {
        check_cancelled(ctx.cancel)?;
        results.push(check_min_slot_width(ctx)?);
        progress.complete_check("Checked minimum slot width");
    }

    if ctx.deck.board.copper_to_vscore.enabled
        && ctx
            .board
            .layers
            .iter()
            .any(|l| matches!(l.role, LayerRole::VScore { .. }))
    {
        check_cancelled(ctx.cancel)?;
        results.push(check_copper_to_vscore(ctx)?);
        progress.complete_check("Checked copper to V-Score");
    }

    Ok(results)
}

/// Merge per-layer violation buckets deterministically and enforce the per-rule cap.
fn finalize_rule_result(
    rule_id: DrcRuleId,
    per_layer: Vec<(Vec<DrcViolation>, bool)>,
    cap: usize,
) -> RuleResult {
    let mut violations = Vec::new();
    let mut capped = false;
    for (layer_viols, layer_capped) in per_layer {
        capped |= layer_capped;
        violations.extend(layer_viols);
    }
    sort_violations(&mut violations);
    if cap > 0 && violations.len() > cap {
        violations.truncate(cap);
        capped = true;
    }
    RuleResult {
        rule_id,
        violations,
        capped,
    }
}

// ---------------------------------------------------------------------------
// DRC001: Copper-to-copper clearance
// ---------------------------------------------------------------------------

fn check_copper_clearance(ctx: &DrcContext<'_>) -> Result<RuleResult, DrcError> {
    let rule = ctx.deck.copper.min_clearance;
    let cap = ctx.deck.options.max_violations_per_rule;
    let same_net_filtering = ctx.deck.options.same_net_filtering;

    let per_layer: Vec<(Vec<DrcViolation>, bool)> = ctx
        .copper_layers
        .par_iter()
        .map(|layer| {
            check_cancelled(ctx.cancel)?;
            let req_nm = rule.effective_nm(layer.is_inner);
            if req_nm <= 0 || layer.polys.len() < 2 {
                return Ok((Vec::new(), false));
            }

            let mut out = Vec::new();
            let mut capped = false;
            let mut candidates: Vec<usize> = Vec::new();

            'outer: for (i, entry_a) in layer.polys.iter().enumerate() {
                if i & 63 == 0 {
                    check_cancelled(ctx.cancel)?;
                }
                let query = bbox_to_aabb(bbox_expanded(entry_a.bbox, req_nm));
                candidates.clear();
                for hit in layer.tree.locate_in_envelope_intersecting(&query) {
                    if hit.idx > i {
                        candidates.push(hit.idx);
                    }
                }
                candidates.sort_unstable();

                for &j in &candidates {
                    let entry_b = &layer.polys[j];
                    if same_net_filtering
                        && let (Some(na), Some(nb)) = (entry_a.net_id, entry_b.net_id)
                        && na == nb
                    {
                        continue;
                    }
                    let Some((dist_nm, pt_a, pt_b, overlapping)) =
                        polygon_to_polygon_witness_within(
                            &entry_a.polygon,
                            entry_a.bbox,
                            &entry_b.polygon,
                            entry_b.bbox,
                            req_nm,
                        )
                    else {
                        continue;
                    };
                    if dist_nm < req_nm {
                        let mut affected_features = Vec::new();
                        if let Some(pa) = entry_a.source_prim {
                            affected_features.push((layer.layer_idx, pa));
                        }
                        if let Some(pb) = entry_b.source_prim
                            && Some(pb) != entry_a.source_prim
                        {
                            affected_features.push((layer.layer_idx, pb));
                        }
                        let detail = if overlapping {
                            format!("Distinct copper islands touch or overlap on {}", layer.name)
                        } else {
                            format!(
                                "Copper-to-copper clearance is below the {} minimum on {}",
                                if layer.is_inner { "inner" } else { "outer" },
                                layer.name
                            )
                        };
                        let pushed = push_violation(
                            &mut out,
                            &mut capped,
                            cap,
                            DrcViolation {
                                rule_id: DrcRuleId::Drc001CopperClearance,
                                category: DrcCategory::Copper,
                                severity: rule.severity,
                                title: format!("Copper clearance on {}", layer.name),
                                detail,
                                measured_nm: Some(dist_nm),
                                required_nm: Some(req_nm),
                                layer_idx: Some(layer.layer_idx),
                                location_nm: midpoint_nm(pt_a, pt_b),
                                witness_segment_nm: Some((pt_a, pt_b)),
                                affected_features,
                            },
                        );
                        if !pushed {
                            break 'outer;
                        }
                    }
                }
            }
            Ok((out, capped))
        })
        .collect::<Result<Vec<_>, DrcError>>()?;

    Ok(finalize_rule_result(
        DrcRuleId::Drc001CopperClearance,
        per_layer,
        cap,
    ))
}

// ---------------------------------------------------------------------------
// DRC002: Copper to outer board edge
// ---------------------------------------------------------------------------

fn check_copper_to_board_edge(ctx: &DrcContext<'_>) -> Result<RuleResult, DrcError> {
    let rule = ctx.deck.copper.to_board_edge;
    let cap = ctx.deck.options.max_violations_per_rule;

    let Some(outer) = ctx.outer_profile.as_deref() else {
        return Ok(RuleResult {
            rule_id: DrcRuleId::Drc002CopperToBoardEdge,
            violations: Vec::new(),
            capped: false,
        });
    };
    if outer.len() < 3 {
        return Ok(RuleResult {
            rule_id: DrcRuleId::Drc002CopperToBoardEdge,
            violations: Vec::new(),
            capped: false,
        });
    }

    // Build segment R-tree on the outer contour for fast rejection of interior copper.
    let seg_boxes: Vec<IndexedBox> = (0..outer.len())
        .map(|i| {
            let a = outer[i];
            let b = outer[(i + 1) % outer.len()];
            IndexedBox::new(BBoxNm::from_point(a).expand_point(b), i)
        })
        .collect();
    let seg_tree = RTree::bulk_load(seg_boxes);

    let per_layer: Vec<(Vec<DrcViolation>, bool)> = ctx
        .copper_layers
        .par_iter()
        .map(|layer| {
            check_cancelled(ctx.cancel)?;
            let req_nm = rule.effective_nm(layer.is_inner);
            if req_nm <= 0 || layer.polys.is_empty() {
                return Ok((Vec::new(), false));
            }

            let mut out = Vec::new();
            let mut capped = false;

            for (i, entry) in layer.polys.iter().enumerate() {
                if i & 63 == 0 {
                    check_cancelled(ctx.cancel)?;
                }
                let query = bbox_to_aabb(bbox_expanded(entry.bbox, req_nm));
                if seg_tree
                    .locate_in_envelope_intersecting(&query)
                    .next()
                    .is_none()
                {
                    continue;
                }

                let Some((dist_nm, pt_cu, pt_edge, overlapping)) =
                    polygon_to_polyline_witness_within(
                        &entry.polygon,
                        entry.bbox,
                        outer,
                        true,
                        req_nm,
                    )
                else {
                    continue;
                };

                if dist_nm < req_nm {
                    let affected_features = entry
                        .source_prim
                        .map_or_else(Vec::new, |p| vec![(layer.layer_idx, p)]);
                    let detail = if overlapping {
                        format!("Copper crosses or touches the board edge on {}", layer.name)
                    } else {
                        format!(
                            "Copper clearance to outer board profile is below minimum on {}",
                            layer.name
                        )
                    };
                    let pushed = push_violation(
                        &mut out,
                        &mut capped,
                        cap,
                        DrcViolation {
                            rule_id: DrcRuleId::Drc002CopperToBoardEdge,
                            category: DrcCategory::Copper,
                            severity: rule.severity,
                            title: format!("Copper to board edge on {}", layer.name),
                            detail,
                            measured_nm: Some(dist_nm),
                            required_nm: Some(req_nm),
                            layer_idx: Some(layer.layer_idx),
                            location_nm: midpoint_nm(pt_cu, pt_edge),
                            witness_segment_nm: Some((pt_cu, pt_edge)),
                            affected_features,
                        },
                    );
                    if !pushed {
                        break;
                    }
                }
            }
            Ok((out, capped))
        })
        .collect::<Result<Vec<_>, DrcError>>()?;

    Ok(finalize_rule_result(
        DrcRuleId::Drc002CopperToBoardEdge,
        per_layer,
        cap,
    ))
}

// ---------------------------------------------------------------------------
// DRC003: Copper to internal cutouts
// ---------------------------------------------------------------------------

fn check_copper_to_cutout(ctx: &DrcContext<'_>) -> Result<RuleResult, DrcError> {
    let rule = ctx.deck.copper.to_cutout;
    let cap = ctx.deck.options.max_violations_per_rule;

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

    if cutouts.is_empty() {
        return Ok(RuleResult {
            rule_id: DrcRuleId::Drc003CopperToCutout,
            violations: Vec::new(),
            capped: false,
        });
    }

    let per_layer: Vec<(Vec<DrcViolation>, bool)> = ctx
        .copper_layers
        .par_iter()
        .map(|layer| {
            check_cancelled(ctx.cancel)?;
            let req_nm = rule.effective_nm(layer.is_inner);
            if req_nm <= 0 || layer.polys.is_empty() {
                return Ok((Vec::new(), false));
            }

            let mut out = Vec::new();
            let mut capped = false;
            let mut candidates: Vec<usize> = Vec::new();

            'cutout_loop: for &(cutout_ring, cutout_bbox) in &cutouts {
                check_cancelled(ctx.cancel)?;
                let query = bbox_to_aabb(bbox_expanded(cutout_bbox, req_nm));
                candidates.clear();
                for hit in layer.tree.locate_in_envelope_intersecting(&query) {
                    candidates.push(hit.idx);
                }
                candidates.sort_unstable();

                for &poly_idx in &candidates {
                    let entry = &layer.polys[poly_idx];

                    // Check copper completely inside the milled cutout first.
                    let witness = if let Some(&p0) = entry.polygon.outer.first()
                        && cutout_bbox.contains_point(p0)
                        && point_in_ring(p0, cutout_ring)
                    {
                        Some((0, p0, p0, true))
                    } else {
                        polygon_to_polyline_witness_within(
                            &entry.polygon,
                            entry.bbox,
                            cutout_ring,
                            true,
                            req_nm,
                        )
                    };

                    let Some((dist_nm, pt_cu, pt_cut, overlapping)) = witness else {
                        continue;
                    };
                    if dist_nm < req_nm {
                        let affected_features = entry
                            .source_prim
                            .map_or_else(Vec::new, |p| vec![(layer.layer_idx, p)]);
                        let detail = if overlapping {
                            format!(
                                "Copper intersects or lies inside an internal cutout on {}",
                                layer.name
                            )
                        } else {
                            format!(
                                "Copper clearance to internal cutout is below minimum on {}",
                                layer.name
                            )
                        };
                        let pushed = push_violation(
                            &mut out,
                            &mut capped,
                            cap,
                            DrcViolation {
                                rule_id: DrcRuleId::Drc003CopperToCutout,
                                category: DrcCategory::Copper,
                                severity: rule.severity,
                                title: format!("Copper to cutout on {}", layer.name),
                                detail,
                                measured_nm: Some(dist_nm),
                                required_nm: Some(req_nm),
                                layer_idx: Some(layer.layer_idx),
                                location_nm: midpoint_nm(pt_cu, pt_cut),
                                witness_segment_nm: Some((pt_cu, pt_cut)),
                                affected_features,
                            },
                        );
                        if !pushed {
                            break 'cutout_loop;
                        }
                    }
                }
            }

            Ok((out, capped))
        })
        .collect::<Result<Vec<_>, DrcError>>()?;

    Ok(finalize_rule_result(
        DrcRuleId::Drc003CopperToCutout,
        per_layer,
        cap,
    ))
}

// ---------------------------------------------------------------------------
// DRC040: Minimum milled slot & internal cutout width
// ---------------------------------------------------------------------------

fn check_min_slot_width(ctx: &DrcContext<'_>) -> Result<RuleResult, DrcError> {
    let rule = ctx.deck.board.min_slot_width;
    let req_nm = rule.value_nm;
    let cap = ctx.deck.options.max_violations_per_rule;

    if req_nm <= 0 {
        return Ok(RuleResult {
            rule_id: DrcRuleId::Drc040MinSlotWidth,
            violations: Vec::new(),
            capped: false,
        });
    }

    let mut violations = Vec::new();
    let mut capped = false;

    // 1. Check DrillSlot primitives on drill/rout layers.
    'layers: for (layer_idx, layer) in ctx.board.layers.iter().enumerate() {
        if !matches!(layer.role, LayerRole::Drill { .. }) {
            continue;
        }
        check_cancelled(ctx.cancel)?;
        for (prim_idx, prim) in layer.primitives.iter().enumerate() {
            let PrimitiveKind::DrillSlot { path, width_nm, .. } = &prim.kind else {
                continue;
            };
            if *width_nm < req_nm {
                let (loc, witness) = slot_width_witness(path, *width_nm);
                let pushed = push_violation(
                    &mut violations,
                    &mut capped,
                    cap,
                    DrcViolation {
                        rule_id: DrcRuleId::Drc040MinSlotWidth,
                        category: DrcCategory::Board,
                        severity: rule.severity,
                        title: format!("Narrow milled slot on {}", layer.name),
                        detail: format!(
                            "Drilled/routed slot width is below minimum milling tool width on {}",
                            layer.name
                        ),
                        measured_nm: Some(*width_nm),
                        required_nm: Some(req_nm),
                        layer_idx: Some(layer_idx),
                        location_nm: loc,
                        witness_segment_nm: witness,
                        affected_features: vec![(layer_idx, prim_idx)],
                    },
                );
                if !pushed {
                    break 'layers;
                }
            }
        }
    }

    // 2. Check internal board cutouts.
    let outline_layer_idx = ctx
        .board
        .layers
        .iter()
        .position(|l| matches!(l.role, LayerRole::Cutout | LayerRole::Outline { .. }));

    for (cutout_idx, cutout) in ctx.cutouts.iter().enumerate() {
        check_cancelled(ctx.cancel)?;
        let Some((min_width_nm, pt_a, pt_b)) = cutout_min_width(cutout) else {
            continue;
        };
        if min_width_nm < req_nm {
            let pushed = push_violation(
                &mut violations,
                &mut capped,
                cap,
                DrcViolation {
                    rule_id: DrcRuleId::Drc040MinSlotWidth,
                    category: DrcCategory::Board,
                    severity: rule.severity,
                    title: format!("Narrow internal cutout #{}", cutout_idx + 1),
                    detail: "Internal milled cutout width is below minimum slot width".to_owned(),
                    measured_nm: Some(min_width_nm),
                    required_nm: Some(req_nm),
                    layer_idx: outline_layer_idx,
                    location_nm: midpoint_nm(pt_a, pt_b),
                    witness_segment_nm: Some((pt_a, pt_b)),
                    affected_features: Vec::new(),
                },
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
        rule_id: DrcRuleId::Drc040MinSlotWidth,
        violations,
        capped,
    })
}

/// Compute a representative midpoint and perpendicular width witness segment for a `DrillSlot`.
fn slot_width_witness(
    path: &[ContourSegment],
    width_nm: i64,
) -> (PointNm, Option<(PointNm, PointNm)>) {
    let Some(first) = path.first() else {
        return (PointNm::ZERO, None);
    };
    let (a, b) = match *first {
        ContourSegment::Line { start, end } | ContourSegment::Arc { start, end, .. } => {
            (start, end)
        }
    };
    let mid = midpoint_nm(a, b);
    let dx = (i128::from(b.x) - i128::from(a.x)) as f64;
    let dy = (i128::from(b.y) - i128::from(a.y)) as f64;
    let len = dx.hypot(dy);
    let half_w = (width_nm as f64) * 0.5;
    let (nx, ny) = if len > 1.0 {
        (-dy / len, dx / len)
    } else {
        (1.0, 0.0)
    };
    let p0 = PointNm::new(
        mid.x - (nx * half_w).round() as i64,
        mid.y - (ny * half_w).round() as i64,
    );
    let p1 = PointNm::new(
        mid.x + (nx * half_w).round() as i64,
        mid.y + (ny * half_w).round() as i64,
    );
    (mid, Some((p0, p1)))
}

/// Estimate the minimum width of a closed cutout ring `(width_nm, witness_a, witness_b)`.
///
/// Computes the exact minimum projection breadth across all convex-hull edge normals
/// (exact for axis-aligned and rotated slots, rectangles, ovals, and circles), and for
/// concave cutouts also measures opposing interior walls to catch narrow necks.
fn cutout_min_width(ring: &[PointNm]) -> Option<(i64, PointNm, PointNm)> {
    if ring.len() < 3 {
        return None;
    }
    let bbox = ring_to_bbox(ring)?;
    let w = bbox.width().min(i128::from(i64::MAX)) as i64;
    let h = bbox.height().min(i128::from(i64::MAX)) as i64;
    let c = bbox.center();
    let mut best = if w <= h {
        (
            w,
            PointNm::new(bbox.min.x, c.y),
            PointNm::new(bbox.max.x, c.y),
        )
    } else {
        (
            h,
            PointNm::new(c.x, bbox.min.y),
            PointNm::new(c.x, bbox.max.y),
        )
    };

    // 1. Minimum breadth across convex-hull edge normals (handles arbitrary rotation).
    let hull = convex_hull(ring);
    if hull.len() >= 3 {
        let m = hull.len();
        for i in 0..m {
            let a = hull[i];
            let b = hull[(i + 1) % m];
            let ex = (i128::from(b.x) - i128::from(a.x)) as f64;
            let ey = (i128::from(b.y) - i128::from(a.y)) as f64;
            let len = ex.hypot(ey);
            if len < 1.0 {
                continue;
            }
            let nx = -ey / len;
            let ny = ex / len;

            let mut min_proj = f64::INFINITY;
            let mut max_proj = f64::NEG_INFINITY;
            let mut max_pt = a;
            for &p in &hull {
                let px = (i128::from(p.x) - i128::from(a.x)) as f64;
                let py = (i128::from(p.y) - i128::from(a.y)) as f64;
                let proj = px * nx + py * ny;
                if proj < min_proj {
                    min_proj = proj;
                }
                if proj > max_proj {
                    max_proj = proj;
                    max_pt = p;
                }
            }
            let breadth = (max_proj - min_proj).max(0.0).floor() as i64;
            if breadth < best.0 {
                // Project `max_pt` back onto the supporting line of edge `a..b`.
                let base_pt = PointNm::new(
                    max_pt.x - (nx * (max_proj - min_proj)).round() as i64,
                    max_pt.y - (ny * (max_proj - min_proj)).round() as i64,
                );
                best = (breadth, base_pt, max_pt);
            }
        }
    }

    // 2. For concave cutouts, check opposing walls (anti-parallel edges) whose interior spans the cutout.
    if hull.len() < ring.len() && ring.len() <= 256 {
        let n = ring.len();
        let dirs: Vec<(f64, f64)> = (0..n)
            .map(|i| {
                let a = ring[i];
                let b = ring[(i + 1) % n];
                let dx = (i128::from(b.x) - i128::from(a.x)) as f64;
                let dy = (i128::from(b.y) - i128::from(a.y)) as f64;
                let len = dx.hypot(dy);
                if len > 1.0 {
                    (dx / len, dy / len)
                } else {
                    (0.0, 0.0)
                }
            })
            .collect();

        for i in 0..n {
            let (di_x, di_y) = dirs[i];
            if di_x == 0.0 && di_y == 0.0 {
                continue;
            }
            let a0 = ring[i];
            let a1 = ring[(i + 1) % n];
            let ab = BBoxNm::from_point(a0).expand_point(a1);
            for j in (i + 2)..n {
                if i == 0 && j == n - 1 {
                    continue;
                }
                let (dj_x, dj_y) = dirs[j];
                // Require roughly opposing wall directions so adjacent curved chords are ignored.
                if di_x * dj_x + di_y * dj_y > -0.5 {
                    continue;
                }
                let b0 = ring[j];
                let b1 = ring[(j + 1) % n];
                if bbox_axis_distance_nm(ab, BBoxNm::from_point(b0).expand_point(b1)) >= best.0 {
                    continue;
                }
                let (d, pa, pb, hit) = segment_to_segment_exact(a0, a1, b0, b1);
                if hit || d >= best.0 {
                    continue;
                }
                let mid = midpoint_nm(pa, pb);
                if point_in_ring(mid, ring) {
                    best = (d, pa, pb);
                }
            }
        }
    }

    Some(best)
}

/// Andrew's monotone-chain 2D convex hull using exact `i128` cross products.
fn convex_hull(points: &[PointNm]) -> Vec<PointNm> {
    let mut pts: Vec<PointNm> = points.to_vec();
    pts.sort_unstable_by_key(|p| (p.x, p.y));
    pts.dedup();
    if pts.len() < 3 {
        return pts;
    }

    let cross = |o: PointNm, a: PointNm, b: PointNm| -> i128 {
        (i128::from(a.x) - i128::from(o.x)) * (i128::from(b.y) - i128::from(o.y))
            - (i128::from(a.y) - i128::from(o.y)) * (i128::from(b.x) - i128::from(o.x))
    };

    let mut lower: Vec<PointNm> = Vec::with_capacity(pts.len());
    for &p in &pts {
        while lower.len() >= 2 && cross(lower[lower.len() - 2], lower[lower.len() - 1], p) <= 0 {
            lower.pop();
        }
        lower.push(p);
    }

    let mut upper: Vec<PointNm> = Vec::with_capacity(pts.len());
    for &p in pts.iter().rev() {
        while upper.len() >= 2 && cross(upper[upper.len() - 2], upper[upper.len() - 1], p) <= 0 {
            upper.pop();
        }
        upper.push(p);
    }

    lower.pop();
    upper.pop();
    lower.extend(upper);
    lower
}

// ---------------------------------------------------------------------------
// DRC041: Copper to V-Score line clearance
// ---------------------------------------------------------------------------

struct VScoreSegment {
    a: PointNm,
    b: PointNm,
    bbox: BBoxNm,
    layer_idx: usize,
    prim_idx: usize,
}

fn check_copper_to_vscore(ctx: &DrcContext<'_>) -> Result<RuleResult, DrcError> {
    let rule = ctx.deck.board.copper_to_vscore;
    let req_nm = rule.value_nm;
    let cap = ctx.deck.options.max_violations_per_rule;
    let arc_tol = ctx.arc_tol_nm();

    if req_nm <= 0 {
        return Ok(RuleResult {
            rule_id: DrcRuleId::Drc041CopperToVScore,
            violations: Vec::new(),
            capped: false,
        });
    }

    let mut segments: Vec<VScoreSegment> = Vec::new();
    for (layer_idx, layer) in ctx.board.layers.iter().enumerate() {
        if !matches!(layer.role, LayerRole::VScore { .. }) {
            continue;
        }
        check_cancelled(ctx.cancel)?;
        collect_vscore_segments(
            layer,
            layer_idx,
            &layer.primitives,
            PointNm::ZERO,
            ApertureTransform::IDENTITY,
            0,
            arc_tol,
            None,
            &mut segments,
        );
    }

    if segments.is_empty() {
        return Ok(RuleResult {
            rule_id: DrcRuleId::Drc041CopperToVScore,
            violations: Vec::new(),
            capped: false,
        });
    }

    let seg_tree: RTree<IndexedBox> = RTree::bulk_load(
        segments
            .iter()
            .enumerate()
            .map(|(i, s)| IndexedBox::new(s.bbox, i))
            .collect(),
    );

    let per_layer: Vec<(Vec<DrcViolation>, bool)> = ctx
        .copper_layers
        .par_iter()
        .map(|layer| {
            check_cancelled(ctx.cancel)?;
            if layer.polys.is_empty() {
                return Ok((Vec::new(), false));
            }

            let mut out = Vec::new();
            let mut capped = false;
            let mut seg_candidates: Vec<usize> = Vec::new();

            for (i, entry) in layer.polys.iter().enumerate() {
                if i & 63 == 0 {
                    check_cancelled(ctx.cancel)?;
                }
                let query = bbox_to_aabb(bbox_expanded(entry.bbox, req_nm));
                seg_candidates.clear();
                for hit in seg_tree.locate_in_envelope_intersecting(&query) {
                    seg_candidates.push(hit.idx);
                }
                if seg_candidates.is_empty() {
                    continue;
                }
                seg_candidates.sort_unstable();

                // Report the single worst V-Score proximity per copper island on this layer.
                let mut worst: Option<(i64, PointNm, PointNm, bool, usize, usize)> = None;
                for &seg_idx in &seg_candidates {
                    let seg = &segments[seg_idx];
                    if let Some((bd, _, _, _, _, _)) = worst
                        && bbox_axis_distance_nm(entry.bbox, seg.bbox) >= bd
                    {
                        continue;
                    }
                    let (d, pt_seg, pt_cu, hit) =
                        segment_to_polygon_witness(seg.a, seg.b, &entry.polygon);
                    if d < req_nm && worst.is_none_or(|(bd, _, _, _, _, _)| d < bd) {
                        worst = Some((d, pt_cu, pt_seg, hit, seg.layer_idx, seg.prim_idx));
                        if d == 0 {
                            break;
                        }
                    }
                }

                if let Some((dist_nm, pt_cu, pt_seg, overlapping, vs_layer_idx, vs_prim_idx)) =
                    worst
                {
                    let mut affected_features = Vec::new();
                    if let Some(cu_prim) = entry.source_prim {
                        affected_features.push((layer.layer_idx, cu_prim));
                    }
                    affected_features.push((vs_layer_idx, vs_prim_idx));
                    let detail = if overlapping {
                        format!("Copper crosses a V-Score line on {}", layer.name)
                    } else {
                        format!(
                            "Copper clearance to V-Score line is below minimum on {}",
                            layer.name
                        )
                    };
                    let pushed = push_violation(
                        &mut out,
                        &mut capped,
                        cap,
                        DrcViolation {
                            rule_id: DrcRuleId::Drc041CopperToVScore,
                            category: DrcCategory::Board,
                            severity: rule.severity,
                            title: format!("Copper to V-Score on {}", layer.name),
                            detail,
                            measured_nm: Some(dist_nm),
                            required_nm: Some(req_nm),
                            layer_idx: Some(layer.layer_idx),
                            location_nm: midpoint_nm(pt_cu, pt_seg),
                            witness_segment_nm: Some((pt_cu, pt_seg)),
                            affected_features,
                        },
                    );
                    if !pushed {
                        break;
                    }
                }
            }
            Ok((out, capped))
        })
        .collect::<Result<Vec<_>, DrcError>>()?;

    Ok(finalize_rule_result(
        DrcRuleId::Drc041CopperToVScore,
        per_layer,
        cap,
    ))
}

#[allow(clippy::too_many_arguments)]
fn collect_vscore_segments(
    layer: &Layer,
    layer_idx: usize,
    primitives: &[Primitive],
    offset: PointNm,
    transform: ApertureTransform,
    depth: usize,
    arc_tol: i64,
    parent_prim_idx: Option<usize>,
    out: &mut Vec<VScoreSegment>,
) {
    if depth > MAX_BLOCK_DEPTH {
        return;
    }
    let xform_pt = |p: PointNm| -> PointNm {
        let lp = transform.apply_point(p);
        PointNm::new(lp.x.saturating_add(offset.x), lp.y.saturating_add(offset.y))
    };
    let push_seg = |a: PointNm, b: PointNm, prim_idx: usize, out: &mut Vec<VScoreSegment>| {
        if a != b {
            out.push(VScoreSegment {
                a,
                b,
                bbox: BBoxNm::from_point(a).expand_point(b),
                layer_idx,
                prim_idx,
            });
        }
    };

    for (i, prim) in primitives.iter().enumerate() {
        if prim.polarity == Polarity::Clear {
            continue;
        }
        let prim_idx = parent_prim_idx.unwrap_or(i);
        match &prim.kind {
            PrimitiveKind::TraceSegment { start, end, .. } => {
                push_seg(xform_pt(*start), xform_pt(*end), prim_idx, out);
            }
            PrimitiveKind::TraceArc {
                start,
                end,
                center,
                clockwise,
                full_circle,
                ..
            } => {
                let contour = Contour {
                    segments: vec![ContourSegment::Arc {
                        start: *start,
                        end: *end,
                        center: *center,
                        clockwise: *clockwise,
                        full_circle: *full_circle,
                    }],
                };
                let pts = linearize_contour(&contour, arc_tol);
                let closed = *full_circle && pts.len() >= 3;
                let seg_count = if closed {
                    pts.len()
                } else {
                    pts.len().saturating_sub(1)
                };
                for k in 0..seg_count {
                    let a = xform_pt(pts[k]);
                    let b = xform_pt(pts[(k + 1) % pts.len()]);
                    push_seg(a, b, prim_idx, out);
                }
            }
            PrimitiveKind::Region { contours } => {
                for contour in contours {
                    let pts = linearize_contour(contour, arc_tol);
                    if pts.len() < 2 {
                        continue;
                    }
                    let seg_count = if pts.len() >= 3 { pts.len() } else { 1 };
                    for k in 0..seg_count {
                        let a = xform_pt(pts[k]);
                        let b = xform_pt(pts[(k + 1) % pts.len()]);
                        push_seg(a, b, prim_idx, out);
                    }
                }
            }
            PrimitiveKind::BlockInstance {
                block_id,
                offset: block_offset,
                transform: block_transform,
                invert_polarity,
            } => {
                if *invert_polarity {
                    continue;
                }
                if let Some(block) = layer.blocks.iter().find(|b| b.id == *block_id) {
                    let combined_offset = xform_pt(*block_offset);
                    let combined_xform = transform.compose(*block_transform);
                    collect_vscore_segments(
                        layer,
                        layer_idx,
                        &block.primitives,
                        combined_offset,
                        combined_xform,
                        depth + 1,
                        arc_tol,
                        Some(prim_idx),
                        out,
                    );
                }
            }
            PrimitiveKind::Flash { .. }
            | PrimitiveKind::DrillHit { .. }
            | PrimitiveKind::DrillSlot { .. } => {}
        }
    }
}
