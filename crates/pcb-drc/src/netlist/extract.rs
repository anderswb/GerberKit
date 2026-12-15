//! Physical net extraction: per-layer copper flattening, NPTH cutting, tolerance merging,
//! and plated-drill inter-layer stitching via Union-Find (`docs/NETLIST_SPEC.md` §4).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use pcb_geom::{
    FlattenError, boolean_diff_polygons, flatten_drill_primitive, flatten_layer, flatten_primitive,
    point_in_polygon, polygon_bbox, segment_to_segment_closest,
};
use pcb_ir::{
    AperFunction, BBoxNm, Board, ContourSegment, CopperIsland, FilePolarity, LayerRole, LayerSpan,
    NetRef, PhysicalNet, PhysicalNetId, PhysicalNetlist, PointNm, Polarity, PolygonNm,
    PrimitiveKind, ResolvedLayer, ViaBridge,
};
use rayon::prelude::*;
use rstar::{AABB, RTree, primitives::GeomWithData, primitives::Rectangle};
use thiserror::Error;

/// Extraction tolerances.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExtractionConfig {
    /// Arc linearization tolerance in nm (default: `1_000` nm = 1 µm).
    pub arc_tol_nm: i64,
    /// Copper-to-copper / copper-to-drill touching tolerance in nm (default: `1_000` nm = 1 µm).
    pub touch_tolerance_nm: i64,
}

impl Default for ExtractionConfig {
    fn default() -> Self {
        Self {
            arc_tol_nm: 1_000,
            touch_tolerance_nm: 1_000,
        }
    }
}

/// Progress report emitted after each completed extraction stage.
#[derive(Debug, Clone)]
pub struct ExtractionProgress {
    pub completed: usize,
    pub total: usize,
    pub stage: &'static str,
}

#[derive(Debug, Error)]
pub enum ExtractionError {
    #[error("physical netlist extraction cancelled")]
    Cancelled,
    #[error("geometry flattening failed: {0}")]
    Geometry(String),
}

impl From<FlattenError> for ExtractionError {
    fn from(e: FlattenError) -> Self {
        match e {
            FlattenError::Cancelled => Self::Cancelled,
            other => Self::Geometry(other.to_string()),
        }
    }
}

type IslandEnvelope = GeomWithData<Rectangle<[i64; 2]>, usize>;
type EdgeEnvelope = GeomWithData<Rectangle<[i64; 2]>, (PointNm, PointNm)>;

/// Optional edge R-tree for polygons with many edges (e.g. GND/power pours) so
/// local edge proximity queries run in O(log E) instead of scanning every edge.
struct PolyIndex {
    edges: Option<RTree<EdgeEnvelope>>,
}

impl PolyIndex {
    const TREE_THRESHOLD: usize = 128;

    fn build(poly: &PolygonNm) -> Self {
        let total_edges: usize = rings(poly).map(Vec::len).sum();
        if total_edges <= Self::TREE_THRESHOLD {
            return Self { edges: None };
        }
        let items: Vec<EdgeEnvelope> = rings(poly)
            .flat_map(|r| ring_edges(r))
            .map(|(s, e)| {
                let b = BBoxNm::from_point(s).expand_point(e);
                GeomWithData::new(rect(b), (s, e))
            })
            .collect();
        Self {
            edges: Some(RTree::bulk_load(items)),
        }
    }

    fn contains_point(&self, poly: &PolygonNm, p: PointNm) -> bool {
        let Some(tree) = &self.edges else {
            return point_in_polygon(p, poly);
        };
        let ray = AABB::from_corners([p.x, p.y], [i64::MAX, p.y]);
        let mut inside = false;
        for entry in tree.locate_in_envelope_intersecting(&ray) {
            let (a, b) = entry.data;
            if point_on_segment_i128(p, a, b) {
                return true;
            }
            if (a.y > p.y) != (b.y > p.y) {
                let lhs = i128::from(p.x - a.x) * i128::from(b.y - a.y);
                let rhs = i128::from(p.y - a.y) * i128::from(b.x - a.x);
                if (b.y > a.y && lhs < rhs) || (b.y < a.y && lhs > rhs) {
                    inside = !inside;
                }
            }
        }
        inside
    }

