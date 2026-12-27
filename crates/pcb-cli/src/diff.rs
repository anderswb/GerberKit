//! `pcb-cli diff` subcommand: headless exact integer-polygon Gerber & drill revision diffing.

use std::collections::HashMap;
use std::sync::atomic::AtomicBool;

use pcb_diff::{AlignmentOffset, BoardDiffSummary, DiffConfig, LayerDiffStatus, diff_boards};
use pcb_ir::Board;
use serde::{Deserialize, Serialize};

use crate::cli::DiffArgs;
use crate::format::format_diff_report;
use crate::thumbnails::{ThumbnailArtifact, render_diff_thumbnails};
use crate::{CliError, EXIT_FAIL, EXIT_PASS, apply_profile_override, load_board, write_output};

/// Schema version for JSON `pcb-cli diff` reports.
pub const DIFF_REPORT_SCHEMA_VERSION: u32 = 1;

/// Complete machine-readable summary emitted by `pcb-cli diff`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiffSummaryReport {
    pub schema_version: u32,
    pub old_board_name: String,
    pub new_board_name: String,
    pub old_input: String,
    pub new_input: String,
    pub alignment: AlignmentOffset,
    pub has_changes: bool,
    pub total_changes: usize,
    pub changed_layer_pairs: usize,
    pub unmatched_layers: usize,
    pub polarity_changes: usize,
    pub xor_region_count: usize,
    pub drill_change_count: usize,
    pub layer_errors: usize,
    pub summary: BoardDiffSummary,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub thumbnails: Vec<ThumbnailArtifact>,
}

/// Execute `pcb-cli diff` and write the formatted report to `--output` or `stdout`.
pub fn run_diff(args: &DiffArgs) -> Result<u8, CliError> {
    let (report, board_old, board_new, exit_code) = execute_diff(args)?;
    let formatted = format_diff_report(&report, &board_old, &board_new, args.format)?;
    write_output(args.output.as_deref(), &formatted)?;
    Ok(exit_code)
}

/// Run the full `diff` pipeline in-memory, returning the structured report, both [`Board`]s,
/// and deterministic exit code (`0` or `1`).
pub fn execute_diff(args: &DiffArgs) -> Result<(DiffSummaryReport, Board, Board, u8), CliError> {
    let mut board_old = load_board(std::slice::from_ref(&args.old))?;
    let mut board_new = load_board(std::slice::from_ref(&args.new))?;
    if let Some(ref profile_path) = args.profile_from {
        apply_profile_override(&mut board_old, profile_path)?;
        apply_profile_override(&mut board_new, profile_path)?;
    }

    let alignment = AlignmentOffset::default();
    let config = DiffConfig::default();
    let overrides = HashMap::new();
    let cancel = AtomicBool::new(false);

    let summary = diff_boards(
        &board_old, &board_new, alignment, &overrides, &config, &cancel,
    );

    let mut changed_layer_pairs = 0usize;
    let mut unmatched_layers = 0usize;
    let mut xor_region_count = 0usize;
    let mut layer_errors = 0usize;
    let mut changed_layer_contribution = 0usize;

    for lr in &summary.layer_results {
        match &lr.status {
            LayerDiffStatus::Identical => {}
            LayerDiffStatus::Changed { region_count, .. } => {
                changed_layer_pairs += 1;
                xor_region_count += *region_count;
                changed_layer_contribution += (*region_count).max(1);
            }
            LayerDiffStatus::OnlyInA | LayerDiffStatus::OnlyInB => {
                unmatched_layers += 1;
            }
            LayerDiffStatus::Error(_) => {
                layer_errors += 1;
            }
        }
    }

    let polarity_changes = summary.pairs.iter().filter(|p| p.polarity_changed).count();
    let drill_change_count = summary.drill_diff.items.len();
    let profile_delta = usize::from(summary.profile_dimensions_changed);

    let total_changes = changed_layer_contribution
        + unmatched_layers
        + polarity_changes
        + drill_change_count
        + profile_delta
        + layer_errors;
    let has_changes = total_changes > 0;

    let thumbnails = match &args.thumbnails_dir {
        Some(dir) => render_diff_thumbnails(&board_old, &board_new, &summary, alignment, dir)?,
        None => Vec::new(),
    };

    let exit_code = if args.fail_on_changes && has_changes {
        EXIT_FAIL
    } else {
        EXIT_PASS
    };

    let report = DiffSummaryReport {
        schema_version: DIFF_REPORT_SCHEMA_VERSION,
        old_board_name: board_old.name.clone(),
        new_board_name: board_new.name.clone(),
        old_input: args.old.to_string_lossy().into_owned(),
        new_input: args.new.to_string_lossy().into_owned(),
        alignment,
        has_changes,
        total_changes,
        changed_layer_pairs,
        unmatched_layers,
        polarity_changes,
        xor_region_count,
        drill_change_count,
        layer_errors,
        summary,
        thumbnails,
    };

    Ok((report, board_old, board_new, exit_code))
}
