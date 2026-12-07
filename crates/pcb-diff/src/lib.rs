//! Exact integer-polygon Gerber & drill revision diff engine (`pcb-diff`).
//!
//! Pure geometry & data crate (zero `wgpu`/`egui` dependencies) shared by `pcb-ui`
//! and future `pcb-cli diff`.

pub mod align;
pub mod drill_diff;
pub mod flatten;
pub mod matching;
pub mod xor;

use std::collections::HashMap;
use std::sync::atomic::AtomicBool;

use pcb_ir::{BBoxNm, Board};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

pub use align::{
    AlignmentOffset, ProfileAlignAnchor, align_from_two_points, auto_align_profile,
    board_alignment_bbox, profile_bbox,
};
pub use drill_diff::{
    DrillChangeKind, DrillDiffItem, DrillDiffSummary, DrillToolDelta, compute_drill_diff,
};
pub use flatten::{FlattenError, flatten_layer};
pub use matching::{
    LayerPair, LayerPairKind, MatchConfidence, StagedLinkCandidate, filename_similarity,
    match_layers, pair_display_label, stackup_sort_key, suggest_staged_links,
};
pub use xor::{DiffRegion, DiffRegionKind, LayerDiffResult, LayerDiffStatus, diff_layer_pair};

/// Configuration tolerances for exact vector XOR and drill diffing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffConfig {
    /// Arc linearization chordal tolerance for vector XOR flattening (default: 500 nm = 0.5 µm).
    pub arc_tol_nm: i64,
    /// Minimum effective feature width (`2 * area / perimeter`) below which tiny arc-chord
    /// slivers are ignored (default: 1_000 nm = 1.0 µm).
    pub sliver_width_tol_nm: i64,
    /// Minimum polygon area below which tiny fragments are ignored (default: 1_000_000 nm² = 1 µm²).
    pub min_area_nm2: u128,
    /// Spatial clustering distance for grouping nearby XOR polygons into a single
    /// navigable [`DiffRegion`] (default: 500_000 nm = 0.5 mm).
    pub cluster_distance_nm: i64,
    /// Position tolerance for matching Old and New drill hits/slots (default: 1_000 nm = 1.0 µm).
    pub drill_pos_tol_nm: i64,
    /// Diameter tolerance for classifying a matched drill as unchanged vs. resized (default: 1_000 nm).
    pub drill_diam_tol_nm: i64,
}

impl Default for DiffConfig {
    fn default() -> Self {
        Self {
            arc_tol_nm: 500,
            sliver_width_tol_nm: 1_000,
            min_area_nm2: 1_000_000,
            cluster_distance_nm: 500_000,
            drill_pos_tol_nm: 1_000,
            drill_diam_tol_nm: 1_000,
        }
    }
}

/// Complete revision diff summary across two boards.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardDiffSummary {
    pub profile_bbox_a: Option<BBoxNm>,
    pub profile_bbox_b: Option<BBoxNm>,
    pub profile_dimensions_changed: bool,
    pub pairs: Vec<LayerPair>,
    pub layer_results: Vec<LayerDiffResult>,
    pub drill_diff: DrillDiffSummary,
}

/// Run a full parallel board diff across all layer pairs and drill files.
pub fn diff_boards(
    board_a: &Board,
    board_b: &Board,
    alignment: AlignmentOffset,
    manual_overrides: &HashMap<usize, Option<usize>>,
    config: &DiffConfig,
    cancel: &AtomicBool,
) -> BoardDiffSummary {
    let pairs = match_layers(board_a, board_b, manual_overrides);
    let drill_diff = compute_drill_diff(board_a, board_b, alignment, config);
    let layer_results: Vec<LayerDiffResult> = pairs
        .par_iter()
        .map(|pair| diff_layer_pair(board_a, board_b, pair, alignment, config, cancel))
        .collect();

    let profile_bbox_a = board_a.profile.as_ref().and_then(profile_bbox);
    let profile_bbox_b = board_b.profile.as_ref().and_then(profile_bbox);
    let profile_dimensions_changed = match (profile_bbox_a, profile_bbox_b) {
        (Some(a), Some(b)) => {
            (a.width() - b.width()).abs() > i128::from(config.sliver_width_tol_nm)
                || (a.height() - b.height()).abs() > i128::from(config.sliver_width_tol_nm)
        }
        (None, None) => false,
        _ => true,
    };

    BoardDiffSummary {
        profile_bbox_a,
        profile_bbox_b,
        profile_dimensions_changed,
        pairs,
        layer_results,
        drill_diff,
    }
}
