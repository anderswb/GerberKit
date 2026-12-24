//! Solder mask expansion and exposed non-pad copper DRC checks (`DRC020`–`DRC022`).

use std::collections::HashSet;

use pcb_geom::{
    boolean_diff_polygons, flatten_layer, flatten_primitive, point_in_polygon, polygon_bbox,
};
use pcb_ir::{
    AperFunction, ApertureShape, ApertureTransform, BBoxNm, CopperSide, Layer, LayerRole,
    PhysicalNetId, PointNm, Polarity, PolygonNm, Primitive, PrimitiveKind, Side,
};
use rstar::RTree;

use crate::drc::drills::{DrillFeature, collect_drills};
use crate::drc::{
    DrcContext, DrcError, DrcRuleId, DrcViolation, IndexedBox, PreparedCopperLayer,
    ProgressTracker, RuleResult, bbox_axis_distance_nm, bbox_to_aabb, check_cancelled, midpoint_nm,
    point_to_polygon_boundary_witness, polygon_to_polygon_witness_within, push_violation,
    segment_to_polygon_witness, segment_to_segment_exact, sort_violations,
};
use crate::rules::DrcCategory;

/// Maximum recursion depth when expanding `%AB%` / `%SR%` blocks on copper layers.
const MAX_BLOCK_DEPTH: usize = 16;

/// Minimum pad bounding-box width/height in nanometers (`1 µm`) to ignore degenerate
/// sub-micron anti-pad helper flashes (e.g. Allegro `0.0001 mm` dummy flashes).
const MIN_PAD_DIM_NM: i128 = 1_000;

/// Chord-sagitta linearization tolerance (`0.5 µm`) for curved/tessellated pads and openings.
///
/// Covers `flatten_primitive` `arc_tol_nm = 100` on both pad and opening plus Allegro's
/// 10°-per-segment `%AMMACRO` rounded-rect corners (typically ~100–200 nm sagitta), which
/// otherwise report a `0.000 mm` shortfall on exact-nominal `0.050 mm` designs. Never applied
/// to axis-aligned rectangles or to `0 nm` encroachments.
const MASK_CHORD_TOL_NM: i64 = 500;

/// Integer-grid rotation quantization tolerance (`10 nm`) for non-axis-aligned straight-sided
/// pads (e.g. rotated `%AMMACRO` primitive 21 rectangles), where vertex rounding + floored
/// `isqrt` can turn an exact `50_000 nm` expansion into `49_999 nm`.
const MASK_ROTATED_QUANT_TOL_NM: i64 = 10;

/// Flattened solder mask opening polygon on a top or bottom mask layer.
#[derive(Debug, Clone)]
pub(crate) struct MaskOpening {
    pub polygon: PolygonNm,
    pub bbox: BBoxNm,
    pub layer_idx: usize,
    pub layer_name: String,
}

/// Flattened solder mask openings + R-tree for one side (`Top` or `Bottom`).
pub(crate) struct SideMaskOpenings {
    pub openings: Vec<MaskOpening>,
    pub tree: RTree<IndexedBox>,
}

/// Flattened copper pad flash collected from an outer copper layer.
#[derive(Debug, Clone)]
pub(crate) struct CopperPad {
    pub polygon: PolygonNm,
    pub bbox: BBoxNm,
    pub center: PointNm,
    pub layer_idx: usize,
    pub prim_idx: usize,
    pub is_sm_def: bool,
    pub is_via_pad: bool,
    pub is_curved: bool,
    pub net_id: Option<PhysicalNetId>,
}

/// Flattened `Polarity::Clear` primitive recorded with its draw sequence index so later
/// `%LPC*%` clear primitives accurately clip or erase earlier dark pad flashes.
struct ClearClipEntry {
    seq: usize,
    polygon: PolygonNm,
    bbox: BBoxNm,
}

/// Non-pad copper trace/arc polygon used when a mask opening contains no pads at all.
struct TracePoly {
    polygon: PolygonNm,
    bbox: BBoxNm,
    prim_idx: usize,
}

/// Prepared per-side solder mask and outer copper pad bundle.
struct PreparedMaskSide<'a> {
    side: Side,
    cu_layer: &'a PreparedCopperLayer,
    openings: Vec<MaskOpening>,
    opening_tree: RTree<IndexedBox>,
    pads: Vec<CopperPad>,
    pad_tree: RTree<IndexedBox>,
}

