//! Collapsible bottom Diff Changes and Parse Log drawers.

use egui::Color32;
use pcb_ir::{PointNm, WarningSeverity};

use crate::diff_mode::{DiffUiAction, show_changes_drawer};
use crate::icons::{Icon, tinted_icon_button};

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
                .default_size(235.0)
                .show(ui, |ui| {
                    pending_diff_actions.extend(show_changes_drawer(ui, session, &units));
                });
        }

        // Collapsible bottom diagnostics drawer (Parse Log + missing project files)
        if self.diagnostics_open {
            let mut jump_target: Option<PointNm> = None;
            let warn_count = self.warning_count();
            let has_board = self.board.is_some();

            egui::Panel::bottom("diagnostics_drawer")
                .resizable(true)
                .default_size(195.0)
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new(format!("Parse Log ({warn_count})")).strong());

                        let can_filter = warn_count > 0 || !self.diagnostics_file_filter.is_empty();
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

                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if tinted_icon_button(
                                ui,
                                Icon::X,
                                12.0,
                                ui.visuals().text_color(),
                                false,
                            )
                            .on_hover_text("Close Parse Log drawer (Ctrl+J)")
                            .clicked()
                            {
                                self.diagnostics_open = false;
                            }
                        });
                    });
                    ui.separator();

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
                                        WarningSeverity::Error => Color32::from_rgb(185, 28, 28),
                                        WarningSeverity::Warning => {
                                            crate::widgets::warning_amber(dark)
                                        }
                                        WarningSeverity::Info if dark => {
                                            Color32::from_rgb(130, 190, 255)
                                        }
                                        WarningSeverity::Info => Color32::from_rgb(29, 78, 216),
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
                                            .size(crate::widgets::FONT_SIZE_META),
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
                });
            if let Some(pt) = jump_target {
                self.jump_camera_to(pt);
            }
        }
    }
}
