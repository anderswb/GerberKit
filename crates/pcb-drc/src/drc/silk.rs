//! Silkscreen clearance DRC checks (`DRC030`–`DRC032`).

use pcb_geom::{flatten_layer, point_in_polygon, point_in_ring, polygon_bbox};
use pcb_ir::{BBoxNm, LayerRole, PointNm, PolygonNm, Side};
use rayon::prelude::*;
use rstar::RTree;

use crate::drc::drills::{DrillFeature, collect_drills, drill_to_polygon_witness};
use crate::drc::mask::{
    MaskOpening, SideMaskOpenings, collect_outer_copper_pads, collect_side_mask_openings,
    outer_copper_for_side,
};
use crate::drc::{
    DrcContext, DrcError, DrcRuleId, DrcViolation, IndexedBox, ProgressTracker, RuleResult,
    bbox_expanded, bbox_to_aabb, check_cancelled, midpoint_nm, polygon_to_polygon_witness_within,
    polygon_to_polyline_witness_within, push_violation, ring_to_bbox, sort_violations,
};
use crate::rules::DrcCategory;

struct SilkPoly {
    polygon: PolygonNm,
    bbox: BBoxNm,
}

struct PreparedSilkLayer {
    layer_idx: usize,
    side: Side,
    name: String,
    polys: Vec<SilkPoly>,
    tree: RTree<IndexedBox>,
}

struct PadTarget {
    polygon: PolygonNm,
    bbox: BBoxNm,
    affected: Option<(usize, usize)>,
}

struct SideMaskCache {
    top: Option<SideMaskOpenings>,
    bottom: Option<SideMaskOpenings>,
}

impl SideMaskCache {
    fn get(&self, side: Side) -> Option<&SideMaskOpenings> {
        match side {
            Side::Top => self.top.as_ref(),
            Side::Bottom => self.bottom.as_ref(),
        }
    }
}

/// Evaluate all enabled silkscreen clearance rules (`DRC030`–`DRC032`).
pub(crate) fn check_silk(
    ctx: &DrcContext<'_>,
    progress: &ProgressTracker<'_>,
) -> Result<Vec<RuleResult>, DrcError> {
    let to_pad_enabled = ctx.deck.silkscreen.to_pad.enabled;
    let to_drill_enabled = ctx.deck.silkscreen.to_drill.enabled;
    let to_edge_enabled = ctx.deck.silkscreen.to_board_edge.enabled;

    let mut results = Vec::new();
    if !to_pad_enabled && !to_drill_enabled && !to_edge_enabled {
        return Ok(results);
    }

    let silk_layers = prepare_silk_layers(ctx)?;
    let has_top = silk_layers
        .iter()
        .any(|l| l.side == Side::Top && !l.polys.is_empty());
    let has_bottom = silk_layers
        .iter()
        .any(|l| l.side == Side::Bottom && !l.polys.is_empty());

    let need_masks = (to_pad_enabled || to_drill_enabled) && (has_top || has_bottom);
    let mask_cache = SideMaskCache {
        top: if need_masks && has_top {
            collect_side_mask_openings(ctx, Side::Top)?
        } else {
            None
        },
        bottom: if need_masks && has_bottom {
            collect_side_mask_openings(ctx, Side::Bottom)?
        } else {
            None
        },
    };

    let drills = if (to_pad_enabled || to_drill_enabled) && (has_top || has_bottom) {
        collect_drills(ctx)?
    } else {
        Vec::new()
    };

    if to_pad_enabled {
        check_cancelled(ctx.cancel)?;
        results.push(check_silk_to_pad(ctx, &silk_layers, &mask_cache, &drills)?);
        progress.complete_check("Checked silkscreen to pad clearance");
    }

    if to_drill_enabled {
        check_cancelled(ctx.cancel)?;
        results.push(check_silk_to_drill(
            ctx,
            &silk_layers,
            &mask_cache,
            &drills,
        )?);
        progress.complete_check("Checked silkscreen to drill clearance");
    }

    if to_edge_enabled {
        check_cancelled(ctx.cancel)?;
        results.push(check_silk_to_board_edge(ctx, &silk_layers)?);
        progress.complete_check("Checked silkscreen to board edge");
    }

    Ok(results)
}

