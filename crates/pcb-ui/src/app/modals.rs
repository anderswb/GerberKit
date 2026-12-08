//! Modal dialogs: Keyboard Shortcuts, First-Run Welcome, and About GerberKit.

use crate::config::{InputDeviceMode, PanMode, UserConfig};
use crate::icons::app_logo;

use super::GerberKitApp;

fn centered_viewport_builder(
    ctx: &egui::Context,
    title: &str,
    size: [f32; 2],
    resizable: bool,
) -> egui::ViewportBuilder {
    let mut builder = egui::ViewportBuilder::default()
        .with_title(title)
        .with_inner_size(size)
        .with_resizable(resizable);
    if !resizable {
        builder = builder
            .with_maximize_button(false)
            .with_minimize_button(false);
    }
    if let Some(outer) = ctx.input(|i| i.viewport().outer_rect) {
        let pos = egui::pos2(
            outer.center().x - size[0] * 0.5,
            outer.center().y - size[1] * 0.5,
        );
        builder = builder.with_position(pos);
    }
    builder
}

impl GerberKitApp {
    pub(super) fn show_shortcuts_modal(&mut self, ctx: &egui::Context) {
        if !self.shortcuts_modal_open {
            return;
        }
        let kb = self.config.keybindings.clone();
        let mut open = self.shortcuts_modal_open;
        let mut open_settings = false;
        let pan_mode = self.config.viewport.pan_mode;
        let input_device = self.config.viewport.input_device;
        let right_drag_pan = self.config.viewport.right_drag_pan;
        let roam_hold_label = format!("Hold {} (Camera Roam)", kb.roam_hold);
        let overlap_label = format!("{} / {}", kb.cycle_overlap_next, kb.cycle_overlap_prev);
        let zoom_label = match input_device {
            InputDeviceMode::Mouse => "+ / - / Scroll / Pinch",
            InputDeviceMode::Trackpad => "+ / - / Pinch / Ctrl+Scroll",
        };
        let pan_mouse_label = match pan_mode {
            PanMode::CameraRoam => "Hold Middle Mouse (Camera Roam)",
            PanMode::CanvasDrag => "Middle Mouse Drag (Canvas Drag)",
        };
        let pan_alt_label = match (input_device, right_drag_pan) {
            (InputDeviceMode::Trackpad, true) => "2-Finger Scroll / Right-Drag",
            (InputDeviceMode::Trackpad, false) => "2-Finger Scroll",
            (InputDeviceMode::Mouse, true) => "Right-Drag",
            (InputDeviceMode::Mouse, false) => "Disabled (enable in Settings)",
        };

        let mut render_contents = |ui: &mut egui::Ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                egui::Grid::new("shortcuts_grid")
                    .num_columns(2)
                    .spacing([24.0, 6.0])
                    .striped(true)
                    .show(ui, |ui| {
                        let rows: &[(&str, &str)] = &[
                            ("Import...", "Ctrl+O"),
                            ("Reload Board", "Ctrl+R / F5"),
                            ("Close Board", "Ctrl+W"),
                            ("Find / Jump to...", &kb.search),
                            ("Command Palette", &kb.command_palette),
                            ("Copy Cursor Coordinates", "Ctrl+Shift+C"),
                            ("Copy Selected Feature", "Ctrl+C"),
                            ("Open Settings", "Ctrl+,"),
                            ("Fit Board to View", &kb.fit_view),
                            ("Zoom In / Out (at cursor)", zoom_label),
                            ("Flip View (Top / Bottom)", &kb.flip_view),
                            ("Toggle Realistic 2D / X-Ray", &kb.toggle_realistic),
                            ("Toggle Grid", &kb.toggle_grid),
                            ("Toggle Ruler (P2P)", &kb.ruler_toggle),
                            ("Cycle Ruler Mode (P2P / Edge Gap)", &kb.ruler_cycle_mode),
                            ("Cycle Overlapping Hits", &overlap_label),
                            ("Toggle Layer 1–9", "1 – 9"),
                            ("Toggle Left Drawer", "Ctrl+B"),
                            ("Toggle Diagnostics", "Ctrl+J"),
                            ("Clear Selection / Close Popup", &kb.cancel),
                            ("Pan Canvas (Middle Button)", pan_mouse_label),
                            ("Pan Canvas (Roam Key)", &roam_hold_label),
                            ("Pan Canvas (Trackpad / Right-Drag)", pan_alt_label),
                            ("Pan Canvas (Keyboard)", "Arrow Keys (Shift = Fast)"),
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
                            open_settings = true;
                        }
                    });
                });
            });
        };

        ctx.show_viewport_immediate(
            egui::ViewportId::from_hash_of("gerberkit_shortcuts_viewport"),
            centered_viewport_builder(ctx, "Keyboard Shortcuts", [480.0, 560.0], true),
            |ui, class| {
                if class == egui::ViewportClass::Immediate {
                    if ui.ctx().input(|i| i.viewport().close_requested()) {
                        open = false;
                    }
                    egui::CentralPanel::default().show(ui, &mut render_contents);
                } else {
                    egui::Window::new("Keyboard Shortcuts")
                        .open(&mut open)
                        .collapsible(false)
                        .resizable(true)
                        .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
                        .default_width(480.0)
                        .show(ui.ctx(), &mut render_contents);
                }
            },
        );
        if open_settings {
            self.settings_dialog.open = true;
        }
        self.shortcuts_modal_open = open;
    }

    pub(super) fn show_welcome_modal(&mut self, ctx: &egui::Context) {
        if !self.welcome_modal_open {
            return;
        }
        let mut ok_clicked = false;

        egui::Modal::new(egui::Id::unique("gerberkit_welcome_modal")).show(ctx, |ui| {
            ui.set_width(460.0);

            ui.horizontal(|ui| {
                ui.add(app_logo(64.0));
                ui.add_space(8.0);
                ui.vertical(|ui| {
                    ui.label(egui::RichText::new("GerberKit").size(22.0).strong());
                    ui.label(format!("Version {}", env!("CARGO_PKG_VERSION")));
                    ui.weak("Developed by Anders Brandt");
                });
            });

            ui.add_space(8.0);
            ui.separator();
            ui.add_space(8.0);

            egui::Frame::group(ui.style())
                .inner_margin(egui::Margin::same(12))
                .show(ui, |ui| {
                    ui.label(
                        egui::RichText::new("Notice & Disclaimer")
                            .size(15.0)
                            .strong(),
                    );
                    ui.add_space(5.0);
                    ui.label(
                        egui::RichText::new(
                            "This software is provided free of charge as open-source software \
                             (AGPL-3.0) and is provided \"AS IS\", without warranty \
                             of any kind, express or implied, including but not limited to \
                             warranties of merchantability, fitness for a particular purpose, \
                             or non-infringement. Always verify critical manufacturing files \
                             against your PCB fabricator's final engineering review.",
                        )
                        .size(14.0),
                    );
                });

            ui.add_space(12.0);
            ui.horizontal(|ui| {
                let mut dont_show = !self.config.show_welcome_on_startup;
                if ui
                    .checkbox(&mut dont_show, "Don't show this again")
                    .changed()
                {
                    self.config.show_welcome_on_startup = !dont_show;
                    if let Err(err) = self.config.save() {
                        tracing::warn!("Failed to save welcome screen preference: {err}");
                    }
                }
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

        if ok_clicked {
            self.welcome_modal_open = false;
        }
    }

    pub(super) fn show_about_modal(&mut self, ctx: &egui::Context) {
        if !self.about_modal_open {
            return;
        }
        let mut close_clicked = false;

        let modal = egui::Modal::new(egui::Id::unique("gerberkit_about_modal")).show(ctx, |ui| {
            ui.set_min_width(440.0);

            ui.horizontal(|ui| {
                ui.add(app_logo(56.0));
                ui.add_space(8.0);
                ui.vertical(|ui| {
                    ui.label(egui::RichText::new("GerberKit").size(20.0).strong());
                    ui.weak(format!(
                        "Version {} · Anders Brandt",
                        env!("CARGO_PKG_VERSION")
                    ));
                });
            });
            ui.add_space(6.0);
            ui.separator();
            ui.add_space(4.0);
            egui::Grid::new("about_gpu_grid")
                .num_columns(2)
                .spacing([16.0, 4.0])
                .show(ui, |ui| {
                    ui.weak("Author:");
                    ui.label("Anders Brandt");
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

            ui.add_space(12.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add(egui::Button::new("Close").min_size(egui::vec2(88.0, 26.0)))
                    .clicked()
                {
                    close_clicked = true;
                }
            });
        });

        if close_clicked || modal.should_close() {
            self.about_modal_open = false;
        }
    }
}
