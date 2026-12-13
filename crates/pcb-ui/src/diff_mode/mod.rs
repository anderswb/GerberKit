//! Gerber Revision Diff session state, background `rayon` XOR worker, and Diff Mode UI panels.

mod drawer;
mod state;
mod toolbar;

pub use drawer::{show_changes_drawer, show_diff_layers_panel, show_drill_diff_panel};
#[allow(unused_imports)]
pub use state::{ChangesFilter, DiffSessionState, DiffUiAction, PairUiState, SnapAlignState};
pub use toolbar::show_diff_controls_bar;