    fn edges_in(&self, poly: &PolygonNm, window: BBoxNm) -> Vec<(PointNm, PointNm)> {
        if let Some(tree) = &self.edges {
            tree.locate_in_envelope_intersecting(&aabb(window))
                .map(|e| e.data)
                .collect()
        } else {
            rings(poly)
                .flat_map(|r| {
                    ring_edges(r).filter(move |&(s, e)| {
                        let eb = BBoxNm::from_point(s).expand_point(e);
                        !(eb.max.x < window.min.x
                            || eb.max.y < window.min.y
                            || window.max.x < eb.min.x
                            || window.max.y < eb.min.y)
                    })
                })
                .collect()
        }
    }
}

/// Non-plated hole/slot (or routed cutout) that removes copper on its span.
struct NpthCut {
    polys: Vec<PolygonNm>,
    from: u16,
    to: u16,
}

struct Backdrill {
    center: PointNm,
    radius_nm: i64,
    from: u16,
    to: u16,
}

struct PlatedCandidate {
    layer_idx: usize,
    prim_idx: u32,
    center_nm: PointNm,
    diameter_nm: i64,
    is_slot: bool,
    span: (u16, u16),
    polys: Vec<PolygonNm>,
}

struct UnionFind {
    parent: Vec<usize>,
}

impl UnionFind {
    fn new(n: usize) -> Self {
        Self {
            parent: (0..n).collect(),
        }
    }

    fn find(&mut self, mut x: usize) -> usize {
        while self.parent[x] != x {
            self.parent[x] = self.parent[self.parent[x]];
            x = self.parent[x];
        }
        x
    }

    fn union(&mut self, a: usize, b: usize) {
        let (ra, rb) = (self.find(a), self.find(b));
        if ra != rb {
            // Keep the smaller index as root for determinism.
            let (lo, hi) = if ra < rb { (ra, rb) } else { (rb, ra) };
            self.parent[hi] = lo;
        }
    }
}

