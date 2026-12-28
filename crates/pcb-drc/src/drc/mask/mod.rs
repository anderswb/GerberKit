//! Solder mask expansion and exposed non-pad copper DRC checks (`DRC020`–`DRC022`).

mod checks;

#[cfg(test)]
mod tests;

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
    DrcContext, DrcError, IndexedBox, PreparedCopperLayer, ProgressTracker, RuleResult,
    bbox_to_aabb, check_cancelled,
};

/// Maximum recursion depth when expanding `%AB%` / `%SR%` blocks on copper layers.
pub(super) const MAX_BLOCK_DEPTH: usize = 16;

/// Minimum pad bounding-box width/height in nanometers (`1 µm`) to ignore degenerate
/// sub-micron anti-pad helper flashes (e.g. Allegro `0.0001 mm` dummy flashes).
const MIN_PAD_DIM_NM: i128 = 1_000;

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

/// Prepared per-side solder mask and outer copper pad bundle.
pub(super) struct PreparedMaskSide<'a> {
    pub side: Side,
    pub cu_layer: &'a PreparedCopperLayer,
    pub openings: Vec<MaskOpening>,
    pub opening_tree: RTree<IndexedBox>,
    pub pads: Vec<CopperPad>,
    pub pad_tree: RTree<IndexedBox>,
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

    progress.set_stage("Preparing solder mask geometry");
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
        progress.set_stage("Checking minimum solder mask expansion");
        results.push(checks::check_min_mask_expansion(ctx, &sides)?);
        progress.complete_check("Checked minimum solder mask expansion");
    }

    if max_enabled {
        check_cancelled(ctx.cancel)?;
        progress.set_stage("Checking maximum solder mask expansion");
        results.push(checks::check_max_mask_expansion(ctx, &sides)?);
        progress.complete_check("Checked maximum solder mask expansion");
    }

    if exp_enabled {
        check_cancelled(ctx.cancel)?;
        progress.set_stage("Checking exposed non-pad copper");
        results.push(checks::check_exposed_non_pad_copper(ctx, &sides)?);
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
        let mut skipped = 0usize;
        for polygon in flattened {
            if polygon.outer.len() < 3 {
                continue;
            }
            let Some(bbox) = polygon_bbox(&polygon) else {
                continue;
            };
            if ctx.filter_outside_profile() && ctx.is_poly_completely_outside_outer(bbox, &polygon)
            {
                skipped += 1;
                continue;
            }
            openings.push(MaskOpening {
                polygon,
                bbox,
                layer_idx,
                layer_name: layer.name.clone(),
            });
        }
        ctx.record_excluded_outside_profile(skipped);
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
                if ctx.filter_outside_profile()
                    && ctx.is_poly_completely_outside_outer(bbox, &polygon)
                {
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
