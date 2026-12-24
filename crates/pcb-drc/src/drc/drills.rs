//! Drill, annular ring, hole clearance, and backdrill DRC checks (`DRC010`–`DRC018`).

use std::collections::HashMap;

use pcb_geom::{
    compute_aperture_bbox, compute_primitive_bbox, flatten_primitive, linearize_contour,
    point_in_polygon, point_in_ring, transform_bbox,
};
use pcb_ir::{
    AperFunction, ApertureId, ApertureTransform, BBoxNm, Contour, ContourSegment, Layer, LayerRole,
    LayerSpan, MetaId, PhysicalNetId, PointNm, Polarity, PolygonNm, Primitive, PrimitiveKind,
};
use rayon::prelude::*;
use rstar::RTree;

use crate::drc::{
    DrcContext, DrcError, DrcRuleId, DrcViolation, IndexedBox, PreparedCopperLayer,
    ProgressTracker, RuleResult, bbox_axis_distance_nm, bbox_expanded, bbox_to_aabb,
    check_cancelled, dist_nm_i64, drill_layer_copper_span, effective_prim_span, is_backdrill_layer,
    midpoint_nm, point_in_poly_entry, point_to_poly_entry_boundary_witness,
    point_to_poly_entry_witness, point_to_polygon_boundary_witness, point_to_polygon_witness,
    point_to_segment_exact, push_violation, ring_to_bbox, segment_to_polygon_boundary_witness,
    segment_to_polygon_witness, segment_to_segment_exact, sort_violations, trim_span_by_backdrill,
};
use crate::rules::{CopperDistanceRule, DrcCategory, DrcSeverity};

/// Maximum recursion depth when expanding `%AB%` / `%SR%` blocks on drill layers.
const MAX_BLOCK_DEPTH: usize = 16;

/// Normalized drill hole or routed slot feature collected from `LayerRole::Drill` layers.
#[derive(Debug, Clone)]
pub(crate) struct DrillFeature {
    pub layer_idx: usize,
    pub prim_idx: usize,
    pub layer_name: String,
    pub center: PointNm,
    /// Linearized centerline segments for `DrillSlot` (`empty` for circular `DrillHit`).
    pub slot_segments: Vec<(PointNm, PointNm)>,
    pub diameter_nm: i64,
    pub radius_nm: i64,
    pub bbox: BBoxNm,
    pub plated: bool,
    pub is_slot: bool,
    pub is_via: bool,
    pub is_backdrill: bool,
    pub raw_span: LayerSpan,
    /// Clamped inclusive 1-based copper layer span `(from, to)`, or `(0, 0)` if no copper layers exist.
    pub copper_span: (u16, u16),
    /// Remaining plated copper span after trimming by matching backdrills.
    pub trimmed_span: Option<(u16, u16)>,
    /// Physical net ID of this plated drill (or of the host PTH for a backdrill), when known.
    pub net_id: Option<PhysicalNetId>,
}

impl DrillFeature {
    /// Effective copper span for overlap tests (trimmed span for plated drills, raw span otherwise).
    #[inline]
    pub(crate) fn overlap_span(&self) -> Option<(u16, u16)> {
        if self.plated && !self.is_backdrill {
            self.trimmed_span
        } else if self.copper_span != (0, 0) {
            Some(self.copper_span)
        } else {
            None
        }
    }

    /// Returns `true` if this drill spans copper layer `cu_idx` (or all layers when `copper_span == (0, 0)`).
    #[inline]
    pub(crate) fn spans_copper(&self, cu_idx: u16) -> bool {
        let span = if self.plated && !self.is_backdrill {
            self.trimmed_span
        } else if self.copper_span != (0, 0) {
            Some(self.copper_span)
        } else {
            None
        };
        match span {
            Some((from, to)) => from <= cu_idx && cu_idx <= to,
            None => false,
        }
    }
}

/// Evaluate all enabled drill, annular ring, and backdrill rules (`DRC010`–`DRC018`).
pub(crate) fn check_drills(
    ctx: &DrcContext<'_>,
    progress: &ProgressTracker<'_>,
) -> Result<Vec<RuleResult>, DrcError> {
    let drills = collect_drills(ctx)?;
    let mut results = Vec::new();

    if ctx.deck.drills.min_pth_annular_ring.enabled {
        check_cancelled(ctx.cancel)?;
        let include_vias = !ctx.deck.drills.min_via_annular_ring.enabled;
        results.push(check_annular_ring(
            ctx,
            &drills,
            DrcRuleId::Drc010PthAnnularRing,
            ctx.deck.drills.min_pth_annular_ring,
            false,
            include_vias,
        )?);
        progress.complete_check("Checked PTH annular ring");
    }

    if ctx.deck.drills.min_via_annular_ring.enabled {
        check_cancelled(ctx.cancel)?;
        results.push(check_annular_ring(
            ctx,
            &drills,
            DrcRuleId::Drc011ViaAnnularRing,
            ctx.deck.drills.min_via_annular_ring,
            true,
            false,
        )?);
        progress.complete_check("Checked via annular ring");
    }

    if ctx.deck.drills.min_hole_size.enabled {
        check_cancelled(ctx.cancel)?;
        results.push(check_min_hole_size(ctx, &drills)?);
        progress.complete_check("Checked minimum hole size");
    }

    if ctx.deck.drills.max_aspect_ratio.enabled {
        check_cancelled(ctx.cancel)?;
        results.push(check_max_aspect_ratio(ctx, &drills)?);
        progress.complete_check("Checked drill aspect ratio");
    }

    if ctx.deck.drills.pth_to_copper.enabled {
        check_cancelled(ctx.cancel)?;
        results.push(check_pth_to_copper(ctx, &drills)?);
        progress.complete_check("Checked PTH to copper clearance");
    }

    if ctx.deck.drills.npth_to_copper.enabled {
        check_cancelled(ctx.cancel)?;
        results.push(check_npth_to_copper(ctx, &drills)?);
        progress.complete_check("Checked NPTH to copper clearance");
    }

    if ctx.deck.drills.drill_to_drill.enabled {
        check_cancelled(ctx.cancel)?;
        results.push(check_drill_to_drill(ctx, &drills)?);
        progress.complete_check("Checked drill-to-drill clearance");
    }

    if ctx.deck.drills.drill_to_board_edge.enabled {
        check_cancelled(ctx.cancel)?;
        results.push(check_drill_to_board_edge(ctx, &drills)?);
        progress.complete_check("Checked drill to board edge");
    }

    if ctx.deck.drills.backdrill_to_copper.enabled {
        check_cancelled(ctx.cancel)?;
        results.push(check_backdrill_to_copper(ctx, &drills)?);
        progress.complete_check("Checked backdrill to copper clearance");
    }

    Ok(results)
}

// ---------------------------------------------------------------------------
// Drill collection, backdrill span trimming, and shared capsule geometry
// ---------------------------------------------------------------------------

