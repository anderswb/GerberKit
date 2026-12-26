//! PTH and Via annular-ring DRC checks (`DRC010` & `DRC011`).

use std::collections::HashMap;

use pcb_geom::{
    compute_aperture_bbox, compute_primitive_bbox, flatten_primitive, point_in_polygon,
    transform_bbox,
};
use pcb_ir::{
    ApertureId, ApertureTransform, BBoxNm, Layer, MetaId, PointNm, Polarity, Primitive,
    PrimitiveKind,
};
use rayon::prelude::*;
use rstar::RTree;

use crate::drc::drills::{
    DrillFeature, MAX_BLOCK_DEPTH, drill_to_polygon_witness, finalize_rule_result,
    wall_point_towards,
};
use crate::drc::{
    DrcContext, DrcError, DrcRuleId, DrcViolation, IndexedBox, PreparedCopperLayer, RuleResult,
    bbox_expanded, bbox_to_aabb, check_cancelled, midpoint_nm, point_in_poly_entry,
    point_to_poly_entry_boundary_witness, point_to_poly_entry_witness,
    point_to_polygon_boundary_witness, push_violation, segment_to_polygon_boundary_witness,
};
use crate::rules::{CopperDistanceRule, DrcCategory, DrcSeverity};

/// Unflattened dark copper flash indexed for O(1) memoized annular-ring pass detection.
struct RawDarkFlash {
    aperture_id: ApertureId,
    position: PointNm,
    transform: ApertureTransform,
    bbox: BBoxNm,
}

/// Per-layer index of raw dark flashes and clear primitive bboxes on a positive copper layer.
struct LayerFlashFastPath {
    flashes: Vec<RawDarkFlash>,
    flash_tree: RTree<IndexedBox>,
    clear_tree: RTree<IndexedBox>,
}

/// Memoization key for an unclipped circular drill centered at `(dx_nm, dy_nm)` relative to a
/// dark flash of `(aperture_id, transform)` on a fixed copper layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct PadstackRingKey {
    drill_diameter_nm: i64,
    aperture_id: u32,
    transform: ApertureTransform,
    offset_dx_nm: i64,
    offset_dy_nm: i64,
}

impl LayerFlashFastPath {
    /// Build the fast-path index for a positive (`Polarity::Dark`) copper layer.
    ///
    /// Returns `None` if the layer is negative or contains an unbounded clear primitive.
    fn build(layer: &Layer) -> Option<Self> {
        if layer.image_polarity != Polarity::Dark {
            return None;
        }
        let mut flashes = Vec::new();
        let mut clear_boxes = Vec::new();
        let mut unbounded_clear = false;
        collect_layer_flash_fast_path(
            layer,
            &layer.primitives,
            PointNm::new(0, 0),
            ApertureTransform::IDENTITY,
            false,
            0,
            &mut flashes,
            &mut clear_boxes,
            &mut unbounded_clear,
        );
        if unbounded_clear || flashes.is_empty() {
            return None;
        }
        let flash_boxes: Vec<IndexedBox> = flashes
            .iter()
            .enumerate()
            .map(|(i, f)| IndexedBox::new(f.bbox, i))
            .collect();
        Some(Self {
            flashes,
            flash_tree: RTree::bulk_load(flash_boxes),
            clear_tree: RTree::bulk_load(clear_boxes),
        })
    }

