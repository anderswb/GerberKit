//! Modal dialogs: Keyboard Shortcuts, First-Run Welcome, and About GerberKit.

use crate::config::{PanMode, UserConfig};
use crate::icons::app_logo;

use super::GerberKitApp;

impl GerberKitApp {
    pub(super) fn show_shortcuts_modal(&mut self, ctx: &egui::Context) {
        if !self.shortcuts_modal_open {
            return;
        }
        let kb = self.config.keybindings.clone();
        let mut open = self.shortcuts_modal_open;
        egui::Window::new("Keyboard Shortcuts")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                egui::Grid::new("shortcuts_grid")
                    .num_columns(2)
                    .spacing([24.0, 6.0])
                    .striped(true)
                    .show(ui, |ui| {
                        let rows: &[(&str, &str)] = &[
                            ("Import Files / Archive", "Ctrl+O"),
                            ("Import Folder", "Ctrl+Shift+O"),
                            ("Reload Board", "Ctrl+R / F5"),
                            ("Close Board", "Ctrl+W"),
                            ("Find / Jump to...", &kb.search),
                            ("Command Palette", &kb.command_palette),
                            ("Copy Cursor Coordinates", "Ctrl+Shift+C"),
                            ("Copy Selected Feature", "Ctrl+C"),
                            ("Open Settings", "Ctrl+,"),
                            ("Fit Board to View", &kb.fit_view),
                            ("Zoom In / Out", "+ / -"),
                            ("Flip View (Top / Bottom)", &kb.flip_view),
                            ("Toggle Realistic 2D / X-Ray", "R"),
                            ("Toggle Grid", &kb.toggle_grid),
                            ("Toggle Ruler (P2P)", &kb.ruler_toggle),
                            ("Cycle Ruler Mode (P2P / Edge Gap)", &kb.ruler_cycle_mode),
                            ("Cycle Overlapping Hits", &format!("{} / {}", kb.cycle_overlap_next, kb.cycle_overlap_prev)),
                            ("Toggle Layer 1–9", "1 – 9"),
                            ("Toggle Left Drawer", "Ctrl+B"),
                            ("Toggle Diagnostics", "Ctrl+J"),
                            ("Clear Selection / Close Popup", &kb.cancel),
                            (
                                "Pan Canvas",
                                match self.config.viewport.pan_mode {
                                    PanMode::CameraRoam => "Hold Middle Mouse (Camera Roam)",
                                    PanMode::CanvasDrag => "Middle Mouse Drag (Canvas Drag)",
                                },
                            ),
                        ];
                        for &(action, keys) in rows {
                            ui.label(action);
                            ui.monospace(keys);
                            ui.end_row();
                        }
                    });
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.weak("Customize shortcuts and mouse controls in Settings.");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Open Settings...").clicked() {
                            self.settings_dialog.open = true;
                        }
                    });
                });
            });
        self.shortcuts_modal_open = open;
    }

    pub(super) fn show_welcome_modal(&mut self, ctx: &egui::Context) {
        if !self.welcome_modal_open {
            return;
        }
        let mut open = self.welcome_modal_open;
        let mut ok_clicked = false;
        egui::Window::new("Welcome to GerberKit")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .fixed_size(egui::vec2(460.0, 0.0))
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.add(app_logo(64.0));
                    ui.add_space(8.0);
                    ui.vertical(|ui| {
                        ui.label(egui::RichText::new("GerberKit").size(22.0).strong());
                        ui.label(format!(
                            "Version {} · A. Brandt Consult",
                            env!("CARGO_PKG_VERSION")
                        ));
                        ui.weak("Developed by Anders Brandt");
                    });
                });

                ui.add_space(6.0);
                ui.separator();
                ui.add_space(4.0);

                ui.label(
                    "Native Rust + wgpu PCB CAM viewer, inspector, and verification workbench \
                     for Gerber, Excellon/XNC, and IPC-D-356 manufacturing packages.",
                );

                ui.add_space(8.0);
                egui::Frame::group(ui.style())
                    .inner_margin(egui::Margin::same(10))
                    .show(ui, |ui| {
                        ui.strong("Notice & Disclaimer");
                        ui.add_space(3.0);
                        ui.label(
                            egui::RichText::new(
                                "This software is provided free of charge as open-source software \
                                 (AGPL-3.0) and is provided \"AS IS\", without warranty \
                                 of any kind, express or implied, including but not limited to \
                                 warranties of merchantability, fitness for a particular purpose, \
                                 or non-infringement. Always verify critical manufacturing files \
                                 against your PCB fabricator's final engineering review.",
                            )
                            .small(),
                        );
                    });

                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    ui.checkbox(&mut self.welcome_dont_show_again, "Don't show this again");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add(egui::Button::new("OK").min_size(egui::vec2(88.0, 26.0)))
                            .clicked()
                        {
                            ok_clicked = true;
                        }
                    });
                });
            });

        if ok_clicked || !open {
            self.dismiss_welcome_modal();
        }
    }

    pub(super) fn show_about_modal(&mut self, ctx: &egui::Context) {
        if !self.about_modal_open {
            return;
        }
        let mut open = self.about_modal_open;
        egui::Window::new("About GerberKit")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.add(app_logo(56.0));
                    ui.add_space(8.0);
                    ui.vertical(|ui| {
                        ui.label(egui::RichText::new("GerberKit").size(20.0).strong());
                        ui.weak(format!(
                            "Version {} · A. Brandt Consult",
                            env!("CARGO_PKG_VERSION")
                        ));
                    });
                });
                ui.add_space(6.0);
                ui.label("Native Rust + wgpu PCB CAM viewer, inspector, and verification workbench.");
                ui.separator();
                egui::Grid::new("about_gpu_grid")
                    .num_columns(2)
                    .spacing([16.0, 4.0])
                    .show(ui, |ui| {
                        ui.weak("Author:");
                        ui.label("Anders Brandt");
                        ui.end_row();

                        ui.weak("Publisher:");
                        ui.label("A. Brandt Consult");
                        ui.end_row();

                        ui.weak("License:");
                        ui.label("AGPL-3.0");
                        ui.end_row();

                        if let Some(info) = &self.gpu_info {
                            ui.weak("GPU Adapter:");
                            ui.monospace(&info.name);
                            ui.end_row();

                            ui.weak("Backend:");
                            ui.monospace(format!("{:?} ({:?})", info.backend, info.device_type));
                            ui.end_row();

                            if !info.driver.is_empty() {
                                ui.weak("Driver:");
                                ui.monospace(format!("{} {}", info.driver, info.driver_info));
                                ui.end_row();
                            }
                        } else {
                            ui.weak("GPU Adapter:");
                            ui.monospace("Unavailable");
                            ui.end_row();
                        }
                        if let Some(cfg_path) = UserConfig::config_path() {
                            ui.weak("Config:");
                            ui.monospace(cfg_path.display().to_string());
                            ui.end_row();
                        }
                        ui.weak("Icons:");
                        ui.label("Lucide Icons (ISC License; Feather portions MIT)");
                        ui.end_row();
                    });
            });
        self.about_modal_open = open;
    }
}