/// Evaluate all enabled solder mask rules (`DRC020`–`DRC022`).
pub(crate) fn check_mask(
    ctx: &DrcContext<'_>,
    progress: &ProgressTracker<'_>,
) -> Result<Vec<RuleResult>, DrcError> {
    let min_enabled = ctx.deck.solder_mask.min_mask_expansion.enabled;
    let max_enabled = ctx.deck.solder_mask.max_mask_expansion.enabled;
    let exp_enabled = ctx.deck.solder_mask.exposed_non_pad_copper.enabled;

    let mut results = Vec::new();
    if !min_enabled && !max_enabled && !exp_enabled {
        return Ok(results);
    }

    let drills = collect_drills(ctx)?;
    let mut sides: Vec<PreparedMaskSide<'_>> = Vec::new();
    for side in [Side::Top, Side::Bottom] {
        check_cancelled(ctx.cancel)?;
        let Some(cu_layer) = outer_copper_for_side(ctx, side) else {
            continue;
        };
        let Some(mask_side) = collect_side_mask_openings(ctx, side)? else {
            continue;
        };
        let pads = collect_outer_copper_pads(ctx, cu_layer, &drills)?;
        let pad_tree = RTree::bulk_load(
            pads.iter()
                .enumerate()
                .map(|(i, p)| IndexedBox::new(p.bbox, i))
                .collect(),
        );
        sides.push(PreparedMaskSide {
            side,
            cu_layer,
            openings: mask_side.openings,
            opening_tree: mask_side.tree,
            pads,
            pad_tree,
        });
    }

    if min_enabled {
        check_cancelled(ctx.cancel)?;
        results.push(check_min_mask_expansion(ctx, &sides)?);
        progress.complete_check("Checked minimum solder mask expansion");
    }

    if max_enabled {
        check_cancelled(ctx.cancel)?;
        results.push(check_max_mask_expansion(ctx, &sides)?);
        progress.complete_check("Checked maximum solder mask expansion");
    }

    if exp_enabled {
        check_cancelled(ctx.cancel)?;
        results.push(check_exposed_non_pad_copper(ctx, &sides)?);
        progress.complete_check("Checked exposed non-pad copper");
    }

    Ok(results)
}

// ---------------------------------------------------------------------------
// Shared mask opening & outer pad collection (also reused by `silk.rs`)
// ---------------------------------------------------------------------------

#[inline]
pub(crate) fn outer_copper_for_side<'a>(
    ctx: &'a DrcContext<'_>,
    side: Side,
) -> Option<&'a PreparedCopperLayer> {
    let target = match side {
        Side::Top => CopperSide::Top,
        Side::Bottom => CopperSide::Bottom,
    };
    ctx.copper_layers.iter().find(|cu| {
        matches!(
            ctx.board.layers[cu.layer_idx].role,
            LayerRole::Copper { side: s, .. } if s == target
        )
    })
}

/// Flatten all `LayerRole::SolderMask` layers on `side` into mask opening polygons + R-tree.
///
/// Returns `Ok(None)` if the board has no `SolderMask` layer for `side`.
///
/// Note on polarity: in `pcb_geom::flatten_layer`, `SolderMask` layers are NOT inverted on
/// `FilePolarity::Negative` (standard Gerber/ODB++ mask where drawn dark primitives represent
/// openings), and ARE inverted when `image_polarity == Polarity::Clear` (`%IPNEG*%`). Thus
/// `flatten_layer` directly yields canonical mask opening polygons.
pub(crate) fn collect_side_mask_openings(
    ctx: &DrcContext<'_>,
    side: Side,
) -> Result<Option<SideMaskOpenings>, DrcError> {
    let arc_tol = ctx.arc_tol_nm();
    let mask_layers: Vec<usize> = ctx
        .board
        .layers
        .iter()
        .enumerate()
        .filter_map(|(idx, l)| match l.role {
            LayerRole::SolderMask { side: s, .. } if s == side => Some(idx),
            _ => None,
        })
        .collect();

    if mask_layers.is_empty() {
        return Ok(None);
    }

    let mut openings = Vec::new();
    for layer_idx in mask_layers {
        check_cancelled(ctx.cancel)?;
        let layer = &ctx.board.layers[layer_idx];
        let flattened = flatten_layer(
            layer,
            ctx.board.profile.as_ref(),
            ctx.board.bbox.or(layer.bbox),
            arc_tol,
            ctx.cancel,
        )?;
        for polygon in flattened {
            if polygon.outer.len() < 3 {
                continue;
            }
            let Some(bbox) = polygon_bbox(&polygon) else {
                continue;
            };
            openings.push(MaskOpening {
                polygon,
                bbox,
                layer_idx,
                layer_name: layer.name.clone(),
            });
        }
    }

    let tree = RTree::bulk_load(
        openings
            .iter()
            .enumerate()
            .map(|(i, o)| IndexedBox::new(o.bbox, i))
            .collect(),
    );
    Ok(Some(SideMaskOpenings { openings, tree }))
}