fn prepare_silk_layers(ctx: &DrcContext<'_>) -> Result<Vec<PreparedSilkLayer>, DrcError> {
    let arc_tol = ctx.arc_tol_nm();
    let meta: Vec<(usize, Side, String)> = ctx
        .board
        .layers
        .iter()
        .enumerate()
        .filter_map(|(idx, l)| match l.role {
            LayerRole::Silkscreen { side, .. } => Some((idx, side, l.name.clone())),
            _ => None,
        })
        .collect();

    meta.into_par_iter()
        .map(|(layer_idx, side, name)| {
            check_cancelled(ctx.cancel)?;
            let layer = &ctx.board.layers[layer_idx];
            let flattened = flatten_layer(
                layer,
                ctx.board.profile.as_ref(),
                ctx.board.bbox.or(layer.bbox),
                arc_tol,
                ctx.cancel,
            )?;
            let mut polys = Vec::with_capacity(flattened.len());
            let mut boxes = Vec::with_capacity(flattened.len());
            let mut skipped = 0usize;
            for polygon in flattened {
                if polygon.outer.len() < 3 {
                    continue;
                }
                let Some(bbox) = polygon_bbox(&polygon) else {
                    continue;
                };
                if ctx.filter_outside_profile()
                    && ctx.is_poly_completely_outside_outer(bbox, &polygon)
                {
                    skipped += 1;
                    continue;
                }
                let idx = polys.len();
                boxes.push(IndexedBox::new(bbox, idx));
                polys.push(SilkPoly { polygon, bbox });
            }
            ctx.record_excluded_outside_profile(skipped);
            let tree = RTree::bulk_load(boxes);
            Ok(PreparedSilkLayer {
                layer_idx,
                side,
                name,
                polys,
                tree,
            })
        })
        .collect()
}

