//! PR-ready GitHub Flavored Markdown formatters for `pcb-cli check` and `pcb-cli diff`.

use std::fmt::Write as _;

use pcb_diff::{DrillChangeKind, LayerDiffStatus};
use pcb_drc::{DrcRuleId, DrcSeverity};
use pcb_ir::Board;
use pcb_ir::coords::nm_to_mm;

use super::{fmt_mm, nm2_to_mm2};
use crate::check::CheckSummaryReport;
use crate::diff::DiffSummaryReport;

const MAX_MARKDOWN_ROWS: usize = 50;

/// Format a [`CheckSummaryReport`] as a concise, PR-ready Markdown summary.
pub fn format_check_markdown(report: &CheckSummaryReport, board: &Board) -> String {
    let mut md = String::with_capacity(4096);
    let status = if report.passed { "PASS" } else { "FAIL" };

    let _ = writeln!(
        md,
        "## GerberKit PCB Verification — **{status}** (`{}`)\n",
        escape_md(&report.board_name)
    );
    let _ = writeln!(
        md,
        "- **Rule Preset:** `{}` (`{}`)",
        escape_md(&report.preset_name),
        escape_md(&report.preset_id)
    );
    let _ = writeln!(md, "- **Fail Threshold:** `{:?}`", report.fail_on);
    if let Some(ref src) = report.profile_source {
        if report.drc.is_some() {
            let scope = if report.drc_filtered_to_profile {
                "DRC scoped inside profile"
            } else {
                "DRC includes outside-profile features"
            };
            let _ = writeln!(md, "- **Board Profile:** {} ({scope})", escape_md(src));
        } else {
            let _ = writeln!(md, "- **Board Profile:** {}", escape_md(src));
        }
    }
    if let Some(ref nl) = report.netlist {
        let logical = if nl.logical_sources.is_empty() {
            String::from("none")
        } else {
            nl.logical_sources.join(", ")
        };
        let _ = writeln!(
            md,
            "- **Extracted Connectivity:** {} physical nets ({} copper islands, {} plated drill bridges; logical sources: {})",
            nl.physical_net_count, nl.copper_island_count, nl.via_bridge_count, logical
        );
    }
    md.push('\n');

    // Summary counts table
    md.push_str("| Stage | Active Errors | Active Warnings | Info | Waived |\n");
    md.push_str("|---|---:|---:|---:|---:|\n");
    if let Some(ref pf) = report.preflight {
        let _ = writeln!(
            md,
            "| Pre-Flight Audit ({} checks) | {} | {} | {} | 0 |",
            pf.checks_run, pf.error_count, pf.warning_count, pf.info_count
        );
    } else {
        md.push_str("| Pre-Flight Audit | _skipped_ | — | — | — |\n");
    }
    if let Some(ref drc) = report.drc {
        let _ = writeln!(
            md,
            "| Geometric DRC ({} checks) | {} | {} | {} | {} |",
            drc.checks_run, drc.error_count, drc.warning_count, drc.info_count, drc.waived_count
        );
    } else {
        md.push_str("| Geometric DRC | _skipped_ | — | — | — |\n");
    }
    let _ = writeln!(
        md,
        "| **Total** | **{}** | **{}** | **{}** | **{}** |\n",
        report.totals.active_errors,
        report.totals.active_warnings,
        report.totals.active_infos,
        report.totals.waived_findings
    );

    // Pre-Flight Findings
    if let Some(ref pf) = report.preflight
        && !pf.findings.is_empty()
    {
        let _ = writeln!(md, "### Pre-Flight Findings ({})\n", pf.findings.len());
        md.push_str("| Severity | Rule | Layer / File | Location (mm) | Finding |\n");
        md.push_str("|---|---|---|---|---|\n");
        for finding in pf.findings.iter().take(MAX_MARKDOWN_ROWS) {
            let target = finding
                .file
                .as_deref()
                .or_else(|| {
                    finding
                        .layer_idx
                        .and_then(|i| board.layers.get(i))
                        .map(|l| l.name.as_str())
                })
                .unwrap_or("Board");
            let loc = finding.location_nm.map_or_else(
                || String::from("—"),
                |p| format!("({}, {})", fmt_mm(p.x), fmt_mm(p.y)),
            );
            let _ = writeln!(
                md,
                "| `{}` | `{}` | `{}` | {} | **{}** — {} |",
                finding.severity.badge(),
                finding.rule_id.code(),
                escape_md(target),
                loc,
                escape_md(&finding.title),
                escape_md(&finding.detail)
            );
        }
        if pf.findings.len() > MAX_MARKDOWN_ROWS {
            let _ = writeln!(
                md,
                "\n_…and {} additional Pre-Flight findings._",
                pf.findings.len() - MAX_MARKDOWN_ROWS
            );
        }
        md.push('\n');
    }

    // Active DRC Violations
    if let Some(ref drc) = report.drc {
        let active: Vec<_> = drc.violations.iter().filter(|v| !v.waived).collect();
        if !active.is_empty() {
            let _ = writeln!(md, "### Active DRC Violations ({})\n", active.len());
            md.push_str(
                "| Severity | Rule | Layer | Nets | Measured | Required | Location (mm) | Detail |\n",
            );
            md.push_str("|---|---|---|---|---:|---:|---|---|\n");
            for v in active.iter().take(MAX_MARKDOWN_ROWS) {
                let sev = match v.severity {
                    DrcSeverity::Error => "ERROR",
                    DrcSeverity::Warning => "WARN",
                    DrcSeverity::Info => "INFO",
                };
                let layer = v
                    .layer_name
                    .as_deref()
                    .or_else(|| {
                        v.layer_idx
                            .and_then(|i| board.layers.get(i))
                            .map(|l| l.name.as_str())
                    })
                    .unwrap_or("Board");
                let nets = match (&v.net_a, &v.net_b) {
                    (Some(a), Some(b)) => format!("{a} / {b}"),
                    (Some(a), None) => a.clone(),
                    (None, Some(b)) => b.clone(),
                    (None, None) => String::from("—"),
                };
                let (measured, required) = if v.rule_id == DrcRuleId::Drc052AcidTrap {
                    (
                        v.measured_nm.map_or_else(
                            || String::from("—"),
                            |m| format!("{:.1}°", m as f64 / 1_000.0),
                        ),
                        v.required_nm.map_or_else(
                            || String::from("—"),
                            |r| format!("{:.1}°", r as f64 / 1_000.0),
                        ),
                    )
                } else {
                    (
                        v.measured_nm
                            .map_or_else(|| String::from("—"), |m| format!("{} mm", fmt_mm(m))),
                        v.required_nm
                            .map_or_else(|| String::from("—"), |r| format!("{} mm", fmt_mm(r))),
                    )
                };
                let loc = format!("({}, {})", fmt_mm(v.location_nm.x), fmt_mm(v.location_nm.y));
                let _ = writeln!(
                    md,
                    "| `{sev}` | `{}` | `{}` | `{}` | {measured} | {required} | {loc} | {} |",
                    v.rule_id.code(),
                    escape_md(layer),
                    escape_md(&nets),
                    escape_md(&v.detail)
                );
            }
            if active.len() > MAX_MARKDOWN_ROWS {
                let _ = writeln!(
                    md,
                    "\n_…and {} additional DRC violations._",
                    active.len() - MAX_MARKDOWN_ROWS
                );
            }
            md.push('\n');
        }

        let waived: Vec<_> = drc.violations.iter().filter(|v| v.waived).collect();
        if !waived.is_empty() {
            let _ = writeln!(md, "### Waived DRC Findings ({})\n", waived.len());
            md.push_str("| Rule | Layer | Location (mm) | Justification | Fingerprint |\n");
            md.push_str("|---|---|---|---|---|\n");
            for v in waived.iter().take(MAX_MARKDOWN_ROWS) {
                let layer = v.layer_name.as_deref().unwrap_or("Board");
                let loc = format!("({}, {})", fmt_mm(v.location_nm.x), fmt_mm(v.location_nm.y));
                let reason = v.waiver_reason.as_deref().unwrap_or("Waived");
                let _ = writeln!(
                    md,
                    "| `{}` | `{}` | {loc} | {} | `{}` |",
                    v.rule_id.code(),
                    escape_md(layer),
                    escape_md(reason),
                    v.effective_fingerprint()
                );
            }
            md.push('\n');
        }
    }

    if !report.thumbnails.is_empty() {
        let _ = writeln!(
            md,
            "### Violation Thumbnails ({})\n",
            report.thumbnails.len()
        );
        for thumb in &report.thumbnails {
            let _ = writeln!(
                md,
                "- `{}` — {} (`{}`)",
                thumb.id,
                escape_md(&thumb.label),
                escape_md(&thumb.path)
            );
        }
    }

    md
}