    /// Returns `true` if `drill` is guaranteed to satisfy `annular_ring >= req_nm` via an
    /// unclipped dark flash on `layer`.
    fn passes_via_unclipped_flash(
        &self,
        layer: &Layer,
        drill: &DrillFeature,
        req_nm: i64,
        arc_tol: i64,
        cache: &mut HashMap<PadstackRingKey, Option<i64>>,
    ) -> bool {
        if drill.is_slot || !drill.slot_segments.is_empty() {
            return false;
        }
        let pt_query = bbox_to_aabb(BBoxNm::from_point(drill.center));
        for hit in self.flash_tree.locate_in_envelope_intersecting(&pt_query) {
            let f = &self.flashes[hit.idx];
            if !f.bbox.contains_point(drill.center) {
                continue;
            }
            if self
                .clear_tree
                .locate_in_envelope_intersecting(&bbox_to_aabb(f.bbox))
                .next()
                .is_some()
            {
                continue;
            }
            let dx = drill.center.x.saturating_sub(f.position.x);
            let dy = drill.center.y.saturating_sub(f.position.y);
            let key = PadstackRingKey {
                drill_diameter_nm: drill.diameter_nm,
                aperture_id: f.aperture_id.0,
                transform: f.transform,
                offset_dx_nm: dx,
                offset_dy_nm: dy,
            };
            let cached_ring = *cache.entry(key).or_insert_with(|| {
                let tmp = Primitive {
                    polarity: Polarity::Dark,
                    draw_order: 0,
                    meta_id: MetaId::NONE,
                    kind: PrimitiveKind::Flash {
                        aperture_id: f.aperture_id,
                        position: PointNm::new(0, 0),
                        transform: f.transform,
                    },
                };
                let rel_center = PointNm::new(dx, dy);
                let polys = flatten_primitive(layer, &tmp, arc_tol);
                for poly in &polys {
                    if poly.outer.len() >= 3
                        && point_in_polygon(rel_center, poly)
                        && let Some((d_bound, _)) =
                            point_to_polygon_boundary_witness(rel_center, poly)
                    {
                        return Some((d_bound - drill.radius_nm).max(0));
                    }
                }
                None
            });
            if let Some(ring_nm) = cached_ring
                && ring_nm >= req_nm
            {
                return true;
            }
        }
        false
    }
}

#[allow(clippy::too_many_arguments)]
fn collect_layer_flash_fast_path(
    layer: &Layer,
    primitives: &[Primitive],
    offset: PointNm,
    transform: ApertureTransform,
    invert_polarity: bool,
    depth: usize,
    flashes: &mut Vec<RawDarkFlash>,
    clear_boxes: &mut Vec<IndexedBox>,
    unbounded_clear: &mut bool,
) {
    if depth > MAX_BLOCK_DEPTH {
        *unbounded_clear = true;
        return;
    }
    let xform_pt = |p: PointNm| -> PointNm {
        let lp = transform.apply_point(p);
        PointNm::new(lp.x.saturating_add(offset.x), lp.y.saturating_add(offset.y))
    };

    for prim in primitives {
        let eff_pol = if invert_polarity {
            prim.polarity.toggled()
        } else {
            prim.polarity
        };

        if let PrimitiveKind::BlockInstance {
            block_id,
            offset: block_offset,
            transform: block_transform,
            invert_polarity: inst_invert,
        } = &prim.kind
        {
            if let Some(block) = layer.blocks.iter().find(|b| b.id == *block_id) {
                let combined_offset = xform_pt(*block_offset);
                let combined_xform = transform.compose(*block_transform);
                collect_layer_flash_fast_path(
                    layer,
                    &block.primitives,
                    combined_offset,
                    combined_xform,
                    invert_polarity ^ *inst_invert,
                    depth + 1,
                    flashes,
                    clear_boxes,
                    unbounded_clear,
                );
            }
            continue;
        }

        if eff_pol == Polarity::Clear {
            if let Some(bb) = compute_primitive_bbox(prim, layer) {
                let world_bb =
                    if depth == 0 && offset == PointNm::new(0, 0) && transform.is_identity() {
                        bb
                    } else {
                        transform_bbox(bb, offset, transform)
                    };
                let idx = clear_boxes.len();
                clear_boxes.push(IndexedBox::new(world_bb, idx));
            } else {
                *unbounded_clear = true;
            }
            continue;
        }

        if let PrimitiveKind::Flash {
            aperture_id,
            position,
            transform: flash_xf,
        } = &prim.kind
        {
            let Some(ap) = layer.apertures.get(aperture_id.0 as usize) else {
                continue;
            };
            if ap.shape.is_zero_size() {
                continue;
            }
            let world_pos = xform_pt(*position);
            let world_xf = transform.compose(*flash_xf);
            let Some(world_bb) = compute_aperture_bbox(&ap.shape, world_pos, world_xf) else {
                continue;
            };
            flashes.push(RawDarkFlash {
                aperture_id: *aperture_id,
                position: world_pos,
                transform: world_xf,
                bbox: world_bb,
            });
        }
    }
}