/// Collect flattened dark pad flashes from an outer copper layer (`Top` or `Bottom`).
pub(crate) fn collect_outer_copper_pads(
    ctx: &DrcContext<'_>,
    cu_layer: &PreparedCopperLayer,
    drills: &[DrillFeature],
) -> Result<Vec<CopperPad>, DrcError> {
    let layer = &ctx.board.layers[cu_layer.layer_idx];
    let arc_tol = ctx.arc_tol_nm();

    // Index via drills that span this outer copper layer for fast tented-via detection.
    let side_vias: Vec<&DrillFeature> = drills
        .iter()
        .filter(|d| {
            d.is_via && d.plated && !d.is_backdrill && d.spans_copper(cu_layer.copper_layer_index)
        })
        .collect();
    let via_tree: RTree<IndexedBox> = RTree::bulk_load(
        side_vias
            .iter()
            .enumerate()
            .map(|(i, d)| IndexedBox::new(d.bbox, i))
            .collect(),
    );

    let mut raw_pads: Vec<(usize, CopperPad)> = Vec::new();
    let mut clears: Vec<ClearClipEntry> = Vec::new();
    let mut seq = 0usize;
    collect_pad_stream(
        ctx,
        layer,
        cu_layer,
        &layer.primitives,
        PointNm::ZERO,
        ApertureTransform::IDENTITY,
        false,
        0,
        None,
        arc_tol,
        &side_vias,
        &via_tree,
        &mut seq,
        &mut raw_pads,
        &mut clears,
    )?;

    if clears.is_empty() {
        return Ok(raw_pads.into_iter().map(|(_, p)| p).collect());
    }

    let clear_tree: RTree<IndexedBox> = RTree::bulk_load(
        clears
            .iter()
            .enumerate()
            .map(|(i, c)| IndexedBox::new(c.bbox, i))
            .collect(),
    );
    let mut pads = Vec::with_capacity(raw_pads.len());
    let mut overlapping_clears: Vec<PolygonNm> = Vec::new();

    for (pad_seq, pad) in raw_pads {
        overlapping_clears.clear();
        for hit in clear_tree.locate_in_envelope_intersecting(&bbox_to_aabb(pad.bbox)) {
            let c = &clears[hit.idx];
            if c.seq > pad_seq {
                overlapping_clears.push(c.polygon.clone());
            }
        }
        if overlapping_clears.is_empty() {
            pads.push(pad);
            continue;
        }
        let Ok(clipped) = boolean_diff_polygons(&[pad.polygon], &overlapping_clears) else {
            continue;
        };
        for poly in clipped {
            if poly.outer.len() < 3 {
                continue;
            }
            let Some(bbox) = polygon_bbox(&poly) else {
                continue;
            };
            if bbox.width() < MIN_PAD_DIM_NM || bbox.height() < MIN_PAD_DIM_NM {
                continue;
            }
            let center = if bbox.contains_point(pad.center) && point_in_polygon(pad.center, &poly) {
                pad.center
            } else {
                let mid = bbox.center();
                if point_in_polygon(mid, &poly) {
                    mid
                } else {
                    poly.outer[0]
                }
            };
            let net_id = find_pad_net(cu_layer, center, bbox).or(pad.net_id);
            pads.push(CopperPad {
                polygon: poly,
                bbox,
                center,
                layer_idx: pad.layer_idx,
                prim_idx: pad.prim_idx,
                is_sm_def: pad.is_sm_def,
                is_via_pad: pad.is_via_pad,
                is_curved: pad.is_curved,
                net_id,
            });
        }
    }

    Ok(pads)
}

#[allow(clippy::too_many_arguments)]
fn collect_pad_stream(
    ctx: &DrcContext<'_>,
    layer: &Layer,
    cu_layer: &PreparedCopperLayer,
    primitives: &[Primitive],
    offset: PointNm,
    transform: ApertureTransform,
    invert_polarity: bool,
    depth: usize,
    parent_prim_idx: Option<usize>,
    arc_tol: i64,
    side_vias: &[&DrillFeature],
    via_tree: &RTree<IndexedBox>,
    seq: &mut usize,
    out: &mut Vec<(usize, CopperPad)>,
    clears: &mut Vec<ClearClipEntry>,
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
            offset: block_offset,
            transform: block_transform,
            invert_polarity: inst_invert,
        } = &prim.kind
        {
            if let Some(block) = layer.blocks.iter().find(|b| b.id == *block_id) {
                let combined_offset = xform_pt(*block_offset);
                let combined_xform = transform.compose(*block_transform);
                collect_pad_stream(
                    ctx,
                    layer,
                    cu_layer,
                    &block.primitives,
                    combined_offset,
                    combined_xform,
                    invert_polarity ^ *inst_invert,
                    depth + 1,
                    Some(prim_idx),
                    arc_tol,
                    side_vias,
                    via_tree,
                    seq,
                    out,
                    clears,
                )?;
            }
            continue;
        }

        let cur_seq = *seq;
        *seq += 1;

        if eff_pol == Polarity::Clear {
            let polys = flatten_primitive(layer, prim, arc_tol);
            let need_xform = depth > 0 || offset != PointNm::ZERO || !transform.is_identity();
            for mut poly in polys {
                if need_xform {
                    for pt in &mut poly.outer {
                        *pt = xform_pt(*pt);
                    }
                    for hole in &mut poly.holes {
                        for pt in hole {
                            *pt = xform_pt(*pt);
                        }
                    }
                }
                if poly.outer.len() < 3 {
                    continue;
                }
                if let Some(bbox) = polygon_bbox(&poly) {
                    clears.push(ClearClipEntry {
                        seq: cur_seq,
                        polygon: poly,
                        bbox,
                    });
                }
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

            let aper_func = ctx
                .board
                .meta
                .get(prim.meta_id)
                .aper_function
                .or_else(|| ctx.board.meta.get(ap.meta_id).aper_function);

            if is_explicit_non_pad(aper_func) {
                continue;
            }
            let is_sm_def = matches!(aper_func, Some(AperFunction::SmdPadSmDef));

            let world_pos = xform_pt(*position);
            let world_xf = transform.compose(*flash_xf);
            let tmp = Primitive {
                polarity: Polarity::Dark,
                draw_order: prim.draw_order,
                meta_id: prim.meta_id,
                kind: PrimitiveKind::Flash {
                    aperture_id: *aperture_id,
                    position: world_pos,
                    transform: world_xf,
                },
            };
            let polys = flatten_primitive(layer, &tmp, arc_tol);
            for polygon in polys {
                if polygon.outer.len() < 3 {
                    continue;
                }
                let Some(bbox) = polygon_bbox(&polygon) else {
                    continue;
                };
                if bbox.width() < MIN_PAD_DIM_NM || bbox.height() < MIN_PAD_DIM_NM {
                    continue;
                }
                let is_curved = match &ap.shape {
                    ApertureShape::Circle { .. } | ApertureShape::Obround { .. } => true,
                    ApertureShape::Macro(_) => polygon.outer.len() > 8,
                    ApertureShape::Rectangle { .. } | ApertureShape::Polygon { .. } => false,
                };
                let is_via_pad = match aper_func {
                    Some(AperFunction::ViaPad) => true,
                    Some(
                        AperFunction::SmdPadCuDef
                        | AperFunction::SmdPadSmDef
                        | AperFunction::ComponentPad
                        | AperFunction::FiducialPad
                        | AperFunction::CastellatedPad
                        | AperFunction::HeatsinkPad
                        | AperFunction::ThermalReliefPad,
                    ) => false,
                    _ => pad_sits_on_via(world_pos, &polygon, bbox, side_vias, via_tree),
                };
                let net_id = find_pad_net(cu_layer, world_pos, bbox);
                out.push((
                    cur_seq,
                    CopperPad {
                        polygon,
                        bbox,
                        center: world_pos,
                        layer_idx: cu_layer.layer_idx,
                        prim_idx,
                        is_sm_def,
                        is_via_pad,
                        is_curved,
                        net_id,
                    },
                ));
            }
        }
    }

    Ok(())
}

