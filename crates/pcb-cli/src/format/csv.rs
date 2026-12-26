//! RFC-4180 CSV formatter for `pcb-cli diff --format csv`.

use std::fmt::Write as _;

use pcb_diff::{DiffRegionKind, DrillChangeKind, LayerDiffStatus};

use super::{fmt_mm, nm2_to_mm2};
use crate::diff::DiffSummaryReport;

/// Format a [`DiffSummaryReport`] as an RFC-4180 CSV table covering profile, layer, XOR region,
/// and drill changes.
pub fn format_diff_csv(report: &DiffSummaryReport) -> String {
    let mut csv = String::with_capacity(2048);
    csv.push_str(
        "category,target,change_kind,x_mm,y_mm,width_mm,height_mm,added_area_mm2,removed_area_mm2,detail\n",
    );

    if report.summary.profile_dimensions_changed {
        let (w_b, h_b) = report.summary.profile_bbox_b.map_or_else(
            || (String::new(), String::new()),
            |b| {
                (
                    format!("{:.3}", (b.width() as f64) * 1e-6),
                    format!("{:.3}", (b.height() as f64) * 1e-6),
                )
            },
        );
        push_row(
            &mut csv,
            &[
                "profile",
                "BoardProfile",
                "dimensions_changed",
                "",
                "",
                &w_b,
                &h_b,
                "",
                "",
                "Board outline bounding dimensions changed",
            ],
        );
    }

    for pair in &report.summary.pairs {
        if pair.polarity_changed {
            push_row(
                &mut csv,
                &[
                    "layer",
                    &pair.label,
                    "polarity_changed",
                    "",
                    "",
                    "",
                    "",
                    "",
                    "",
                    "Layer polarity changed between Rev A and Rev B",
                ],
            );
        }
    }

    for lr in &report.summary.layer_results {
        let label = report
            .summary
            .pairs
            .iter()
            .find(|p| p.id == lr.pair_id)
            .map_or("Layer", |p| p.label.as_str());

        match &lr.status {
            LayerDiffStatus::Identical => {}
            LayerDiffStatus::OnlyInA => {
                push_row(
                    &mut csv,
                    &[
                        "layer",
                        label,
                        "only_in_old",
                        "",
                        "",
                        "",
                        "",
                        "",
                        "",
                        "Layer present only in Rev A",
                    ],
                );
            }
            LayerDiffStatus::OnlyInB => {
                push_row(
                    &mut csv,
                    &[
                        "layer",
                        label,
                        "only_in_new",
                        "",
                        "",
                        "",
                        "",
                        "",
                        "",
                        "Layer present only in Rev B",
                    ],
                );
            }
            LayerDiffStatus::Error(err) => {
                push_row(
                    &mut csv,
                    &["layer", label, "error", "", "", "", "", "", "", err],
                );
            }
            LayerDiffStatus::Changed { .. } => {
                for reg in &lr.regions {
                    let kind = match reg.kind {
                        DiffRegionKind::Added => "added",
                        DiffRegionKind::Removed => "removed",
                        DiffRegionKind::Modified => "modified",
                    };
                    let x = fmt_mm(reg.center.x);
                    let y = fmt_mm(reg.center.y);
                    let w = format!("{:.3}", (reg.bbox.width() as f64) * 1e-6);
                    let h = format!("{:.3}", (reg.bbox.height() as f64) * 1e-6);
                    let add_mm2 = format!("{:.6}", nm2_to_mm2(reg.added_area_nm2));
                    let rem_mm2 = format!("{:.6}", nm2_to_mm2(reg.removed_area_nm2));
                    let detail = format!(
                        "+{} / -{} XOR polygons",
                        reg.added_polygon_count, reg.removed_polygon_count
                    );
                    push_row(
                        &mut csv,
                        &[
                            "xor_region",
                            label,
                            kind,
                            &x,
                            &y,
                            &w,
                            &h,
                            &add_mm2,
                            &rem_mm2,
                            &detail,
                        ],
                    );
                }
            }
        }
    }

    for item in &report.summary.drill_diff.items {
        let target = if item.is_slot {
            "DrillSlot"
        } else {
            "DrillHit"
        };
        let (kind, detail) = match item.kind {
            DrillChangeKind::Added => (
                "added",
                format!("Added {} mm drill", fmt_mm(item.diameter_nm)),
            ),
            DrillChangeKind::Removed => (
                "removed",
                format!("Removed {} mm drill", fmt_mm(item.diameter_nm)),
            ),
            DrillChangeKind::Resized {
                old_diam_nm,
                new_diam_nm,
            } => (
                "resized",
                format!(
                    "Diameter {} -> {} mm",
                    fmt_mm(old_diam_nm),
                    fmt_mm(new_diam_nm)
                ),
            ),
            DrillChangeKind::PlatingOrSpanChanged => (
                "attribute_changed",
                format!(
                    "Plating or layer span changed ({} mm)",
                    fmt_mm(item.diameter_nm)
                ),
            ),
        };
        let x = fmt_mm(item.location_nm.x);
        let y = fmt_mm(item.location_nm.y);
        let d = fmt_mm(item.diameter_nm);
        push_row(
            &mut csv,
            &["drill", target, kind, &x, &y, &d, &d, "", "", &detail],
        );
    }

    csv
}

fn push_row(out: &mut String, cols: &[&str]) {
    for (idx, col) in cols.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        if col.contains([',', '"', '\n', '\r']) {
            out.push('"');
            for ch in col.chars() {
                if ch == '"' {
                    out.push('"');
                }
                out.push(ch);
            }
            out.push('"');
        } else {
            let _ = write!(out, "{col}");
        }
    }
    out.push('\n');
}
