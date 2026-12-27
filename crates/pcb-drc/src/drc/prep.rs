//! Precomputed board geometry context, spatial index envelope, and drill-span helpers.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use pcb_geom::{
    flatten_layer, linearize_contour, point_in_polygon, point_in_ring, point_to_segment_dist_sq,
    polygon_bbox, segments_intersect,
};
use pcb_ir::{
    BBoxNm, Board, CopperSide, LayerRole, LayerSpan, PhysicalNetId, PhysicalNetlist, PointNm,
    PolygonNm,
};
use rayon::prelude::*;
use rstar::{AABB, PointDistance, RTree, RTreeObject};

use crate::drc::spatial::{bbox_to_aabb, bboxes_overlap, compute_hole_bboxes, ring_to_bbox};
use crate::drc::{DrcError, check_cancelled};
use crate::rules::DrcRuleDeck;

/// `rstar` envelope entry pairing a bounding box with a slice index.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct IndexedBox {
    pub bbox: BBoxNm,
    pub idx: usize,
}

impl IndexedBox {
    #[inline]
    pub(crate) const fn new(bbox: BBoxNm, idx: usize) -> Self {
        Self { bbox, idx }
    }
}

impl RTreeObject for IndexedBox {
    type Envelope = AABB<[i64; 2]>;

    #[inline]
    fn envelope(&self) -> Self::Envelope {
        bbox_to_aabb(self.bbox)
    }
}

impl PointDistance for IndexedBox {
    fn distance_2(&self, point: &[i64; 2]) -> i64 {
        let px = i128::from(point[0]);
        let py = i128::from(point[1]);
        let dx = if px < i128::from(self.bbox.min.x) {
            i128::from(self.bbox.min.x) - px
        } else if px > i128::from(self.bbox.max.x) {
            px - i128::from(self.bbox.max.x)
        } else {
            0
        };
        let dy = if py < i128::from(self.bbox.min.y) {
            i128::from(self.bbox.min.y) - py
        } else if py > i128::from(self.bbox.max.y) {
            py - i128::from(self.bbox.max.y)
        } else {
            0
        };
        (dx * dx + dy * dy).min(i128::from(i64::MAX)) as i64
    }
}

/// Flattened polygon entry on a prepared layer.
#[allow(dead_code)]
pub(crate) struct PolyEntry {
    pub polygon: PolygonNm,
    pub bbox: BBoxNm,
    /// Precomputed bounding box for each hole ring in `polygon.holes` (parallel indexing).
    pub hole_bboxes: Vec<BBoxNm>,
    pub net_id: Option<PhysicalNetId>,
    pub source_prim: Option<usize>,
    pub idx: usize,
}

/// Flattened copper layer with spatial R-tree index.
#[allow(dead_code)]
pub(crate) struct PreparedCopperLayer {
    pub layer_idx: usize,
    pub copper_layer_index: u16,
    pub is_inner: bool,
    pub name: String,
    pub polys: Vec<PolyEntry>,
    pub tree: RTree<IndexedBox>,
}

/// Shared prepared geometry and metadata passed to all DRC rule modules.
#[allow(dead_code)]
pub(crate) struct DrcContext<'a> {
    pub board: &'a Board,
    pub physical_netlist: Option<&'a PhysicalNetlist>,
    pub deck: &'a DrcRuleDeck,
    pub cancel: &'a AtomicBool,
    pub copper_layers: Vec<PreparedCopperLayer>,
    pub outer_profile: Option<Vec<PointNm>>,
    pub outer_bbox: Option<BBoxNm>,
    pub cutouts: Vec<Vec<PointNm>>,
    pub all_copper_indices: Vec<u16>,
    pub excluded_outside_profile_count: AtomicUsize,
}

impl<'a> DrcContext<'a> {
    /// Effective arc linearization tolerance in nanometers (clamped to `>= 10` nm).
    #[inline]
    pub(crate) fn arc_tol_nm(&self) -> i64 {
        self.deck.options.arc_tolerance_nm.max(10)
    }

    /// Returns `true` when features completely outside `outer_profile` should be excluded.
    #[inline]
    pub(crate) fn filter_outside_profile(&self) -> bool {
        !self.deck.options.check_outside_profile && self.outer_profile.is_some()
    }

    /// Increment the count of exterior features excluded by inside-profile scoping.
    #[inline]
    pub(crate) fn record_excluded_outside_profile(&self, count: usize) {
        if count > 0 {
            self.excluded_outside_profile_count
                .fetch_add(count, Ordering::Relaxed);
        }
    }