fn finalize_rule_result(
    rule_id: DrcRuleId,
    per_layer: Vec<(Vec<DrcViolation>, bool)>,
    cap: usize,
) -> RuleResult {
    let mut violations = Vec::new();
    let mut capped = false;
    for (bucket, was_capped) in per_layer {
        capped |= was_capped;
        violations.extend(bucket);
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
// DRC030: Silkscreen to exposed pad / solder mask opening
// ---------------------------------------------------------------------------

fn check_silk_to_pad(
    ctx: &DrcContext<'_>,
    silk_layers: &[PreparedSilkLayer],
    mask_cache: &SideMaskCache,
    drills: &[DrillFeature],
) -> Result<RuleResult, DrcError> {
    let rule = ctx.deck.silkscreen.to_pad;
    let req_nm = rule.value_nm;
    let cap = ctx.deck.options.max_violations_per_rule;

    if req_nm <= 0 || silk_layers.is_empty() {
        return Ok(RuleResult {
            rule_id: DrcRuleId::Drc030SilkToPad,
            violations: Vec::new(),
            capped: false,
        });
    }

    // Build target sets per side: prefer solder mask openings when present, else outer copper pads.
    let build_targets =
        |side: Side| -> Result<(Vec<PadTarget>, RTree<IndexedBox>, bool), DrcError> {
            if let Some(mask_side) = mask_cache.get(side) {
                let targets: Vec<PadTarget> = mask_side
                    .openings
                    .iter()
                    .map(|o| PadTarget {
                        polygon: o.polygon.clone(),
                        bbox: o.bbox,
                        affected: None,
                    })
                    .collect();
                let tree = RTree::bulk_load(
                    targets
                        .iter()
                        .enumerate()
                        .map(|(i, t)| IndexedBox::new(t.bbox, i))
                        .collect(),
                );
                return Ok((targets, tree, true));
            }
            if let Some(cu_layer) = outer_copper_for_side(ctx, side) {
                let pads = collect_outer_copper_pads(ctx, cu_layer, drills)?;
                let targets: Vec<PadTarget> = pads
                    .into_iter()
                    .map(|p| PadTarget {
                        polygon: p.polygon,
                        bbox: p.bbox,
                        affected: Some((p.layer_idx, p.prim_idx)),
                    })
                    .collect();
                let tree = RTree::bulk_load(
                    targets
                        .iter()
                        .enumerate()
                        .map(|(i, t)| IndexedBox::new(t.bbox, i))
                        .collect(),
                );
                return Ok((targets, tree, false));
            }
            Ok((Vec::new(), RTree::new(), false))
        };

    let top_targets = if silk_layers
        .iter()
        .any(|l| l.side == Side::Top && !l.polys.is_empty())
    {
        build_targets(Side::Top)?
    } else {
        (Vec::new(), RTree::new(), false)
    };
    let bot_targets = if silk_layers
        .iter()
        .any(|l| l.side == Side::Bottom && !l.polys.is_empty())
    {
        build_targets(Side::Bottom)?
    } else {
        (Vec::new(), RTree::new(), false)
    };

    let per_layer: Vec<(Vec<DrcViolation>, bool)> = silk_layers
        .par_iter()
        .map(|silk| {
            check_cancelled(ctx.cancel)?;
            let (targets, target_tree, using_mask) = match silk.side {
                Side::Top => (&top_targets.0, &top_targets.1, top_targets.2),
                Side::Bottom => (&bot_targets.0, &bot_targets.1, bot_targets.2),
            };
            if silk.polys.is_empty() || targets.is_empty() {
                return Ok((Vec::new(), false));
            }

            let target_label = if using_mask {
                "solder mask opening"
            } else {
                "copper pad"
            };
            let mut out = Vec::new();
            let mut capped = false;
            let mut candidates: Vec<usize> = Vec::new();

            'silk_loop: for (i, sp) in silk.polys.iter().enumerate() {
                if i & 63 == 0 {
                    check_cancelled(ctx.cancel)?;
                }
                let query = bbox_to_aabb(bbox_expanded(sp.bbox, req_nm));
                candidates.clear();
                for hit in target_tree.locate_in_envelope_intersecting(&query) {
                    candidates.push(hit.idx);
                }
                if candidates.is_empty() {
                    continue;
                }
                candidates.sort_unstable();

                for &tidx in &candidates {
                    let tgt = &targets[tidx];
                    let Some((dist_nm, pt_silk, pt_tgt, overlapping)) =
                        polygon_to_polygon_witness_within(
                            &sp.polygon,
                            sp.bbox,
                            &tgt.polygon,
                            tgt.bbox,
                            req_nm,
                        )
                    else {
                        continue;
                    };
                    if dist_nm < req_nm {
                        let detail = if overlapping {
                            format!("Silkscreen overlaps {} on {}", target_label, silk.name)
                        } else {
                            format!(
                                "Silkscreen clearance to {} is below minimum on {}",
                                target_label, silk.name
                            )
                        };
                        let affected_features = tgt.affected.map_or_else(Vec::new, |af| vec![af]);
                        let pushed = push_violation(
                            &mut out,
                            &mut capped,
                            cap,
                            DrcViolation::new(
                                DrcRuleId::Drc030SilkToPad,
                                DrcCategory::Silkscreen,
                                rule.severity,
                                format!("Silkscreen to pad on {}", silk.name),
                                detail,
                                Some(dist_nm),
                                Some(req_nm),
                                Some(silk.layer_idx),
                                midpoint_nm(pt_silk, pt_tgt),
                                Some((pt_silk, pt_tgt)),
                                affected_features,
                            ),
                        );
                        if !pushed {
                            break 'silk_loop;
                        }
                    }
                }
            }
            Ok((out, capped))
        })
        .collect::<Result<Vec<_>, DrcError>>()?;

    Ok(finalize_rule_result(
        DrcRuleId::Drc030SilkToPad,
        per_layer,
        cap,
    ))
}

// ---------------------------------------------------------------------------
// DRC031: Silkscreen to unmasked drill holes
// ---------------------------------------------------------------------------

fn check_silk_to_drill(
    ctx: &DrcContext<'_>,
    silk_layers: &[PreparedSilkLayer],
    mask_cache: &SideMaskCache,
    drills: &[DrillFeature],
) -> Result<RuleResult, DrcError> {
    let rule = ctx.deck.silkscreen.to_drill;
    let req_nm = rule.value_nm;
    let cap = ctx.deck.options.max_violations_per_rule;

    if req_nm <= 0 || silk_layers.is_empty() || drills.is_empty() {
        return Ok(RuleResult {
            rule_id: DrcRuleId::Drc031SilkToDrill,
            violations: Vec::new(),
            capped: false,
        });
    }

    let min_cu = ctx.all_copper_indices.first().copied();
    let max_cu = ctx.all_copper_indices.last().copied();

    let per_layer: Vec<(Vec<DrcViolation>, bool)> = silk_layers
        .par_iter()
        .map(|silk| {
            check_cancelled(ctx.cancel)?;
            if silk.polys.is_empty() {
                return Ok((Vec::new(), false));
            }
            let side_cu_idx = match silk.side {
                Side::Top => min_cu,
                Side::Bottom => max_cu,
            };
            let mask_opt = mask_cache.get(silk.side);

            let mut out = Vec::new();
            let mut capped = false;
            let mut candidates: Vec<usize> = Vec::new();

            'drill_loop: for (i, drill) in drills.iter().enumerate() {
                if i & 63 == 0 {
                    check_cancelled(ctx.cancel)?;
                }
                if drill.is_backdrill {
                    continue;
                }
                // Skip buried/blind drills that do not exit on this outer side.
                if let Some(cu_idx) = side_cu_idx
                    && drill.copper_span != (0, 0)
                {
                    let (from, to) = drill.copper_span;
                    if cu_idx < from || cu_idx > to {
                        continue;
                    }
                }

                // When a solder mask layer exists on this side, skip intentionally tented vias
                // (plated vias with no overlapping solder mask opening).
                if drill.is_via
                    && drill.plated
                    && let Some(mask_side) = mask_opt
                    && !drill_is_exposed_by_mask(drill, &mask_side.openings, &mask_side.tree)
                {
                    continue;
                }

                let query = bbox_to_aabb(bbox_expanded(drill.bbox, req_nm));
                candidates.clear();
                for hit in silk.tree.locate_in_envelope_intersecting(&query) {
                    candidates.push(hit.idx);
                }
                if candidates.is_empty() {
                    continue;
                }
                candidates.sort_unstable();

                // Report the single worst silkscreen stroke proximity per drill on this side.
                let mut worst: Option<(i64, PointNm, PointNm, bool)> = None;
                for &sidx in &candidates {
                    let sp = &silk.polys[sidx];
                    let (wall_dist, pt_wall, pt_silk, overlapping) =
                        drill_to_polygon_witness(drill, &sp.polygon);
                    if wall_dist < req_nm && worst.is_none_or(|(bd, _, _, _)| wall_dist < bd) {
                        worst = Some((wall_dist, pt_wall, pt_silk, overlapping));
                        if wall_dist == 0 {
                            break;
                        }
                    }
                }

                if let Some((wall_dist, pt_wall, pt_silk, overlapping)) = worst {
                    let detail = if overlapping {
                        format!(
                            "Silkscreen overlaps an unmasked drill hole on {}",
                            silk.name
                        )
                    } else {
                        format!(
                            "Silkscreen clearance to unmasked drill hole is below minimum on {}",
                            silk.name
                        )
                    };
                    let pushed = push_violation(
                        &mut out,
                        &mut capped,
                        cap,
                        DrcViolation::new(
                            DrcRuleId::Drc031SilkToDrill,
                            DrcCategory::Silkscreen,
                            rule.severity,
                            format!("Silkscreen to drill on {}", silk.name),
                            detail,
                            Some(wall_dist),
                            Some(req_nm),
                            Some(silk.layer_idx),
                            midpoint_nm(pt_wall, pt_silk),
                            Some((pt_wall, pt_silk)),
                            vec![(drill.layer_idx, drill.prim_idx)],
                        ),
                    );
                    if !pushed {
                        break 'drill_loop;
                    }
                }
            }
            Ok((out, capped))
        })
        .collect::<Result<Vec<_>, DrcError>>()?;

    Ok(finalize_rule_result(
        DrcRuleId::Drc031SilkToDrill,
        per_layer,
        cap,
    ))
}