/// Extract the physical connectivity graph of `board`.
///
/// Runs per-copper-layer flattening in parallel, subtracts NPTH holes/slots, merges islands
/// within `config.touch_tolerance_nm`, and stitches layers through plated drills whose spans
/// have been trimmed by co-located backdrills.
pub fn extract_physical_netlist<F>(
    board: &Board,
    config: ExtractionConfig,
    cancel: &AtomicBool,
    on_progress: F,
) -> Result<PhysicalNetlist, ExtractionError>
where
    F: Fn(ExtractionProgress) + Sync + Send,
{
    let arc_tol = config.arc_tol_nm.max(50);
    let touch_tol = config.touch_tolerance_nm.max(0);
    let check_cancel = || {
        if cancel.load(Ordering::Relaxed) {
            Err(ExtractionError::Cancelled)
        } else {
            Ok(())
        }
    };
    check_cancel()?;

    // ---- 1. Stackup & drills ----
    let mut copper: Vec<(usize, u16)> = board
        .layers
        .iter()
        .enumerate()
        .filter_map(|(i, l)| match l.role {
            LayerRole::Copper { index, .. } => Some((i, index)),
            _ => None,
        })
        .collect();
    copper.sort_by_key(|&(i, idx)| (idx, i));
    let max_copper = copper.iter().map(|&(_, idx)| idx).max().unwrap_or(0);

    let total = copper.len() + 3;
    let done = AtomicUsize::new(0);
    let report = |stage: &'static str| {
        let completed = done.fetch_add(1, Ordering::Relaxed) + 1;
        on_progress(ExtractionProgress {
            completed,
            total,
            stage,
        });
    };

    let mut npth: Vec<NpthCut> = Vec::new();
    let mut backdrills: Vec<Backdrill> = Vec::new();
    let mut plated: Vec<PlatedCandidate> = Vec::new();

    for (layer_idx, layer) in board.layers.iter().enumerate() {
        match layer.role {
            LayerRole::Drill {
                span: layer_span, ..
            } => {
                for (prim_idx, prim) in layer.primitives.iter().enumerate() {
                    let (is_plated, prim_span, is_backdrill, center, diameter, is_slot) =
                        match &prim.kind {
                            PrimitiveKind::DrillHit {
                                center,
                                finished_diameter_nm,
                                plated,
                                span,
                                is_backdrill,
                                ..
                            } => (
                                *plated,
                                *span,
                                *is_backdrill,
                                *center,
                                *finished_diameter_nm,
                                false,
                            ),
                            PrimitiveKind::DrillSlot {
                                path,
                                width_nm,
                                plated,
                                span,
                                ..
                            } => {
                                let Some(start) = path.first().map(segment_start) else {
                                    continue;
                                };
                                (*plated, *span, false, start, *width_nm, true)
                            }
                            _ => continue,
                        };
                    let span = if prim_span == LayerSpan::ThroughHole {
                        layer_span
                    } else {
                        prim_span
                    };
                    let backdrill = is_backdrill || matches!(span, LayerSpan::Backdrill { .. });
                    let Some((from, to)) = resolve_span(span, max_copper) else {
                        continue;
                    };
                    if backdrill {
                        backdrills.push(Backdrill {
                            center,
                            radius_nm: diameter / 2,
                            from,
                            to,
                        });
                        continue;
                    }
                    let polys = flatten_drill_primitive(prim, arc_tol);
                    if polys.is_empty() {
                        continue;
                    }
                    if is_plated {
                        plated.push(PlatedCandidate {
                            layer_idx,
                            prim_idx: prim_idx as u32,
                            center_nm: center,
                            diameter_nm: diameter,
                            is_slot,
                            span: (from, to),
                            polys,
                        });
                    } else {
                        npth.push(NpthCut { polys, from, to });
                    }
                }
            }
            LayerRole::Cutout if max_copper > 0 => {
                let polys = flatten_layer(layer, None, None, arc_tol, cancel)?;
                if !polys.is_empty() {
                    npth.push(NpthCut {
                        polys,
                        from: 1,
                        to: max_copper,
                    });
                }
            }
            _ => {}
        }
    }

    // Backdrill span trimming.
    let bridges_spans: Vec<Option<(u16, u16)>> = plated
        .iter()
        .map(|p| {
            let mut span = Some(p.span);
            if p.is_slot {
                return span;
            }
            for bd in &backdrills {
                let reach = i128::from((p.diameter_nm / 2).max(bd.radius_nm));
                if p.center_nm.dist_sq(bd.center) > reach * reach {
                    continue;
                }
                span = span.and_then(|s| trim_span(s, (bd.from, bd.to)));
            }
            span
        })
        .collect();
    report("Collecting drills");
    check_cancel()?;

    // ---- 2. Parallel per-layer flattening & NPTH subtraction ----
    let fallback_bbox = board.bbox;
    let per_layer: Vec<Vec<CopperIsland>> = copper
        .par_iter()
        .map(|&(layer_idx, cu_idx)| {
            let layer = &board.layers[layer_idx];
            let mut polys = flatten_layer(
                layer,
                board.profile.as_ref(),
                fallback_bbox.or(layer.bbox),
                arc_tol,
                cancel,
            )?;
            let cuts: Vec<PolygonNm> = npth
                .iter()
                .filter(|c| c.from <= cu_idx && cu_idx <= c.to)
                .flat_map(|c| c.polys.iter().cloned())
                .collect();
            if !cuts.is_empty() && !polys.is_empty() {
                polys = boolean_diff_polygons(&polys, &cuts)
                    .map_err(|e| ExtractionError::Geometry(e.to_string()))?;
            }
            if cancel.load(Ordering::Relaxed) {
                return Err(ExtractionError::Cancelled);
            }
            let mut islands: Vec<CopperIsland> = polys
                .into_iter()
                .filter_map(|polygon| {
                    let bbox = polygon_bbox(&polygon)?;
                    Some(CopperIsland {
                        layer_idx,
                        copper_layer_index: cu_idx,
                        polygon,
                        bbox,
                        source_primitives: Vec::new(),
                    })
                })
                .collect();
            map_source_primitives(board, layer_idx, &mut islands, arc_tol);
            report("Flattening copper");
            Ok(islands)
        })
        .collect::<Result<_, ExtractionError>>()?;
    check_cancel()?;

    let islands: Vec<CopperIsland> = per_layer.into_iter().flatten().collect();
    let n_isl = islands.len();
    let island_indices: Vec<PolyIndex> = islands
        .par_iter()
        .map(|isl| PolyIndex::build(&isl.polygon))
        .collect();
    check_cancel()?;

    // ---- 3./4. Tolerance merging & plated stitching ----
    let mut trees: BTreeMap<u16, RTree<IslandEnvelope>> = BTreeMap::new();
    {
        let mut by_cu: BTreeMap<u16, Vec<IslandEnvelope>> = BTreeMap::new();
        for (i, isl) in islands.iter().enumerate() {
            by_cu
                .entry(isl.copper_layer_index)
                .or_default()
                .push(GeomWithData::new(rect(isl.bbox), i));
        }
        for (k, v) in by_cu {
            trees.insert(k, RTree::bulk_load(v));
        }
    }

    let candidates: Vec<(usize, usize)> = if touch_tol > 0 {
        islands
            .par_iter()
            .enumerate()
            .flat_map_iter(|(i, isl)| {
                let env = aabb(isl.bbox.expand_by(touch_tol));
                let tree = &trees[&isl.copper_layer_index];
                tree.locate_in_envelope_intersecting(&env)
                    .filter(|e| e.data > i)
                    .filter(|e| {
                        polygons_within(
                            &isl.polygon,
                            Some(&island_indices[i]),
                            &islands[e.data].polygon,
                            Some(&island_indices[e.data]),
                            touch_tol,
                        )
                    })
                    .map(|e| (i, e.data))
                    .collect::<Vec<_>>()
            })
            .collect()
    } else {
        Vec::new()
    };
    check_cancel()?;

    let mut uf = UnionFind::new(n_isl + plated.len());
    for (a, b) in candidates {
        uf.union(a, b);
    }

    // Plated drill polygons vs. independently linearized copper rings may differ by up to
    // one chordal tolerance, so allow it on top of the touching tolerance.
    let bridge_tol = touch_tol + arc_tol;
    let bridge_hits: Vec<(usize, usize)> = plated
        .par_iter()
        .enumerate()
        .flat_map_iter(|(b, cand)| {
            let mut hits = Vec::new();
            let Some((from, to)) = bridges_spans[b] else {
                return hits;
            };
            let Some(bbox) = cand
                .polys
                .iter()
                .filter_map(polygon_bbox)
                .reduce(BBoxNm::union)
            else {
                return hits;
            };
            let env = aabb(bbox.expand_by(bridge_tol));
            for (_, tree) in trees.range(from..=to) {
                for e in tree.locate_in_envelope_intersecting(&env) {
                    let isl = &islands[e.data].polygon;
                    let isl_idx = Some(&island_indices[e.data]);
                    if cand
                        .polys
                        .iter()
                        .any(|p| polygons_within(p, None, isl, isl_idx, bridge_tol))
                    {
                        hits.push((b, e.data));
                    }
                }
            }
            hits
        })
        .collect();
    let mut bridge_touches: Vec<bool> = vec![false; plated.len()];
    let mut island_bridges: Vec<Vec<usize>> = vec![Vec::new(); n_isl];
    for (b, isl_idx) in bridge_hits {
        uf.union(n_isl + b, isl_idx);
        bridge_touches[b] = true;
        island_bridges[isl_idx].push(b);
    }
    report("Stitching layers");
    check_cancel()?;

    // ---- 5. Finalize ----
    let mut groups: BTreeMap<usize, (Vec<u32>, Vec<u32>)> = BTreeMap::new();
    for i in 0..n_isl {
        let root = uf.find(i);
        groups.entry(root).or_default().0.push(i as u32);
    }
    for (b, &touches) in bridge_touches.iter().enumerate() {
        if touches {
            let root = uf.find(n_isl + b);
            groups.entry(root).or_default().1.push(b as u32);
        }
    }

    let island_active: Vec<bool> = (0..n_isl)
        .into_par_iter()
        .map(|i| {
            island_is_active(
                board,
                &islands[i],
                &island_indices[i],
                &island_bridges[i],
                &plated,
                max_copper,
            )
        })
        .collect();
    check_cancel()?;

    let bridges: Vec<ViaBridge> = plated
        .into_iter()
        .zip(&bridges_spans)
        .map(|(c, span)| ViaBridge {
            layer_idx: c.layer_idx,
            prim_idx: c.prim_idx,
            center_nm: c.center_nm,
            diameter_nm: c.diameter_nm,
            is_slot: c.is_slot,
            effective_span: span.unwrap_or((0, 0)),
            polygon: c.polys.into_iter().next().unwrap_or_else(|| PolygonNm {
                outer: Vec::new(),
                holes: Vec::new(),
            }),
        })
        .collect();

    let mut nets: Vec<PhysicalNet> = groups
        .into_values()
        .map(|(island_indices, bridge_indices)| {
            let copper_layers: BTreeSet<u16> = island_indices
                .iter()
                .map(|&i| islands[i as usize].copper_layer_index)
                .collect();
            let routed_layers: BTreeSet<u16> = island_indices
                .iter()
                .filter(|&&i| island_active[i as usize])
                .map(|&i| islands[i as usize].copper_layer_index)
                .collect();
            let bbox = island_indices
                .iter()
                .map(|&i| islands[i as usize].bbox)
                .reduce(BBoxNm::union);
            PhysicalNet {
                id: PhysicalNetId(0),
                resolved_name: None,
                island_indices,
                bridge_indices,
                copper_layers: copper_layers.into_iter().collect(),
                routed_layers: routed_layers.into_iter().collect(),
                bbox,
            }
        })
        .collect();
    nets.sort_by(|a, b| {
        let ca = a.island_indices.len() + a.bridge_indices.len();
        let cb = b.island_indices.len() + b.bridge_indices.len();
        cb.cmp(&ca)
            .then_with(|| bbox_key(a.bbox).cmp(&bbox_key(b.bbox)))
            .then_with(|| a.island_indices.first().cmp(&b.island_indices.first()))
    });

    let mut island_to_net = vec![PhysicalNetId(0); n_isl];
    let mut bridge_to_net = vec![None; bridges.len()];
    for (n, net) in nets.iter_mut().enumerate() {
        net.id = PhysicalNetId(n as u32);
        for &i in &net.island_indices {
            island_to_net[i as usize] = net.id;
        }
        for &b in &net.bridge_indices {
            bridge_to_net[b as usize] = Some(net.id);
        }
    }

    let mut netlist = PhysicalNetlist {
        nets,
        islands,
        bridges,
        island_to_net,
        bridge_to_net,
        touch_tolerance_nm: touch_tol,
    };
    resolve_net_names(
        board,
        &copper,
        max_copper,
        &trees,
        &island_indices,
        &mut netlist,
    );
    report("Finalizing nets");
    Ok(netlist)
}

