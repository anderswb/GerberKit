//! Canvas background, CAD grid, feature/netlist/diff highlights, snap & ruler overlays.

mod annotations;
mod canvas;
mod highlights;
mod netlist;
mod profile;

pub use annotations::{
    draw_drc_violations_overlay, paint_component_refdes_overlay, paint_diff_highlight,
    paint_preflight_marker,
};
pub use canvas::{
    canvas_bg_is_dark, paint_canvas_background, paint_edge_gap_ruler, paint_grid, paint_p2p_ruler,
    paint_snap_indicator, paint_vertical_gradient,
};
pub use highlights::paint_feature_highlights;
pub use netlist::{clear_viewport_overlay_caches, paint_netlist_overlay};
pub use profile::{OutlineOverlayPreview, paint_board_profile_overlay, paint_outline_tool_preview};