fn drill_is_exposed_by_mask(
    drill: &DrillFeature,
    openings: &[MaskOpening],
    mask_tree: &RTree<IndexedBox>,
) -> bool {
    let query = bbox_to_aabb(drill.bbox);
    for hit in mask_tree.locate_in_envelope_intersecting(&query) {
        let open = &openings[hit.idx];
        if open.bbox.contains_point(drill.center) && point_in_polygon(drill.center, &open.polygon) {
            return true;
        }
        let (wall_dist, _, _, hit_poly) = drill_to_polygon_witness(drill, &open.polygon);
        if hit_poly || wall_dist == 0 {
            return true;
        }
    }
    false
}

// ---------------------------------------------------------------------------
// DRC032: Silkscreen to outer board profile and internal cutouts
// ---------------------------------------------------------------------------

fn check_silk_to_board_edge(
    ctx: &DrcContext<'_>,
    silk_layers: &[PreparedSilkLayer],
) -> Result<RuleResult, DrcError> {
    let rule = ctx.deck.silkscreen.to_board_edge;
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

    if req_nm <= 0 || silk_layers.is_empty() || (outer.is_none() && cutouts.is_empty()) {
        return Ok(RuleResult {
            rule_id: DrcRuleId::Drc032SilkToBoardEdge,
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

    let per_layer: Vec<(Vec<DrcViolation>, bool)> =
        silk_layers
            .par_iter()
            .map(|silk| {
                check_cancelled(ctx.cancel)?;
                if silk.polys.is_empty() {
                    return Ok((Vec::new(), false));
                }

                let mut out = Vec::new();
                let mut capped = false;

                for (i, sp) in silk.polys.iter().enumerate() {
                    if i & 63 == 0 {
                        check_cancelled(ctx.cancel)?;
                    }

                    let mut worst: Option<(i64, PointNm, PointNm, bool, bool)> = None;

                    if let Some(outer_ring) = outer {
                        let query = bbox_to_aabb(bbox_expanded(sp.bbox, req_nm));
                        let near_edge = outer_seg_tree.as_ref().is_some_and(|t| {
                            t.locate_in_envelope_intersecting(&query).next().is_some()
                        });
                        if near_edge
                            && let Some((d, pt_silk, pt_edge, hit)) =
                                polygon_to_polyline_witness_within(
                                    &sp.polygon,
                                    sp.bbox,
                                    outer_ring,
                                    true,
                                    req_nm,
                                )
                            && d < req_nm
                        {
                            worst = Some((d, pt_silk, pt_edge, hit, false));
                        }
                    }

                    for &(cut_ring, cut_bbox) in &cutouts {
                        let witness = if let Some(&p0) = sp.polygon.outer.first()
                            && cut_bbox.contains_point(p0)
                            && point_in_ring(p0, cut_ring)
                        {
                            Some((0, p0, p0, true))
                        } else {
                            polygon_to_polyline_witness_within(
                                &sp.polygon,
                                sp.bbox,
                                cut_ring,
                                true,
                                req_nm,
                            )
                        };
                        if let Some((d, pt_silk, pt_edge, hit)) = witness
                            && d < req_nm
                            && worst.is_none_or(|(bd, _, _, _, _)| d < bd)
                        {
                            worst = Some((d, pt_silk, pt_edge, hit, true));
                        }
                    }

                    if let Some((dist_nm, pt_silk, pt_edge, overlapping, is_cutout)) = worst {
                        let edge_kind = if is_cutout {
                            "internal cutout"
                        } else {
                            "board edge"
                        };
                        let detail = if overlapping {
                            format!(
                                "Silkscreen crosses or touches {} on {}",
                                edge_kind, silk.name
                            )
                        } else {
                            format!(
                                "Silkscreen clearance to {} is below minimum on {}",
                                edge_kind, silk.name
                            )
                        };
                        let pushed = push_violation(
                            &mut out,
                            &mut capped,
                            cap,
                            DrcViolation::new(
                                DrcRuleId::Drc032SilkToBoardEdge,
                                DrcCategory::Silkscreen,
                                rule.severity,
                                format!("Silkscreen to {} on {}", edge_kind, silk.name),
                                detail,
                                Some(dist_nm),
                                Some(req_nm),
                                Some(silk.layer_idx),
                                midpoint_nm(pt_silk, pt_edge),
                                Some((pt_silk, pt_edge)),
                                Vec::new(),
                            ),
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
        DrcRuleId::Drc032SilkToBoardEdge,
        per_layer,
        cap,
    ))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicBool;

    use pcb_ir::{
        ApertureDef, ApertureId, ApertureShape, ApertureTransform, Board, BoardProfile, CapStyle,
        Contour, ContourSegment, CopperSide, DrillLayerKind, FilePolarity, Layer, LayerId,
        LayerRole, LayerSpan, MetaId, PointNm, Polarity, Primitive, PrimitiveKind, Side,
    };

    use crate::drc::{DrcRuleId, run_drc};
    use crate::rules::DrcRuleDeck;

    fn rect_contour(x0: i64, y0: i64, x1: i64, y1: i64) -> Contour {
        let p0 = PointNm::new(x0, y0);
        let p1 = PointNm::new(x1, y0);
        let p2 = PointNm::new(x1, y1);
        let p3 = PointNm::new(x0, y1);
        Contour {
            segments: vec![
                ContourSegment::Line { start: p0, end: p1 },
                ContourSegment::Line { start: p1, end: p2 },
                ContourSegment::Line { start: p2, end: p3 },
                ContourSegment::Line { start: p3, end: p0 },
            ],
        }
    }

    fn push_rect_flash(layer: &mut Layer, ap_id: u32, w: i64, h: i64, pos: PointNm) {
        layer.apertures.push(ApertureDef {
            id: ApertureId(ap_id),
            d_code: 10 + ap_id as i32,
            shape: ApertureShape::Rectangle {
                width_nm: w,
                height_nm: h,
                hole_diameter_nm: None,
            },
            meta_id: MetaId::NONE,
        });
        layer.primitives.push(Primitive {
            polarity: Polarity::Dark,
            draw_order: ap_id,
            meta_id: MetaId::NONE,
            kind: PrimitiveKind::Flash {
                aperture_id: ApertureId(ap_id),
                position: pos,
                transform: ApertureTransform::IDENTITY,
            },
        });
    }

    fn silk_only_deck() -> DrcRuleDeck {
        let mut deck = DrcRuleDeck::default();
        deck.copper.min_clearance.enabled = false;
        deck.copper.to_board_edge.enabled = false;
        deck.copper.to_cutout.enabled = false;
        deck.drills.min_pth_annular_ring.enabled = false;
        deck.drills.min_via_annular_ring.enabled = false;
        deck.drills.min_hole_size.enabled = false;
        deck.drills.max_aspect_ratio.enabled = false;
        deck.drills.pth_to_copper.enabled = false;
        deck.drills.npth_to_copper.enabled = false;
        deck.drills.drill_to_drill.enabled = false;
        deck.drills.drill_to_board_edge.enabled = false;
        deck.drills.backdrill_to_copper.enabled = false;
        deck.solder_mask.min_mask_expansion.enabled = false;
        deck.solder_mask.max_mask_expansion.enabled = false;
        deck.solder_mask.exposed_non_pad_copper.enabled = false;
        deck.board.min_slot_width.enabled = false;
        deck.board.copper_to_vscore.enabled = false;
        deck.silkscreen.to_pad.enabled = false;
        deck.silkscreen.to_drill.enabled = false;
        deck.silkscreen.to_board_edge.enabled = false;
        deck
    }

    #[test]
    fn drc030_uses_mask_opening_when_present_and_falls_back_to_copper_pad() {
        let mut board = Board::new("silk_pad");
        let mut cu = Layer::new(
            LayerId(0),
            "TopCopper".into(),
            "top.gtl".into(),
            LayerRole::Copper {
                index: 1,
                side: CopperSide::Top,
                kind: None,
            },
        );
        // Pad at (2mm, 2mm), 1mm x 1mm -> x in [1.5mm, 2.5mm]
        push_rect_flash(
            &mut cu,
            0,
            1_000_000,
            1_000_000,
            PointNm::new(2_000_000, 2_000_000),
        );
        board.layers.push(cu);

        let mut silk = Layer::new(
            LayerId(1),
            "TopSilk".into(),
            "top.gto".into(),
            LayerRole::Silkscreen {
                side: Side::Top,
                index: 1,
            },
        );
        // Silk rect x in [2.62mm, 3.0mm]: 120um from copper pad (passes 100um),
        // but only 70um from 1.1mm mask opening [1.45mm, 2.55mm] (fails 100um!).
        silk.primitives.push(Primitive {
            polarity: Polarity::Dark,
            draw_order: 0,
            meta_id: MetaId::NONE,
            kind: PrimitiveKind::Region {
                contours: vec![rect_contour(2_620_000, 1_800_000, 3_000_000, 2_200_000)],
            },
        });
        board.layers.push(silk);

        let mut deck = silk_only_deck();
        deck.silkscreen.to_pad.enabled = true;
        deck.silkscreen.to_pad.value_nm = 100_000;

        let cancel = AtomicBool::new(false);
        // Without mask layer -> falls back to copper pad -> 120um >= 100um -> PASS!
        let r_no_mask = run_drc(&board, None, &deck, &cancel, |_| {}).expect("drc ok");
        assert!(r_no_mask.violations.is_empty());

        // Add mask layer with 1.1mm opening -> 70um < 100um -> FAIL!
        let mut mask = Layer::new(
            LayerId(2),
            "TopMask".into(),
            "top.gts".into(),
            LayerRole::SolderMask {
                side: Side::Top,
                index: 1,
            },
        );
        mask.file_polarity = FilePolarity::Negative;
        push_rect_flash(
            &mut mask,
            0,
            1_100_000,
            1_100_000,
            PointNm::new(2_000_000, 2_000_000),
        );
        board.layers.push(mask);

        let r_with_mask = run_drc(&board, None, &deck, &cancel, |_| {}).expect("drc ok");
        assert_eq!(r_with_mask.violations.len(), 1);
        assert_eq!(
            r_with_mask.violations[0].rule_id,
            DrcRuleId::Drc030SilkToPad
        );
        assert_eq!(r_with_mask.violations[0].measured_nm, Some(70_000));
    }

    #[test]
    fn drc031_silk_to_drill_and_drc032_silk_to_board_edge() {
        let mut board = Board::new("silk_drill_edge");
        board.profile = Some(BoardProfile {
            outer: rect_contour(0, 0, 20_000_000, 20_000_000),
            cutouts: vec![rect_contour(12_000_000, 12_000_000, 15_000_000, 15_000_000)],
            is_closed: true,
            ..Default::default()
        });
        // Add Top/Inner/Bottom copper so buried via L2..L3 doesn't exit Top.
        for (id, (idx, side)) in [
            (1, CopperSide::Top),
            (2, CopperSide::Inner),
            (3, CopperSide::Inner),
            (4, CopperSide::Bottom),
        ]
        .into_iter()
        .enumerate()
        {
            board.layers.push(Layer::new(
                LayerId(id as u32),
                format!("L{idx}"),
                format!("l{idx}.gbr"),
                LayerRole::Copper {
                    index: idx,
                    side,
                    kind: None,
                },
            ));
        }

        // Top mask with NO opening over the via at (8mm, 5mm) -> via is tented!
        let mut mask = Layer::new(
            LayerId(4),
            "TopMask".into(),
            "top.gts".into(),
            LayerRole::SolderMask {
                side: Side::Top,
                index: 1,
            },
        );
        mask.file_polarity = FilePolarity::Negative;
        board.layers.push(mask);

        let mut drills = Layer::new(
            LayerId(5),
            "Drills".into(),
            "drills.xln".into(),
            LayerRole::Drill {
                plated: true,
                mixed_plating: true,
                span: LayerSpan::ThroughHole,
                kind: DrillLayerKind::Drill,
            },
        );
        // 0: NPTH at (5mm, 5mm), d=1.0mm (r=0.5mm) -> unmasked!
        drills.primitives.push(Primitive {
            polarity: Polarity::Dark,
            draw_order: 0,
            meta_id: MetaId::NONE,
            kind: PrimitiveKind::DrillHit {
                center: PointNm::new(5_000_000, 5_000_000),
                finished_diameter_nm: 1_000_000,
                plated: false,
                span: LayerSpan::ThroughHole,
                is_backdrill: false,
                tool_number: Some(1),
            },
        });
        // 1: Tented via at (8mm, 5mm), d=0.3mm -> tented by TopMask -> must NOT trigger DRC031!
        drills.primitives.push(Primitive {
            polarity: Polarity::Dark,
            draw_order: 1,
            meta_id: MetaId::NONE,
            kind: PrimitiveKind::DrillHit {
                center: PointNm::new(8_000_000, 5_000_000),
                finished_diameter_nm: 300_000,
                plated: true,
                span: LayerSpan::ThroughHole,
                is_backdrill: false,
                tool_number: Some(2),
            },
        });
        // 2: Buried via L2..L3 at (10mm, 5mm), d=0.5mm -> does not reach Top -> must NOT trigger DRC031!
        drills.primitives.push(Primitive {
            polarity: Polarity::Dark,
            draw_order: 2,
            meta_id: MetaId::NONE,
            kind: PrimitiveKind::DrillHit {
                center: PointNm::new(10_000_000, 5_000_000),
                finished_diameter_nm: 500_000,
                plated: true,
                span: LayerSpan::Buried { from: 2, to: 3 },
                is_backdrill: false,
                tool_number: Some(3),
            },
        });
        board.layers.push(drills);

        let mut silk = Layer::new(
            LayerId(6),
            "TopSilk".into(),
            "top.gto".into(),
            LayerRole::Silkscreen {
                side: Side::Top,
                index: 1,
            },
        );
        // Stroke 50um from NPTH wall (x=5.65mm, width=200um -> left edge at 5.55mm, 50um from 5.5mm) -> FAIL DRC031
        silk.primitives.push(Primitive {
            polarity: Polarity::Dark,
            draw_order: 0,
            meta_id: MetaId::NONE,
            kind: PrimitiveKind::TraceSegment {
                start: PointNm::new(5_650_000, 4_500_000),
                end: PointNm::new(5_650_000, 5_500_000),
                width_nm: 200_000,
                cap_style: CapStyle::Round,
            },
        });
        // Stroke right across tented via (8mm, 5mm) and buried via (10mm, 5mm) -> PASS DRC031!
        silk.primitives.push(Primitive {
            polarity: Polarity::Dark,
            draw_order: 1,
            meta_id: MetaId::NONE,
            kind: PrimitiveKind::TraceSegment {
                start: PointNm::new(7_800_000, 5_000_000),
                end: PointNm::new(10_200_000, 5_000_000),
                width_nm: 150_000,
                cap_style: CapStyle::Round,
            },
        });
        // Silk rect 100um from left board edge (< 150um -> FAIL DRC032)
        silk.primitives.push(Primitive {
            polarity: Polarity::Dark,
            draw_order: 2,
            meta_id: MetaId::NONE,
            kind: PrimitiveKind::Region {
                contours: vec![rect_contour(100_000, 10_000_000, 1_000_000, 11_000_000)],
            },
        });
        board.layers.push(silk);

        let mut deck = silk_only_deck();
        deck.silkscreen.to_drill.enabled = true;
        deck.silkscreen.to_drill.value_nm = 100_000;
        deck.silkscreen.to_board_edge.enabled = true;
        deck.silkscreen.to_board_edge.value_nm = 150_000;

        let cancel = AtomicBool::new(false);
        let r = run_drc(&board, None, &deck, &cancel, |_| {}).expect("drc ok");
        let drill_viols: Vec<_> = r
            .violations
            .iter()
            .filter(|v| v.rule_id == DrcRuleId::Drc031SilkToDrill)
            .collect();
        let edge_viols: Vec<_> = r
            .violations
            .iter()
            .filter(|v| v.rule_id == DrcRuleId::Drc032SilkToBoardEdge)
            .collect();
        assert_eq!(drill_viols.len(), 1);
        assert_eq!(drill_viols[0].measured_nm, Some(50_000));
        assert_eq!(edge_viols.len(), 1);
        assert_eq!(edge_viols[0].measured_nm, Some(100_000));
    }
}