fn segment_start(seg: &ContourSegment) -> PointNm {
    match *seg {
        ContourSegment::Line { start, .. } | ContourSegment::Arc { start, .. } => start,
    }
}

/// Resolve a drill span to a clamped, ordered 1-based `(from, to)` copper range.
fn resolve_span(span: LayerSpan, max_copper: u16) -> Option<(u16, u16)> {
    if max_copper == 0 {
        return None;
    }
    let (a, b) = match span {
        LayerSpan::ThroughHole => (1, max_copper),
        LayerSpan::Blind { from, to }
        | LayerSpan::Buried { from, to }
        | LayerSpan::Backdrill { from, to } => (from.min(to), from.max(to)),
    };
    let a = a.max(1);
    let b = b.min(max_copper);
    (a <= b).then_some((a, b))
}

/// Remove backdrilled layers `bd` from plated span `s`; `None` if nothing remains plated.
fn trim_span(s: (u16, u16), bd: (u16, u16)) -> Option<(u16, u16)> {
    let (from, to) = s;
    let (bf, bt) = bd;
    if bt < from || bf > to {
        return Some(s);
    }
    if bf <= from && bt >= to {
        return None;
    }
    if bf <= from {
        Some((bt + 1, to))
    } else {
        // Backdrill from the bottom (or an interior window): keep the top-side plated span.
        Some((from, bf - 1))
    }
}