pub(super) fn check_annular_ring(
    ctx: &DrcContext<'_>,
    drills: &[DrillFeature],
    rule_id: DrcRuleId,
    rule: CopperDistanceRule,
    vias_only: bool,
    include_vias: bool,
) -> Result<RuleResult, DrcError> {
    let cap = ctx.deck.options.max_violations_per_rule;

    let selected: Vec<&DrillFeature> = drills
        .iter()
        .filter(|d| {
            d.plated
                && !d.is_backdrill
                && d.trimmed_span.is_some()
                && if vias_only {
                    d.is_via
                } else {
                    !d.is_via || include_vias
                }
        })
        .collect();

    if selected.is_empty() || ctx.copper_layers.is_empty() {
        return Ok(RuleResult {
            rule_id,
            violations: Vec::new(),
            capped: false,
        });
    }

    let kind_label = if vias_only { "via" } else { "PTH" };
    let arc_tol = ctx.arc_tol_nm();

    let per_layer: Vec<(Vec<DrcViolation>, bool)> = ctx
        .copper_layers
        .par_iter()
        .map(|cu_layer| {
            check_cancelled(ctx.cancel)?;
            let req_nm = rule.effective_nm(cu_layer.is_inner);
            if req_nm <= 0 {
                return Ok((Vec::new(), false));
            }

            let raw_layer = &ctx.board.layers[cu_layer.layer_idx];
            let fast_path = LayerFlashFastPath::build(raw_layer);
            let mut ring_cache: HashMap<PadstackRingKey, Option<i64>> = HashMap::new();

            let mut out = Vec::new();
            let mut capped = false;
            let mut candidates: Vec<usize> = Vec::new();

            for (i, drill) in selected.iter().enumerate() {
                if i & 63 == 0 {
                    check_cancelled(ctx.cancel)?;
                }
                if !drill.spans_copper(cu_layer.copper_layer_index) {
                    continue;
                }

                if let Some(ref fp) = fast_path
                    && fp.passes_via_unclipped_flash(
                        raw_layer,
                        drill,
                        req_nm,
                        arc_tol,
                        &mut ring_cache,
                    )
                {
                    continue;
                }

                let query = bbox_to_aabb(bbox_expanded(drill.bbox, 1));
                candidates.clear();
                for hit in cu_layer.tree.locate_in_envelope_intersecting(&query) {
                    candidates.push(hit.idx);
                }
                candidates.sort_unstable();

                if let Some(viol) = evaluate_drill_annular_ring_on_layer(
                    ctx,
                    drill,
                    cu_layer,
                    &candidates,
                    rule_id,
                    rule.severity,
                    req_nm,
                    kind_label,
                ) && !push_violation(&mut out, &mut capped, cap, viol)
                {
                    break;
                }
            }
            Ok((out, capped))
        })
        .collect::<Result<Vec<_>, DrcError>>()?;

    Ok(finalize_rule_result(rule_id, per_layer, cap))
}

