//! Shared 2D geometry, `i_overlay` normalization, spatial indexing, and distance engine (`pcb-geom`).
//!
//! Used by `pcb-import`, `pcb-render`, `pcb-ui`, and future `pcb-drc`/`pcb-cli`
//! so every subsystem operates on the exact same geometry engine.

pub mod distance;
pub mod drill_align;
pub mod flatten;
pub mod loops;
pub mod netlist_spatial;
pub mod normalize;
pub mod offset;
pub mod predicates;
pub mod snap;
pub mod spatial;

pub use distance::{CenterToCenterResult, EdgeGapResult, center_to_center_distance, min_edge_gap};
pub use drill_align::{
    CopperPadIndex, DEFAULT_DRILL_ALIGN_TOL_NM, DrillAlignResult, auto_align_drill_hits_to_pads,
    auto_align_drill_hits_with_index, auto_align_drill_to_copper, collect_copper_pad_centers,
    collect_drill_hit_centers,
};
pub use flatten::{
    FlattenError, flatten_drill_primitive, flatten_layer, flatten_primitive, translate_polygons,
};
pub use loops::{
    ExtractedLoops, chain_connected_primitives, collect_layer_loop_geometry,
    collect_selected_loop_geometry, extract_closed_loops_from_layer,
    extract_closed_loops_from_segments,
};
pub use netlist_spatial::{NetlistSpatialIndex, auto_register_netlist_to_drills, compute_net_mst};
pub use normalize::{
    DRC_ARC_TOL_NM, NormalizeError, RENDER_ARC_TOL_NM, boolean_diff_polygons,
    boolean_union_polygons, boolean_xor_polygons, linearize_contour, normalize_region_contours,
    polygon_bbox, simplify_ring,
};
pub use offset::{OffsetJoin, morph_open_polygons, offset_polygons};
pub use predicates::{
    angle_on_arc, arc_centerline_bbox, closest_point_on_segment, cross_i128, point_in_polygon,
    point_in_ring, point_to_arc_closest, point_to_segment_dist_sq, ring_signed_area2_i128,
    segment_to_segment_closest, segments_intersect,
};
pub use snap::{SnapKind, SnapTarget, find_nearest_snap, find_nearest_snap_indexed};
pub use spatial::{
    HitFeature, IndexedPrimitive, LayerSpatialIndex, compute_aperture_bbox, compute_layer_bbox,
    compute_primitive_bbox, compute_primitives_bbox, flash_or_drill_center,
    inverse_transform_point, point_in_aperture_local, point_in_primitive,
    primitive_reference_point, regular_polygon_ring, transform_bbox,
};
