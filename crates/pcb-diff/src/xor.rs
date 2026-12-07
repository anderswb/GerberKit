//! Boolean XOR (`B \ A` / `A \ B`), sub-micron sliver filtering, and R-tree spatial clustering.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use pcb_geom::{boolean_diff_polygons, polygon_bbox, ring_signed_area2_i128};
use pcb_ir::{BBoxNm, Board, PointNm, PolygonNm};
use rstar::{AABB, RTree, RTreeObject};
use serde::{Deserialize, Serialize};

use crate::DiffConfig;
use crate::align::AlignmentOffset;
use crate::flatten::{FlattenError, flatten_layer, translate_polygons};
use crate::matching::{LayerPair, LayerPairKind};

/// Kind of geometric change in a [`DiffRegion`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DiffRegionKind {
    /// Material present only in New (`B \ A`).
    Added,
    /// Material present only in Old (`A \ B`).
    Removed,
    /// Clustered region containing both added and removed material (e.g., moved trace/pad).
    Modified,
}

/// Navigable spatial cluster of changed polygons on a matched layer pair.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffRegion {
    pub id: usize,
    pub pair_id: usize,
    pub kind: DiffRegionKind,
    pub bbox: BBoxNm,
    pub center: PointNm,
    pub added_area_nm2: u128,
    pub removed_area_nm2: u128,
    pub added_polygon_count: usize,
    pub removed_polygon_count: usize,
}

/// Summary status of a single [`LayerPair`] diff.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum LayerDiffStatus {
    Identical,
    Changed {
        region_count: usize,
        added_area_nm2: u128,
        removed_area_nm2: u128,
    },
    OnlyInA,
    OnlyInB,
    Error(String),
}

/// Complete vector XOR diff result for one [`LayerPair`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayerDiffResult {
    pub pair_id: usize,
    pub status: LayerDiffStatus,
    pub regions: Vec<DiffRegion>,
    pub compute_ms: u32,
}

