//! Bottom status bar (coordinates, units, input mode, render mode, zoom, diagnostics, FPS).

use std::time::Duration;

use egui::Color32;
use pcb_render::RenderMode;

use crate::config::{DisplayUnit, InputDeviceMode};
use crate::icons::{Icon, icon_text_button};
use crate::panels::{DiagnosticsTab, show_preflight_status_pill};
use crate::project::ProjectOriginMode;

use super::{GerberKitApp, RulerMode};

impl GerberKitApp {
    pub(super) fn show_status_bar(&mut self, ui: &mut egui::Ui) {
        egui::Panel::bottom("status_bar").show(ui, |ui| {
            ui.horizontal(|ui| {
                if self.board.is_some() {
                    let origin = self.active_origin_nm();
                    let rel_pt = pcb_ir::PointNm::new(
                        self.cursor_world_nm.x.saturating_sub(origin.x),
                        self.cursor_world_nm.y.saturating_sub(origin.y),
                    );
                    ui.monospace(self.config.units.format_xy(rel_pt));
                } else {
                    ui.monospace("—");
                }

                let origin_label = if self.picking_custom_datum {
                    "Origin: Click canvas..."
                } else {
                    match self.project_origin_mode {
                        ProjectOriginMode::GerberZero => "Origin: Gerber (0,0)",
                        ProjectOriginMode::BoardLowerLeft => "Origin: Board LL",
                        ProjectOriginMode::UserDatum => "Origin: Custom Datum",
                    }
                };
                ui.menu_button(origin_label, |ui| {
                    if ui
                        .selectable_label(
                            self.project_origin_mode == ProjectOriginMode::GerberZero
                                && !self.picking_custom_datum,
                            "Origin: Gerber (0,0)",
                        )
                        .clicked()
                    {
                        self.project_origin_mode = ProjectOriginMode::GerberZero;
                        self.picking_custom_datum = false;
                        self.mark_project_dirty();
                        ui.close();
                    }
                    if ui
                        .add_enabled(
                            self.board.is_some(),
                            egui::Button::selectable(
                                self.project_origin_mode == ProjectOriginMode::BoardLowerLeft
                                    && !self.picking_custom_datum,
                                "Board Lower-Left",
                            ),
                        )
                        .on_disabled_hover_text("Load a board to use Board Lower-Left origin")
                        .clicked()
                    {
                        self.project_origin_mode = ProjectOriginMode::BoardLowerLeft;
                        self.picking_custom_datum = false;
                        self.mark_project_dirty();
                        ui.close();
                    }
                    if ui
                        .selectable_label(
                            self.project_origin_mode == ProjectOriginMode::UserDatum
                                && !self.picking_custom_datum,
                            format!(
                                "Custom Datum ({})",
                                self.config.units.format_point(self.user_datum_nm)
                            ),
                        )
                        .clicked()
                    {
                        self.project_origin_mode = ProjectOriginMode::UserDatum;
                        self.picking_custom_datum = false;
                        self.mark_project_dirty();
                        ui.close();
                    }
                    ui.separator();
                    if ui
                        .add_enabled(
                            self.board.is_some(),
                            egui::Button::new("Set Datum on Canvas..."),
                        )
                        .on_disabled_hover_text("Load a board to pick a custom datum")
                        .clicked()
                    {
                        self.picking_custom_datum = true;
                        self.show_toast("Click anywhere on the canvas to set Custom Datum (Esc to cancel)");
                        ui.close();
                    }
                })
                .response
                .on_hover_text("Coordinate origin datum for status-bar readout");

                ui.separator();
                if ui
                    .button(match self.config.units.primary {
                        DisplayUnit::Mm => "Units: mm",
                        DisplayUnit::Mil => "Units: mil",
                        DisplayUnit::Inch => "Units: in",
                    })
                    .on_hover_text("Click to cycle display units (mm / mil / in)")
                    .clicked()
                {
                    self.config.units.primary = match self.config.units.primary {
                        DisplayUnit::Mm => DisplayUnit::Mil,
                        DisplayUnit::Mil => DisplayUnit::Inch,
                        DisplayUnit::Inch => DisplayUnit::Mm,
                    };
                    let _ = self.config.save();
                }
                ui.separator();
                if ui
                    .button(match self.config.viewport.input_device {
                        InputDeviceMode::Mouse => "Input: Mouse",
                        InputDeviceMode::Trackpad => "Input: Trackpad",
                    })
                    .on_hover_text(
                        "Click to switch between Mouse (scroll zooms) and Trackpad (2-finger scroll pans, pinch zooms)",
                    )
                    .clicked()
                {
                    self.toggle_input_device();
                }
                ui.separator();
                ui.label(match (self.render_mode, self.camera.flipped_x) {
                    (RenderMode::CamXRay, false) => "TOP VIEW",
                    (RenderMode::CamXRay, true) => "BOTTOM FLIPPED",
                    (RenderMode::Realistic2D, false) => "TOP REALISTIC",
                    (RenderMode::Realistic2D, true) => "BOTTOM REALISTIC",
                    (RenderMode::Diff, false) => "TOP DIFF",
                    (RenderMode::Diff, true) => "BOTTOM DIFF",
                });
                ui.separator();
                if self.board.is_some() {
                    ui.monospace(format!("{:.2} µm/px", self.camera.nm_per_pixel / 1000.0));
                } else {
                    ui.monospace("—");
                }
                if self.ruler_mode != RulerMode::Off {
                    ui.separator();
                    let dark = ui.visuals().dark_mode;
                    let pill_col = if dark {
                        Color32::from_rgb(125, 200, 255)
                    } else {
                        Color32::from_rgb(18, 95, 175)
                    };
                    let pill_label = match self.ruler_mode {
                        RulerMode::PointToPoint => "Measure: P2P (Esc)",
                        RulerMode::MinEdgeGap => "Measure: Edge Gap (Esc)",
                        RulerMode::Off => "",
                    };
                    if ui
                        .add(egui::Button::selectable(
                            true,
                            egui::RichText::new(pill_label)
                                .color(pill_col)
                                .size(11.5)
                                .strong(),
                        ))
                        .on_hover_text("Click or press Esc to return to Select / Inspect")
                        .clicked()
                    {
                        self.set_ruler_mode(RulerMode::Off);
                    }
                }
                if let Some((msg, at)) = &self.status_toast {
                    if at.elapsed() < Duration::from_secs(3) {
                        ui.separator();
                        let toast_col = if ui.visuals().dark_mode {
                            Color32::from_rgb(120, 210, 255)
                        } else {
                            Color32::from_rgb(0, 102, 180)
                        };
                        ui.colored_label(toast_col, msg);
                    } else {
                        self.status_toast = None;
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let count = self.warning_count();
                    if icon_text_button(
                        ui,
                        Icon::TriangleAlert,
                        13.0,
                        format!("Parse Log ({count})"),
                        self.diagnostics_open
                            && self.diagnostics_tab == DiagnosticsTab::ParseWarnings,
                    )
                    .on_hover_text("Toggle Diagnostics drawer (Parse Log)")
                    .clicked()
                    {
                        if self.diagnostics_open
                            && self.diagnostics_tab == DiagnosticsTab::ParseWarnings
                        {
                            self.diagnostics_open = false;
                        } else {
                            self.diagnostics_open = true;
                            self.diagnostics_tab = DiagnosticsTab::ParseWarnings;
                        }
                    }
                    let export_progress = self.export_status_pill();
                    if let Some(label) = &export_progress {
                        ui.separator();
                        ui.spinner();
                        ui.colored_label(
                            crate::widgets::secondary_text_color(ui.visuals().dark_mode),
                            label,
                        );
                    }
                    let netlist_progress = self.physical_nets.status_label();
                    let dark = ui.visuals().dark_mode;
                    if let Some(run) = &self.drc_run {
                        ui.separator();
                        let drc_active = self.diagnostics_open
                            && self.diagnostics_tab == DiagnosticsTab::Drc;
                        let run_label = if run.progress.total > 0 {
                            format!(
                                "DRC: Running ({}/{})",
                                run.progress.completed, run.progress.total
                            )
                        } else {
                            "DRC: Running…".to_owned()
                        };
                        let run_col = if dark {
                            Color32::from_rgb(125, 200, 255)
                        } else {
                            Color32::from_rgb(18, 95, 175)
                        };
                        let tooltip = if run.progress.stage.is_empty() {
                            "Toggle Diagnostics drawer (Geometric DRC)".to_owned()
                        } else {
                            format!(
                                "{}\nToggle Diagnostics drawer (Geometric DRC)",
                                run.progress.stage
                            )
                        };
                        let btn_resp = ui
                            .add(egui::Button::selectable(
                                drc_active,
                                egui::RichText::new(run_label)
                                    .color(run_col)
                                    .size(11.5)
                                    .strong(),
                            ))
                            .on_hover_text(&tooltip);
                        let spin_resp = ui.spinner().on_hover_text(&tooltip);
                        if btn_resp.clicked() || spin_resp.clicked() {
                            if drc_active {
                                self.diagnostics_open = false;
                            } else {
                                self.diagnostics_open = true;
                                self.diagnostics_tab = DiagnosticsTab::Drc;
                            }
                        }
                    } else if let Some(report) = &self.drc_report {
                        ui.separator();
                        let drc_active = self.diagnostics_open
                            && self.diagnostics_tab == DiagnosticsTab::Drc;
                        let err_n = report.error_count;
                        let warn_n = report.warning_count;
                        let pill_text = if err_n == 0 && warn_n == 0 {
                            "DRC: 0 errors".to_owned()
                        } else if warn_n > 0 {
                            format!("DRC: {err_n} errors, {warn_n} warn")
                        } else {
                            format!("DRC: {err_n} errors")
                        };
                        let pill_col = if err_n > 0 {
                            if dark {
                                Color32::from_rgb(255, 130, 130)
                            } else {
                                Color32::from_rgb(175, 28, 28)
                            }
                        } else if warn_n > 0 {
                            crate::widgets::warning_amber(dark)
                        } else if dark {
                            Color32::from_rgb(120, 225, 145)
                        } else {
                            Color32::from_rgb(22, 125, 55)
                        };
                        if ui
                            .add(egui::Button::selectable(
                                drc_active,
                                egui::RichText::new(pill_text).color(pill_col).size(11.5),
                            ))
                            .on_hover_text("Toggle Diagnostics drawer (Geometric DRC)")
                            .clicked()
                        {
                            if drc_active {
                                self.diagnostics_open = false;
                            } else {
                                self.diagnostics_open = true;
                                self.diagnostics_tab = DiagnosticsTab::Drc;
                            }
                        }
                    } else if self.board.is_some() && self.diff_session.is_none() {
                        ui.separator();
                        let drc_active = self.diagnostics_open
                            && self.diagnostics_tab == DiagnosticsTab::Drc;
                        let idle_col = crate::widgets::secondary_text_color(dark);
                        if ui
                            .add(egui::Button::selectable(
                                drc_active,
                                egui::RichText::new("DRC: Not run")
                                    .color(idle_col)
                                    .size(11.5),
                            ))
                            .on_hover_text("Toggle Diagnostics drawer (Geometric DRC)")
                            .clicked()
                        {
                            if drc_active {
                                self.diagnostics_open = false;
                            } else {
                                self.diagnostics_open = true;
                                self.diagnostics_tab = DiagnosticsTab::Drc;
                            }
                        }
                    }
                    if self.preflight_run.is_some() {
                        ui.separator();
                        let pf_active = self.diagnostics_open
                            && self.diagnostics_tab == DiagnosticsTab::PreFlight;
                        let pf_col = if dark {
                            Color32::from_rgb(125, 200, 255)
                        } else {
                            Color32::from_rgb(18, 95, 175)
                        };
                        let pf_label = match &netlist_progress {
                            Some(np) => format!("Pre-Flight: Running… · {np}"),
                            None => "Pre-Flight: Running…".to_owned(),
                        };
                        let tooltip = "Toggle Diagnostics drawer (Pre-Flight Audit)";
                        let btn_resp = ui
                            .add(egui::Button::selectable(
                                pf_active,
                                egui::RichText::new(pf_label)
                                    .color(pf_col)
                                    .size(11.5)
                                    .strong(),
                            ))
                            .on_hover_text(tooltip);
                        let spin_resp = ui.spinner().on_hover_text(tooltip);
                        if btn_resp.clicked() || spin_resp.clicked() {
                            if pf_active {
                                self.diagnostics_open = false;
                            } else {
                                self.diagnostics_open = true;
                                self.diagnostics_tab = DiagnosticsTab::PreFlight;
                            }
                        }
                    } else if let Some(report) = &self.preflight_report {
                        ui.separator();
                        let pf_active = self.diagnostics_open
                            && self.diagnostics_tab == DiagnosticsTab::PreFlight;
                        if show_preflight_status_pill(
                            ui,
                            report,
                            pf_active,
                            netlist_progress.as_deref(),
                        )
                        .clicked()
                        {
                            if pf_active {
                                self.diagnostics_open = false;
                            } else {
                                self.diagnostics_open = true;
                                self.diagnostics_tab = DiagnosticsTab::PreFlight;
                            }
                        }
                        if netlist_progress.is_some() {
                            ui.spinner();
                        }
                    } else if let Some(label) = &netlist_progress {
                        ui.separator();
                        ui.weak(label);
                        ui.spinner();
                    }
                    if self.config.viewport.show_fps {
                        ui.separator();
                        let fps = (1000.0 / self.smoothed_frame_ms.max(0.1)).min(999.0);
                        ui.weak(format!("{fps:.0} FPS ({:.1} ms)", self.smoothed_frame_ms));
                    }
                });
            });
        });
    }
}
