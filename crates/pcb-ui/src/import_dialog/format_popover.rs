//! Anchored coordinate format override popover for Gerber and NC Drill/Rout files.

use pcb_import::{CoordinateFormat, DetectedFileKind, ImportPlan, Units, ZeroSuppression};

use super::secondary_label;

/// Which bulk/per-file coordinate format popover is open inside the dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormatPopoverKind {
    Gerber,
    Drill,
}

#[derive(Debug, Clone)]
pub(super) struct FormatPopoverState {
    pub(super) kind: FormatPopoverKind,
    /// `None` = all files of `kind`; `Some(path)` = single file matched by `relative_path`.
    pub(super) target_file: Option<String>,
    pub(super) draft: CoordinateFormat,
}

pub(super) fn show_format_popover(
    ui: &mut egui::Ui,
    plan: &mut ImportPlan,
    format_popover: &mut Option<FormatPopoverState>,
) {
    let Some(pop) = format_popover.as_mut() else {
        return;
    };

    let mut close_popover = false;
    let mut apply_override: Option<Option<CoordinateFormat>> = None;
    let kind = pop.kind;
    let matching_files: Vec<(String, Option<CoordinateFormat>)> = plan
        .files
        .iter()
        .filter(|f| file_matches_popover_kind(f.kind, kind))
        .map(|f| (f.relative_path.clone(), f.effective_format()))
        .collect();

    ui.add_space(4.0);
    egui::Frame::NONE
        .fill(ui.visuals().faint_bg_color)
        .stroke(ui.visuals().selection.stroke)
        .corner_radius(egui::CornerRadius::same(5))
        .inner_margin(egui::Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.strong(match kind {
                    FormatPopoverKind::Gerber => "Gerber Coordinate Format",
                    FormatPopoverKind::Drill => "Drill / Rout Coordinate Format",
                });
                ui.separator();
                ui.label("Scope:");
                let all_label = match kind {
                    FormatPopoverKind::Gerber => {
                        format!("All Gerbers ({})", matching_files.len())
                    }
                    FormatPopoverKind::Drill => {
                        format!("All Drills & Routs ({})", matching_files.len())
                    }
                };
                let selected_scope_label = pop
                    .target_file
                    .as_deref()
                    .map(|p| p.rsplit(['/', '\\']).next().unwrap_or(p).to_owned())
                    .unwrap_or_else(|| all_label.clone());
                let prev_scope = pop.target_file.clone();
                egui::ComboBox::from_id_salt("format_popover_scope")
                    .selected_text(selected_scope_label)
                    .width(220.0)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut pop.target_file, None, &all_label);
                        for (path, _) in &matching_files {
                            let short = path.rsplit(['/', '\\']).next().unwrap_or(path);
                            ui.selectable_value(&mut pop.target_file, Some(path.clone()), short);
                        }
                    });
                if pop.target_file != prev_scope
                    && let Some(target_path) = &pop.target_file
                    && let Some((_, Some(fmt))) =
                        matching_files.iter().find(|(p, _)| p == target_path)
                {
                    pop.draft = *fmt;
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("×").clicked() {
                        close_popover = true;
                    }
                });
            });

            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                ui.label("Units:");
                ui.selectable_value(&mut pop.draft.units, Units::Millimeters, "MM");
                ui.selectable_value(&mut pop.draft.units, Units::Inches, "IN");
                ui.separator();
                ui.label("Int : Dec");
                ui.add(
                    egui::DragValue::new(&mut pop.draft.integer_digits)
                        .range(1..=6)
                        .speed(0.1),
                );
                ui.label(":");
                ui.add(
                    egui::DragValue::new(&mut pop.draft.decimal_digits)
                        .range(1..=6)
                        .speed(0.1),
                );
                ui.separator();
                ui.label("Zero Suppression:");
                ui.selectable_value(
                    &mut pop.draft.zero_suppression,
                    ZeroSuppression::Leading,
                    "LZ",
                );
                ui.selectable_value(
                    &mut pop.draft.zero_suppression,
                    ZeroSuppression::Trailing,
                    "TZ",
                );
                ui.selectable_value(
                    &mut pop.draft.zero_suppression,
                    ZeroSuppression::None,
                    "None",
                );
            });

            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                secondary_label(ui, "Presets:");
                let presets: &[(&str, Units, u8, u8, ZeroSuppression)] = match kind {
                    FormatPopoverKind::Gerber => &[
                        ("4:6 MM", Units::Millimeters, 4, 6, ZeroSuppression::Leading),
                        ("3:4 MM", Units::Millimeters, 3, 4, ZeroSuppression::Leading),
                        ("2:4 IN", Units::Inches, 2, 4, ZeroSuppression::Leading),
                    ],
                    FormatPopoverKind::Drill => &[
                        ("3:3 MM", Units::Millimeters, 3, 3, ZeroSuppression::Leading),
                        ("3:2 MM", Units::Millimeters, 3, 2, ZeroSuppression::Leading),
                        ("2:4 IN", Units::Inches, 2, 4, ZeroSuppression::Leading),
                    ],
                };
                for &(label, u, i, d, zs) in presets {
                    if ui.small_button(label).clicked() {
                        pop.draft = CoordinateFormat {
                            units: u,
                            integer_digits: i,
                            decimal_digits: d,
                            zero_suppression: zs,
                        };
                    }
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Apply").clicked() {
                        apply_override = Some(Some(pop.draft));
                        close_popover = true;
                    }
                    if ui
                        .button("Reset to Auto")
                        .on_hover_text("Clear user format override and restore detected format")
                        .clicked()
                    {
                        apply_override = Some(None);
                        close_popover = true;
                    }
                });
            });
        });

    if let Some(new_ovr) = apply_override {
        let target_file = pop.target_file.clone();
        for f in &mut plan.files {
            if !file_matches_popover_kind(f.kind, kind) {
                continue;
            }
            if target_file
                .as_deref()
                .is_none_or(|tp| tp == f.relative_path.as_str())
            {
                f.format_override = new_ovr;
            }
        }
    }
    if close_popover {
        *format_popover = None;
    }
}

pub(super) fn file_matches_popover_kind(
    kind: DetectedFileKind,
    pop_kind: FormatPopoverKind,
) -> bool {
    match pop_kind {
        FormatPopoverKind::Gerber => kind == DetectedFileKind::Gerber,
        FormatPopoverKind::Drill => {
            matches!(kind, DetectedFileKind::NcDrill | DetectedFileKind::NcRout)
        }
    }
}

pub(super) fn default_format_for_kind(kind: FormatPopoverKind) -> CoordinateFormat {
    match kind {
        FormatPopoverKind::Gerber => CoordinateFormat {
            units: Units::Millimeters,
            integer_digits: 4,
            decimal_digits: 6,
            zero_suppression: ZeroSuppression::Leading,
        },
        FormatPopoverKind::Drill => CoordinateFormat {
            units: Units::Millimeters,
            integer_digits: 3,
            decimal_digits: 3,
            zero_suppression: ZeroSuppression::Leading,
        },
    }
}
