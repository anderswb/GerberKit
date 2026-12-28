//! Drill, annular ring, hole clearance, and backdrill DRC checks (`DRC010`–`DRC018`).

mod annular;
mod aspect;
mod clearances;

#[cfg(test)]
mod tests;

use std::collections::HashMap;

use pcb_geom::{linearize_contour, point_in_polygon, point_in_ring};
use pcb_ir::{
    AperFunction, ApertureTransform, BBoxNm, Contour, ContourSegment, Layer, LayerRole, LayerSpan,
    PhysicalNetId, PointNm, Polarity, PolygonNm, Primitive, PrimitiveKind,
};

use crate::drc::{
    DrcContext, DrcError, DrcRuleId, DrcViolation, PreparedCopperLayer, ProgressTracker,
    RuleResult, bbox_to_aabb, bboxes_overlap, check_cancelled, dist_nm_i64,
    drill_layer_copper_span, effective_prim_span, is_backdrill_layer, midpoint_nm,
    point_to_polygon_witness, point_to_segment_exact, segment_to_polygon_witness,
    segment_to_segment_exact, sort_violations, trim_span_by_backdrill,
};

/// Maximum recursion depth when expanding `%AB%` / `%SR%` blocks on drill layers.
pub(super) const MAX_BLOCK_DEPTH: usize = 16;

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
        progress.set_stage("Checking PTH annular ring");
        let include_vias = !ctx.deck.drills.min_via_annular_ring.enabled;
        results.push(annular::check_annular_ring(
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
        progress.set_stage("Checking via annular ring");
        results.push(annular::check_annular_ring(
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
        progress.set_stage("Checking minimum hole size");
        results.push(aspect::check_min_hole_size(ctx, &drills)?);
        progress.complete_check("Checked minimum hole size");
    }

    if ctx.deck.drills.max_aspect_ratio.enabled {
        check_cancelled(ctx.cancel)?;
        progress.set_stage("Checking drill aspect ratio");
        results.push(aspect::check_max_aspect_ratio(ctx, &drills)?);
        progress.complete_check("Checked drill aspect ratio");
    }

    if ctx.deck.drills.pth_to_copper.enabled {
        check_cancelled(ctx.cancel)?;
        progress.set_stage("Checking PTH to copper clearance");
        results.push(clearances::check_pth_to_copper(ctx, &drills)?);
        progress.complete_check("Checked PTH to copper clearance");
    }

    if ctx.deck.drills.npth_to_copper.enabled {
        check_cancelled(ctx.cancel)?;
        progress.set_stage("Checking NPTH to copper clearance");
        results.push(clearances::check_npth_to_copper(ctx, &drills)?);
        progress.complete_check("Checked NPTH to copper clearance");
    }

    if ctx.deck.drills.drill_to_drill.enabled {
        check_cancelled(ctx.cancel)?;
        progress.set_stage("Checking drill-to-drill clearance");
        results.push(clearances::check_drill_to_drill(ctx, &drills)?);
        progress.complete_check("Checked drill-to-drill clearance");
    }

    if ctx.deck.drills.drill_to_board_edge.enabled {
        check_cancelled(ctx.cancel)?;
        progress.set_stage("Checking drill to board edge");
        results.push(clearances::check_drill_to_board_edge(ctx, &drills)?);
        progress.complete_check("Checked drill to board edge");
    }

    if ctx.deck.drills.backdrill_to_copper.enabled {
        check_cancelled(ctx.cancel)?;
        progress.set_stage("Checking backdrill to copper clearance");
        results.push(clearances::check_backdrill_to_copper(ctx, &drills)?);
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

        for (&bd_idx, host_net) in backdrill_indices.iter().zip(host_nets) {
            if let Some(net_id) = host_net {
                drills[bd_idx].net_id = Some(net_id);
            }
        }
    }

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
                if ctx.filter_outside_profile() && ctx.is_disk_completely_outside_outer(c, radius) {
                    ctx.record_excluded_outside_profile(1);
                    continue;
                }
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
                if ctx.filter_outside_profile()
                    && segs
                        .iter()
                        .all(|&(s0, s1)| ctx.is_capsule_completely_outside_outer(s0, s1, radius))
                {
                    ctx.record_excluded_outside_profile(1);
                    continue;
                }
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
pub(super) fn backdrill_matches_drill(
    bd_center: PointNm,
    bd_radius: i64,
    bd_bbox: BBoxNm,
    drill_center: PointNm,
    drill_radius: i64,
    drill_bbox: BBoxNm,
    drill_is_slot: bool,
) -> bool {
    if drill_is_slot {
        return bboxes_overlap(bd_bbox, drill_bbox);
    }
    let reach = i128::from(drill_radius.max(bd_radius));
    drill_center.dist_sq(bd_center) <= reach * reach
}

pub(super) fn find_enclosing_island_net(
    cu: &PreparedCopperLayer,
    pt: PointNm,
) -> Option<PhysicalNetId> {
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
pub(super) fn drill_to_drill_witness(
    a: &DrillFeature,
    b: &DrillFeature,
) -> (i64, PointNm, PointNm, bool) {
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
pub(super) fn drill_to_ring_witness(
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

pub(super) fn finalize_rule_result(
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