    /// Returns `true` iff `poly` lies completely outside `outer_profile` (does not intersect,
    /// touch, straddle, or enclose `outer_profile`). Features inside internal cutouts return `false`.
    pub(crate) fn is_poly_completely_outside_outer(&self, bbox: BBoxNm, poly: &PolygonNm) -> bool {
        let (Some(outer), Some(outer_bbox)) = (self.outer_profile.as_deref(), self.outer_bbox)
        else {
            return false;
        };
        poly_completely_outside_ring(bbox, poly, outer, outer_bbox)
    }

    /// Returns `true` iff the closed disk `(center, radius_nm)` lies completely outside `outer_profile`.
    pub(crate) fn is_disk_completely_outside_outer(&self, center: PointNm, radius_nm: i64) -> bool {
        let (Some(outer), Some(outer_bbox)) = (self.outer_profile.as_deref(), self.outer_bbox)
        else {
            return false;
        };
        disk_completely_outside_ring(center, radius_nm, outer, outer_bbox)
    }

    /// Returns `true` iff the closed capsule `(start..=end, radius_nm)` lies completely outside `outer_profile`.
    pub(crate) fn is_capsule_completely_outside_outer(
        &self,
        start: PointNm,
        end: PointNm,
        radius_nm: i64,
    ) -> bool {
        let (Some(outer), Some(outer_bbox)) = (self.outer_profile.as_deref(), self.outer_bbox)
        else {
            return false;
        };
        capsule_completely_outside_ring(start, end, radius_nm, outer, outer_bbox)
    }

    /// Resolve a [`PhysicalNetId`] to its display or logical net name when `physical_netlist` is present.
    #[inline]
    pub(crate) fn net_label(&self, net_id: Option<PhysicalNetId>) -> Option<String> {
        let id = net_id?;
        let nl = self.physical_netlist?;
        let net = nl.nets.get(id.0 as usize)?;
        Some(
            net.resolved_name
                .clone()
                .unwrap_or_else(|| format!("Net #{}", net.id.0 + 1)),
        )
    }