fn point_on_segment_i128(p: PointNm, a: PointNm, b: PointNm) -> bool {
    let min_x = a.x.min(b.x);
    let max_x = a.x.max(b.x);
    let min_y = a.y.min(b.y);
    let max_y = a.y.max(b.y);
    if p.x < min_x || p.x > max_x || p.y < min_y || p.y > max_y {
        return false;
    }
    let cross = i128::from(b.x - a.x) * i128::from(p.y - a.y)
        - i128::from(b.y - a.y) * i128::from(p.x - a.x);
    cross == 0
}

fn rect(b: BBoxNm) -> Rectangle<[i64; 2]> {
    Rectangle::from_corners([b.min.x, b.min.y], [b.max.x, b.max.y])
}

fn aabb(b: BBoxNm) -> AABB<[i64; 2]> {
    AABB::from_corners([b.min.x, b.min.y], [b.max.x, b.max.y])
}

fn bbox_key(b: Option<BBoxNm>) -> (i64, i64) {
    b.map_or((i64::MAX, i64::MAX), |b| (b.min.x, b.min.y))
}

fn rings(p: &PolygonNm) -> impl Iterator<Item = &Vec<PointNm>> {
    std::iter::once(&p.outer).chain(p.holes.iter())
}

fn ring_edges(ring: &[PointNm]) -> impl Iterator<Item = (PointNm, PointNm)> + '_ {
    let n = ring.len();
    (0..n).map(move |i| (ring[i], ring[(i + 1) % n]))
}

