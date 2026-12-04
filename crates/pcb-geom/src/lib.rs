//! Shared 2D geometry, `i_overlay` normalization, spatial indexing, and distance engine (`pcb-geom`).
//!
//! Used by `pcb-import`, `pcb-render`, `pcb-ui`, and future `pcb-drc`/`pcb-cli`
//! so every subsystem operates on the exact same geometry engine.

pub mod distance;
pub mod normalize;
pub mod predicates;
pub mod snap;
pub mod spatial;

pub use distance::{EdgeGapResult, min_edge_gap};
pub use normalize::{
    linearize_contour, normalize_region_contours, DRC_ARC_TOL_NM, RENDER_ARC_TOL_NM,
};
pub use predicates::{cross_i128, point_in_ring, point_to_segment_dist_sq};
pub use snap::{SnapKind, SnapTarget};
pub use spatial::{HitFeature, LayerSpatialIndex};
