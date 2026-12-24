use std::path::PathBuf;

use pcb_import::{AdvisorLevel, DetectedFileKind, ImportMode};
use pcb_ir::Board;

use super::format_popover::{FormatPopoverState, default_format_for_kind};
use super::helpers::{auto_link_staged_files, secondary_label, source_chip_label};
use super::side_pane::SidePaneTab;
use super::{FormatPopoverKind, ImportDialogState};
use crate::widgets::warning_amber;

impl ImportDialogState {
    pub(super) fn show_header_and_banners(
        &mut self,
        ui: &mut egui::Ui,
        existing_board: Option<&Board>,
        is_edit_mode: bool,
        pending_add_paths: &mut Vec<PathBuf>,
        pending_remove_idx: &mut Option<usize>,
        pending_clear: &mut bool,
    ) {
        // ── Top Source-Selection Bar ──────────────────────────────────────────
        ui.horizontal_wrapped(|ui| {
                if ui
                    .button("+ Add Files / Archive...")
                    .on_hover_text(
                        "Pick one or more Gerber, Excellon/XNC, .gbrjob, IPC-D-356, or .zip files",
                    )
                    .clicked()
                    && let Some(files) = rfd::FileDialog::new()
                        .set_title("Add PCB Files or Archive")
                        .pick_files()
                {
                    pending_add_paths.extend(files);
                }
                if ui
                    .button("+ Add Folder...")
                    .on_hover_text(
                        "Pick a manufacturing folder (searches subfolders automatically)",
                    )
                    .clicked()
                    && let Some(folder) = rfd::FileDialog::new()
                        .set_title("Add Manufacturing Folder")
                        .pick_folder()
                {
                    pending_add_paths.push(folder);
                }
                if !is_edit_mode && !self.sources.is_empty() {
                    ui.separator();
                    if ui
                        .button("Clear")
                        .on_hover_text("Remove all staged sources")
                        .clicked()
                    {
                        *pending_clear = true;
                    }
                }

                // Right-aligned bulk & per-file coordinate format buttons
                let gerber_count = self.plan.as_ref().map_or(0, |p| {
                    p.files
                        .iter()
                        .filter(|f| f.kind == DetectedFileKind::Gerber)
                        .count()
                });
                let drill_count = self.plan.as_ref().map_or(0, |p| {
                    p.files
                        .iter()
                        .filter(|f| {
                            matches!(f.kind, DetectedFileKind::NcDrill | DetectedFileKind::NcRout)
                        })
                        .count()
                });
                let any_gerber_ovr = self.plan.as_ref().is_some_and(|p| {
                    p.files
                        .iter()
                        .any(|f| f.kind == DetectedFileKind::Gerber && f.format_override.is_some())
                });
                let any_drill_ovr = self.plan.as_ref().is_some_and(|p| {
                    p.files.iter().any(|f| {
                        matches!(f.kind, DetectedFileKind::NcDrill | DetectedFileKind::NcRout)
                            && f.format_override.is_some()
                    })
                });
                let accent_col = warning_amber(ui.visuals().dark_mode);

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let advisor_count = self.plan.as_ref().map_or(0, |p| p.advisor_notes.len());
                    let has_attention = self.plan.as_ref().is_some_and(|p| {
                        p.advisor_notes
                            .iter()
                            .any(|n| n.level == AdvisorLevel::Attention)
                    });
                    let advisor_open = self.side_pane_tab == SidePaneTab::Advisor;
                    let advisor_text = if advisor_count > 0 {
                        format!("Advisor ({advisor_count})")
                    } else {
                        "Advisor".into()
                    };
                    let advisor_label = if has_attention && !advisor_open {
                        egui::RichText::new(advisor_text).color(accent_col)
                    } else {
                        egui::RichText::new(advisor_text)
                    };
                    if ui
                        .add_enabled(
                            self.plan.is_some(),
                            egui::Button::new(advisor_label).selected(advisor_open),
                        )
                        .on_hover_text(
                            "Show quirks, heuristics, and workarounds applied while importing these files",
                        )
                        .clicked()
                    {
                        self.side_pane_tab = if advisor_open {
                            SidePaneTab::Preview
                        } else {
                            SidePaneTab::Advisor
                        };
                        self.info_copied = false;
                    }

                    let info_open = self.side_pane_tab == SidePaneTab::LayerInfo;
                    if ui
                        .add_enabled(
                            self.plan.is_some(),
                            egui::Button::new("Layer Info").selected(info_open),
                        )
                        .on_hover_text(
                            "Inspect detected EDA tool, companion parameter files, and selected layer provenance",
                        )
                        .clicked()
                    {
                        self.side_pane_tab = if info_open {
                            SidePaneTab::Preview
                        } else {
                            SidePaneTab::LayerInfo
                        };
                        self.info_copied = false;
                    }

                    ui.separator();

                    let drill_open = self.side_pane_tab == SidePaneTab::Format
                        && self
                            .format_popover
                            .as_ref()
                            .is_some_and(|p| p.kind == FormatPopoverKind::Drill);
                    let drill_label = if any_drill_ovr {
                        egui::RichText::new("Drill Format*...").color(accent_col)
                    } else {
                        egui::RichText::new("Drill Format...")
                    };
                    if ui
                        .add_enabled(
                            drill_count > 0,
                            egui::Button::new(drill_label).selected(drill_open),
                        )
                        .on_hover_text("Configure Excellon / XNC drill & rout coordinate format")
                        .clicked()
                    {
                        if drill_open {
                            self.side_pane_tab = SidePaneTab::Preview;
                        } else {
                            let seed = self
                                .plan
                                .as_ref()
                                .and_then(|p| {
                                    p.files
                                        .iter()
                                        .find(|f| {
                                            matches!(
                                                f.kind,
                                                DetectedFileKind::NcDrill
                                                    | DetectedFileKind::NcRout
                                            )
                                        })
                                        .and_then(|f| f.effective_format())
                                })
                                .unwrap_or_else(|| {
                                    default_format_for_kind(FormatPopoverKind::Drill)
                                });
                            self.format_popover = Some(FormatPopoverState {
                                kind: FormatPopoverKind::Drill,
                                target_file: None,
                                draft: seed,
                            });
                            self.side_pane_tab = SidePaneTab::Format;
                        }
                    }

                    let gerber_open = self.side_pane_tab == SidePaneTab::Format
                        && self
                            .format_popover
                            .as_ref()
                            .is_some_and(|p| p.kind == FormatPopoverKind::Gerber);
                    let gerber_label = if any_gerber_ovr {
                        egui::RichText::new("Gerber Format*...").color(accent_col)
                    } else {
                        egui::RichText::new("Gerber Format...")
                    };
                    if ui
                        .add_enabled(
                            gerber_count > 0,
                            egui::Button::new(gerber_label).selected(gerber_open),
                        )
                        .on_hover_text("Configure Gerber coordinate format (%MO / %FS override)")
                        .clicked()
                    {
                        if gerber_open {
                            self.side_pane_tab = SidePaneTab::Preview;
                        } else {
                            let seed = self
                                .plan
                                .as_ref()
                                .and_then(|p| {
                                    p.files
                                        .iter()
                                        .find(|f| f.kind == DetectedFileKind::Gerber)
                                        .and_then(|f| f.effective_format())
                                })
                                .unwrap_or_else(|| {
                                    default_format_for_kind(FormatPopoverKind::Gerber)
                                });
                            self.format_popover = Some(FormatPopoverState {
                                kind: FormatPopoverKind::Gerber,
                                target_file: None,
                                draft: seed,
                            });
                            self.side_pane_tab = SidePaneTab::Format;
                        }
                    }
                });
            });

        // ── Source Chips Row ──────────────────────────────────────────────────
        if !self.sources.is_empty() {
            ui.add_space(2.0);
            ui.horizontal_wrapped(|ui| {
                secondary_label(ui, "Sources:");
                for (idx, src) in self.sources.iter().enumerate() {
                    let chip_label = source_chip_label(src);
                    let full_path = src.display().to_string();
                    egui::Frame::group(ui.style())
                        .inner_margin(egui::Margin::symmetric(6, 2))
                        .corner_radius(egui::CornerRadius::same(4))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 4.0;
                                ui.label(&chip_label).on_hover_text(&full_path);
                                if ui
                                    .add(egui::Button::new("×").frame(false))
                                    .on_hover_text(format!("Remove {chip_label}"))
                                    .clicked()
                                {
                                    *pending_remove_idx = Some(idx);
                                }
                            });
                        });
                }
            });
        }

        // ── Inline Error Banner ───────────────────────────────────────────────
        if let Some(err_msg) = self.error_banner.clone() {
            ui.add_space(4.0);
            let mut dismiss = false;
            egui::Frame::group(ui.style())
                .fill(egui::Color32::from_rgba_unmultiplied(210, 50, 50, 32))
                .stroke(egui::Stroke::new(1.0, egui::Color32::from_rgb(210, 80, 80)))
                .inner_margin(egui::Margin::symmetric(8, 5))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let err_col = if ui.visuals().dark_mode {
                            egui::Color32::from_rgb(255, 115, 115)
                        } else {
                            egui::Color32::from_rgb(185, 28, 28)
                        };
                        ui.colored_label(err_col, &err_msg);
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button("×").clicked() {
                                dismiss = true;
                            }
                        });
                    });
                });
            if dismiss {
                self.error_banner = None;
            }
        }

        ui.separator();

        // ── Target Mode Selector (when a board is already loaded, ImportNew mode only)
        if !is_edit_mode && let Some(old_board) = existing_board {
            let prev_mode = self.mode;
            ui.horizontal_wrapped(|ui| {
                    ui.strong("Target:");
                    ui.radio_value(&mut self.mode, ImportMode::Replace, "Replace Board")
                        .on_hover_text("Discard the current board and load this package fresh");
                    ui.radio_value(&mut self.mode, ImportMode::Append, "Append Layers")
                        .on_hover_text(
                            "Add imported layers or netlist alongside existing ones (preserves camera & colors)",
                        );
                    ui.radio_value(
                        &mut self.mode,
                        ImportMode::OverwriteMatching,
                        "Overwrite Matching",
                    )
                    .on_hover_text(
                        "Replace existing layers with the same filename (preserving colors & visibility) and append new ones",
                    );
                    ui.radio_value(
                        &mut self.mode,
                        ImportMode::Diff,
                        "Compare Revisions (Diff)",
                    )
                        .on_hover_text(
                            "Load as New revision and compare against the currently loaded Old board",
                        );
                });
            if self.mode != prev_mode {
                self.mode_locked_by_user = true;
            }
            if let Some(plan) = &mut self.plan {
                if self.mode == ImportMode::Diff && !self.links_initialized {
                    auto_link_staged_files(plan, old_board);
                    self.links_initialized = true;
                }
                if self.mode == ImportMode::Diff {
                    let linked_count = plan
                        .files
                        .iter()
                        .filter(|f| f.include && f.compare_old_layer.is_some())
                        .count();
                    let new_only_count = plan
                        .files
                        .iter()
                        .filter(|f| {
                            f.include
                                && f.compare_old_layer.is_none()
                                && matches!(
                                    f.kind,
                                    DetectedFileKind::Gerber
                                        | DetectedFileKind::NcDrill
                                        | DetectedFileKind::NcRout
                                        | DetectedFileKind::PickAndPlace
                                )
                        })
                        .count();
                    let ref_old_count = old_board.layers.len().saturating_sub(linked_count);
                    ui.horizontal_wrapped(|ui| {
                            secondary_label(
                                ui,
                                format!(
                                    "Diff vs \"{}\": {linked_count} linked · {new_only_count} new only · {ref_old_count} unlinked old kept as reference",
                                    old_board.name
                                ),
                            );
                        });
                }
            }
        } else {
            self.mode = ImportMode::Replace;
        }
    }
}
