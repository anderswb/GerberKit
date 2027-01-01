use pcb_import::{
    DetectedFileKind, DetectionSource, ImportMode, refresh_advisor_file_indices,
    sort_plan_by_stackup,
};
use pcb_ir::{Board, LayerRole};

use super::format_popover::FormatPopoverState;
use super::helpers::{auto_link_staged_files, compute_review_counts, secondary_label};
use super::side_pane::{SidePaneTab, show_side_pane};
use super::{ImportDialogCommit, ImportDialogState, side_pane, table};
use crate::widgets::{primary_button_sized, warning_amber};

impl ImportDialogState {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn show_body_and_footer(
        &mut self,
        ui: &mut egui::Ui,
        existing_board: Option<&Board>,
        is_edit_mode: bool,
        hovering_here: bool,
        enter_pressed: bool,
        committed: &mut Option<ImportDialogCommit>,
        cancelled: &mut bool,
    ) {
        // ── Body: Empty Drop Zone OR Staged File Review Table ─────────────────
        let Some(plan) = &mut self.plan else {
            let drop_h = (ui.available_height() - 42.0).max(140.0);
            let border_color = if hovering_here {
                ui.visuals().selection.stroke.color
            } else {
                ui.visuals().widgets.noninteractive.bg_stroke.color
            };
            let fill_color = if hovering_here {
                ui.visuals().selection.bg_fill.gamma_multiply(0.25)
            } else {
                ui.visuals().extreme_bg_color.gamma_multiply(0.5)
            };
            egui::Frame::NONE
                    .fill(fill_color)
                    .stroke(egui::Stroke::new(if hovering_here { 2.0 } else { 1.0 }, border_color))
                    .corner_radius(egui::CornerRadius::same(8))
                    .show(ui, |ui| {
                        ui.set_min_size(egui::vec2(ui.available_width(), drop_h));
                        ui.vertical_centered(|ui| {
                            ui.add_space((drop_h * 0.5 - 32.0).max(16.0));
                            ui.label(
                                egui::RichText::new(if hovering_here {
                                    "Release to add files, folders, or archives"
                                } else {
                                    "Drop files, folders, or .zip / .tgz archives here"
                                })
                                .size(16.0)
                                .strong(),
                            );
                            ui.add_space(6.0);
                            secondary_label(
                                ui,
                                "Gerber (RS-274X / X2) · ODB++ (.zip / .tgz / folder) · Excellon / XNC · .gbrjob · IPC-D-356",
                            );
                        });
                    });

            ui.add_space(6.0);
            ui.separator();
            ui.horizontal(|ui| {
                secondary_label(ui, "0 files staged");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let commit_label = match self.mode {
                        ImportMode::Replace => "Import Board",
                        ImportMode::Append => "Append Layers",
                        ImportMode::OverwriteMatching => "Overwrite & Append",
                        ImportMode::Diff => "Start Diff",
                    };
                    ui.add_enabled(false, egui::Button::new(commit_label))
                        .on_disabled_hover_text("Add at least one file to import");
                    if ui.button("Cancel").clicked() {
                        *cancelled = true;
                    }
                });
            });
            return;
        };

        ui.add_space(3.0);
        ui.horizontal_wrapped(|ui| {
            ui.label("Board Name:");
            ui.add(egui::TextEdit::singleline(&mut plan.board_name).desired_width(240.0));
            ui.separator();
            let included = plan.files.iter().filter(|f| f.include).count();
            let count_copy = if is_edit_mode {
                format!("{included} / {} files in board", plan.files.len())
            } else {
                format!(
                    "{included} / {} files selected for import",
                    plan.files.len()
                )
            };
            ui.label(count_copy);
            if let Some(specs) = &plan.specs
                && let Some(cu) = specs.copper_layer_count
            {
                ui.separator();
                secondary_label(ui, format!("{cu}-layer stackup detected"));
            }
            if let Some(odb_job) = plan.odb_job.clone()
                && odb_job.matrix.steps.len() > 1
            {
                ui.separator();
                ui.label("Step:");
                let current_step = plan
                    .odb_step
                    .as_deref()
                    .unwrap_or_else(|| odb_job.matrix.steps[0].name.as_str())
                    .to_owned();
                let mut chosen_step: Option<String> = None;
                egui::ComboBox::from_id_salt("odb_step_selector")
                    .selected_text(&current_step)
                    .show_ui(ui, |ui| {
                        for step in &odb_job.matrix.steps {
                            if ui
                                .selectable_label(
                                    step.name.eq_ignore_ascii_case(&current_step),
                                    &step.name,
                                )
                                .clicked()
                                && !step.name.eq_ignore_ascii_case(&current_step)
                            {
                                chosen_step = Some(step.name.clone());
                            }
                        }
                    });
                if let Some(new_step) = chosen_step {
                    pcb_import::odb::set_odb_plan_step(plan, &new_step);
                    self.preview_cache.clear();
                }
            }
        });
        ui.add_space(2.0);

        // Compact detected EDA / companion summary strip
        if plan.provenance.detected_eda.is_some() || !plan.provenance.companion_files.is_empty() {
            ui.horizontal_wrapped(|ui| {
                if let Some(eda) = &plan.provenance.detected_eda {
                    secondary_label(ui, "Detected:");
                    let eda_resp = ui.label(
                        egui::RichText::new(eda)
                            .strong()
                            .color(ui.visuals().strong_text_color()),
                    );
                    if let Some(ev) = &plan.provenance.eda_evidence {
                        eda_resp.on_hover_text(ev);
                    }
                }
                if !plan.provenance.companion_files.is_empty() {
                    if plan.provenance.detected_eda.is_some() {
                        secondary_label(ui, "·");
                    }
                    let names: Vec<&str> = plan
                        .provenance
                        .companion_files
                        .iter()
                        .map(|c| {
                            c.relative_path
                                .rsplit('/')
                                .next()
                                .unwrap_or(&c.relative_path)
                        })
                        .collect();
                    secondary_label(ui, format!("Metadata: {}", names.join(", ")));
                }
            });
        }

        // Multiple Board Outlines inline selector (CAM-07)
        let outline_paths: Vec<String> = plan
            .files
            .iter()
            .filter(|f| f.include && matches!(f.role, LayerRole::Outline { .. }))
            .map(|f| f.relative_path.clone())
            .collect();
        if outline_paths.len() > 1 {
            if self
                .primary_outline_file
                .as_deref()
                .is_none_or(|p| !outline_paths.iter().any(|o| o == p))
            {
                self.primary_outline_file = outline_paths.first().cloned();
            }
            let amber = warning_amber(ui.visuals().dark_mode);
            ui.add_space(3.0);
            egui::Frame::NONE
                    .fill(ui.visuals().faint_bg_color)
                    .stroke(egui::Stroke::new(1.0, amber))
                    .corner_radius(egui::CornerRadius::same(4))
                    .inner_margin(egui::Margin::symmetric(8, 4))
                    .show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.colored_label(
                                amber,
                                egui::RichText::new("Primary Outline:").strong(),
                            );
                            for path in &outline_paths {
                                let short = path.rsplit(['/', '\\']).next().unwrap_or(path);
                                let sel = self.primary_outline_file.as_deref() == Some(path.as_str());
                                if ui.radio(sel, short).clicked() {
                                    self.primary_outline_file = Some(path.clone());
                                }
                            }
                            if ui
                                .small_button("Reclassify others as Cutout")
                                .on_hover_text(
                                    "Keep only the selected primary outline and mark the other outline files as Cutout",
                                )
                                .clicked()
                                && let Some(primary) = self.primary_outline_file.as_deref()
                            {
                                for f in &mut plan.files {
                                    if f.include
                                        && matches!(f.role, LayerRole::Outline { .. })
                                        && f.relative_path != primary
                                    {
                                        f.role = LayerRole::Cutout;
                                        f.detection_source = DetectionSource::UserOverride;
                                    }
                                }
                                refresh_advisor_file_indices(plan);
                            }
                        });
                    });
        }

        ui.separator();

        // ── Horizontal 65% / 35% Split: Full-Height File Table + Right-Docked Side Pane (UX-10, Flow-1)
        let is_diff_mode =
            !is_edit_mode && self.mode == ImportMode::Diff && existing_board.is_some();
        let footer_reserve = if self.review_confirm_open { 72.0 } else { 38.0 };
        let split_h = (ui.available_height() - footer_reserve).max(160.0);
        let total_w = ui.available_width().max(520.0);
        let side_w = (total_w * 0.31).clamp(285.0, 390.0);
        let table_w = (total_w - side_w - 10.0).max(280.0);

        let mut table_actions = table::TableActions {
            open_popover_for: None,
            toggle_filename_info: None,
            reordered: false,
        };
        let mut side_actions = side_pane::SidePaneActions::default();

        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;

            // Left (~65%): Full-height partitioned file table
            ui.allocate_ui_with_layout(
                egui::vec2(table_w, split_h),
                egui::Layout::top_down(egui::Align::LEFT),
                |ui| {
                    table_actions = table::show_review_table(
                        ui,
                        plan,
                        existing_board,
                        is_diff_mode,
                        self.side_pane_tab == SidePaneTab::LayerInfo,
                        self.focused_file.as_deref(),
                        &self.highlighted_advisor_rows,
                        &mut self.scroll_to_row,
                        &mut self.confirmed_autofit,
                    );
                },
            );

            // Right (~35%): Contextual Side Pane (Preview / Advisor / Layer Info / Format)
            ui.allocate_ui_with_layout(
                egui::vec2(side_w, split_h),
                egui::Layout::top_down(egui::Align::LEFT),
                |ui| {
                    egui::Frame::NONE
                        .fill(ui.visuals().faint_bg_color.gamma_multiply(0.6))
                        .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
                        .corner_radius(egui::CornerRadius::same(6))
                        .inner_margin(egui::Margin::symmetric(10, 8))
                        .show(ui, |ui| {
                            ui.set_min_size(egui::vec2(
                                (side_w - 20.0).max(200.0),
                                (split_h - 16.0).max(120.0),
                            ));
                            ui.set_max_size(egui::vec2(
                                (side_w - 20.0).max(200.0),
                                (split_h - 16.0).max(120.0),
                            ));
                            let pane_review_counts =
                                compute_review_counts(plan, &self.confirmed_autofit, is_edit_mode);
                            side_actions = show_side_pane(
                                ui,
                                plan,
                                &mut self.side_pane_tab,
                                &mut self.preview_cache,
                                &mut self.focused_file,
                                &mut self.format_popover,
                                &mut self.info_copied,
                                pane_review_counts,
                            );
                        });
                },
            );
        });

        if table_actions.reordered {
            self.stackup_manually_reordered = true;
        }
        if let Some((kind, path, fmt)) = table_actions.open_popover_for {
            self.format_popover = Some(FormatPopoverState {
                kind,
                target_file: Some(path),
                draft: fmt,
            });
            self.side_pane_tab = SidePaneTab::Format;
        }
        if let Some(path) = table_actions.toggle_filename_info {
            if self.focused_file.as_deref() == Some(path.as_str())
                && self.side_pane_tab == SidePaneTab::LayerInfo
            {
                self.focused_file = None;
                self.side_pane_tab = SidePaneTab::Preview;
            } else {
                self.focused_file = Some(path);
                self.side_pane_tab = SidePaneTab::LayerInfo;
                self.info_copied = false;
            }
        }
        if let Some(rows) = side_actions.highlight_advisor_rows {
            self.highlighted_advisor_rows = rows.into_iter().collect();
            self.scroll_to_row = side_actions.scroll_to_row;
        } else if side_actions.clear_advisor_highlight {
            self.highlighted_advisor_rows.clear();
        }

        // Subtle hover border cue when dragging additional files over the populated table
        if hovering_here {
            let rect = ui.max_rect().shrink(2.0);
            ui.painter().rect_stroke(
                rect,
                egui::CornerRadius::same(6),
                egui::Stroke::new(2.0, ui.visuals().selection.stroke.color),
                egui::StrokeKind::Inside,
            );
        }

        // Review-gate count: unconfirmed Auto-fit* drills + unresolved Attention advisor items (CAM-02, JR-07)
        let review_count =
            compute_review_counts(plan, &self.confirmed_autofit, is_edit_mode).review_items;

        if self.review_confirm_open && review_count > 0 {
            let amber = warning_amber(ui.visuals().dark_mode);
            ui.add_space(4.0);
            egui::Frame::NONE
                    .fill(ui.visuals().faint_bg_color)
                    .stroke(egui::Stroke::new(1.0, amber))
                    .corner_radius(egui::CornerRadius::same(4))
                    .inner_margin(egui::Margin::symmetric(8, 4))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.colored_label(
                                amber,
                                format!(
                                    "{review_count} item(s) flagged for review (check Advisor / Auto-fit preview)."
                                ),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if primary_button_sized(
                                        ui,
                                        "Proceed Anyway",
                                        egui::vec2(118.0, 22.0),
                                    )
                                    .clicked()
                                    {
                                        *committed = Some(ImportDialogCommit {
                                            plan: plan.clone(),
                                            mode: self.mode,
                                            sources: self.sources.clone(),
                                            is_edit_loaded: is_edit_mode,
                                        });
                                    }
                                    if ui.small_button("Open Advisor").clicked() {
                                        self.side_pane_tab = SidePaneTab::Advisor;
                                        self.review_confirm_open = false;
                                    }
                                },
                            );
                        });
                    });
        }

        ui.separator();
        ui.horizontal(|ui| {
            if ui.button("Select All Geometry").clicked() {
                for f in &mut plan.files {
                    if matches!(
                        f.kind,
                        DetectedFileKind::Gerber
                            | DetectedFileKind::NcDrill
                            | DetectedFileKind::NcRout
                            | DetectedFileKind::PickAndPlace
                    ) {
                        f.include = true;
                    }
                }
            }
            if ui
                .button("Select None")
                .on_hover_text("Uncheck all files")
                .clicked()
            {
                for f in &mut plan.files {
                    f.include = false;
                }
            }
            if ui
                .button("Auto-Sort Stackup")
                .on_hover_text("Restore canonical PCB stackup order")
                .clicked()
            {
                sort_plan_by_stackup(plan);
                refresh_advisor_file_indices(plan);
                self.stackup_manually_reordered = false;
            }
            secondary_label(
                ui,
                if self.stackup_manually_reordered {
                    "Manual order"
                } else {
                    "Auto-sorted"
                },
            );
            if is_diff_mode
                && let Some(old_board) = existing_board
                && ui
                    .button("Auto-Link Layers")
                    .on_hover_text(
                        "Re-match incoming files to Old board layers by role and filename",
                    )
                    .clicked()
            {
                auto_link_staged_files(plan, old_board);
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let any_included = plan.files.iter().any(|f| f.include);
                let base_commit_label = if is_edit_mode {
                    "Apply Changes"
                } else {
                    match self.mode {
                        ImportMode::Replace => "Import Board",
                        ImportMode::Append => "Append Layers",
                        ImportMode::OverwriteMatching => "Overwrite & Append",
                        ImportMode::Diff => "Start Diff",
                    }
                };
                let commit_label = if any_included && review_count > 0 {
                    format!("{base_commit_label} ({review_count} to review)")
                } else {
                    base_commit_label.to_owned()
                };
                let commit_clicked = if any_included {
                    primary_button_sized(ui, &commit_label, egui::vec2(110.0, 26.0)).clicked()
                } else {
                    ui.add_enabled(false, egui::Button::new(&commit_label))
                        .on_disabled_hover_text("Add at least one file to import");
                    false
                };
                if (commit_clicked || (enter_pressed && any_included)) && committed.is_none() {
                    if review_count > 0 && !self.review_confirm_open {
                        self.review_confirm_open = true;
                    } else {
                        *committed = Some(ImportDialogCommit {
                            plan: plan.clone(),
                            mode: self.mode,
                            sources: self.sources.clone(),
                            is_edit_loaded: is_edit_mode,
                        });
                    }
                }
                if ui.button("Cancel").clicked() {
                    *cancelled = true;
                }
            });
        });
    }
}