/// `true` if polygons `a` and `b` overlap or their boundaries are within `tol_nm`.
fn polygons_within(
    a: &PolygonNm,
    a_idx: Option<&PolyIndex>,
    b: &PolygonNm,
    b_idx: Option<&PolyIndex>,
    tol_nm: i64,
) -> bool {
    let (Some(ba), Some(bb)) = (polygon_bbox(a), polygon_bbox(b)) else {
        return false;
    };
    let ea = ba.expand_by(tol_nm);
    let eb = bb.expand_by(tol_nm);
    if ea.max.x < bb.min.x || ea.max.y < bb.min.y || bb.max.x < ea.min.x || bb.max.y < ea.min.y {
        return false;
    }
    let a_in_b = a.outer.first().is_some_and(|&p| match b_idx {
        Some(ix) => ix.contains_point(b, p),
        None => point_in_polygon(p, b),
    });
    if a_in_b {
        return true;
    }
    let b_in_a = b.outer.first().is_some_and(|&p| match a_idx {
        Some(ix) => ix.contains_point(a, p),
        None => point_in_polygon(p, a),
    });
    if b_in_a {
        return true;
    }
    let tol = tol_nm as f64;
    let edges_near = |poly: &PolygonNm, idx: Option<&PolyIndex>, window: BBoxNm| {
        if let Some(ix) = idx {
            ix.edges_in(poly, window)
        } else {
            rings(poly)
                .flat_map(|r| {
                    ring_edges(r).filter(move |&(s, e)| {
                        let eb = BBoxNm::from_point(s).expand_point(e);
                        !(eb.max.x < window.min.x
                            || eb.max.y < window.min.y
                            || window.max.x < eb.min.x
                            || window.max.y < eb.min.y)
                    })
                })
                .collect()
        }
    };
    let a_edges = edges_near(a, a_idx, eb);
    if a_edges.is_empty() {
        return false;
    }
    // When `b` has an edge R-tree, query only `b` edges within `tol` of each `a` edge
    // (O(E_a log E_b)) instead of O(E_a * E_b) when two board-spanning pours share a bbox.
    if let Some(tree) = b_idx.and_then(|ix| ix.edges.as_ref()) {
        return a_edges.iter().any(|&(a0, a1)| {
            let seg_box = BBoxNm::from_point(a0).expand_point(a1).expand_by(tol_nm);
            tree.locate_in_envelope_intersecting(&aabb(seg_box))
                .any(|entry| {
                    let (b0, b1) = entry.data;
                    let (_, _, dist_nm, hit) = segment_to_segment_closest(a0, a1, b0, b1);
                    hit || dist_nm <= tol
                })
        });
    }
    let b_edges = edges_near(b, b_idx, ea);
    if b_edges.is_empty() {
        return false;
    }
    if let Some(tree) = a_idx.and_then(|ix| ix.edges.as_ref()) {
        return b_edges.iter().any(|&(b0, b1)| {
            let seg_box = BBoxNm::from_point(b0).expand_point(b1).expand_by(tol_nm);
            tree.locate_in_envelope_intersecting(&aabb(seg_box))
                .any(|entry| {
                    let (a0, a1) = entry.data;
                    let (_, _, dist_nm, hit) = segment_to_segment_closest(a0, a1, b0, b1);
                    hit || dist_nm <= tol
                })
        });
    }
    a_edges.iter().any(|&(a0, a1)| {
        b_edges.iter().any(|&(b0, b1)| {
            let (_, _, dist_nm, hit) = segment_to_segment_closest(a0, a1, b0, b1);
            hit || dist_nm <= tol
        })
    })
}

