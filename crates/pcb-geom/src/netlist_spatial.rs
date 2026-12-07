//! R-tree spatial index, layer-compatible feature lookup, ratsnest MST, and
//! vector-histogram registration for [`LogicalNetlist`].

use std::collections::HashMap;

use pcb_ir::{
    BBoxNm, CopperSide, LayerRole, LogicalNetlist, NetlistPadShape, NetlistPadstack,
    NetlistRegistration, PointNm, ResolvedLayer, Side,
};
use rstar::{AABB, RTree, RTreeObject};

#[derive(Debug, Clone, Copy)]
struct IndexedPadstack {
    padstack_idx: usize,
    center: PointNm,
    bbox: BBoxNm,
}

impl RTreeObject for IndexedPadstack {
    type Envelope = AABB<[i64; 2]>;

    fn envelope(&self) -> Self::Envelope {
        AABB::from_corners(
            [self.bbox.min.x, self.bbox.min.y],
            [self.bbox.max.x, self.bbox.max.y],
        )
    }
}

/// R-tree spatial index over all registered padstacks in a [`LogicalNetlist`].
#[derive(Debug, Clone, Default)]
pub struct NetlistSpatialIndex {
    tree: RTree<IndexedPadstack>,
}

impl NetlistSpatialIndex {
    /// Build an R-tree index over `netlist.padstacks` using `netlist.registration`.
    pub fn from_netlist(netlist: &LogicalNetlist) -> Self {
        let items: Vec<IndexedPadstack> = netlist
            .padstacks
            .iter()
            .enumerate()
            .map(|(idx, ps)| {
                let center = netlist.registered_position(ps);
                let half = padstack_half_extent_nm(ps);
                let bbox = BBoxNm {
                    min: PointNm::new(center.x - half, center.y - half),
                    max: PointNm::new(center.x + half, center.y + half),
                };
                IndexedPadstack {
                    padstack_idx: idx,
                    center,
                    bbox,
                }
            })
            .collect();
        Self {
            tree: RTree::bulk_load(items),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.tree.size() == 0
    }

    /// Return all padstack indices whose bounding boxes intersect `bbox` (viewport culling).
    pub fn padstacks_in_bbox(&self, bbox: BBoxNm) -> Vec<usize> {
        let env = AABB::from_corners([bbox.min.x, bbox.min.y], [bbox.max.x, bbox.max.y]);
        self.tree
            .locate_in_envelope_intersecting(&env)
            .map(|item| item.padstack_idx)
            .collect()
    }

    /// Find padstacks matching `point_nm` on `layer_role` within `tol_nm`, sorted nearest-first.
    pub fn find_matching_padstacks(
        &self,
        netlist: &LogicalNetlist,
        point_nm: PointNm,
        layer_role: LayerRole,
        tol_nm: i64,
    ) -> Vec<usize> {
        let env = AABB::from_corners(
            [
                point_nm.x.saturating_sub(tol_nm),
                point_nm.y.saturating_sub(tol_nm),
            ],
            [
                point_nm.x.saturating_add(tol_nm),
                point_nm.y.saturating_add(tol_nm),
            ],
        );
        let bottom = netlist.copper_layer_count;

        let mut candidates: Vec<(usize, i128)> = self
            .tree
            .locate_in_envelope_intersecting(&env)
            .filter_map(|item| {
                let ps = netlist.padstacks.get(item.padstack_idx)?;
                if !padstack_matches_role(ps, layer_role, bottom) {
                    return None;
                }
                let dx = (item.center.x - point_nm.x) as i128;
                let dy = (item.center.y - point_nm.y) as i128;
                let dist_sq = dx * dx + dy * dy;
                // Accept if within pad bbox + tol_nm, or center within tol_nm
                let max_r = (padstack_half_extent_nm(ps) + tol_nm) as i128;
                if dist_sq <= max_r * max_r {
                    Some((item.padstack_idx, dist_sq))
                } else {
                    None
                }
            })
            .collect();

        candidates.sort_by_key(|&(_, d)| d);
        candidates.into_iter().map(|(i, _)| i).collect()
    }
}

fn padstack_half_extent_nm(ps: &NetlistPadstack) -> i64 {
    let mut r = ps.hole.map_or(0, |h| h.diameter_nm / 2);
    for pt in &ps.points {
        let pr = match pt.pad_shape {
            NetlistPadShape::Circle { diameter_nm } => diameter_nm / 2,
            NetlistPadShape::RoundOrSquare { size_nm } => size_nm / 2,
            NetlistPadShape::Rectangle {
                width_nm,
                height_nm,
            } => width_nm.max(height_nm) / 2,
            NetlistPadShape::Unknown | NetlistPadShape::RawB(_) => 0,
        };
        if pr > r {
            r = pr;
        }
    }
    r
}

fn padstack_matches_role(ps: &NetlistPadstack, role: LayerRole, bottom_layer: Option<u16>) -> bool {
    match role {
        LayerRole::Drill { .. } => ps.hole.is_some(),
        LayerRole::Copper {
            side: CopperSide::Top,
            ..
        }
        | LayerRole::SolderMask { side: Side::Top, .. }
        | LayerRole::Paste { side: Side::Top } => ps.points.iter().any(|pt| {
            matches!(
                pt.resolved_layer,
                ResolvedLayer::Top
                    | ResolvedLayer::Both
                    | ResolvedLayer::Span { from: 1, .. }
                    | ResolvedLayer::Unknown
            )
        }),
        LayerRole::Copper {
            side: CopperSide::Bottom,
            ..
        }
        | LayerRole::SolderMask {
            side: Side::Bottom, ..
        }
        | LayerRole::Paste { side: Side::Bottom } => ps.points.iter().any(|pt| {
            matches!(
                pt.resolved_layer,
                ResolvedLayer::Bottom | ResolvedLayer::Both | ResolvedLayer::Unknown
            ) || matches!(pt.resolved_layer, ResolvedLayer::Span { to, .. } if bottom_layer == Some(to))
        }),
        LayerRole::Copper {
            side: CopperSide::Inner,
            index,
            ..
        } => ps.points.iter().any(|pt| match pt.resolved_layer {
            ResolvedLayer::Both => true,
            ResolvedLayer::Inner(n) => n == index,
            ResolvedLayer::Span { from, to } => index >= from && index <= to,
            _ => false,
        }),
        _ => true,
    }
}

/// Compute a Minimum Spanning Tree over `points` for crisp ratsnest flyline display.
///
/// Uses exact Prim's algorithm for `<= 400` nodes and falls back to a fast X-sorted chain
/// for massive power/ground pours (`> 400` nodes) so interactive rendering stays instant.
pub fn compute_net_mst(points: &[PointNm]) -> Vec<(usize, usize)> {
    let n = points.len();
    if n < 2 {
        return Vec::new();
    }
    if n > 400 {
        let mut order: Vec<usize> = (0..n).collect();
        order.sort_by_key(|&i| (points[i].x, points[i].y));
        return order.windows(2).map(|w| (w[0], w[1])).collect();
    }

    let mut in_tree = vec![false; n];
    let mut min_dist = vec![i128::MAX; n];
    let mut parent = vec![0usize; n];
    let mut edges = Vec::with_capacity(n - 1);

    in_tree[0] = true;
    for j in 1..n {
        min_dist[j] = dist_sq_i128(points[0], points[j]);
        parent[j] = 0;
    }

    for _ in 1..n {
        let mut best_u = None;
        let mut best_d = i128::MAX;
        for (i, (&used, &d)) in in_tree.iter().zip(min_dist.iter()).enumerate() {
            if !used && d < best_d {
                best_d = d;
                best_u = Some(i);
            }
        }
        let Some(u) = best_u else { break };
        in_tree[u] = true;
        edges.push((parent[u], u));

        for j in 0..n {
            if !in_tree[j] {
                let d = dist_sq_i128(points[u], points[j]);
                if d < min_dist[j] {
                    min_dist[j] = d;
                    parent[j] = u;
                }
            }
        }
    }
    edges
}

/// Estimate `(dx, dy)` registration offset between IPC-356 plated holes and Excellon drill hits
/// using the 90%-match vector-histogram algorithm (`IPC356_SPEC.md` §14.2).
///
/// Returns `Some((registration, match_ratio))` when a clear >= 90% match is found.
pub fn auto_register_netlist_to_drills(
    netlist: &LogicalNetlist,
    drill_hits: &[PointNm],
    tol_nm: i64,
) -> Option<(NetlistRegistration, f32)> {
    let hole_pts: Vec<PointNm> = netlist
        .padstacks
        .iter()
        .filter(|ps| ps.hole.is_some_and(|h| h.plated))
        .map(|ps| ps.position_nm)
        .collect();
    if hole_pts.is_empty() || drill_hits.is_empty() {
        return None;
    }

    // Build R-tree over drill hits
    #[derive(Clone, Copy)]
    struct DrillPt(PointNm);
    impl RTreeObject for DrillPt {
        type Envelope = AABB<[i64; 2]>;
        fn envelope(&self) -> Self::Envelope {
            AABB::from_point([self.0.x, self.0.y])
        }
    }
    let tree = RTree::bulk_load(drill_hits.iter().copied().map(DrillPt).collect());
    let tol_sq = (tol_nm as i128) * (tol_nm as i128);

    let score_offset = |off: PointNm| -> usize {
        hole_pts
            .iter()
            .filter(|&&p| {
                let q = PointNm::new(p.x + off.x, p.y + off.y);
                let env =
                    AABB::from_corners([q.x - tol_nm, q.y - tol_nm], [q.x + tol_nm, q.y + tol_nm]);
                tree.locate_in_envelope_intersecting(&env)
                    .any(|d| dist_sq_i128(d.0, q) <= tol_sq)
            })
            .count()
    };

    // 1. Try zero offset first
    let zero_hits = score_offset(PointNm::ZERO);
    let zero_ratio = zero_hits as f32 / hole_pts.len() as f32;
    if zero_ratio >= 0.90 {
        return Some((NetlistRegistration::identity(), zero_ratio));
    }

    // 2. Vector-histogram over up to 200 sampled holes vs drill hits (quantized to 50 µm bins)
    const BIN_NM: i64 = 50_000;
    let sample_step = (hole_pts.len() / 200).max(1);
    let mut hist: HashMap<(i64, i64), (usize, PointNm)> = HashMap::new();
    for &hp in hole_pts.iter().step_by(sample_step) {
        for &dh in drill_hits.iter().step_by((drill_hits.len() / 400).max(1)) {
            let dx = dh.x - hp.x;
            let dy = dh.y - hp.y;
            let bin = (dx.div_euclid(BIN_NM), dy.div_euclid(BIN_NM));
            let entry = hist.entry(bin).or_insert((0, PointNm::new(dx, dy)));
            entry.0 += 1;
        }
    }

    let mut top_bins: Vec<(usize, PointNm)> = hist.into_values().collect();
    top_bins.sort_by_key(|a| std::cmp::Reverse(a.0));

    let mut best: Option<(PointNm, usize)> = None;
    let mut second_score = 0usize;
    for (_, cand_off) in top_bins.into_iter().take(8) {
        let sc = score_offset(cand_off);
        match best {
            None => best = Some((cand_off, sc)),
            Some((_, best_sc)) if sc > best_sc => {
                second_score = best_sc;
                best = Some((cand_off, sc));
            }
            _ => {
                if sc > second_score {
                    second_score = sc;
                }
            }
        }
    }

    if let Some((off, sc)) = best {
        let ratio = sc as f32 / hole_pts.len() as f32;
        if ratio >= 0.90 && sc.saturating_sub(second_score) >= 10 {
            let mut reg = NetlistRegistration::identity();
            reg.offset_nm = off;
            return Some((reg, ratio));
        }
    }
    None
}

#[inline]
fn dist_sq_i128(a: PointNm, b: PointNm) -> i128 {
    let dx = (a.x - b.x) as i128;
    let dy = (a.y - b.y) as i128;
    dx * dx + dy * dy
}

#[cfg(test)]
mod tests {
    use super::*;
    use pcb_ir::{NetlistHole, NetlistPadPoint};
    use smallvec::smallvec;

