//! Board profile (`BoardProfile`) contour reconstruction from `Outline` layer geometry.

use pcb_ir::{BoardProfile, Layer, ParseWarning};

/// Reconstruct a closed outer profile + internal cutouts from an `Outline` layer.
pub fn reconstruct_board_profile(
    _outline_layer: &Layer,
    _warnings: &mut Vec<ParseWarning>,
) -> Option<BoardProfile> {
    None
}