#[inline]
fn is_explicit_non_pad(aper_func: Option<AperFunction>) -> bool {
    matches!(
        aper_func,
        Some(
            AperFunction::Conductor
                | AperFunction::NonConductor
                | AperFunction::AntiPad
                | AperFunction::Profile
                | AperFunction::ComponentOutline
                | AperFunction::ComponentMain
                | AperFunction::ComponentPin
                | AperFunction::EtchedComponent
        )
    )
}

fn pad_sits_on_via(
    pad_center: PointNm,
    pad_poly: &PolygonNm,
    pad_bbox: BBoxNm,
    side_vias: &[&DrillFeature],
    via_tree: &RTree<IndexedBox>,
) -> bool {
    if side_vias.is_empty() {
        return false;
    }
    let query = bbox_to_aabb(pad_bbox);
    for hit in via_tree.locate_in_envelope_intersecting(&query) {
        let via = side_vias[hit.idx];
        let tol = i128::from(via.radius_nm.max(50_000));
        if via.center.dist_sq(pad_center) <= tol * tol
            || (pad_bbox.contains_point(via.center) && point_in_polygon(via.center, pad_poly))
        {
            return true;
        }
    }
    false
}

fn find_pad_net(
    cu_layer: &PreparedCopperLayer,
    center: PointNm,
    bbox: BBoxNm,
) -> Option<PhysicalNetId> {
    let query = bbox_to_aabb(bbox);
    for hit in cu_layer.tree.locate_in_envelope_intersecting(&query) {
        let entry = &cu_layer.polys[hit.idx];
        if entry.bbox.contains_point(center) && point_in_polygon(center, &entry.polygon) {
            return entry.net_id;
        }
    }
    None
}

// ---------------------------------------------------------------------------
// DRC020: Minimum solder mask expansion
// ---------------------------------------------------------------------------

