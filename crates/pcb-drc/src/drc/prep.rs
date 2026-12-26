//! Precomputed board geometry context, spatial index envelope, and drill-span helpers.

use std::collections::HashMap;
use std::sync::atomic::AtomicBool;

use pcb_geom::{flatten_layer, linearize_contour, polygon_bbox};
use pcb_ir::{
    BBoxNm, Board, CopperSide, LayerRole, LayerSpan, PhysicalNetId, PhysicalNetlist, PointNm,
    PolygonNm,
};
use rayon::prelude::*;
use rstar::{AABB, PointDistance, RTree, RTreeObject};

use crate::drc::spatial::{bbox_to_aabb, compute_hole_bboxes};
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
    pub cutouts: Vec<Vec<PointNm>>,
    pub all_copper_indices: Vec<u16>,
}

impl<'a> DrcContext<'a> {
    /// Effective arc linearization tolerance in nanometers (clamped to `>= 10` nm).
    #[inline]
    pub(crate) fn arc_tol_nm(&self) -> i64 {
        self.deck.options.arc_tolerance_nm.max(10)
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
            copper_meta
                .into_par_iter()
                .map(|(layer_idx, copper_layer_index, is_inner, name)| {
                    check_cancelled(cancel)?;
                    let mut polys = Vec::new();
                    let mut boxes = Vec::new();
                    if let Some(entries) = by_layer.get(&layer_idx) {
                        polys.reserve(entries.len());
                        boxes.reserve(entries.len());
                        for &(island_idx, net_id) in entries {
                            let isl = &netlist.islands[island_idx];
                            if isl.polygon.outer.len() < 3 {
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
            copper_meta
                .into_par_iter()
                .map(|(layer_idx, copper_layer_index, is_inner, name)| {
                    check_cancelled(cancel)?;
                    let layer = &board.layers[layer_idx];
                    let flattened =
                        flatten_layer(layer, board.profile.as_ref(), board.bbox, arc_tol, cancel)?;
                    let mut polys = Vec::with_capacity(flattened.len());
                    let mut boxes = Vec::with_capacity(flattened.len());
                    for polygon in flattened {
                        let Some(bbox) = polygon_bbox(&polygon) else {
                            continue;
                        };
                        if polygon.outer.len() < 3 {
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

        let outer_profile = board.profile.as_ref().and_then(|profile| {
            if profile.outer.segments.is_empty() {
                return None;
            }
            let ring = linearize_contour(&profile.outer, arc_tol);
            (ring.len() >= 3).then_some(ring)
        });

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
            cutouts,
            all_copper_indices,
        })
    }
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