    pub(crate) fn build(
        board: &'a Board,
        physical_netlist: Option<&'a PhysicalNetlist>,
        deck: &'a DrcRuleDeck,
        cancel: &'a AtomicBool,
    ) -> Result<Self, DrcError> {
        check_cancelled(cancel)?;
        let arc_tol = deck.options.arc_tolerance_nm.max(10);

        let mut copper_meta: Vec<(usize, u16, bool, String)> = board
            .layers
            .iter()
            .enumerate()
            .filter_map(|(layer_idx, layer)| match layer.role {
                LayerRole::Copper { index, side, .. } => Some((
                    layer_idx,
                    index,
                    matches!(side, CopperSide::Inner),
                    layer.name.clone(),
                )),
                _ => None,
            })
            .collect();
        copper_meta.sort_by_key(|&(layer_idx, cu_idx, _, _)| (cu_idx, layer_idx));

        let mut all_copper_indices: Vec<u16> = copper_meta
            .iter()
            .map(|&(_, cu_idx, _, _)| cu_idx)
            .collect();
        all_copper_indices.sort_unstable();
        all_copper_indices.dedup();

        let outer_profile = board.profile.as_ref().and_then(|profile| {
            if profile.outer.segments.is_empty() {
                return None;
            }
            let ring = linearize_contour(&profile.outer, arc_tol);
            (ring.len() >= 3).then_some(ring)
        });
        let outer_bbox = outer_profile.as_deref().and_then(ring_to_bbox);
        let filter_outside = !deck.options.check_outside_profile && outer_profile.is_some();
        let excluded_outside_profile_count = AtomicUsize::new(0);

        let copper_layers = if let Some(netlist) = physical_netlist {
            let mut by_layer: HashMap<usize, Vec<(usize, PhysicalNetId)>> = HashMap::new();
            for (island_idx, (isl, &net_id)) in netlist
                .islands
                .iter()
                .zip(&netlist.island_to_net)
                .enumerate()
            {
                by_layer
                    .entry(isl.layer_idx)
                    .or_default()
                    .push((island_idx, net_id));
            }
            let outer_ref = outer_profile.as_deref();
            let excluded_ref = &excluded_outside_profile_count;
            copper_meta
                .into_par_iter()
                .map(|(layer_idx, copper_layer_index, is_inner, name)| {
                    check_cancelled(cancel)?;
                    let mut polys = Vec::new();
                    let mut boxes = Vec::new();
                    let mut skipped = 0usize;
                    if let Some(entries) = by_layer.get(&layer_idx) {
                        polys.reserve(entries.len());
                        boxes.reserve(entries.len());
                        for &(island_idx, net_id) in entries {
                            let isl = &netlist.islands[island_idx];
                            if isl.polygon.outer.len() < 3 {
                                continue;
                            }
                            if filter_outside
                                && let (Some(outer), Some(obb)) = (outer_ref, outer_bbox)
                                && poly_completely_outside_ring(isl.bbox, &isl.polygon, outer, obb)
                            {
                                skipped += 1;
                                continue;
                            }
                            let idx = polys.len();
                            boxes.push(IndexedBox::new(isl.bbox, idx));
                            let hole_bboxes = compute_hole_bboxes(&isl.polygon.holes);
                            polys.push(PolyEntry {
                                polygon: isl.polygon.clone(),
                                bbox: isl.bbox,
                                hole_bboxes,
                                net_id: Some(net_id),
                                source_prim: isl.source_primitives.first().map(|&p| p as usize),
                                idx,
                            });
                        }
                    }
                    if skipped > 0 {
                        excluded_ref.fetch_add(skipped, Ordering::Relaxed);
                    }
                    let tree = RTree::bulk_load(boxes);
                    Ok(PreparedCopperLayer {
                        layer_idx,
                        copper_layer_index,
                        is_inner,
                        name,
                        polys,
                        tree,
                    })
                })
                .collect::<Result<Vec<_>, DrcError>>()?
        } else {
            let outer_ref = outer_profile.as_deref();
            let excluded_ref = &excluded_outside_profile_count;
            copper_meta
                .into_par_iter()
                .map(|(layer_idx, copper_layer_index, is_inner, name)| {
                    check_cancelled(cancel)?;
                    let layer = &board.layers[layer_idx];
                    let flattened =
                        flatten_layer(layer, board.profile.as_ref(), board.bbox, arc_tol, cancel)?;
                    let mut polys = Vec::with_capacity(flattened.len());
                    let mut boxes = Vec::with_capacity(flattened.len());
                    let mut skipped = 0usize;
                    for polygon in flattened {
                        let Some(bbox) = polygon_bbox(&polygon) else {
                            continue;
                        };
                        if polygon.outer.len() < 3 {
                            continue;
                        }
                        if filter_outside
                            && let (Some(outer), Some(obb)) = (outer_ref, outer_bbox)
                            && poly_completely_outside_ring(bbox, &polygon, outer, obb)
                        {
                            skipped += 1;
                            continue;
                        }
                        let idx = polys.len();
                        boxes.push(IndexedBox::new(bbox, idx));
                        let hole_bboxes = compute_hole_bboxes(&polygon.holes);
                        polys.push(PolyEntry {
                            polygon,
                            bbox,
                            hole_bboxes,
                            net_id: None,
                            source_prim: None,
                            idx,
                        });
                    }
                    if skipped > 0 {
                        excluded_ref.fetch_add(skipped, Ordering::Relaxed);
                    }
                    let tree = RTree::bulk_load(boxes);
                    Ok(PreparedCopperLayer {
                        layer_idx,
                        copper_layer_index,
                        is_inner,
                        name,
                        polys,
                        tree,
                    })
                })
                .collect::<Result<Vec<_>, DrcError>>()?
        };

        let cutouts: Vec<Vec<PointNm>> = board
            .profile
            .as_ref()
            .map(|profile| {
                profile
                    .cutouts
                    .iter()
                    .map(|c| linearize_contour(c, arc_tol))
                    .filter(|ring| ring.len() >= 3)
                    .collect()
            })
            .unwrap_or_default();

        Ok(Self {
            board,
            physical_netlist,
            deck,
            cancel,
            copper_layers,
            outer_profile,
            outer_bbox,
            cutouts,
            all_copper_indices,
            excluded_outside_profile_count,
        })
    }
}

fn poly_completely_outside_ring(
    bbox: BBoxNm,
    poly: &PolygonNm,
    outer: &[PointNm],
    outer_bbox: BBoxNm,
) -> bool {
    if !bboxes_overlap(bbox, outer_bbox) {
        return true;
    }
    if poly.outer.len() < 3 || outer.len() < 3 {
        return false;
    }
    if poly.outer.iter().any(|&p| point_in_ring(p, outer)) {
        return false;
    }
    if outer.iter().any(|&p| point_in_polygon(p, poly)) {
        return false;
    }
    let m = outer.len();
    let n = poly.outer.len();
    for i in 0..n {
        let a0 = poly.outer[i];
        let a1 = poly.outer[(i + 1) % n];
        let seg_bb = BBoxNm::from_point(a0).expand_point(a1);
        if !bboxes_overlap(seg_bb, outer_bbox) {
            continue;
        }
        for j in 0..m {
            if segments_intersect(a0, a1, outer[j], outer[(j + 1) % m]) {
                return false;
            }
        }
    }
    for hole in &poly.holes {
        let hn = hole.len();
        if hn < 3 {
            continue;
        }
        for i in 0..hn {
            let a0 = hole[i];
            let a1 = hole[(i + 1) % hn];
            let seg_bb = BBoxNm::from_point(a0).expand_point(a1);
            if !bboxes_overlap(seg_bb, outer_bbox) {
                continue;
            }
            for j in 0..m {
                if segments_intersect(a0, a1, outer[j], outer[(j + 1) % m]) {
                    return false;
                }
            }
        }
    }
    true
}