/// Record which dark copper primitives contribute to each island.
///
/// Walks `layer.primitives` in reverse painter's order (topmost first). Once a `Clear`
/// primitive completely covers an island (e.g., an anti-pad cut out of a copper plane
/// before a `Dark` via pad is flashed inside it), no earlier `Dark` primitive could have
/// contributed copper to that island and is skipped.
fn map_source_primitives(
    board: &Board,
    layer_idx: usize,
    islands: &mut [CopperIsland],
    arc_tol: i64,
) {
    let layer = &board.layers[layer_idx];
    if layer.file_polarity == FilePolarity::Negative || islands.is_empty() {
        return;
    }
    let tree: RTree<IslandEnvelope> = RTree::bulk_load(
        islands
            .iter()
            .enumerate()
            .map(|(i, isl)| GeomWithData::new(rect(isl.bbox), i))
            .collect(),
    );
    let edge_indices: Vec<PolyIndex> = islands
        .iter()
        .map(|isl| PolyIndex::build(&isl.polygon))
        .collect();
    let mut cleared = vec![false; islands.len()];
    for (prim_idx, prim) in layer.primitives.iter().enumerate().rev() {
        let polys = flatten_primitive(layer, prim, arc_tol);
        let Some(pb) = polys.iter().filter_map(polygon_bbox).reduce(BBoxNm::union) else {
            continue;
        };
        if prim.polarity == Polarity::Clear {
            let clear_data: Vec<(&PolygonNm, BBoxNm, PolyIndex)> = polys
                .iter()
                .filter_map(|p| polygon_bbox(p).map(|b| (p, b, PolyIndex::build(p))))
                .collect();
            for e in tree.locate_in_envelope_intersecting(&aabb(pb)) {
                if cleared[e.data] {
                    continue;
                }
                let isl = &islands[e.data];
                if clear_data.iter().any(|(p, cb, c_idx)| {
                    cb.min.x <= isl.bbox.min.x
                        && cb.min.y <= isl.bbox.min.y
                        && cb.max.x >= isl.bbox.max.x
                        && cb.max.y >= isl.bbox.max.y
                        && !isl.polygon.outer.is_empty()
                        && isl
                            .polygon
                            .outer
                            .iter()
                            .all(|&pt| c_idx.contains_point(p, pt))
                }) {
                    cleared[e.data] = true;
                }
            }
            continue;
        }
        for e in tree.locate_in_envelope_intersecting(&aabb(pb)) {
            if cleared[e.data] {
                continue;
            }
            let isl = &islands[e.data];
            let isl_idx = Some(&edge_indices[e.data]);
            if polys
                .iter()
                .any(|p| polygons_within(p, None, &isl.polygon, isl_idx, 0))
            {
                islands[e.data].source_primitives.push(prim_idx as u32);
            }
        }
    }
    for isl in islands.iter_mut() {
        isl.source_primitives.reverse();
    }
}

/// Minimum plated hole diameter treated as a through-hole component lead (0.5 mm).
const THT_PIN_MIN_DIAMETER_NM: i64 = 500_000;

/// `true` if `island` carries active copper (traces, pours, SMD/component pads, outer THT
/// pins); `false` if it is only a pass-through (non-functional) pad on plated via bridges.
fn island_is_active(
    board: &Board,
    island: &CopperIsland,
    index: &PolyIndex,
    touching: &[usize],
    plated: &[PlatedCandidate],
    max_copper: u16,
) -> bool {
    if island.source_primitives.is_empty() || touching.is_empty() {
        return true;
    }
    let layer = &board.layers[island.layer_idx];
    let active_fn = |f: Option<AperFunction>| {
        matches!(
            f,
            Some(
                AperFunction::ComponentPad
                    | AperFunction::SmdPadCuDef
                    | AperFunction::SmdPadSmDef
                    | AperFunction::ThermalReliefPad
                    | AperFunction::HeatsinkPad
            )
        )
    };
    let has_active_prim = island.source_primitives.iter().any(|&p| {
        let Some(prim) = layer.primitives.get(p as usize) else {
            return false;
        };
        match &prim.kind {
            PrimitiveKind::Flash { aperture_id, .. } => {
                active_fn(board.meta.get(prim.meta_id).aper_function)
                    || layer
                        .apertures
                        .get(aperture_id.0 as usize)
                        .is_some_and(|ap| active_fn(board.meta.get(ap.meta_id).aper_function))
            }
            _ => true,
        }
    });
    if has_active_prim {
        return true;
    }
    let outer = island.copper_layer_index == 1 || island.copper_layer_index == max_copper;
    if !outer {
        return false;
    }
    if touching
        .iter()
        .any(|&b| plated[b].diameter_nm >= THT_PIN_MIN_DIAMETER_NM)
    {
        return true;
    }
    board.netlist.as_ref().is_some_and(|logical| {
        logical.padstacks.iter().any(|pad| {
            if pad.is_via {
                return false;
            }
            let pos = logical.registered_position(pad);
            island.bbox.contains_point(pos) && index.contains_point(&island.polygon, pos)
        })
    })
}