fn check_min_mask_expansion(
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

            // Find an opening covering the pad center or overlapping the pad.
            // Find the best opening covering or overlapping the pad. When multiple openings
            // overlap (e.g. multi-layer mask or perimeter strip + local opening), evaluate
            // all overlapping openings and pick the one with the largest expansion.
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
                    DrcViolation {
                        rule_id: DrcRuleId::Drc020MinMaskExpansion,
                        category: DrcCategory::SolderMask,
                        severity: rule.severity,
                        title: format!("Missing solder mask opening ({side_label})"),
                        detail: format!(
                            "No solder mask opening covers copper pad on {}",
                            side_data.cu_layer.name
                        ),
                        measured_nm: Some(0),
                        required_nm: Some(req_nm),
                        layer_idx: fallback_mask_layer_idx.or(Some(pad.layer_idx)),
                        location_nm: pad.center,
                        witness_segment_nm: None,
                        affected_features: vec![(pad.layer_idx, pad.prim_idx)],
                    },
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
                    DrcViolation {
                        rule_id: DrcRuleId::Drc020MinMaskExpansion,
                        category: DrcCategory::SolderMask,
                        severity: rule.severity,
                        title: format!("Minimum mask expansion on {}", open.layer_name),
                        detail,
                        measured_nm: Some(expansion_nm),
                        required_nm: Some(req_nm),
                        layer_idx: Some(open.layer_idx),
                        location_nm: midpoint_nm(pt_pad, pt_open),
                        witness_segment_nm: Some((pt_pad, pt_open)),
                        affected_features: vec![(pad.layer_idx, pad.prim_idx)],
                    },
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

/// Exact minimum outward clearance from `pad`'s outer ring to `opening`'s boundary (outer + holes).
///
/// Returns `(expansion_nm, pt_on_pad, pt_on_opening, encroached)`.
fn pad_in_opening_min_expansion(
    pad: &PolygonNm,
    opening: &PolygonNm,
) -> (i64, PointNm, PointNm, bool) {
    // 1. If any vertex of `pad.outer` lies outside `opening`, mask encroaches on the pad (0 nm).
    for &v in &pad.outer {
        if !point_in_polygon(v, opening) {
            let pt_open = point_to_polygon_boundary_witness(v, opening).map_or(v, |(_, pt)| pt);
            return (0, v, pt_open, true);
        }
    }

    // 2. Measure minimum edge-to-edge distance between `pad.outer` and every boundary ring of `opening`.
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

fn check_max_mask_expansion(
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

            // Measure each outer edge of the mask opening to the nearest enclosed copper pad.
            // Measuring edge-to-pad avoids diagonal sqrt(2) false positives on square openings.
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
                    DrcViolation {
                        rule_id: DrcRuleId::Drc021MaxMaskExpansion,
                        category: DrcCategory::SolderMask,
                        severity: rule.severity,
                        title: format!("Oversized mask opening on {}", open.layer_name),
                        detail: format!(
                            "Solder mask opening expansion exceeds maximum limit on {}",
                            open.layer_name
                        ),
                        measured_nm: Some(meas_nm),
                        required_nm: Some(max_nm),
                        layer_idx: Some(open.layer_idx),
                        location_nm: midpoint_nm(pt_pad, pt_edge),
                        witness_segment_nm: Some((pt_pad, pt_edge)),
                        affected_features: vec![(pad.layer_idx, pad.prim_idx)],
                    },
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

fn check_exposed_non_pad_copper(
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

        // Pre-index TraceSegment/TraceArc primitives for openings that contain no pads at all.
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
                // Collect copper islands & physical nets belonging to the pad(s) inside this opening.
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
                            DrcViolation {
                                rule_id: DrcRuleId::Drc022ExposedNonPadCopper,
                                category: DrcCategory::SolderMask,
                                severity: rule.severity,
                                title: format!("Exposed non-pad copper on {}", open.layer_name),
                                detail: format!(
                                    "Solder mask opening exposes unrelated copper on {}",
                                    cu_layer.name
                                ),
                                measured_nm: None,
                                required_nm: None,
                                layer_idx: Some(open.layer_idx),
                                location_nm: pt_open,
                                witness_segment_nm: None,
                                affected_features,
                            },
                        );
                        if !pushed {
                            break 'sides;
                        }
                    }
                }
            } else {
                // Opening has no pads: flag only explicit trace/arc conductors exposed by it
                // (so custom G36/G37 region pads or fiducial areas don't trigger false positives).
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
                            DrcViolation {
                                rule_id: DrcRuleId::Drc022ExposedNonPadCopper,
                                category: DrcCategory::SolderMask,
                                severity: rule.severity,
                                title: format!("Exposed trace copper on {}", open.layer_name),
                                detail: format!(
                                    "Solder mask opening exposes copper trace on {}",
                                    cu_layer.name
                                ),
                                measured_nm: None,
                                required_nm: None,
                                layer_idx: Some(open.layer_idx),
                                location_nm: pt_open,
                                witness_segment_nm: None,
                                affected_features: vec![(cu_layer.layer_idx, tr.prim_idx)],
                            },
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

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicBool;

    use pcb_ir::{
        AperFunction, ApertureDef, ApertureId, ApertureShape, ApertureTransform, Board, CapStyle,
        CopperSide, DrillLayerKind, FeatureMeta, FilePolarity, Layer, LayerId, LayerRole,
        LayerSpan, MetaId, PointNm, Polarity, Primitive, PrimitiveKind, Side,
    };

    use crate::drc::{DrcRuleId, run_drc};
    use crate::rules::DrcRuleDeck;

    fn mask_only_deck() -> DrcRuleDeck {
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
        deck.silkscreen.to_pad.enabled = false;
        deck.silkscreen.to_drill.enabled = false;
        deck.silkscreen.to_board_edge.enabled = false;
        deck.board.min_slot_width.enabled = false;
        deck.board.copper_to_vscore.enabled = false;
        deck.solder_mask.min_mask_expansion.enabled = false;
        deck.solder_mask.max_mask_expansion.enabled = false;
        deck.solder_mask.exposed_non_pad_copper.enabled = false;
        deck
    }

    fn push_rect_flash(
        layer: &mut Layer,
        ap_id: u32,
        w: i64,
        h: i64,
        pos: PointNm,
        meta_id: MetaId,
    ) {
        layer.apertures.push(ApertureDef {
            id: ApertureId(ap_id),
            d_code: 10 + ap_id as i32,
            shape: ApertureShape::Rectangle {
                width_nm: w,
                height_nm: h,
                hole_diameter_nm: None,
            },
            meta_id,
        });
        layer.primitives.push(Primitive {
            polarity: Polarity::Dark,
            draw_order: ap_id,
            meta_id,
            kind: PrimitiveKind::Flash {
                aperture_id: ApertureId(ap_id),
                position: pos,
                transform: ApertureTransform::IDENTITY,
            },
        });
    }

    #[test]
    fn drc020_min_expansion_smdef_skip_and_tented_via_toggle() {
        let mut board = Board::new("mask_min");
        let sm_def_meta = board.meta.insert(FeatureMeta {
            aper_function: Some(AperFunction::SmdPadSmDef),
            ..FeatureMeta::default()
        });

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
        // Pad 0 at (1mm, 0): 1.0mm sq, opening 1.1mm sq -> 50um exact -> PASS
        push_rect_flash(
            &mut cu,
            0,
            1_000_000,
            1_000_000,
            PointNm::new(1_000_000, 0),
            MetaId::NONE,
        );
        // Pad 1 at (4mm, 0): 1.0mm sq, opening 1.099998mm sq -> 49_999nm -> FAIL
        push_rect_flash(
            &mut cu,
            1,
            1_000_000,
            1_000_000,
            PointNm::new(4_000_000, 0),
            MetaId::NONE,
        );
        // Pad 2 at (7mm, 0): SMD SmDef 1.0mm sq, opening 0.9mm sq (encroaches) -> auto-SKIP!
        push_rect_flash(
            &mut cu,
            2,
            1_000_000,
            1_000_000,
            PointNm::new(7_000_000, 0),
            sm_def_meta,
        );
        // Pad 3 at (10mm, 0): Via pad (0.6mm sq) with 0.3mm via drill, NO mask opening -> tented via
        push_rect_flash(
            &mut cu,
            3,
            600_000,
            600_000,
            PointNm::new(10_000_000, 0),
            MetaId::NONE,
        );
        board.layers.push(cu);

        let mut mask = Layer::new(
            LayerId(1),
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
            PointNm::new(1_000_000, 0),
            MetaId::NONE,
        );
        push_rect_flash(
            &mut mask,
            1,
            1_099_998,
            1_099_998,
            PointNm::new(4_000_000, 0),
            MetaId::NONE,
        );
        push_rect_flash(
            &mut mask,
            2,
            900_000,
            900_000,
            PointNm::new(7_000_000, 0),
            MetaId::NONE,
        );
        board.layers.push(mask);

        let mut drill = Layer::new(
            LayerId(2),
            "ViaDrill".into(),
            "via.xln".into(),
            LayerRole::Drill {
                plated: true,
                mixed_plating: false,
                span: LayerSpan::ThroughHole,
                kind: DrillLayerKind::Drill,
            },
        );
        drill.primitives.push(Primitive {
            polarity: Polarity::Dark,
            draw_order: 0,
            meta_id: MetaId::NONE,
            kind: PrimitiveKind::DrillHit {
                center: PointNm::new(10_000_000, 0),
                finished_diameter_nm: 300_000,
                plated: true,
                span: LayerSpan::ThroughHole,
                is_backdrill: false,
                tool_number: Some(1),
            },
        });
        board.layers.push(drill);

        let mut deck = mask_only_deck();
        deck.solder_mask.min_mask_expansion.enabled = true;
        deck.solder_mask.min_mask_expansion.value_nm = 50_000;
        deck.solder_mask.ignore_tented_vias = true;

        let cancel = AtomicBool::new(false);
        let r = run_drc(&board, None, &deck, &cancel, |_| {}).expect("drc ok");
        assert_eq!(r.violations.len(), 1);
        assert_eq!(r.violations[0].rule_id, DrcRuleId::Drc020MinMaskExpansion);
        assert_eq!(r.violations[0].measured_nm, Some(49_999));

        // Disable ignore_tented_vias -> tented via at (10mm, 0) now triggers DRC020.
        deck.solder_mask.ignore_tented_vias = false;
        let r2 = run_drc(&board, None, &deck, &cancel, |_| {}).expect("drc ok");
        assert_eq!(r2.violations.len(), 2);
    }

    #[test]
    fn drc021_max_expansion_exact_square_passes_and_oversized_fails() {
        let mut board = Board::new("mask_max");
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
        // Pad 0: 1.0mm sq with 1.4mm sq opening -> exact 200um expansion on all 4 sides -> PASS
        push_rect_flash(
            &mut cu,
            0,
            1_000_000,
            1_000_000,
            PointNm::new(2_000_000, 0),
            MetaId::NONE,
        );
        // Pad 1: 1.0mm sq with 1.400002mm sq opening -> 200_001nm expansion -> FAIL
        push_rect_flash(
            &mut cu,
            1,
            1_000_000,
            1_000_000,
            PointNm::new(6_000_000, 0),
            MetaId::NONE,
        );
        board.layers.push(cu);

        let mut mask = Layer::new(
            LayerId(1),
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
            1_400_000,
            1_400_000,
            PointNm::new(2_000_000, 0),
            MetaId::NONE,
        );
        push_rect_flash(
            &mut mask,
            1,
            1_400_002,
            1_400_002,
            PointNm::new(6_000_000, 0),
            MetaId::NONE,
        );
        board.layers.push(mask);

        let mut deck = mask_only_deck();
        deck.solder_mask.max_mask_expansion.enabled = true;
        deck.solder_mask.max_mask_expansion.value_nm = 200_000;

        let cancel = AtomicBool::new(false);
        let r = run_drc(&board, None, &deck, &cancel, |_| {}).expect("drc ok");
        assert_eq!(r.violations.len(), 1);
        assert_eq!(r.violations[0].rule_id, DrcRuleId::Drc021MaxMaskExpansion);
        assert_eq!(r.violations[0].measured_nm, Some(200_001));
    }

    #[test]
    fn drc022_exposed_non_pad_copper_flags_foreign_trace_ignores_connected_trace() {
        let mut board = Board::new("mask_exposed");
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
        // Pad at (5mm, 5mm), 1mm x 1mm
        push_rect_flash(
            &mut cu,
            0,
            1_000_000,
            1_000_000,
            PointNm::new(5_000_000, 5_000_000),
            MetaId::NONE,
        );
        // Connected trace exiting pad to the left (same copper island -> must PASS)
        cu.primitives.push(Primitive {
            polarity: Polarity::Dark,
            draw_order: 1,
            meta_id: MetaId::NONE,
            kind: PrimitiveKind::TraceSegment {
                start: PointNm::new(5_000_000, 5_000_000),
                end: PointNm::new(2_000_000, 5_000_000),
                width_nm: 200_000,
                cap_style: CapStyle::Round,
            },
        });
        // Foreign trace passing at x = 5.75mm (inside oversized 1.8mm mask opening [4.1..5.9] -> must FAIL!)
        cu.primitives.push(Primitive {
            polarity: Polarity::Dark,
            draw_order: 2,
            meta_id: MetaId::NONE,
            kind: PrimitiveKind::TraceSegment {
                start: PointNm::new(5_750_000, 3_000_000),
                end: PointNm::new(5_750_000, 7_000_000),
                width_nm: 150_000,
                cap_style: CapStyle::Round,
            },
        });
        board.layers.push(cu);

        let mut mask = Layer::new(
            LayerId(1),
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
            1_800_000,
            1_800_000,
            PointNm::new(5_000_000, 5_000_000),
            MetaId::NONE,
        );
        board.layers.push(mask);

        let mut deck = mask_only_deck();
        deck.solder_mask.exposed_non_pad_copper.enabled = true;

        let cancel = AtomicBool::new(false);
        let r = run_drc(&board, None, &deck, &cancel, |_| {}).expect("drc ok");
        assert_eq!(r.violations.len(), 1);
        assert_eq!(
            r.violations[0].rule_id,
            DrcRuleId::Drc022ExposedNonPadCopper
        );
    }

    fn push_shaped_flash(
        layer: &mut Layer,
        ap_id: u32,
        shape: ApertureShape,
        pos: PointNm,
        transform: ApertureTransform,
        polarity: Polarity,
        draw_order: u32,
    ) {
        layer.apertures.push(ApertureDef {
            id: ApertureId(ap_id),
            d_code: 10 + ap_id as i32,
            shape,
            meta_id: MetaId::NONE,
        });
        layer.primitives.push(Primitive {
            polarity,
            draw_order,
            meta_id: MetaId::NONE,
            kind: PrimitiveKind::Flash {
                aperture_id: ApertureId(ap_id),
                position: pos,
                transform,
            },
        });
    }

    #[test]
    fn drc020_curved_and_rotated_exact_nominal_expansion_pass_while_real_shortfall_fails() {
        let mut board = Board::new("mask_chord_tol");
        let mut cu = Layer::new(
            LayerId(0),
            "Top".into(),
            "top.gtl".into(),
            LayerRole::Copper {
                index: 1,
                side: CopperSide::Top,
                kind: None,
            },
        );
        let mut mask = Layer::new(
            LayerId(1),
            "TopMask".into(),
            "top.gts".into(),
            LayerRole::SolderMask {
                side: Side::Top,
                index: 1,
            },
        );
        mask.file_polarity = FilePolarity::Negative;

        // 1. Circular pad (0.500mm) + exact 0.050mm expansion (0.600mm mask) -> PASS (chord sagitta tolerated).
        push_shaped_flash(
            &mut cu,
            0,
            ApertureShape::Circle {
                diameter_nm: 500_000,
                hole_diameter_nm: None,
            },
            PointNm::new(1_000_000, 0),
            ApertureTransform::IDENTITY,
            Polarity::Dark,
            0,
        );
        push_shaped_flash(
            &mut mask,
            0,
            ApertureShape::Circle {
                diameter_nm: 600_000,
                hole_diameter_nm: None,
            },
            PointNm::new(1_000_000, 0),
            ApertureTransform::IDENTITY,
            Polarity::Dark,
            0,
        );

        // 2. Obround pad (0.500x1.000mm) + exact 0.050mm expansion (0.600x1.100mm) -> PASS.
        push_shaped_flash(
            &mut cu,
            1,
            ApertureShape::Obround {
                width_nm: 500_000,
                height_nm: 1_000_000,
                hole_diameter_nm: None,
            },
            PointNm::new(3_000_000, 0),
            ApertureTransform::IDENTITY,
            Polarity::Dark,
            1,
        );
        push_shaped_flash(
            &mut mask,
            1,
            ApertureShape::Obround {
                width_nm: 600_000,
                height_nm: 1_100_000,
                hole_diameter_nm: None,
            },
            PointNm::new(3_000_000, 0),
            ApertureTransform::IDENTITY,
            Polarity::Dark,
            1,
        );

        // 3. 45-degree rotated rectangle (0.500x1.000mm) + exact 0.050mm expansion -> PASS.
        let rot45 = ApertureTransform {
            scale_ppm: 1_000_000,
            mirror: pcb_ir::MirrorMode::None,
            rotation_udeg: 45_000_000,
        };
        push_shaped_flash(
            &mut cu,
            2,
            ApertureShape::Rectangle {
                width_nm: 500_000,
                height_nm: 1_000_000,
                hole_diameter_nm: None,
            },
            PointNm::new(5_000_000, 0),
            rot45,
            Polarity::Dark,
            2,
        );
        push_shaped_flash(
            &mut mask,
            2,
            ApertureShape::Rectangle {
                width_nm: 600_000,
                height_nm: 1_100_000,
                hole_diameter_nm: None,
            },
            PointNm::new(5_000_000, 0),
            rot45,
            Polarity::Dark,
            2,
        );

        // 4. Genuine under-expansion: 0.500mm circular pad + 0.590mm mask (45 um < 50 um) -> FAIL.
        cu.primitives.push(Primitive {
            polarity: Polarity::Dark,
            draw_order: 3,
            meta_id: MetaId::NONE,
            kind: PrimitiveKind::Flash {
                aperture_id: ApertureId(0),
                position: PointNm::new(7_000_000, 0),
                transform: ApertureTransform::IDENTITY,
            },
        });
        push_shaped_flash(
            &mut mask,
            3,
            ApertureShape::Circle {
                diameter_nm: 590_000,
                hole_diameter_nm: None,
            },
            PointNm::new(7_000_000, 0),
            ApertureTransform::IDENTITY,
            Polarity::Dark,
            3,
        );

        board.layers.push(cu);
        board.layers.push(mask);

        let mut deck = mask_only_deck();
        deck.solder_mask.min_mask_expansion.enabled = true;
        deck.solder_mask.min_mask_expansion.value_nm = 50_000;

        let cancel = AtomicBool::new(false);
        let r = run_drc(&board, None, &deck, &cancel, |_| {}).expect("drc ok");
        assert_eq!(r.violations.len(), 1);
        assert_eq!(r.violations[0].rule_id, DrcRuleId::Drc020MinMaskExpansion);
        assert!(r.violations[0].measured_nm.unwrap() <= 45_000);
    }

    #[test]
    fn drc020_lpc_clear_erased_and_trimmed_pads_and_submicron_dummy_ignored() {
        let mut board = Board::new("mask_lpc_clear");
        let mut cu = Layer::new(
            LayerId(0),
            "Top".into(),
            "top.gtl".into(),
            LayerRole::Copper {
                index: 1,
                side: CopperSide::Top,
                kind: None,
            },
        );
        let mut mask = Layer::new(
            LayerId(1),
            "TopMask".into(),
            "top.gts".into(),
            LayerRole::SolderMask {
                side: Side::Top,
                index: 1,
            },
        );
        mask.file_polarity = FilePolarity::Negative;

        // 1. Dark pad at (1mm, 0) completely erased by later %LPC% clear flash -> no violation.
        push_rect_flash(
            &mut cu,
            0,
            500_000,
            500_000,
            PointNm::new(1_000_000, 0),
            MetaId::NONE,
        );
        push_shaped_flash(
            &mut cu,
            1,
            ApertureShape::Rectangle {
                width_nm: 600_000,
                height_nm: 600_000,
                hole_diameter_nm: None,
            },
            PointNm::new(1_000_000, 0),
            ApertureTransform::IDENTITY,
            Polarity::Clear,
            1,
        );

        // 2. Dark pad at (4mm, 0) trimmed on right by %LPC% clear flash; mask covers remaining half with 50um margin.
        push_rect_flash(
            &mut cu,
            2,
            1_000_000,
            500_000,
            PointNm::new(4_000_000, 0),
            MetaId::NONE,
        );
        push_shaped_flash(
            &mut cu,
            3,
            ApertureShape::Rectangle {
                width_nm: 600_000,
                height_nm: 600_000,
                hole_diameter_nm: None,
            },
            PointNm::new(4_300_000, 0),
            ApertureTransform::IDENTITY,
            Polarity::Clear,
            3,
        );
        // Remaining copper is x in [3.500mm .. 4.000mm], y in [-0.250mm .. 0.250mm] (center 3.750mm, 0).
        // Mask opening covers [3.450mm .. 4.050mm], [-0.300mm .. 0.300mm] -> exact 50um expansion!
        push_rect_flash(
            &mut mask,
            0,
            600_000,
            600_000,
            PointNm::new(3_750_000, 0),
            MetaId::NONE,
        );

        // 3. Degenerate sub-micron (100nm) dummy flash at (7mm, 0) with no mask -> ignored.
        push_shaped_flash(
            &mut cu,
            4,
            ApertureShape::Circle {
                diameter_nm: 100,
                hole_diameter_nm: None,
            },
            PointNm::new(7_000_000, 0),
            ApertureTransform::IDENTITY,
            Polarity::Dark,
            4,
        );

        board.layers.push(cu);
        board.layers.push(mask);

        let mut deck = mask_only_deck();
        deck.solder_mask.min_mask_expansion.enabled = true;
        deck.solder_mask.min_mask_expansion.value_nm = 50_000;

        let cancel = AtomicBool::new(false);
        let r = run_drc(&board, None, &deck, &cancel, |_| {}).expect("drc ok");
        assert!(
            r.violations.is_empty(),
            "expected 0 violations, got {:?}",
            r.violations
        );
    }
}