/// Collect all drills across `LayerRole::Drill` layers, resolving backdrill span trimming
/// and physical net IDs.
pub(crate) fn collect_drills(ctx: &DrcContext<'_>) -> Result<Vec<DrillFeature>, DrcError> {
    let arc_tol = ctx.arc_tol_nm();
    let via_max_drill_nm = ctx.deck.options.via_max_drill_nm;

    // Fast O(1) lookup from `(layer_idx, prim_idx)` to `PhysicalNetId` for plated bridges.
    let mut bridge_nets: HashMap<(usize, usize), PhysicalNetId> = HashMap::new();
    if let Some(nl) = ctx.physical_netlist {
        for (bridge, &net_opt) in nl.bridges.iter().zip(&nl.bridge_to_net) {
            if let Some(net_id) = net_opt {
                bridge_nets.insert((bridge.layer_idx, bridge.prim_idx as usize), net_id);
            }
        }
    }

    let mut drills = Vec::new();
    for (layer_idx, layer) in ctx.board.layers.iter().enumerate() {
        let LayerRole::Drill {
            span: layer_span, ..
        } = layer.role
        else {
            continue;
        };
        check_cancelled(ctx.cancel)?;
        collect_drill_stream(
            ctx,
            layer,
            layer_idx,
            layer_span,
            &layer.primitives,
            PointNm::ZERO,
            ApertureTransform::IDENTITY,
            0,
            None,
            arc_tol,
            via_max_drill_nm,
            &bridge_nets,
            &mut drills,
        )?;
    }

    // Separate indices of backdrills so we can trim host plated drill spans and attach host nets.
    let backdrill_indices: Vec<usize> = drills
        .iter()
        .enumerate()
        .filter_map(|(idx, d)| d.is_backdrill.then_some(idx))
        .collect();

    if !backdrill_indices.is_empty() {
        let backdrills_snapshot: Vec<(PointNm, i64, (u16, u16), BBoxNm)> = backdrill_indices
            .iter()
            .map(|&idx| {
                let bd = &drills[idx];
                (bd.center, bd.radius_nm, bd.copper_span, bd.bbox)
            })
            .collect();

        let mut host_nets: Vec<Option<PhysicalNetId>> = vec![None; backdrill_indices.len()];

        for drill in &mut drills {
            if drill.is_backdrill || !drill.plated {
                continue;
            }
            for (k, &(bd_center, bd_radius, bd_span, bd_bbox)) in
                backdrills_snapshot.iter().enumerate()
            {
                if bd_span == (0, 0) {
                    continue;
                }
                if !backdrill_matches_drill(
                    bd_center,
                    bd_radius,
                    bd_bbox,
                    drill.center,
                    drill.radius_nm,
                    drill.bbox,
                    drill.is_slot,
                ) {
                    continue;
                }
                drill.trimmed_span = drill
                    .trimmed_span
                    .and_then(|s| trim_span_by_backdrill(s, bd_span));
                if host_nets[k].is_none() {
                    host_nets[k] = drill.net_id;
                }
            }
        }

        // Attach host net ID to each backdrill (falling back to any copper island on its
        // host drill's remaining layers if bridge lookup didn't have one).
        for (&bd_idx, host_net) in backdrill_indices.iter().zip(host_nets) {
            if let Some(net_id) = host_net {
                drills[bd_idx].net_id = Some(net_id);
            }
        }
    }

    // Fallback net resolution for plated drills that weren't in `bridge_nets` (e.g. single-layer
    // boards or hand-built `PhysicalNetlist` fixtures in tests).
    if ctx.physical_netlist.is_some() {
        for drill in &mut drills {
            if drill.net_id.is_some() || !drill.plated || drill.is_backdrill {
                continue;
            }
            if let Some((from, to)) = drill.trimmed_span {
                for cu in &ctx.copper_layers {
                    if cu.copper_layer_index < from || cu.copper_layer_index > to {
                        continue;
                    }
                    if let Some(net_id) = find_enclosing_island_net(cu, drill.center) {
                        drill.net_id = Some(net_id);
                        break;
                    }
                }
            }
        }
        // Propagate newly resolved host nets to matching backdrills.
        for &bd_idx in &backdrill_indices {
            if drills[bd_idx].net_id.is_some() {
                continue;
            }
            let (bd_c, bd_r, bd_bb) = (
                drills[bd_idx].center,
                drills[bd_idx].radius_nm,
                drills[bd_idx].bbox,
            );
            let found = drills.iter().find_map(|d| {
                if !d.is_backdrill
                    && d.plated
                    && d.net_id.is_some()
                    && backdrill_matches_drill(
                        bd_c,
                        bd_r,
                        bd_bb,
                        d.center,
                        d.radius_nm,
                        d.bbox,
                        d.is_slot,
                    )
                {
                    d.net_id
                } else {
                    None
                }
            });
            drills[bd_idx].net_id = found;
        }
    }

    Ok(drills)
}

