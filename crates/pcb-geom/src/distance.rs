//! Exact pairwise feature-to-feature minimum edge-to-edge gap computation.

use pcb_ir::{Layer, PointNm};

/// Result of computing the shortest edge-to-edge clearance between two features.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EdgeGapResult {
    /// Closest point on feature A boundary.
    pub point_a: PointNm,
    /// Closest point on feature B boundary.
    pub point_b: PointNm,
    /// Euclidean clearance in nanometers (`0.0` if touching or overlapping).
    pub gap_nm: f64,
    pub overlapping: bool,
}

/// Compute the shortest edge-to-edge vector between two primitives.
pub fn min_edge_gap(
    _layer_a: &Layer,
    _prim_a: usize,
    _layer_b: &Layer,
    _prim_b: usize,
) -> Option<EdgeGapResult> {
    None
}