fn disk_completely_outside_ring(
    center: PointNm,
    radius_nm: i64,
    outer: &[PointNm],
    outer_bbox: BBoxNm,
) -> bool {
    let r = radius_nm.max(0);
    let disk_bbox = BBoxNm::from_point(center).expand_by(r);
    if !bboxes_overlap(disk_bbox, outer_bbox) {
        return true;
    }
    if outer.len() < 3 || point_in_ring(center, outer) {
        return false;
    }
    let r_sq = (r as f64) * (r as f64);
    let m = outer.len();
    for j in 0..m {
        if point_to_segment_dist_sq(center, outer[j], outer[(j + 1) % m]) <= r_sq {
            return false;
        }
    }
    true
}

fn capsule_completely_outside_ring(
    start: PointNm,
    end: PointNm,
    radius_nm: i64,
    outer: &[PointNm],
    outer_bbox: BBoxNm,
) -> bool {
    let r = radius_nm.max(0);
    let cap_bbox = BBoxNm::from_point(start).expand_point(end).expand_by(r);
    if !bboxes_overlap(cap_bbox, outer_bbox) {
        return true;
    }
    if outer.len() < 3 || point_in_ring(start, outer) || point_in_ring(end, outer) {
        return false;
    }
    let r_sq = (r as f64) * (r as f64);
    let m = outer.len();
    for j in 0..m {
        let e0 = outer[j];
        let e1 = outer[(j + 1) % m];
        if segments_intersect(start, end, e0, e1) {
            return false;
        }
        if point_to_segment_dist_sq(start, e0, e1) <= r_sq
            || point_to_segment_dist_sq(end, e0, e1) <= r_sq
            || point_to_segment_dist_sq(e0, start, end) <= r_sq
            || point_to_segment_dist_sq(e1, start, end) <= r_sq
        {
            return false;
        }
    }
    true
}

/// Resolve the effective `LayerSpan` of a drill primitive given its parent layer's span.
#[inline]
#[allow(dead_code)]
pub(crate) fn effective_prim_span(layer_span: LayerSpan, prim_span: LayerSpan) -> LayerSpan {
    if prim_span == LayerSpan::ThroughHole {
        layer_span
    } else {
        prim_span
    }
}

/// Returns `true` if a drill primitive/span represents a backdrill.
#[inline]
#[allow(dead_code)]
pub(crate) fn is_backdrill_layer(span: LayerSpan, prim_is_backdrill: bool) -> bool {
    prim_is_backdrill || matches!(span, LayerSpan::Backdrill { .. })
}

/// Map a [`LayerSpan`] to an ordered inclusive 1-based `(from, to)` copper layer range
/// clamped against sorted `all_copper`. Returns `(0, 0)` if no copper layers are spanned.
#[allow(dead_code)]
pub(crate) fn drill_layer_copper_span(span: LayerSpan, all_copper: &[u16]) -> (u16, u16) {
    let (Some(&min_cu), Some(&max_cu)) = (all_copper.first(), all_copper.last()) else {
        return (0, 0);
    };
    let (a, b) = match span {
        LayerSpan::ThroughHole => (min_cu, max_cu),
        LayerSpan::Blind { from, to }
        | LayerSpan::Buried { from, to }
        | LayerSpan::Backdrill { from, to } => (from.min(to), from.max(to)),
    };
    let lo = a.max(min_cu);
    let hi = b.min(max_cu);
    if lo <= hi { (lo, hi) } else { (0, 0) }
}

/// Trim plated copper span `span` by removing layers cleared by backdrill span `bd`.
/// Returns `None` if no plated copper layers remain.
#[allow(dead_code)]
pub(crate) fn trim_span_by_backdrill(span: (u16, u16), bd: (u16, u16)) -> Option<(u16, u16)> {
    let (from, to) = span;
    let (bf, bt) = bd;
    if bt < from || bf > to {
        return Some(span);
    }
    if bf <= from && bt >= to {
        return None;
    }
    if bf <= from {
        Some((bt.saturating_add(1), to))
    } else {
        Some((from, bf.saturating_sub(1)))
    }
}