#[allow(clippy::too_many_arguments)]
fn collect_drill_stream(
    ctx: &DrcContext<'_>,
    layer: &Layer,
    layer_idx: usize,
    layer_span: LayerSpan,
    primitives: &[Primitive],
    offset: PointNm,
    transform: ApertureTransform,
    depth: usize,
    parent_prim_idx: Option<usize>,
    arc_tol: i64,
    via_max_drill_nm: i64,
    bridge_nets: &HashMap<(usize, usize), PhysicalNetId>,
    out: &mut Vec<DrillFeature>,
) -> Result<(), DrcError> {
    if depth > MAX_BLOCK_DEPTH {
        return Ok(());
    }
    let xform_pt = |p: PointNm| -> PointNm {
        let lp = transform.apply_point(p);
        PointNm::new(lp.x.saturating_add(offset.x), lp.y.saturating_add(offset.y))
    };
    let scale = transform.scale_f64();

    for (i, prim) in primitives.iter().enumerate() {
        if i & 127 == 0 {
            check_cancelled(ctx.cancel)?;
        }
        if prim.polarity == Polarity::Clear {
            continue;
        }
        let prim_idx = parent_prim_idx.unwrap_or(i);
        match &prim.kind {
            PrimitiveKind::DrillHit {
                center,
                finished_diameter_nm,
                plated,
                span: prim_span,
                is_backdrill: prim_is_backdrill,
                tool_number,
            } => {
                let c = xform_pt(*center);
                let diam = ((*finished_diameter_nm as f64) * scale).round() as i64;
                let radius = (diam / 2).max(0);
                let aper_func = resolve_drill_aper_function(ctx, layer, prim, *tool_number);
                let raw_span = effective_prim_span(layer_span, *prim_span);
                let is_backdrill = is_backdrill_layer(raw_span, *prim_is_backdrill)
                    || matches!(aper_func, Some(AperFunction::Backdrill));
                let copper_span = drill_layer_copper_span(raw_span, &ctx.all_copper_indices);
                let trimmed_span = (copper_span != (0, 0)).then_some(copper_span);
                let is_via = !is_backdrill
                    && *plated
                    && match aper_func {
                        Some(AperFunction::ViaDrill) => true,
                        Some(
                            AperFunction::ComponentDrill
                            | AperFunction::MechanicalDrill
                            | AperFunction::Backdrill,
                        ) => false,
                        _ => diam > 0 && diam <= via_max_drill_nm,
                    };
                let net_id = if *plated && !is_backdrill {
                    bridge_nets.get(&(layer_idx, prim_idx)).copied()
                } else {
                    None
                };
                out.push(DrillFeature {
                    layer_idx,
                    prim_idx,
                    layer_name: layer.name.clone(),
                    center: c,
                    slot_segments: Vec::new(),
                    diameter_nm: diam,
                    radius_nm: radius,
                    bbox: BBoxNm::from_point(c).expand_by(radius),
                    plated: *plated,
                    is_slot: false,
                    is_via,
                    is_backdrill,
                    raw_span,
                    copper_span,
                    trimmed_span,
                    net_id,
                });
            }
            PrimitiveKind::DrillSlot {
                path,
                width_nm,
                plated,
                span: prim_span,
                tool_number,
            } => {
                let segs = linearize_slot_path(path, xform_pt, transform.is_odd_mirror(), arc_tol);
                if segs.is_empty() {
                    continue;
                }
                let width = ((*width_nm as f64) * scale).round() as i64;
                let radius = (width / 2).max(0);
                let mut bbox = BBoxNm::from_point(segs[0].0).expand_point(segs[0].1);
                for &(a, b) in &segs[1..] {
                    bbox = bbox.expand_point(a).expand_point(b);
                }
                let center = midpoint_nm(segs[0].0, segs[0].1);
                let aper_func = resolve_drill_aper_function(ctx, layer, prim, *tool_number);
                let raw_span = effective_prim_span(layer_span, *prim_span);
                let is_backdrill = is_backdrill_layer(raw_span, false)
                    || matches!(aper_func, Some(AperFunction::Backdrill));
                let copper_span = drill_layer_copper_span(raw_span, &ctx.all_copper_indices);
                let trimmed_span = (copper_span != (0, 0)).then_some(copper_span);
                let net_id = if *plated && !is_backdrill {
                    bridge_nets.get(&(layer_idx, prim_idx)).copied()
                } else {
                    None
                };
                out.push(DrillFeature {
                    layer_idx,
                    prim_idx,
                    layer_name: layer.name.clone(),
                    center,
                    slot_segments: segs,
                    diameter_nm: width,
                    radius_nm: radius,
                    bbox: bbox.expand_by(radius),
                    plated: *plated,
                    is_slot: true,
                    is_via: false,
                    is_backdrill,
                    raw_span,
                    copper_span,
                    trimmed_span,
                    net_id,
                });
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
                    collect_drill_stream(
                        ctx,
                        layer,
                        layer_idx,
                        layer_span,
                        &block.primitives,
                        combined_offset,
                        combined_xform,
                        depth + 1,
                        Some(prim_idx),
                        arc_tol,
                        via_max_drill_nm,
                        bridge_nets,
                        out,
                    )?;
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn resolve_drill_aper_function(
    ctx: &DrcContext<'_>,
    layer: &Layer,
    prim: &Primitive,
    tool_number: Option<u32>,
) -> Option<AperFunction> {
    if let Some(af) = ctx.board.meta.get(prim.meta_id).aper_function {
        return Some(af);
    }
    if let Some(tn) = tool_number
        && let Ok(d_code) = i32::try_from(tn)
        && let Some(ap) = layer.apertures.iter().find(|a| a.d_code == d_code)
    {
        return ctx.board.meta.get(ap.meta_id).aper_function;
    }
    None
}

fn linearize_slot_path(
    path: &[ContourSegment],
    xform_pt: impl Fn(PointNm) -> PointNm,
    odd_mirror: bool,
    arc_tol: i64,
) -> Vec<(PointNm, PointNm)> {
    let mut segs = Vec::new();
    for seg in path {
        match *seg {
            ContourSegment::Line { start, end } => {
                segs.push((xform_pt(start), xform_pt(end)));
            }
            ContourSegment::Arc {
                start,
                end,
                center,
                clockwise,
                full_circle,
            } => {
                let cw = if odd_mirror { !clockwise } else { clockwise };
                let contour = Contour {
                    segments: vec![ContourSegment::Arc {
                        start,
                        end,
                        center,
                        clockwise: cw,
                        full_circle,
                    }],
                };
                let pts = linearize_contour(&contour, arc_tol);
                if pts.len() >= 2 {
                    let seg_count = if full_circle && pts.len() >= 3 {
                        pts.len()
                    } else {
                        pts.len() - 1
                    };
                    for k in 0..seg_count {
                        segs.push((xform_pt(pts[k]), xform_pt(pts[(k + 1) % pts.len()])));
                    }
                } else {
                    segs.push((xform_pt(start), xform_pt(end)));
                }
            }
        }
    }
    segs
}

#[inline]
fn backdrill_matches_drill(
    bd_center: PointNm,
    bd_radius: i64,
    bd_bbox: BBoxNm,
    drill_center: PointNm,
    drill_radius: i64,
    drill_bbox: BBoxNm,
    drill_is_slot: bool,
) -> bool {
    if drill_is_slot {
        return crate::drc::bboxes_overlap(bd_bbox, drill_bbox);
    }
    let reach = i128::from(drill_radius.max(bd_radius));
    drill_center.dist_sq(bd_center) <= reach * reach
}

fn find_enclosing_island_net(cu: &PreparedCopperLayer, pt: PointNm) -> Option<PhysicalNetId> {
    let query = bbox_to_aabb(BBoxNm::from_point(pt));
    for hit in cu.tree.locate_in_envelope_intersecting(&query) {
        let entry = &cu.polys[hit.idx];
        if entry.bbox.contains_point(pt) && point_in_polygon(pt, &entry.polygon) {
            return entry.net_id;
        }
    }
    None
}

/// Point on circle wall `(center, radius_nm)` in the direction of `target`.
#[inline]
pub(crate) fn wall_point_towards(center: PointNm, radius_nm: i64, target: PointNm) -> PointNm {
    if radius_nm <= 0 || center == target {
        return center;
    }
    let dx = (i128::from(target.x) - i128::from(center.x)) as f64;
    let dy = (i128::from(target.y) - i128::from(center.y)) as f64;
    let len = dx.hypot(dy);
    if len < 1.0 {
        return center;
    }
    let scale = (radius_nm as f64) / len;
    PointNm::new(
        center.x.saturating_add((dx * scale).round() as i64),
        center.y.saturating_add((dy * scale).round() as i64),
    )
}

/// Exact distance from a drill hole/slot wall to solid polygon `poly`.
///
/// Returns `(wall_clearance_nm, pt_on_drill_wall, pt_on_poly, overlapping_or_touching)`.
pub(crate) fn drill_to_polygon_witness(
    drill: &DrillFeature,
    poly: &PolygonNm,
) -> (i64, PointNm, PointNm, bool) {
    if !drill.is_slot || drill.slot_segments.is_empty() {
        let (d_center, pt_poly, inside) = point_to_polygon_witness(drill.center, poly);
        if inside || d_center <= drill.radius_nm {
            return (0, pt_poly, pt_poly, true);
        }
        let wall_dist = d_center - drill.radius_nm;
        let pt_wall = wall_point_towards(drill.center, drill.radius_nm, pt_poly);
        return (wall_dist, pt_wall, pt_poly, false);
    }

    let mut best: Option<(i64, PointNm, PointNm)> = None;
    for &(a, b) in &drill.slot_segments {
        let (d_seg, pt_seg, pt_poly, hit) = segment_to_polygon_witness(a, b, poly);
        if hit || d_seg <= drill.radius_nm {
            return (0, pt_poly, pt_poly, true);
        }
        if best.is_none_or(|(bd, _, _)| d_seg < bd) {
            best = Some((d_seg, pt_seg, pt_poly));
        }
    }
    match best {
        Some((d_seg, pt_seg, pt_poly)) => {
            let wall_dist = d_seg - drill.radius_nm;
            let pt_wall = wall_point_towards(pt_seg, drill.radius_nm, pt_poly);
            (wall_dist, pt_wall, pt_poly, false)
        }
        None => (i64::MAX, drill.center, drill.center, false),
    }
}

/// Exact wall-to-wall distance between two drills (circle or slot).
///
/// Returns `(wall_clearance_nm, pt_on_a_wall, pt_on_b_wall, overlapping_or_touching)`.
fn drill_to_drill_witness(a: &DrillFeature, b: &DrillFeature) -> (i64, PointNm, PointNm, bool) {
    let sum_r = a.radius_nm.saturating_add(b.radius_nm);
    let (d_center, pt_a_center, pt_b_center) = match (
        !a.is_slot || a.slot_segments.is_empty(),
        !b.is_slot || b.slot_segments.is_empty(),
    ) {
        (true, true) => (dist_nm_i64(a.center, b.center), a.center, b.center),
        (true, false) => {
            let mut best = (i64::MAX, b.center);
            for &(s0, s1) in &b.slot_segments {
                let (pt, d) = point_to_segment_exact(a.center, s0, s1);
                if d < best.0 {
                    best = (d, pt);
                }
            }
            (best.0, a.center, best.1)
        }
        (false, true) => {
            let mut best = (i64::MAX, a.center);
            for &(s0, s1) in &a.slot_segments {
                let (pt, d) = point_to_segment_exact(b.center, s0, s1);
                if d < best.0 {
                    best = (d, pt);
                }
            }
            (best.0, best.1, b.center)
        }
        (false, false) => {
            let mut best = (i64::MAX, a.center, b.center);
            for &(a0, a1) in &a.slot_segments {
                for &(b0, b1) in &b.slot_segments {
                    let (d, pa, pb, hit) = segment_to_segment_exact(a0, a1, b0, b1);
                    if hit || d == 0 {
                        best = (0, pa, pb);
                        break;
                    }
                    if d < best.0 {
                        best = (d, pa, pb);
                    }
                }
            }
            best
        }
    };

    if d_center <= sum_r {
        let mid = midpoint_nm(pt_a_center, pt_b_center);
        return (0, mid, mid, true);
    }
    let wall_dist = d_center - sum_r;
    let pt_a = wall_point_towards(pt_a_center, a.radius_nm, pt_b_center);
    let pt_b = wall_point_towards(pt_b_center, b.radius_nm, pt_a_center);
    (wall_dist, pt_a, pt_b, false)
}

/// Exact distance from a drill's wall to a closed ring (board outer profile or cutout).
///
/// When `expect_inside` is `true` (outer board profile), a drill center outside the ring
/// yields `0`. When `expect_inside` is `false` (internal cutout), a drill center inside the
/// ring yields `0`.
fn drill_to_ring_witness(
    drill: &DrillFeature,
    ring: &[PointNm],
    expect_inside: bool,
) -> (i64, PointNm, PointNm, bool) {
    if ring.len() < 3 {
        return (i64::MAX, drill.center, drill.center, false);
    }
    let n = ring.len();

    if !drill.is_slot || drill.slot_segments.is_empty() {
        let in_ring = point_in_ring(drill.center, ring);
        if in_ring != expect_inside {
            return (0, drill.center, drill.center, true);
        }
        let mut best: Option<(i64, PointNm)> = None;
        for i in 0..n {
            let (pt, d) = point_to_segment_exact(drill.center, ring[i], ring[(i + 1) % n]);
            if best.is_none_or(|(bd, _)| d < bd) {
                best = Some((d, pt));
                if d == 0 {
                    break;
                }
            }
        }
        let Some((d_center, pt_edge)) = best else {
            return (i64::MAX, drill.center, drill.center, false);
        };
        if d_center <= drill.radius_nm {
            return (0, pt_edge, pt_edge, true);
        }
        let pt_wall = wall_point_towards(drill.center, drill.radius_nm, pt_edge);
        return (d_center - drill.radius_nm, pt_wall, pt_edge, false);
    }

    // Slot centerline vs closed ring
    for &(s0, s1) in &drill.slot_segments {
        if point_in_ring(s0, ring) != expect_inside {
            return (0, s0, s0, true);
        }
        if point_in_ring(s1, ring) != expect_inside {
            return (0, s1, s1, true);
        }
    }

    let mut best: Option<(i64, PointNm, PointNm)> = None;
    for &(s0, s1) in &drill.slot_segments {
        for i in 0..n {
            let (d, ps, pe, hit) = segment_to_segment_exact(s0, s1, ring[i], ring[(i + 1) % n]);
            if hit || d <= drill.radius_nm {
                return (0, pe, pe, true);
            }
            if best.is_none_or(|(bd, _, _)| d < bd) {
                best = Some((d, ps, pe));
            }
        }
    }
    match best {
        Some((d_seg, ps, pe)) => {
            let pt_wall = wall_point_towards(ps, drill.radius_nm, pe);
            (d_seg - drill.radius_nm, pt_wall, pe, false)
        }
        None => (i64::MAX, drill.center, drill.center, false),
    }
}

fn finalize_rule_result(
    rule_id: DrcRuleId,
    per_bucket: Vec<(Vec<DrcViolation>, bool)>,
    cap: usize,
) -> RuleResult {
    let mut violations = Vec::new();
    let mut capped = false;
    for (bucket, was_capped) in per_bucket {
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
// DRC010 & DRC011: PTH / Via annular ring
// ---------------------------------------------------------------------------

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
    ///
    /// Soundness: adding other dark copper (traces, planes, pads) to an unclipped dark flash
    /// can only expand or preserve the containing copper polygon, so the true annular ring is
    /// always `>= cached_ring`.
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
            // Conservatively require zero overlapping clear primitives on this layer.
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

fn check_annular_ring(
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

                // O(1) memoized fast-path for circular drills on unclipped dark flashes.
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
            return Some(DrcViolation {
                rule_id,
                category: DrcCategory::Drills,
                severity,
                title: format!(
                    "{} annular ring on {}",
                    if rule_id == DrcRuleId::Drc011ViaAnnularRing {
                        "Via"
                    } else {
                        "PTH"
                    },
                    cu_layer.name
                ),
                detail,
                measured_nm: Some(ring_nm),
                required_nm: Some(req_nm),
                layer_idx: Some(cu_layer.layer_idx),
                location_nm: if breakout {
                    pt_edge
                } else {
                    midpoint_nm(pt_wall, pt_edge)
                },
                witness_segment_nm: Some((pt_wall, pt_edge)),
                affected_features,
            });
        }
        return None;
    }

    if let Some((idx, pt_poly)) = touching_idx {
        // Hole intersects a copper island without its center inside -> severe pad breakout (0 nm ring).
        let entry = &cu_layer.polys[idx];
        let pt_wall = wall_point_towards(drill.center, drill.radius_nm, pt_poly);
        let mut affected_features = vec![(drill.layer_idx, drill.prim_idx)];
        if let Some(cu_prim) = entry.source_prim {
            affected_features.push((cu_layer.layer_idx, cu_prim));
        }
        return Some(DrcViolation {
            rule_id,
            category: DrcCategory::Drills,
            severity,
            title: format!(
                "{} annular ring breakout on {}",
                if rule_id == DrcRuleId::Drc011ViaAnnularRing {
                    "Via"
                } else {
                    "PTH"
                },
                cu_layer.name
            ),
            detail: format!(
                "Plated {} breaks out of copper pad on {}",
                kind_label, cu_layer.name
            ),
            measured_nm: Some(0),
            required_nm: Some(req_nm),
            layer_idx: Some(cu_layer.layer_idx),
            location_nm: pt_poly,
            witness_segment_nm: Some((pt_wall, pt_poly)),
            affected_features,
        });
    }

    // Completely unpadded hole: skip inner layers (standard NFP removal), flag outer layers.
    if !cu_layer.is_inner {
        return Some(DrcViolation {
            rule_id,
            category: DrcCategory::Drills,
            severity,
            title: format!(
                "Missing {} pad on {}",
                if rule_id == DrcRuleId::Drc011ViaAnnularRing {
                    "via"
                } else {
                    "PTH"
                },
                cu_layer.name
            ),
            detail: format!(
                "No copper pad surrounds plated {} on {}",
                kind_label, cu_layer.name
            ),
            measured_nm: Some(0),
            required_nm: Some(req_nm),
            layer_idx: Some(cu_layer.layer_idx),
            location_nm: drill.center,
            witness_segment_nm: None,
            affected_features: vec![(drill.layer_idx, drill.prim_idx)],
        });
    }

    None
}

// ---------------------------------------------------------------------------
// DRC012: Minimum finished hole size
// ---------------------------------------------------------------------------

fn check_min_hole_size(
    ctx: &DrcContext<'_>,
    drills: &[DrillFeature],
) -> Result<RuleResult, DrcError> {
    let rule = ctx.deck.drills.min_hole_size;
    let req_nm = rule.value_nm;
    let cap = ctx.deck.options.max_violations_per_rule;

    if req_nm <= 0 || drills.is_empty() {
        return Ok(RuleResult {
            rule_id: DrcRuleId::Drc012MinHoleSize,
            violations: Vec::new(),
            capped: false,
        });
    }

    let mut violations = Vec::new();
    let mut capped = false;

    for (i, drill) in drills.iter().enumerate() {
        if i & 127 == 0 {
            check_cancelled(ctx.cancel)?;
        }
        if drill.diameter_nm < req_nm {
            let witness = drill_diameter_witness(drill);
            let pushed = push_violation(
                &mut violations,
                &mut capped,
                cap,
                DrcViolation {
                    rule_id: DrcRuleId::Drc012MinHoleSize,
                    category: DrcCategory::Drills,
                    severity: rule.severity,
                    title: format!("Undersized drill on {}", drill.layer_name),
                    detail: format!(
                        "Finished {} diameter is below minimum drill size on {}",
                        if drill.is_slot { "slot" } else { "hole" },
                        drill.layer_name
                    ),
                    measured_nm: Some(drill.diameter_nm),
                    required_nm: Some(req_nm),
                    layer_idx: Some(drill.layer_idx),
                    location_nm: drill.center,
                    witness_segment_nm: witness,
                    affected_features: vec![(drill.layer_idx, drill.prim_idx)],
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
        rule_id: DrcRuleId::Drc012MinHoleSize,
        violations,
        capped,
    })
}

fn drill_diameter_witness(drill: &DrillFeature) -> Option<(PointNm, PointNm)> {
    if drill.radius_nm <= 0 {
        return None;
    }
    if drill.is_slot
        && let Some(&(a, b)) = drill.slot_segments.first()
    {
        let mid = midpoint_nm(a, b);
        let dx = (i128::from(b.x) - i128::from(a.x)) as f64;
        let dy = (i128::from(b.y) - i128::from(a.y)) as f64;
        let len = dx.hypot(dy);
        let (nx, ny) = if len > 1.0 {
            (-dy / len, dx / len)
        } else {
            (1.0, 0.0)
        };
        let r = drill.radius_nm as f64;
        let p0 = PointNm::new(
            mid.x.saturating_sub((nx * r).round() as i64),
            mid.y.saturating_sub((ny * r).round() as i64),
        );
        let p1 = PointNm::new(
            mid.x.saturating_add((nx * r).round() as i64),
            mid.y.saturating_add((ny * r).round() as i64),
        );
        return Some((p0, p1));
    }
    Some((
        PointNm::new(
            drill.center.x.saturating_sub(drill.radius_nm),
            drill.center.y,
        ),
        PointNm::new(
            drill.center.x.saturating_add(drill.radius_nm),
            drill.center.y,
        ),
    ))
}

// ---------------------------------------------------------------------------
// DRC013: Maximum drill aspect ratio
// ---------------------------------------------------------------------------

fn check_max_aspect_ratio(
    ctx: &DrcContext<'_>,
    drills: &[DrillFeature],
) -> Result<RuleResult, DrcError> {
    let rule = ctx.deck.drills.max_aspect_ratio;
    let cap = ctx.deck.options.max_violations_per_rule;

    if rule.max_ratio <= 0.0 {
        return Ok(RuleResult {
            rule_id: DrcRuleId::Drc013MaxAspectRatio,
            violations: Vec::new(),
            capped: false,
        });
    }

    let through_drills: Vec<&DrillFeature> = drills
        .iter()
        .filter(|d| !d.is_backdrill && matches!(d.raw_span, LayerSpan::ThroughHole))
        .collect();

    if through_drills.is_empty() {
        return Ok(RuleResult {
            rule_id: DrcRuleId::Drc013MaxAspectRatio,
            violations: Vec::new(),
            capped: false,
        });
    }

    let Some(thickness_nm) = ctx
        .board
        .specs
        .as_ref()
        .and_then(|s| s.total_thickness_nm)
        .filter(|&t| t > 0)
    else {
        let first = through_drills[0];
        return Ok(RuleResult {
            rule_id: DrcRuleId::Drc013MaxAspectRatio,
            violations: vec![DrcViolation {
                rule_id: DrcRuleId::Drc013MaxAspectRatio,
                category: DrcCategory::Drills,
                severity: DrcSeverity::Info,
                title: "Drill aspect ratio check skipped".to_owned(),
                detail: "Board total thickness is unknown (no .gbrjob stackup thickness); drill aspect ratio check was skipped".to_owned(),
                measured_nm: None,
                required_nm: None,
                layer_idx: Some(first.layer_idx),
                location_nm: first.center,
                witness_segment_nm: None,
                affected_features: Vec::new(),
            }],
            capped: false,
        });
    };

    let mut violations = Vec::new();
    let mut capped = false;

    for (i, drill) in through_drills.iter().enumerate() {
        if i & 127 == 0 {
            check_cancelled(ctx.cancel)?;
        }
        if drill.diameter_nm <= 0 {
            continue;
        }
        let ratio = (thickness_nm as f64) / (drill.diameter_nm as f64);
        if ratio > rule.max_ratio {
            // Store board thickness as `measured_nm` and maximum allowable thickness for this
            // drill (`diameter * max_ratio`) as `required_nm` so `meas > req` in exact nm units
            // and `sort_violations` (`meas - req`) ranks worst aspect ratios first.
            let max_allowed_thickness_nm = ((drill.diameter_nm as f64) * rule.max_ratio)
                .floor()
                .min(i64::MAX as f64) as i64;
            let min_drill_mm = ((thickness_nm as f64) / rule.max_ratio) / 1_000_000.0;
            let pushed = push_violation(
                &mut violations,
                &mut capped,
                cap,
                DrcViolation {
                    rule_id: DrcRuleId::Drc013MaxAspectRatio,
                    category: DrcCategory::Drills,
                    severity: rule.severity,
                    title: format!("Excessive drill aspect ratio on {}", drill.layer_name),
                    detail: format!(
                        "Aspect ratio {ratio:.2}:1 exceeds maximum {:.2}:1 (thickness {:.3} mm / drill {:.3} mm; min drill {:.3} mm)",
                        rule.max_ratio,
                        thickness_nm as f64 / 1_000_000.0,
                        drill.diameter_nm as f64 / 1_000_000.0,
                        min_drill_mm,
                    ),
                    measured_nm: Some(thickness_nm),
                    required_nm: Some(max_allowed_thickness_nm),
                    layer_idx: Some(drill.layer_idx),
                    location_nm: drill.center,
                    witness_segment_nm: drill_diameter_witness(drill),
                    affected_features: vec![(drill.layer_idx, drill.prim_idx)],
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
        rule_id: DrcRuleId::Drc013MaxAspectRatio,
        violations,
        capped,
    })
}

// ---------------------------------------------------------------------------
// DRC014: Plated drill (PTH / via) to non-connected copper clearance
// ---------------------------------------------------------------------------

fn check_pth_to_copper(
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

                // Resolve the drill's net on this layer (from bridge net or enclosing island).
                let drill_net = drill
                    .net_id
                    .or_else(|| find_enclosing_island_net(cu_layer, drill.center));

                for &idx in &candidates {
                    let entry = &cu_layer.polys[idx];

                    // Skip the drill's own enclosing copper pad (checked by DRC010/DRC011).
                    if drill_center_inside_poly(drill, &entry.polygon, entry.bbox) {
                        continue;
                    }
                    // Skip same-net copper when same-net filtering is enabled.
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
                            DrcViolation {
                                rule_id: DrcRuleId::Drc014PthToCopper,
                                category: DrcCategory::Drills,
                                severity: rule.severity,
                                title: format!("PTH to copper on {}", cu_layer.name),
                                detail,
                                measured_nm: Some(wall_dist),
                                required_nm: Some(req_nm),
                                layer_idx: Some(cu_layer.layer_idx),
                                location_nm: midpoint_nm(pt_wall, pt_cu),
                                witness_segment_nm: Some((pt_wall, pt_cu)),
                                affected_features,
                            },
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

fn check_npth_to_copper(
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
                            DrcViolation {
                                rule_id: DrcRuleId::Drc015NpthToCopper,
                                category: DrcCategory::Drills,
                                severity: rule.severity,
                                title: format!("NPTH to copper on {}", cu_layer.name),
                                detail,
                                measured_nm: Some(wall_dist),
                                required_nm: Some(req_nm),
                                layer_idx: Some(cu_layer.layer_idx),
                                location_nm: midpoint_nm(pt_wall, pt_cu),
                                witness_segment_nm: Some((pt_wall, pt_cu)),
                                affected_features,
                            },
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

fn check_drill_to_drill(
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

            // Skip backdrill paired with its own host drill at the same location.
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

            // Require overlapping vertical spans when copper stackup layers exist.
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
                    DrcViolation {
                        rule_id: DrcRuleId::Drc016DrillToDrill,
                        category: DrcCategory::Drills,
                        severity: rule.severity,
                        title: format!("Drill-to-drill clearance on {}", da.layer_name),
                        detail,
                        measured_nm: Some(wall_dist),
                        required_nm: Some(req_nm),
                        layer_idx: Some(da.layer_idx),
                        location_nm: midpoint_nm(pt_a, pt_b),
                        witness_segment_nm: Some((pt_a, pt_b)),
                        affected_features: vec![
                            (da.layer_idx, da.prim_idx),
                            (db.layer_idx, db.prim_idx),
                        ],
                    },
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

fn check_drill_to_board_edge(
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
                DrcViolation {
                    rule_id: DrcRuleId::Drc017DrillToBoardEdge,
                    category: DrcCategory::Drills,
                    severity: rule.severity,
                    title: format!("Drill to {} on {}", edge_kind, drill.layer_name),
                    detail,
                    measured_nm: Some(wall_dist),
                    required_nm: Some(req_nm),
                    layer_idx: Some(drill.layer_idx),
                    location_nm: midpoint_nm(pt_wall, pt_edge),
                    witness_segment_nm: Some((pt_wall, pt_edge)),
                    affected_features: vec![(drill.layer_idx, drill.prim_idx)],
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
        rule_id: DrcRuleId::Drc017DrillToBoardEdge,
        violations,
        capped,
    })
}

// ---------------------------------------------------------------------------
// DRC018: Backdrill bore to non-net copper clearance
// ---------------------------------------------------------------------------

fn check_backdrill_to_copper(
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

                    // Skip same-net copper belonging to the host plated drill.
                    if same_net_filtering
                        && let (Some(hn), Some(cn)) = (bd.net_id, entry.net_id)
                        && hn == cn
                    {
                        continue;
                    }

                    // Skip non-functional stub pads completely drilled away by the backdrill bore.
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
                            DrcViolation {
                                rule_id: DrcRuleId::Drc018BackdrillToCopper,
                                category: DrcCategory::Drills,
                                severity: rule.severity,
                                title: format!("Backdrill to copper on {}", cu_layer.name),
                                detail,
                                measured_nm: Some(wall_dist),
                                required_nm: Some(req_nm),
                                layer_idx: Some(cu_layer.layer_idx),
                                location_nm: midpoint_nm(pt_wall, pt_cu),
                                witness_segment_nm: Some((pt_wall, pt_cu)),
                                affected_features,
                            },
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

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicBool;

    use pcb_ir::{
        AperFunction, Board, BoardProfile, BoardSpecs, Contour, ContourSegment, CopperIsland,
        CopperSide, DrillLayerKind, FeatureMeta, Layer, LayerId, LayerRole, LayerSpan, MetaId,
        PhysicalNetId, PhysicalNetlist, PointNm, Polarity, PolygonNm, Primitive, PrimitiveKind,
    };

    use crate::drc::{DrcRuleId, run_drc};
    use crate::rules::{DrcRuleDeck, DrcSeverity};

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

    fn copper_layer(
        id: u32,
        index: u16,
        side: CopperSide,
        rects: &[(i64, i64, i64, i64)],
    ) -> Layer {
        let mut layer = Layer::new(
            LayerId(id),
            format!("L{index}"),
            format!("l{index}.gbr"),
            LayerRole::Copper {
                index,
                side,
                kind: None,
            },
        );
        for (i, &(x0, y0, x1, y1)) in rects.iter().enumerate() {
            layer.primitives.push(Primitive {
                polarity: Polarity::Dark,
                draw_order: i as u32,
                meta_id: MetaId::NONE,
                kind: PrimitiveKind::Region {
                    contours: vec![rect_contour(x0, y0, x1, y1)],
                },
            });
        }
        layer
    }

    fn drill_layer(id: u32, name: &str, plated: bool, span: LayerSpan) -> Layer {
        Layer::new(
            LayerId(id),
            name.to_owned(),
            format!("{name}.xln"),
            LayerRole::Drill {
                plated,
                mixed_plating: false,
                span,
                kind: DrillLayerKind::Drill,
            },
        )
    }

    fn drill_hit(
        center: PointNm,
        diameter_nm: i64,
        plated: bool,
        span: LayerSpan,
        is_backdrill: bool,
        meta_id: MetaId,
    ) -> Primitive {
        Primitive {
            polarity: Polarity::Dark,
            draw_order: 0,
            meta_id,
            kind: PrimitiveKind::DrillHit {
                center,
                finished_diameter_nm: diameter_nm,
                plated,
                span,
                is_backdrill,
                tool_number: Some(1),
            },
        }
    }

    fn drills_only_deck() -> DrcRuleDeck {
        let mut deck = DrcRuleDeck::default();
        deck.copper.min_clearance.enabled = false;
        deck.copper.to_board_edge.enabled = false;
        deck.copper.to_cutout.enabled = false;
        deck.solder_mask.min_mask_expansion.enabled = false;
        deck.solder_mask.max_mask_expansion.enabled = false;
        deck.solder_mask.exposed_non_pad_copper.enabled = false;
        deck.silkscreen.to_pad.enabled = false;
        deck.silkscreen.to_drill.enabled = false;
        deck.silkscreen.to_board_edge.enabled = false;
        deck.board.min_slot_width.enabled = false;
        deck.board.copper_to_vscore.enabled = false;
        deck.drills.min_pth_annular_ring.enabled = false;
        deck.drills.min_via_annular_ring.enabled = false;
        deck.drills.min_hole_size.enabled = false;
        deck.drills.max_aspect_ratio.enabled = false;
        deck.drills.pth_to_copper.enabled = false;
        deck.drills.npth_to_copper.enabled = false;
        deck.drills.drill_to_drill.enabled = false;
        deck.drills.drill_to_board_edge.enabled = false;
        deck.drills.backdrill_to_copper.enabled = false;
        deck
    }

    #[test]
    fn drc010_and_drc011_annular_ring_boundary_via_classification_and_fallback() {
        let mut board = Board::new("annular_ring");
        let via_meta = board.meta.insert(FeatureMeta {
            aper_function: Some(AperFunction::ViaDrill),
            ..FeatureMeta::default()
        });
        // Pad 1 (PTH, d=1.0mm -> r=500um): square 1.25mm (ring = 125um exact -> PASS)
        // Pad 2 (PTH, d=1.0mm -> r=500um): square 1.249998mm (ring = 124_999nm -> FAIL DRC010)
        // Pad 3 (Via by X2 ViaDrill, d=0.6mm -> r=300um): square 0.799998mm (ring = 99_999nm -> FAIL DRC011)
        // Pad 4 (Via by heuristic d=0.3mm -> r=150um): square 0.5mm (ring = 100um exact -> PASS DRC011)
        board.layers.push(copper_layer(
            0,
            1,
            CopperSide::Top,
            &[
                (1_000_000 - 625_000, -625_000, 1_000_000 + 625_000, 625_000),
                (5_000_000 - 624_999, -624_999, 5_000_000 + 624_999, 624_999),
                (9_000_000 - 399_999, -399_999, 9_000_000 + 399_999, 399_999),
                (
                    13_000_000 - 250_000,
                    -250_000,
                    13_000_000 + 250_000,
                    250_000,
                ),
            ],
        ));
        let mut dl = drill_layer(1, "PTH", true, LayerSpan::ThroughHole);
        dl.primitives.push(drill_hit(
            PointNm::new(1_000_000, 0),
            1_000_000,
            true,
            LayerSpan::ThroughHole,
            false,
            MetaId::NONE,
        ));
        dl.primitives.push(drill_hit(
            PointNm::new(5_000_000, 0),
            1_000_000,
            true,
            LayerSpan::ThroughHole,
            false,
            MetaId::NONE,
        ));
        dl.primitives.push(drill_hit(
            PointNm::new(9_000_000, 0),
            600_000,
            true,
            LayerSpan::ThroughHole,
            false,
            via_meta,
        ));
        dl.primitives.push(drill_hit(
            PointNm::new(13_000_000, 0),
            300_000,
            true,
            LayerSpan::ThroughHole,
            false,
            MetaId::NONE,
        ));
        board.layers.push(dl);

        let mut deck = drills_only_deck();
        deck.drills.min_pth_annular_ring.enabled = true;
        deck.drills.min_pth_annular_ring.value_nm = 125_000;
        deck.drills.min_via_annular_ring.enabled = true;
        deck.drills.min_via_annular_ring.value_nm = 100_000;

        let cancel = AtomicBool::new(false);
        let report = run_drc(&board, None, &deck, &cancel, |_| {}).expect("drc ok");
        assert_eq!(report.violations.len(), 2);
        assert_eq!(
            report.violations[0].rule_id,
            DrcRuleId::Drc010PthAnnularRing
        );
        assert_eq!(report.violations[0].measured_nm, Some(124_999));
        assert_eq!(
            report.violations[1].rule_id,
            DrcRuleId::Drc011ViaAnnularRing
        );
        assert_eq!(report.violations[1].measured_nm, Some(99_999));

        // Disable min_via_annular_ring -> vias fall back to min_pth_annular_ring (125 um),
        // so both vias (99_999 nm and 100_000 nm) now fail under DRC010.
        deck.drills.min_via_annular_ring.enabled = false;
        let report_fb = run_drc(&board, None, &deck, &cancel, |_| {}).expect("drc ok");
        assert_eq!(report_fb.violations.len(), 3);
        assert!(
            report_fb
                .violations
                .iter()
                .all(|v| v.rule_id == DrcRuleId::Drc010PthAnnularRing)
        );
    }

    #[test]
    fn drc012_min_hole_size_and_drc013_aspect_ratio() {
        let mut board = Board::new("hole_and_aspect");
        let mut dl = drill_layer(0, "Drills", true, LayerSpan::ThroughHole);
        // 200 um exact -> passes DRC012 (200 um); at 2.4mm thickness ratio = 12:1 -> fails DRC013 (10:1)
        dl.primitives.push(drill_hit(
            PointNm::new(1_000_000, 0),
            200_000,
            true,
            LayerSpan::ThroughHole,
            false,
            MetaId::NONE,
        ));
        // 199_999 nm -> fails DRC012; ratio > 12:1 -> fails DRC013
        dl.primitives.push(drill_hit(
            PointNm::new(3_000_000, 0),
            199_999,
            true,
            LayerSpan::ThroughHole,
            false,
            MetaId::NONE,
        ));
        // 240 um -> exact 10.0:1 at 2.4mm thickness -> passes both DRC012 and DRC013
        dl.primitives.push(drill_hit(
            PointNm::new(5_000_000, 0),
            240_000,
            true,
            LayerSpan::ThroughHole,
            false,
            MetaId::NONE,
        ));
        board.layers.push(dl);

        let mut deck = drills_only_deck();
        deck.drills.min_hole_size.enabled = true;
        deck.drills.min_hole_size.value_nm = 200_000;
        deck.drills.max_aspect_ratio.enabled = true;
        deck.drills.max_aspect_ratio.max_ratio = 10.0;

        let cancel = AtomicBool::new(false);
        // Unknown thickness -> DRC013 emits one Info skip note.
        let r_no_thick = run_drc(&board, None, &deck, &cancel, |_| {}).expect("drc ok");
        assert_eq!(
            r_no_thick
                .violations
                .iter()
                .filter(|v| v.rule_id == DrcRuleId::Drc012MinHoleSize)
                .count(),
            1
        );
        let ar_info: Vec<_> = r_no_thick
            .violations
            .iter()
            .filter(|v| v.rule_id == DrcRuleId::Drc013MaxAspectRatio)
            .collect();
        assert_eq!(ar_info.len(), 1);
        assert_eq!(ar_info[0].severity, DrcSeverity::Info);

        // Set board thickness to 2.4 mm -> 200 um and 199_999 nm violate 10.0:1; 240 um passes exact 10.0:1.
        board.specs = Some(BoardSpecs {
            total_thickness_nm: Some(2_400_000),
            ..BoardSpecs::default()
        });
        let r_thick = run_drc(&board, None, &deck, &cancel, |_| {}).expect("drc ok");
        let ar_viols: Vec<_> = r_thick
            .violations
            .iter()
            .filter(|v| v.rule_id == DrcRuleId::Drc013MaxAspectRatio)
            .collect();
        assert_eq!(ar_viols.len(), 2);
        // Worst ratio (199_999 nm drill at x=3mm) sorts first.
        assert_eq!(ar_viols[0].location_nm, PointNm::new(3_000_000, 0));
        assert_eq!(ar_viols[1].location_nm, PointNm::new(1_000_000, 0));
    }

    #[test]
    fn drc014_pth_drc015_npth_drc016_drill_to_drill_drc017_edge_drc018_backdrill() {
        let mut board = Board::new("drill_clearances");
        board.profile = Some(BoardProfile {
            outer: rect_contour(0, 0, 20_000_000, 20_000_000),
            cutouts: vec![rect_contour(12_000_000, 12_000_000, 16_000_000, 16_000_000)],
            is_closed: true,
        });
        // L1 (Top) & L2 (Bottom)
        // - PTH at (5mm, 5mm), d=1.0mm (r=0.5mm), pad on L1, nearby trace on L1 at x=5.7mm (wall dist = 200um < 250um -> DRC014)
        // - NPTH at (10mm, 5mm), d=1.0mm (r=0.5mm), copper on L1 at x=10.75mm (wall dist = 250um < 300um -> DRC015)
        // - Backdrill on L2 at (5mm, 5mm), d=1.4mm (r=0.7mm), unrelated copper on L2 at x=5.9mm (wall dist = 200um < 250um -> DRC018)
        //   Because L2 is backdrilled, the PTH at (5mm, 5mm) is trimmed to L1..L1 so it does NOT fire DRC014 on L2!
        board.layers.push(copper_layer(
            0,
            1,
            CopperSide::Top,
            &[
                (4_300_000, 4_300_000, 5_700_000 - 1, 5_700_000), // pad around PTH (actually let's keep pad separate from trace)
                (5_700_000, 4_000_000, 6_500_000, 6_000_000),     // trace 200um from PTH wall
                (10_750_000, 4_000_000, 11_500_000, 6_000_000),   // copper 250um from NPTH wall
            ],
        ));
        // Keep L1 pad cleanly separated from the foreign trace at x=5.7mm
        board.layers[0].primitives[0] = Primitive {
            polarity: Polarity::Dark,
            draw_order: 0,
            meta_id: MetaId::NONE,
            kind: PrimitiveKind::Region {
                contours: vec![rect_contour(4_350_000, 4_350_000, 5_650_000, 5_650_000)],
            },
        };
        board.layers.push(copper_layer(
            1,
            2,
            CopperSide::Bottom,
            &[
                (5_900_000, 4_000_000, 6_800_000, 6_000_000), // 200um from backdrill wall (r=700um)
            ],
        ));

        let mut pth_layer = drill_layer(2, "PTH", true, LayerSpan::ThroughHole);
        pth_layer.primitives.push(drill_hit(
            PointNm::new(5_000_000, 5_000_000),
            1_000_000,
            true,
            LayerSpan::ThroughHole,
            false,
            MetaId::NONE,
        ));
        // Second drill near board edge: center at (0.6mm, 10mm), d=0.8mm (r=0.4mm) -> 200um from left edge (< 300um -> DRC017)
        pth_layer.primitives.push(drill_hit(
            PointNm::new(600_000, 10_000_000),
            800_000,
            true,
            LayerSpan::ThroughHole,
            false,
            MetaId::NONE,
        ));
        // Third drill 200um wall-to-wall from second drill: center at (1.6mm, 10mm), d=0.8mm -> wall dist = 200um (< 250um -> DRC016)
        pth_layer.primitives.push(drill_hit(
            PointNm::new(1_600_000, 10_000_000),
            800_000,
            true,
            LayerSpan::ThroughHole,
            false,
            MetaId::NONE,
        ));
        board.layers.push(pth_layer);

        let mut npth_layer = drill_layer(3, "NPTH", false, LayerSpan::ThroughHole);
        npth_layer.primitives.push(drill_hit(
            PointNm::new(10_000_000, 5_000_000),
            1_000_000,
            false,
            LayerSpan::ThroughHole,
            false,
            MetaId::NONE,
        ));
        board.layers.push(npth_layer);

        let mut bd_layer = drill_layer(
            4,
            "Backdrill",
            false,
            LayerSpan::Backdrill { from: 2, to: 2 },
        );
        bd_layer.primitives.push(drill_hit(
            PointNm::new(5_000_000, 5_000_000),
            1_400_000,
            false,
            LayerSpan::Backdrill { from: 2, to: 2 },
            true,
            MetaId::NONE,
        ));
        board.layers.push(bd_layer);

        let mut deck = drills_only_deck();
        deck.drills.pth_to_copper.enabled = true;
        deck.drills.npth_to_copper.enabled = true;
        deck.drills.drill_to_drill.enabled = true;
        deck.drills.drill_to_board_edge.enabled = true;
        deck.drills.backdrill_to_copper.enabled = true;

        let cancel = AtomicBool::new(false);
        let report = run_drc(&board, None, &deck, &cancel, |_| {}).expect("drc ok");

        let count = |id: DrcRuleId| report.violations.iter().filter(|v| v.rule_id == id).count();
        assert_eq!(count(DrcRuleId::Drc014PthToCopper), 1);
        assert_eq!(count(DrcRuleId::Drc015NpthToCopper), 1);
        // Backdrill + host PTH must NOT produce a DRC016 pair; only the two drills at y=10mm do!
        assert_eq!(count(DrcRuleId::Drc016DrillToDrill), 1);
        assert_eq!(count(DrcRuleId::Drc017DrillToBoardEdge), 1);
        assert_eq!(count(DrcRuleId::Drc018BackdrillToCopper), 1);
    }

    #[test]
    fn drc014_respects_same_net_filtering() {
        let mut board = Board::new("pth_same_net");
        board.layers.push(copper_layer(
            0,
            1,
            CopperSide::Top,
            &[
                (4_350_000, 4_350_000, 5_650_000, 5_650_000),
                (5_700_000, 4_000_000, 6_500_000, 6_000_000),
            ],
        ));
        let mut dl = drill_layer(1, "PTH", true, LayerSpan::ThroughHole);
        dl.primitives.push(drill_hit(
            PointNm::new(5_000_000, 5_000_000),
            1_000_000,
            true,
            LayerSpan::ThroughHole,
            false,
            MetaId::NONE,
        ));
        board.layers.push(dl);

        let rect_poly = |x0, y0, x1, y1| PolygonNm {
            outer: vec![
                PointNm::new(x0, y0),
                PointNm::new(x1, y0),
                PointNm::new(x1, y1),
                PointNm::new(x0, y1),
            ],
            holes: Vec::new(),
        };
        let nl = PhysicalNetlist {
            islands: vec![
                CopperIsland {
                    layer_idx: 0,
                    copper_layer_index: 1,
                    polygon: rect_poly(4_350_000, 4_350_000, 5_650_000, 5_650_000),
                    bbox: pcb_ir::BBoxNm::new(
                        PointNm::new(4_350_000, 4_350_000),
                        PointNm::new(5_650_000, 5_650_000),
                    ),
                    source_primitives: vec![0],
                },
                CopperIsland {
                    layer_idx: 0,
                    copper_layer_index: 1,
                    polygon: rect_poly(5_700_000, 4_000_000, 6_500_000, 6_000_000),
                    bbox: pcb_ir::BBoxNm::new(
                        PointNm::new(5_700_000, 4_000_000),
                        PointNm::new(6_500_000, 6_000_000),
                    ),
                    source_primitives: vec![1],
                },
            ],
            island_to_net: vec![PhysicalNetId(0), PhysicalNetId(0)],
            ..PhysicalNetlist::default()
        };

        let mut deck = drills_only_deck();
        deck.drills.pth_to_copper.enabled = true;
        deck.options.same_net_filtering = true;

        let cancel = AtomicBool::new(false);
        let r = run_drc(&board, Some(&nl), &deck, &cancel, |_| {}).expect("drc ok");
        assert!(r.violations.is_empty());

        deck.options.same_net_filtering = false;
        let r2 = run_drc(&board, Some(&nl), &deck, &cancel, |_| {}).expect("drc ok");
        assert_eq!(r2.violations.len(), 1);
    }

    #[test]
    fn drc016_non_overlapping_blind_vias_pass() {
        let mut board = Board::new("blind_vias");
        for i in 1..=4u16 {
            let side = match i {
                1 => CopperSide::Top,
                4 => CopperSide::Bottom,
                _ => CopperSide::Inner,
            };
            board
                .layers
                .push(copper_layer(u32::from(i - 1), i, side, &[]));
        }
        let mut d_top = drill_layer(4, "BlindTop", true, LayerSpan::Blind { from: 1, to: 2 });
        d_top.primitives.push(drill_hit(
            PointNm::new(5_000_000, 5_000_000),
            300_000,
            true,
            LayerSpan::Blind { from: 1, to: 2 },
            false,
            MetaId::NONE,
        ));
        let mut d_bot = drill_layer(5, "BlindBot", true, LayerSpan::Blind { from: 3, to: 4 });
        d_bot.primitives.push(drill_hit(
            PointNm::new(5_000_000, 5_000_000),
            300_000,
            true,
            LayerSpan::Blind { from: 3, to: 4 },
            false,
            MetaId::NONE,
        ));
        board.layers.push(d_top);
        board.layers.push(d_bot);

        let mut deck = drills_only_deck();
        deck.drills.drill_to_drill.enabled = true;
        let cancel = AtomicBool::new(false);
        let r = run_drc(&board, None, &deck, &cancel, |_| {}).expect("drc ok");
        assert!(r.violations.is_empty());
    }
}