/// Compute exact vector XOR diff for a single [`LayerPair`].
pub fn diff_layer_pair(
    board_a: &Board,
    board_b: &Board,
    pair: &LayerPair,
    alignment: AlignmentOffset,
    config: &DiffConfig,
    cancel: &AtomicBool,
) -> LayerDiffResult {
    let t0 = Instant::now();
    match pair.kind {
        LayerPairKind::OnlyInA { .. } => LayerDiffResult {
            pair_id: pair.id,
            status: LayerDiffStatus::OnlyInA,
            regions: Vec::new(),
            compute_ms: t0.elapsed().as_millis() as u32,
        },
        LayerPairKind::OnlyInB { .. } => LayerDiffResult {
            pair_id: pair.id,
            status: LayerDiffStatus::OnlyInB,
            regions: Vec::new(),
            compute_ms: t0.elapsed().as_millis() as u32,
        },
        LayerPairKind::Matched { rev_a, rev_b } => {
            let layer_a = &board_a.layers[rev_a];
            let layer_b = &board_b.layers[rev_b];

            let polys_a = match flatten_layer(
                layer_a,
                board_a.profile.as_ref(),
                board_a.bbox,
                config.arc_tol_nm,
                cancel,
            ) {
                Ok(p) => p,
                Err(FlattenError::Cancelled) => {
                    return LayerDiffResult {
                        pair_id: pair.id,
                        status: LayerDiffStatus::Error("Cancelled".into()),
                        regions: Vec::new(),
                        compute_ms: t0.elapsed().as_millis() as u32,
                    };
                }
                Err(e) => {
                    return LayerDiffResult {
                        pair_id: pair.id,
                        status: LayerDiffStatus::Error(e.to_string()),
                        regions: Vec::new(),
                        compute_ms: t0.elapsed().as_millis() as u32,
                    };
                }
            };

            let mut polys_b = match flatten_layer(
                layer_b,
                board_b.profile.as_ref(),
                board_b.bbox,
                config.arc_tol_nm,
                cancel,
            ) {
                Ok(p) => p,
                Err(FlattenError::Cancelled) => {
                    return LayerDiffResult {
                        pair_id: pair.id,
                        status: LayerDiffStatus::Error("Cancelled".into()),
                        regions: Vec::new(),
                        compute_ms: t0.elapsed().as_millis() as u32,
                    };
                }
                Err(e) => {
                    return LayerDiffResult {
                        pair_id: pair.id,
                        status: LayerDiffStatus::Error(e.to_string()),
                        regions: Vec::new(),
                        compute_ms: t0.elapsed().as_millis() as u32,
                    };
                }
            };

            translate_polygons(&mut polys_b, alignment.dx_nm, alignment.dy_nm);

            if cancel.load(Ordering::Relaxed) {
                return LayerDiffResult {
                    pair_id: pair.id,
                    status: LayerDiffStatus::Error("Cancelled".into()),
                    regions: Vec::new(),
                    compute_ms: t0.elapsed().as_millis() as u32,
                };
            }

            // Fast identical shortcut
            if polys_a == polys_b {
                return LayerDiffResult {
                    pair_id: pair.id,
                    status: LayerDiffStatus::Identical,
                    regions: Vec::new(),
                    compute_ms: t0.elapsed().as_millis() as u32,
                };
            }

            let added_raw = if polys_b.is_empty() {
                Vec::new()
            } else if polys_a.is_empty() {
                polys_b.clone()
            } else {
                match boolean_diff_polygons(&polys_b, &polys_a) {
                    Ok(p) => p,
                    Err(e) => {
                        return LayerDiffResult {
                            pair_id: pair.id,
                            status: LayerDiffStatus::Error(e.to_string()),
                            regions: Vec::new(),
                            compute_ms: t0.elapsed().as_millis() as u32,
                        };
                    }
                }
            };

            if cancel.load(Ordering::Relaxed) {
                return LayerDiffResult {
                    pair_id: pair.id,
                    status: LayerDiffStatus::Error("Cancelled".into()),
                    regions: Vec::new(),
                    compute_ms: t0.elapsed().as_millis() as u32,
                };
            }

            let removed_raw = if polys_a.is_empty() {
                Vec::new()
            } else if polys_b.is_empty() {
                polys_a
            } else {
                match boolean_diff_polygons(&polys_a, &polys_b) {
                    Ok(p) => p,
                    Err(e) => {
                        return LayerDiffResult {
                            pair_id: pair.id,
                            status: LayerDiffStatus::Error(e.to_string()),
                            regions: Vec::new(),
                            compute_ms: t0.elapsed().as_millis() as u32,
                        };
                    }
                }
            };

            // Sliver filtering
            let mut items: Vec<ChangePoly> = Vec::new();
            for p in &added_raw {
                if let Some((bbox, area)) = filter_sliver(p, config) {
                    items.push(ChangePoly {
                        is_added: true,
                        bbox,
                        area_nm2: area,
                    });
                }
            }
            for p in &removed_raw {
                if let Some((bbox, area)) = filter_sliver(p, config) {
                    items.push(ChangePoly {
                        is_added: false,
                        bbox,
                        area_nm2: area,
                    });
                }
            }

            if items.is_empty() {
                return LayerDiffResult {
                    pair_id: pair.id,
                    status: LayerDiffStatus::Identical,
                    regions: Vec::new(),
                    compute_ms: t0.elapsed().as_millis() as u32,
                };
            }

            let regions = cluster_changes(pair.id, &items, config.cluster_distance_nm);
            let added_area_nm2: u128 = regions.iter().map(|r| r.added_area_nm2).sum();
            let removed_area_nm2: u128 = regions.iter().map(|r| r.removed_area_nm2).sum();

            LayerDiffResult {
                pair_id: pair.id,
                status: LayerDiffStatus::Changed {
                    region_count: regions.len(),
                    added_area_nm2,
                    removed_area_nm2,
                },
                regions,
                compute_ms: t0.elapsed().as_millis() as u32,
            }
        }
    }
}

struct ChangePoly {
    is_added: bool,
    bbox: BBoxNm,
    area_nm2: u128,
}

fn filter_sliver(poly: &PolygonNm, config: &DiffConfig) -> Option<(BBoxNm, u128)> {
    let bbox = polygon_bbox(poly)?;
    let outer_area2 = ring_signed_area2_i128(&poly.outer).unsigned_abs();
    let hole_area2: u128 = poly
        .holes
        .iter()
        .map(|h| ring_signed_area2_i128(h).unsigned_abs())
        .sum();
    let net_area_nm2 = outer_area2.saturating_sub(hole_area2) / 2;
    if net_area_nm2 < config.min_area_nm2 {
        return None;
    }

    let perim_nm = ring_perimeter_nm(&poly.outer).max(1);
    let eff_width_nm = (2 * net_area_nm2) / perim_nm;
    if eff_width_nm < config.sliver_width_tol_nm.max(0) as u128 {
        return None;
    }
    Some((bbox, net_area_nm2))
}

