//! Collapsible bottom Diff Changes and Diagnostics drawers.

use egui::Color32;
use pcb_ir::{PointNm, WarningSeverity};

use crate::diff_mode::{DiffUiAction, show_changes_drawer};
use crate::icons::{Icon, tinted_icon_button};
use crate::panels::{
    ActiveSelection, DiagnosticsTab, DrcUiAction, PreflightUiAction, show_drc_drawer_tab,
    show_drc_header_controls, show_preflight_drawer_tab, show_preflight_header_filters,
};

use super::GerberKitApp;

impl GerberKitApp {
    pub(super) fn render_bottom_drawers(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        pending_diff_actions: &mut Vec<DiffUiAction>,
    ) {
        // Collapsible bottom Diff Changes drawer
        if let Some(session) = &mut self.diff_session
            && session.changes_drawer_open
        {
            let units = self.config.units.clone();
            egui::Panel::bottom("diff_changes_drawer")
                .resizable(true)
                .default_size(195.0)
                .show(ui, |ui| {
                    pending_diff_actions.extend(show_changes_drawer(ui, session, &units));
                });
        }

        // Collapsible bottom diagnostics drawer (Three tabs: Pre-Flight | DRC | Parse Log)
        if self.diagnostics_open {
            let mut jump_target: Option<PointNm> = None;
            let mut drawer_preflight_action: Option<PreflightUiAction> = None;
            let mut drawer_drc_action: Option<DrcUiAction> = None;
            let pf_count = self
                .preflight_report
                .as_ref()
                .map_or(0, |r| r.findings.len());
            let drc_count = self
                .drc_report
                .as_ref()
                .map_or(0, |r| r.error_count + r.warning_count + r.info_count);
            let warn_count = self.warning_count();
            let has_board = self.board.is_some();

            egui::Panel::bottom("diagnostics_drawer")
                .resizable(true)
                .default_size(195.0)
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let pf_active = self.diagnostics_tab == DiagnosticsTab::PreFlight;
                        let pf_label = if pf_active {
                            egui::RichText::new(format!("Pre-Flight ({pf_count})"))
                                .strong()
                                .color(ui.visuals().selection.stroke.color)
                        } else {
                            egui::RichText::new(format!("Pre-Flight ({pf_count})")).strong()
                        };
                        if ui.selectable_label(pf_active, pf_label).clicked() {
                            self.diagnostics_tab = DiagnosticsTab::PreFlight;
                        }

                        let drc_active = self.diagnostics_tab == DiagnosticsTab::Drc;
                        let drc_text = if self.drc_report.is_some() {
                            format!("DRC ({drc_count})")
                        } else {
                            "DRC".to_owned()
                        };
                        let drc_label = if drc_active {
                            egui::RichText::new(drc_text)
                                .strong()
                                .color(ui.visuals().selection.stroke.color)
                        } else {
                            egui::RichText::new(drc_text).strong()
                        };
                        if ui.selectable_label(drc_active, drc_label).clicked() {
                            self.diagnostics_tab = DiagnosticsTab::Drc;
                        }

                        let pw_active = self.diagnostics_tab == DiagnosticsTab::ParseWarnings;
                        let pw_label = if pw_active {
                            egui::RichText::new(format!("Parse Log ({warn_count})"))
                                .strong()
                                .color(ui.visuals().selection.stroke.color)
                        } else {
                            egui::RichText::new(format!("Parse Log ({warn_count})")).strong()
                        };
                        if ui.selectable_label(pw_active, pw_label).clicked() {
                            self.diagnostics_tab = DiagnosticsTab::ParseWarnings;
                        }

                        match self.diagnostics_tab {
                            DiagnosticsTab::PreFlight => {
                                if let Some(report) = &self.preflight_report {
                                    ui.separator();
                                    show_preflight_header_filters(
                                        ui,
                                        report,
                                        &mut self.preflight_severity_filter,
                                    );
                                }
                            }
                            DiagnosticsTab::Drc => {
                                ui.separator();
                                let prog = self.drc_run.as_ref().map(|r| &r.progress);
                                if let Some(act) = show_drc_header_controls(
                                    ui,
                                    &self.drc_preset_name,
                                    has_board,
                                    self.drc_report.as_ref(),
                                    prog,
                                    &mut self.drc_filter,
                                    self.drc_waivers.waivers.len(),
                                    self.drc_waivers_dirty,
                                    self.drc_waivers_path.as_deref(),
                                ) {
                                    drawer_drc_action = Some(act);
                                }
                            }
                            DiagnosticsTab::ParseWarnings => {
                                let can_filter =
                                    warn_count > 0 || !self.diagnostics_file_filter.is_empty();
                                ui.separator();
                                ui.label("Filter file:");
                                ui.add_enabled(
                                    can_filter,
                                    egui::TextEdit::singleline(&mut self.diagnostics_file_filter)
                                        .desired_width(180.0),
                                );
                                if !self.diagnostics_file_filter.is_empty()
                                    && tinted_icon_button(
                                        ui,
                                        Icon::X,
                                        12.0,
                                        ui.visuals().text_color(),
                                        false,
                                    )
                                    .on_hover_text("Clear filter")
                                    .clicked()
                                {
                                    self.diagnostics_file_filter.clear();
                                }
                            }
                        }

                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if tinted_icon_button(
                                ui,
                                Icon::X,
                                12.0,
                                ui.visuals().text_color(),
                                false,
                            )
                            .on_hover_text("Close Diagnostics drawer (Ctrl+J)")
                            .clicked()
                            {
                                self.diagnostics_open = false;
                            }
                            if self.diagnostics_tab == DiagnosticsTab::PreFlight
                                && let Some(report) = &self.preflight_report
                            {
                                let chk_label = format!(
                                    "{} checks run {}",
                                    report.checks_run,
                                    if self.preflight_checklist_open {
                                        "[-]"
                                    } else {
                                        "[+]"
                                    }
                                );
                                if ui
                                    .add(egui::Button::selectable(
                                        self.preflight_checklist_open,
                                        egui::RichText::new(chk_label).size(11.5),
                                    ))
                                    .on_hover_text(format!(
                                        "Toggle pass/fail checklist for all {} Pre-Flight checks",
                                        pcb_drc::PreflightRuleId::ALL.len(),
                                    ))
                                    .clicked()
                                {
                                    self.preflight_checklist_open = !self.preflight_checklist_open;
                                }
                            }
                        });
                    });
                    ui.separator();

                    match self.diagnostics_tab {
                        DiagnosticsTab::PreFlight => {
                            let prev_pf_row = self.preflight_selected_row;
                            drawer_preflight_action = show_preflight_drawer_tab(
                                ui,
                                self.preflight_report.as_ref(),
                                self.preflight_severity_filter,
                                &mut self.preflight_selected_row,
                                &self.config.units,
                                self.board.as_deref(),
                                self.solo_layer,
                                self.preflight_checklist_open,
                            );
                            if self.preflight_selected_row != prev_pf_row
                                && let Some(row_idx) = self.preflight_selected_row
                            {
                                self.overlap_stack.clear();
                                self.multi_selection.clear();
                                self.active_selection = ActiveSelection::PreflightFinding(row_idx);
                            }
                        }
                        DiagnosticsTab::Drc => {
                            let selected_idx = match self.active_selection {
                                ActiveSelection::DrcViolation(i) => Some(i),
                                _ => None,
                            };
                            let prog = self.drc_run.as_ref().map(|r| &r.progress);
                            if let Some(act) = show_drc_drawer_tab(
                                ui,
                                self.board.as_deref(),
                                self.drc_report.as_ref(),
                                prog,
                                self.drc_stale,
                                self.drc_profile_stale,
                                &self.drc_filter,
                                selected_idx,
                                &self.config.units,
                            ) {
                                drawer_drc_action = Some(act);
                            }
                        }
                        DiagnosticsTab::ParseWarnings => {
                            let mut locate_missing_idx: Option<usize> = None;
                            if !self.missing_project_files.is_empty() {
                                for (mi, missing) in self.missing_project_files.iter().enumerate() {
                                    ui.horizontal(|ui| {
                                        let warn_col =
                                            crate::widgets::warning_amber(ui.visuals().dark_mode);
                                        ui.colored_label(warn_col, "[Missing]");
                                        ui.monospace(&missing.recorded_path);
                                        if ui.small_button("Locate Missing File...").clicked() {
                                            locate_missing_idx = Some(mi);
                                        }
                                    });
                                }
                                ui.separator();
                            }
                            if let Some(mi) = locate_missing_idx {
                                self.locate_missing_project_file(mi, ctx.clone());
                            }
                            let filter_low = self.diagnostics_file_filter.to_ascii_lowercase();
                            egui::ScrollArea::vertical()
                                .id_salt(egui::IdSalt::new("parse_warnings_scroll"))
                                .scroll_bar_visibility(
                                    egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded,
                                )
                                .show(ui, |ui| {
                                    let all_warnings = self
                                        .startup_warnings
                                        .iter()
                                        .chain(self.board.iter().flat_map(|b| b.warnings.iter()));
                                    let mut any = false;
                                    for w in all_warnings {
                                        if !filter_low.is_empty()
                                            && !w.file.to_ascii_lowercase().contains(&filter_low)
                                        {
                                            continue;
                                        }
                                        any = true;
                                        ui.horizontal(|ui| {
                                            let dark = ui.visuals().dark_mode;
                                            let sev_col = match w.severity {
                                                WarningSeverity::Error if dark => {
                                                    Color32::from_rgb(255, 105, 105)
                                                }
                                                WarningSeverity::Error => {
                                                    Color32::from_rgb(185, 28, 28)
                                                }
                                                WarningSeverity::Warning => {
                                                    crate::widgets::warning_amber(dark)
                                                }
                                                WarningSeverity::Info if dark => {
                                                    Color32::from_rgb(130, 190, 255)
                                                }
                                                WarningSeverity::Info => {
                                                    Color32::from_rgb(29, 78, 216)
                                                }
                                            };
                                            let sev_badge = match w.severity {
                                                WarningSeverity::Error => "ERR",
                                                WarningSeverity::Warning => "WARN",
                                                WarningSeverity::Info => "INFO",
                                            };
                                            ui.label(
                                                egui::RichText::new(sev_badge)
                                                    .color(sev_col)
                                                    .strong()
                                                    .size(11.0),
                                            );
                                            if ui
                                                .small_button(&w.file)
                                                .on_hover_text("Filter by file")
                                                .clicked()
                                            {
                                                self.diagnostics_file_filter = w.file.clone();
                                            }
                                            if let Some(line) = w.line {
                                                ui.weak(format!("L{line}"));
                                            }
                                            ui.label(&w.message);
                                            if let Some(loc) = w.location_nm
                                                && ui
                                                    .add_enabled(
                                                        has_board,
                                                        egui::Button::new("Jump").small(),
                                                    )
                                                    .clicked()
                                            {
                                                jump_target = Some(loc);
                                            }
                                        });
                                    }
                                    if !any {
                                        ui.weak("No matching warnings.");
                                    }
                                });
                        }
                    }
                });
            if let Some(pt) = jump_target {
                self.jump_camera_to(pt);
            }
            if let Some(act) = drawer_preflight_action {
                self.apply_preflight_action(act);
            }
            if let Some(act) = drawer_drc_action {
                match act {
                    DrcUiAction::RunDrc => self.start_drc_run(),
                    DrcUiAction::CancelDrc => self.cancel_drc_run(),
                    DrcUiAction::OpenRules => self.open_drc_dialog(),
                    DrcUiAction::SelectViolation(idx) => self.jump_to_drc_violation(idx),
                    DrcUiAction::ToggleWaiver(idx) => self.toggle_drc_violation_waiver(idx),
                    DrcUiAction::LoadWaivers => self.load_drc_waivers_dialog(),
                    DrcUiAction::SaveWaivers => self.save_drc_waivers_dialog(),
                }
            }
        }
    }
}
