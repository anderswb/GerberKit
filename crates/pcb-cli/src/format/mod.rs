//! Report formatters (`json`, `sarif`, `markdown`, `csv`) for `pcb-cli check` and `pcb-cli diff`.

pub mod csv;
pub mod markdown;
pub mod sarif;

use pcb_ir::Board;
use pcb_ir::coords::nm_to_mm;

use crate::CliError;
use crate::check::CheckSummaryReport;
use crate::cli::{CheckFormat, DiffFormat};
use crate::diff::DiffSummaryReport;

/// Format a [`CheckSummaryReport`] in `json`, `sarif` (2.1.0), or PR-ready `markdown`.
pub fn format_check_report(
    report: &CheckSummaryReport,
    board: &Board,
    format: CheckFormat,
) -> Result<String, CliError> {
    match format {
        CheckFormat::Json => Ok(serde_json::to_string_pretty(report)?),
        CheckFormat::Sarif => sarif::format_check_sarif(report, board),
        CheckFormat::Markdown => Ok(markdown::format_check_markdown(report, board)),
    }
}

/// Format a [`DiffSummaryReport`] in `json`, `sarif` (2.1.0), PR-ready `markdown`, or `csv`.
pub fn format_diff_report(
    report: &DiffSummaryReport,
    board_old: &Board,
    board_new: &Board,
    format: DiffFormat,
) -> Result<String, CliError> {
    match format {
        DiffFormat::Json => Ok(serde_json::to_string_pretty(report)?),
        DiffFormat::Sarif => sarif::format_diff_sarif(report, board_old, board_new),
        DiffFormat::Markdown => Ok(markdown::format_diff_markdown(report, board_old, board_new)),
        DiffFormat::Csv => Ok(csv::format_diff_csv(report)),
    }
}

/// Convert `u128` square nanometers (`nm²`) to square millimeters (`mm²`).
#[inline]
pub(crate) fn nm2_to_mm2(area_nm2: u128) -> f64 {
    (area_nm2 as f64) * 1e-12
}

/// Format an `i64` nanometer coordinate in `mm` to 3 decimal places.
#[inline]
pub(crate) fn fmt_mm(nm: i64) -> String {
    format!("{:.3}", nm_to_mm(nm))
}