fn ring_perimeter_nm(ring: &[PointNm]) -> u128 {
    if ring.len() < 2 {
        return 0;
    }
    let mut sum = 0.0f64;
    for i in 0..ring.len() {
        let a = ring[i];
        let b = ring[(i + 1) % ring.len()];
        sum += ((b.x - a.x) as f64).hypot((b.y - a.y) as f64);
    }
    sum.round().max(0.0) as u128
}

#[derive(Clone, Copy)]
struct IndexedPoly {
    idx: usize,
    env: AABB<[i64; 2]>,
}

impl RTreeObject for IndexedPoly {
    type Envelope = AABB<[i64; 2]>;
    fn envelope(&self) -> Self::Envelope {
        self.env
    }
}

struct DisjointSet {
    parent: Vec<usize>,
}

impl DisjointSet {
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
        let ra = self.find(a);
        let rb = self.find(b);
        if ra != rb {
            self.parent[rb] = ra;
        }
    }
}

fn cluster_changes(pair_id: usize, items: &[ChangePoly], cluster_dist_nm: i64) -> Vec<DiffRegion> {
    let half = (cluster_dist_nm / 2).max(0);
    let indexed: Vec<IndexedPoly> = items
        .iter()
        .enumerate()
        .map(|(idx, it)| IndexedPoly {
            idx,
            env: AABB::from_corners(
                [
                    it.bbox.min.x.saturating_sub(half),
                    it.bbox.min.y.saturating_sub(half),
                ],
                [
                    it.bbox.max.x.saturating_add(half),
                    it.bbox.max.y.saturating_add(half),
                ],
            ),
        })
        .collect();

    let tree = RTree::bulk_load(indexed.clone());
    let mut dsu = DisjointSet::new(items.len());
    for entry in &indexed {
        for other in tree.locate_in_envelope_intersecting(&entry.env) {
            if other.idx > entry.idx {
                dsu.union(entry.idx, other.idx);
            }
        }
    }

    let mut groups: std::collections::HashMap<usize, Vec<usize>> = std::collections::HashMap::new();
    for i in 0..items.len() {
        let root = dsu.find(i);
        groups.entry(root).or_default().push(i);
    }

    let mut regions: Vec<DiffRegion> = groups
        .into_values()
        .map(|indices| {
            let mut bbox = items[indices[0]].bbox;
            let mut added_area = 0u128;
            let mut removed_area = 0u128;
            let mut added_count = 0usize;
            let mut removed_count = 0usize;
            for idx in indices {
                let it = &items[idx];
                bbox = bbox.union(it.bbox);
                if it.is_added {
                    added_area = added_area.saturating_add(it.area_nm2);
                    added_count += 1;
                } else {
                    removed_area = removed_area.saturating_add(it.area_nm2);
                    removed_count += 1;
                }
            }
            let kind = match (added_count > 0, removed_count > 0) {
                (true, true) => DiffRegionKind::Modified,
                (true, false) => DiffRegionKind::Added,
                (false, true) => DiffRegionKind::Removed,
                (false, false) => DiffRegionKind::Modified,
            };
            let cx = ((i128::from(bbox.min.x) + i128::from(bbox.max.x)) / 2) as i64;
            let cy = ((i128::from(bbox.min.y) + i128::from(bbox.max.y)) / 2) as i64;
            DiffRegion {
                id: 0,
                pair_id,
                kind,
                bbox,
                center: PointNm::new(cx, cy),
                added_area_nm2: added_area,
                removed_area_nm2: removed_area,
                added_polygon_count: added_count,
                removed_polygon_count: removed_count,
            }
        })
        .collect();

    // Spatial reading order: top-to-bottom in 5 mm bands, left-to-right within band
    const BAND_NM: i64 = 5_000_000;
    regions.sort_by_key(|r| {
        (
            -(r.center.y.div_euclid(BAND_NM)),
            r.center.x.div_euclid(BAND_NM),
            -r.center.y,
            r.center.x,
        )
    });
    for (idx, r) in regions.iter_mut().enumerate() {
        r.id = idx;
    }
    regions
}