#[allow(clippy::too_many_arguments)]
fn evaluate_drill_annular_ring_on_layer(
    ctx: &DrcContext<'_>,
    drill: &DrillFeature,
    cu_layer: &PreparedCopperLayer,
    candidates: &[usize],
    rule_id: DrcRuleId,
    severity: DrcSeverity,
    req_nm: i64,
    kind_label: &str,
) -> Option<DrcViolation> {
    let mut enclosing_idx: Option<usize> = None;
    let mut touching_idx: Option<(usize, PointNm)> = None;

    if !drill.is_slot || drill.slot_segments.is_empty() {
        for &idx in candidates {
            let entry = &cu_layer.polys[idx];
            if point_in_poly_entry(drill.center, entry) {
                enclosing_idx = Some(idx);
                break;
            }
            if touching_idx.is_none() {
                let (d_center, pt_poly, inside) = point_to_poly_entry_witness(drill.center, entry);
                if inside || d_center < drill.radius_nm {
                    touching_idx = Some((idx, pt_poly));
                }
            }
        }
    } else {
        for &idx in candidates {
            let entry = &cu_layer.polys[idx];
            let all_endpoints_in = drill
                .slot_segments
                .iter()
                .all(|&(a, b)| point_in_poly_entry(a, entry) && point_in_poly_entry(b, entry));
            if all_endpoints_in {
                enclosing_idx = Some(idx);
                break;
            }
            if touching_idx.is_none() {
                let (wall_d, _, pt_poly, hit) = drill_to_polygon_witness(drill, &entry.polygon);
                if hit || wall_d == 0 {
                    touching_idx = Some((idx, pt_poly));
                }
            }
        }
    }

    if let Some(idx) = enclosing_idx {
        let entry = &cu_layer.polys[idx];
        let (d_bound, ref_pt, pt_edge) = if !drill.is_slot || drill.slot_segments.is_empty() {
            let (d, edge_pt) = point_to_poly_entry_boundary_witness(drill.center, entry)?;
            (d, drill.center, edge_pt)
        } else {
            let mut best: Option<(i64, PointNm, PointNm)> = None;
            for &(a, b) in &drill.slot_segments {
                if let Some((d, ps, pe)) = segment_to_polygon_boundary_witness(a, b, &entry.polygon)
                    && best.is_none_or(|(bd, _, _)| d < bd)
                {
                    best = Some((d, ps, pe));
                    if d == 0 {
                        break;
                    }
                }
            }
            best?
        };

        let ring_nm = (d_bound - drill.radius_nm).max(0);
        if ring_nm < req_nm {
            let pt_wall = wall_point_towards(ref_pt, drill.radius_nm, pt_edge);
            let breakout = d_bound < drill.radius_nm;
            let detail = if breakout {
                format!(
                    "Plated {} breaks out of copper pad on {}",
                    kind_label, cu_layer.name
                )
            } else {
                format!(
                    "Plated {} annular ring is below {} minimum on {}",
                    kind_label,
                    if cu_layer.is_inner { "inner" } else { "outer" },
                    cu_layer.name
                )
            };
            let mut affected_features = vec![(drill.layer_idx, drill.prim_idx)];
            if let Some(cu_prim) = entry.source_prim {
                affected_features.push((cu_layer.layer_idx, cu_prim));
            }
            return Some(
                DrcViolation::new(
                    rule_id,
                    DrcCategory::Drills,
                    severity,
                    format!(
                        "{} annular ring on {}",
                        if rule_id == DrcRuleId::Drc011ViaAnnularRing {
                            "Via"
                        } else {
                            "PTH"
                        },
                        cu_layer.name
                    ),
                    detail,
                    Some(ring_nm),
                    Some(req_nm),
                    Some(cu_layer.layer_idx),
                    if breakout {
                        pt_edge
                    } else {
                        midpoint_nm(pt_wall, pt_edge)
                    },
                    Some((pt_wall, pt_edge)),
                    affected_features,
                )
                .with_nets(ctx.net_label(drill.net_id.or(entry.net_id)), None),
            );
        }
        return None;
    }

    if let Some((idx, pt_poly)) = touching_idx {
        let entry = &cu_layer.polys[idx];
        let pt_wall = wall_point_towards(drill.center, drill.radius_nm, pt_poly);
        let mut affected_features = vec![(drill.layer_idx, drill.prim_idx)];
        if let Some(cu_prim) = entry.source_prim {
            affected_features.push((cu_layer.layer_idx, cu_prim));
        }
        return Some(
            DrcViolation::new(
                rule_id,
                DrcCategory::Drills,
                severity,
                format!(
                    "{} annular ring breakout on {}",
                    if rule_id == DrcRuleId::Drc011ViaAnnularRing {
                        "Via"
                    } else {
                        "PTH"
                    },
                    cu_layer.name
                ),
                format!(
                    "Plated {} breaks out of copper pad on {}",
                    kind_label, cu_layer.name
                ),
                Some(0),
                Some(req_nm),
                Some(cu_layer.layer_idx),
                pt_poly,
                Some((pt_wall, pt_poly)),
                affected_features,
            )
            .with_nets(ctx.net_label(drill.net_id.or(entry.net_id)), None),
        );
    }

    if !cu_layer.is_inner {
        return Some(
            DrcViolation::new(
                rule_id,
                DrcCategory::Drills,
                severity,
                format!(
                    "Missing {} pad on {}",
                    if rule_id == DrcRuleId::Drc011ViaAnnularRing {
                        "via"
                    } else {
                        "PTH"
                    },
                    cu_layer.name
                ),
                format!(
                    "No copper pad surrounds plated {} on {}",
                    kind_label, cu_layer.name
                ),
                Some(0),
                Some(req_nm),
                Some(cu_layer.layer_idx),
                drill.center,
                None,
                vec![(drill.layer_idx, drill.prim_idx)],
            )
            .with_nets(ctx.net_label(drill.net_id), None),
        );
    }

    None
}
