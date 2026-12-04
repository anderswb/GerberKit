//! Per-layer `rstar` spatial index and polarity-aware hit-testing.

use pcb_ir::{BBoxNm, Layer, LayerId, PointNm};
use rstar::{RTree, RTreeObject, AABB};

/// Indexed entry referencing a top-level primitive or `BlockInstance` inside a [`Layer`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IndexedPrimitive {
    pub primitive_index: usize,
    pub draw_order: u32,
    pub bbox: BBoxNm,
}

impl RTreeObject for IndexedPrimitive {
    type Envelope = AABB<[f64; 2]>;

    fn envelope(&self) -> Self::Envelope {
        AABB::from_corners(
            [self.bbox.min.x as f64, self.bbox.min.y as f64],
            [self.bbox.max.x as f64, self.bbox.max.y as f64],
        )
    }
}

/// Resolved feature hit returned to the UI Inspector / overlap disambiguation stack.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HitFeature {
    pub layer_id: LayerId,
    pub primitive_index: usize,
    pub draw_order: u32,
}

/// Spatial index for a single PCB layer built over `pcb-ir`.
#[derive(Debug, Default)]
pub struct LayerSpatialIndex {
    tree: RTree<IndexedPrimitive>,
}

impl LayerSpatialIndex {
    pub fn build(entries: Vec<IndexedPrimitive>) -> Self {
        Self {
            tree: RTree::bulk_load(entries),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.tree.size() == 0
    }

    /// Return candidate primitive indices whose bounding box contains `point`, sorted in reverse draw order.
    pub fn query_point_candidates(&self, point: PointNm, tolerance_nm: i64) -> Vec<IndexedPrimitive> {
        let min = [
            point.x.saturating_sub(tolerance_nm) as f64,
            point.y.saturating_sub(tolerance_nm) as f64,
        ];
        let max = [
            point.x.saturating_add(tolerance_nm) as f64,
            point.y.saturating_add(tolerance_nm) as f64,
        ];
        let mut hits: Vec<IndexedPrimitive> = self
            .tree
            .locate_in_envelope_intersecting(&AABB::from_corners(min, max))
            .copied()
            .collect();
        hits.sort_by(|a, b| b.draw_order.cmp(&a.draw_order));
        hits
    }

    /// Polarity-aware hit test against `layer` at `point` (skeleton; exact containment added with renderer/UI).
    pub fn hit_test_layer(&self, layer: &Layer, point: PointNm, tolerance_nm: i64) -> Option<HitFeature> {
        let candidates = self.query_point_candidates(point, tolerance_nm);
        candidates.first().map(|c| HitFeature {
            layer_id: layer.id,
            primitive_index: c.primitive_index,
            draw_order: c.draw_order,
        })
    }
}
