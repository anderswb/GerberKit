//! Bottom status bar (coordinates, units, input mode, render mode, zoom, diagnostics, FPS).

use std::time::Duration;

use egui::Color32;
use pcb_render::RenderMode;

use crate::config::{DisplayUnit, InputDeviceMode};
use crate::icons::{Icon, icon_text_button};
use crate::panels::{DiagnosticsTab, show_preflight_status_pill};

use super::GerberKitApp;

impl GerberKitApp {
    pub(super) fn show_status_bar(&mut self, ui: &mut egui::Ui) {
        egui::Panel::bottom("status_bar").show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.monospace(self.config.units.format_xy(self.cursor_world_nm));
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
                ui.monospace(format!("{:.2} µm/px", self.camera.nm_per_pixel / 1000.0));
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
                        format!("Diagnostics ({count})"),
                        self.diagnostics_open
                            && self.diagnostics_tab == DiagnosticsTab::ParseWarnings,
                    )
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
                    if let Some(report) = &self.preflight_report {
                        let pf_active = self.diagnostics_open
                            && self.diagnostics_tab == DiagnosticsTab::PreFlight;
                        if show_preflight_status_pill(ui, report, pf_active).clicked() {
                            if pf_active {
                                self.diagnostics_open = false;
                            } else {
                                self.diagnostics_open = true;
                                self.diagnostics_tab = DiagnosticsTab::PreFlight;
                            }
                        }
                    }
                    ui.separator();
                    let fps = (1000.0 / self.smoothed_frame_ms.max(0.1)).min(999.0);
                    ui.weak(format!("{fps:.0} FPS ({:.1} ms)", self.smoothed_frame_ms));
                });
            });
        });
    }
}