    #[test]
    fn spatial_index_matches_side_and_drill_correctly() {
        let nl = LogicalNetlist {
            copper_layer_count: Some(4),
            padstacks: vec![
                NetlistPadstack {
                    net_idx: 0,
                    component: None,
                    pin: None,
                    is_via: false,
                    is_midpoint: false,
                    position_nm: PointNm::new(10_000_000, 10_000_000),
                    hole: None,
                    span: None,
                    points: smallvec![NetlistPadPoint {
                        resolved_layer: ResolvedLayer::Top,
                        pad_shape: NetlistPadShape::Circle {
                            diameter_nm: 600_000
                        },
                        rotation_udeg: None,
                        rotation_sense_known: false,
                        solder_mask_open: Some(true),
                        format_meta_idx: None,
                    }],
                    feature_refs: smallvec![],
                },
                NetlistPadstack {
                    net_idx: 1,
                    component: None,
                    pin: None,
                    is_via: true,
                    is_midpoint: true,
                    position_nm: PointNm::new(10_000_000, 10_000_000),
                    hole: Some(NetlistHole {
                        diameter_nm: 300_000,
                        plated: true,
                        clamped_max: false,
                    }),
                    span: Some((1, 4)),
                    points: smallvec![NetlistPadPoint {
                        resolved_layer: ResolvedLayer::Both,
                        pad_shape: NetlistPadShape::Circle {
                            diameter_nm: 500_000
                        },
                        rotation_udeg: None,
                        rotation_sense_known: false,
                        solder_mask_open: Some(false),
                        format_meta_idx: None,
                    }],
                    feature_refs: smallvec![],
                },
            ],
            ..LogicalNetlist::default()
        };

        let idx = NetlistSpatialIndex::from_netlist(&nl);
        let bot = idx.find_matching_padstacks(
            &nl,
            PointNm::new(10_000_000, 10_000_000),
            LayerRole::Copper {
                index: 4,
                side: CopperSide::Bottom,
                kind: None,
            },
            50_000,
        );
        // Only padstack 1 (Both) should match Bottom copper, not padstack 0 (Top SMD)
        assert_eq!(bot, vec![1]);
    }

    #[test]
    fn mst_connects_n_points_with_n_minus_1_edges() {
        let pts = vec![
            PointNm::new(0, 0),
            PointNm::new(10_000, 0),
            PointNm::new(10_000, 10_000),
            PointNm::new(0, 10_000),
        ];
        let edges = compute_net_mst(&pts);
        assert_eq!(edges.len(), 3);
    }
}