/// Populate `resolved_name` where exactly one logical net name maps to a physical net and
/// that name maps to no other physical net.
fn resolve_net_names(
    board: &Board,
    copper: &[(usize, u16)],
    max_copper: u16,
    trees: &BTreeMap<u16, RTree<IslandEnvelope>>,
    island_indices: &[PolyIndex],
    netlist: &mut PhysicalNetlist,
) {
    let mut names: Vec<BTreeSet<String>> = vec![BTreeSet::new(); netlist.nets.len()];

    // Gerber X2 `%TO.N` on copper source primitives.
    for (isl, net) in netlist.islands.iter().zip(&netlist.island_to_net) {
        let layer = &board.layers[isl.layer_idx];
        for &p in &isl.source_primitives {
            let Some(prim) = layer.primitives.get(p as usize) else {
                continue;
            };
            if let NetRef::Nets(ids) = &board.meta.get(prim.meta_id).nets
                && let [id] = ids.as_slice()
                && let Some(name) = board.interner.resolve(*id)
                && !name.is_empty()
            {
                names[net.0 as usize].insert(name.to_owned());
            }
        }
    }

    // IPC-D-356 / logical netlist pad points.
    if let Some(logical) = &board.netlist {
        let cu_layers: HashMap<u16, Vec<usize>> =
            copper.iter().fold(HashMap::new(), |mut m, &(li, k)| {
                m.entry(k).or_insert_with(Vec::new).push(li);
                m
            });
        let bridge_tree: RTree<IslandEnvelope> = RTree::bulk_load(
            netlist
                .bridges
                .iter()
                .enumerate()
                .filter_map(|(i, b)| polygon_bbox(&b.polygon).map(|bb| (i, bb)))
                .map(|(i, bb)| GeomWithData::new(rect(bb), i))
                .collect(),
        );
        for pad in &logical.padstacks {
            let Some(net) = logical.nets.get(pad.net_idx as usize) else {
                continue;
            };
            let Some(name) = board.interner.resolve(net.name) else {
                continue;
            };
            let pos = logical.registered_position(pad);
            let mut targets: BTreeSet<u16> = BTreeSet::new();
            for pt in &pad.points {
                match pt.resolved_layer {
                    ResolvedLayer::Top => {
                        targets.insert(1);
                    }
                    ResolvedLayer::Bottom => {
                        targets.insert(max_copper);
                    }
                    ResolvedLayer::Inner(k) => {
                        targets.insert(k);
                    }
                    ResolvedLayer::Span { from, to } => targets.extend(from.min(to)..=from.max(to)),
                    ResolvedLayer::Both => {
                        targets.insert(1);
                        targets.insert(max_copper);
                    }
                    ResolvedLayer::Unknown => targets.extend(1..=max_copper),
                }
            }
            if targets.is_empty() {
                targets.extend(1..=max_copper);
            }
            for k in targets {
                for &li in cu_layers.get(&k).into_iter().flatten() {
                    let island_hit = trees.get(&k).and_then(|tree| {
                        tree.locate_all_at_point(&[pos.x, pos.y]).find_map(|e| {
                            let isl = &netlist.islands[e.data];
                            (isl.layer_idx == li
                                && isl.bbox.contains_point(pos)
                                && island_indices[e.data].contains_point(&isl.polygon, pos))
                            .then(|| netlist.island_to_net[e.data])
                        })
                    });
                    let hit = island_hit.or_else(|| {
                        bridge_tree
                            .locate_all_at_point(&[pos.x, pos.y])
                            .find_map(|e| {
                                let b = &netlist.bridges[e.data];
                                let (from, to) = b.effective_span;
                                if from <= k && k <= to && point_in_polygon(pos, &b.polygon) {
                                    netlist.bridge_to_net[e.data]
                                } else {
                                    None
                                }
                            })
                    });
                    if let Some(id) = hit {
                        names[id.0 as usize].insert(name.to_owned());
                    }
                }
            }
        }
    }

    let mut claims: HashMap<&str, usize> = HashMap::new();
    for set in &names {
        for n in set {
            *claims.entry(n.as_str()).or_default() += 1;
        }
    }
    let resolved: Vec<Option<String>> = names
        .iter()
        .map(|set| match set.iter().next() {
            Some(n) if set.len() == 1 && claims[n.as_str()] == 1 => Some(n.clone()),
            _ => None,
        })
        .collect();
    for (net, name) in netlist.nets.iter_mut().zip(resolved) {
        net.resolved_name = name;
    }
}