/// Format a [`DiffSummaryReport`] as a concise, PR-ready Markdown revision comparison.
pub fn format_diff_markdown(
    report: &DiffSummaryReport,
    _board_old: &Board,
    _board_new: &Board,
) -> String {
    let mut md = String::with_capacity(4096);
    let status = if report.has_changes {
        "CHANGED"
    } else {
        "IDENTICAL"
    };

    let _ = writeln!(
        md,
        "## GerberKit Revision Diff — **{status}** (`{}` → `{}`)\n",
        escape_md(&report.old_board_name),
        escape_md(&report.new_board_name)
    );
    let _ = writeln!(
        md,
        "- **Total Changes:** {} ({} changed layer pairs, {} XOR regions, {} drill changes, {} unmatched layers)",
        report.total_changes,
        report.changed_layer_pairs,
        report.xor_region_count,
        report.drill_change_count,
        report.unmatched_layers
    );
    let _ = writeln!(
        md,
        "- **Alignment Offset:** `({}, {}) mm`",
        fmt_mm(report.alignment.dx_nm),
        fmt_mm(report.alignment.dy_nm)
    );
    let _ = writeln!(
        md,
        "- **Profile Dimensions Changed:** `{}`\n",
        report.summary.profile_dimensions_changed
    );

    md.push_str("### Layer Stackup Comparison\n\n");
    md.push_str("| Layer Pair | Status | Regions | Added (mm²) | Removed (mm²) | Polarity Δ |\n");
    md.push_str("|---|---|---:|---:|---:|---|\n");

    for lr in &report.summary.layer_results {
        let pair = report.summary.pairs.iter().find(|p| p.id == lr.pair_id);
        let label = pair.map_or("Layer", |p| p.label.as_str());
        let pol_changed = if pair.is_some_and(|p| p.polarity_changed) {
            "Yes"
        } else {
            "No"
        };

        match &lr.status {
            LayerDiffStatus::Identical => {
                let _ = writeln!(
                    md,
                    "| `{}` | Identical | 0 | 0.0000 | 0.0000 | {pol_changed} |",
                    escape_md(label)
                );
            }
            LayerDiffStatus::Changed {
                region_count,
                added_area_nm2,
                removed_area_nm2,
            } => {
                let _ = writeln!(
                    md,
                    "| `{}` | **Changed** | {region_count} | {:.4} | {:.4} | {pol_changed} |",
                    escape_md(label),
                    nm2_to_mm2(*added_area_nm2),
                    nm2_to_mm2(*removed_area_nm2)
                );
            }
            LayerDiffStatus::OnlyInA => {
                let _ = writeln!(
                    md,
                    "| `{}` | **Removed (Only in Old)** | — | — | — | {pol_changed} |",
                    escape_md(label)
                );
            }
            LayerDiffStatus::OnlyInB => {
                let _ = writeln!(
                    md,
                    "| `{}` | **Added (Only in New)** | — | — | — | {pol_changed} |",
                    escape_md(label)
                );
            }
            LayerDiffStatus::Error(err) => {
                let _ = writeln!(
                    md,
                    "| `{}` | **Error:** {} | — | — | — | {pol_changed} |",
                    escape_md(label),
                    escape_md(err)
                );
            }
        }
    }
    md.push('\n');

    // Drill diff section
    let dd = &report.summary.drill_diff;
    if !dd.items.is_empty() || !dd.tool_deltas.is_empty() {
        let _ = writeln!(
            md,
            "### Drill & Rout Diff (+{} added, -{} removed, ~{} resized, {} span/plating)\n",
            dd.added_count, dd.removed_count, dd.resized_count, dd.attribute_changed_count
        );
        if !dd.items.is_empty() {
            md.push_str("| Change | Kind | Diameter (mm) | Location (mm) |\n");
            md.push_str("|---|---|---:|---|\n");
            for item in dd.items.iter().take(MAX_MARKDOWN_ROWS) {
                let kind_label = if item.is_slot { "Slot" } else { "Hole" };
                let (change_str, diam_str) = match item.kind {
                    DrillChangeKind::Added => (String::from("Added"), fmt_mm(item.diameter_nm)),
                    DrillChangeKind::Removed => (String::from("Removed"), fmt_mm(item.diameter_nm)),
                    DrillChangeKind::Resized {
                        old_diam_nm,
                        new_diam_nm,
                    } => (
                        String::from("Resized"),
                        format!("{} → {}", fmt_mm(old_diam_nm), fmt_mm(new_diam_nm)),
                    ),
                    DrillChangeKind::PlatingOrSpanChanged => (
                        String::from("Plating/Span"),
                        format!("{:.3}", nm_to_mm(item.diameter_nm)),
                    ),
                };
                let _ = writeln!(
                    md,
                    "| **{change_str}** | {kind_label} | {diam_str} | ({}, {}) |",
                    fmt_mm(item.location_nm.x),
                    fmt_mm(item.location_nm.y)
                );
            }
            md.push('\n');
        }
    }

    if !report.thumbnails.is_empty() {
        let _ = writeln!(md, "### Diff Thumbnails ({})\n", report.thumbnails.len());
        for thumb in &report.thumbnails {
            let _ = writeln!(
                md,
                "- `{}` — {} (`{}`)",
                thumb.id,
                escape_md(&thumb.label),
                escape_md(&thumb.path)
            );
        }
    }

    md
}

fn escape_md(raw: &str) -> String {
    raw.replace('|', "\\|").replace('\r', "").replace('\n', " ")
}
