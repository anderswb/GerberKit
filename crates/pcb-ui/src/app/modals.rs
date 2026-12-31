//! Modal dialogs: Keyboard Shortcuts, First-Run Welcome, First-Run Theme Selection, and About GerberKit.

use crate::config::{InputDeviceMode, PanMode, ThemeMode, UserConfig};
use crate::icons::app_logo;
use crate::widgets::{
    FONT_SIZE_BODY, FONT_SIZE_HERO, app_modal, centered_tool_viewport_builder,
    paint_scroll_bottom_fade, primary_button, secondary_text_color,
};

use super::GerberKitApp;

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
        let palette_label = format!("{} / {} / /", kb.command_palette, kb.search);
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
            let bg = ui.visuals().panel_fill;
            let scroll_out = egui::ScrollArea::vertical()
                .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
                .show(ui, |ui| {
                    let sections: &[(&str, &[(&str, &str)])] = &[
                        (
                            "File & Project",
                            &[
                                ("Import...", "Ctrl+O"),
                                ("Open Project...", "Ctrl+Shift+O"),
                                ("Save Project", &kb.save_session),
                                ("Save Project As...", "Ctrl+Shift+S"),
                                ("Export Image (PNG)...", "Ctrl+Shift+E"),
                                ("Reload Board", "Ctrl+R"),
                                ("Reload Active Layer", "F5"),
                                ("Close Board", "Ctrl+W"),
                                ("Exit", "Ctrl+Q"),
                                ("Open Settings", "Ctrl+,"),
                                ("Keyboard Shortcuts", "F1"),
                            ],
                        ),
                        (
                            "Navigation",
                            &[
                                ("Fit Board to View", &kb.fit_view),
                                ("Zoom In / Out (at cursor)", zoom_label),
                                ("Flip View (Top / Bottom)", &kb.flip_view),
                                ("Pan Canvas (Middle Button)", pan_mouse_label),
                                ("Pan Canvas (Roam Key)", &roam_hold_label),
                                ("Pan Canvas (Trackpad / Right-Drag)", pan_alt_label),
                                ("Pan Canvas (Keyboard)", "Arrow Keys (Shift = Fast)"),
                            ],
                        ),
                        (
                            "Inspection & Measure",
                            &[
                                ("Command Palette / Find", &palette_label),
                                ("Copy Cursor Coordinates", "Ctrl+Shift+C"),
                                ("Copy Selected Feature", "Ctrl+C"),
                                ("Toggle Ruler (P2P)", &kb.ruler_toggle),
                                ("Cycle Ruler Mode (P2P / Edge Gap)", &kb.ruler_cycle_mode),
                                ("Cycle Overlapping Hits", &overlap_label),
                                ("Clear Selection / Cancel", &kb.cancel),
                            ],
                        ),
                        (
                            "Layers, Panels & DRC",
                            &[
                                ("Toggle Layer 1–9", "1 – 9"),
                                ("Edit Stackup & Formats...", "Ctrl+Shift+I"),
                                ("Toggle Realistic 2D / X-Ray", &kb.toggle_realistic),
                                ("Toggle Grid", &kb.toggle_grid),
                                ("Run DRC", "Ctrl+Shift+D"),
                                ("Toggle Left Drawer", "Ctrl+B"),
                                ("Toggle Diagnostics Drawer", "Ctrl+J"),
                            ],
                        ),
                        (
                            "Revision Diff",
                            &[
                                ("Next / Previous Change", "N / P"),
                                ("Blink Old / New", "Space"),
                                ("Toggle Added / Removed / Unchanged", "1 / 2 / 3"),
                            ],
                        ),
                    ];
                    for (si, &(heading, rows)) in sections.iter().enumerate() {
                        if si > 0 {
                            ui.add_space(10.0);
                        }
                        ui.strong(heading);
                        ui.add_space(2.0);
                        egui::Grid::new(format!("shortcuts_grid_{si}"))
                            .num_columns(2)
                            .spacing([24.0, 5.0])
                            .striped(true)
                            .show(ui, |ui| {
                                for &(action, keys) in rows {
                                    ui.label(action);
                                    ui.monospace(keys);
                                    ui.end_row();
                                }
                            });
                    }
                    ui.add_space(10.0);
                    let sec_col = secondary_text_color(ui.visuals().dark_mode);
                    ui.horizontal(|ui| {
                        ui.colored_label(
                            sec_col,
                            "Customize shortcuts and mouse controls in Settings.",
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.button("Open Settings...").clicked() {
                                open_settings = true;
                            }
                        });
                    });
                });
            paint_scroll_bottom_fade(ui, &scroll_out, bg);
        };

        ctx.show_viewport_immediate(
            egui::ViewportId::from_hash_of("gerberkit_shortcuts_viewport"),
            centered_tool_viewport_builder(
                ctx,
                "Keyboard Shortcuts",
                [480.0, 560.0],
                Some([400.0, 360.0]),
                true,
            ),
            |ui, _class| {
                if ui.ctx().input(|i| i.viewport().close_requested()) {
                    open = false;
                }
                if !ui.ctx().egui_wants_keyboard_input()
                    && ui.ctx().input(|i| i.key_pressed(egui::Key::Escape))
                {
                    open = false;
                }
                egui::CentralPanel::default().show(ui, &mut render_contents);
            },
        );
        if open_settings {
            open = false;
            self.settings_dialog.open = true;
            self.settings_dialog.category = crate::settings_dialog::SettingsCategory::Keybindings;
        }
        self.shortcuts_modal_open = open;
    }

    pub(super) fn show_welcome_modal(&mut self, ctx: &egui::Context) {
        if !self.welcome_modal_open {
            return;
        }
        let mut ok_clicked = false;
        let mut open_sample_clicked = false;

        app_modal(ctx, egui::Id::unique("gerberkit_welcome_modal")).show(ctx, |ui| {
            ui.set_width(480.0);
            let sec_col = secondary_text_color(ui.visuals().dark_mode);

            ui.horizontal(|ui| {
                ui.add(app_logo(58.0));
                ui.add_space(8.0);
                ui.vertical(|ui| {
                    ui.label(egui::RichText::new("GerberKit").size(22.0).strong());
                    ui.label(format!("Version {}", env!("CARGO_PKG_VERSION")));
                    ui.colored_label(
                        sec_col,
                        "High-speed CAM Viewer & Revision Diff · Anders Brandt",
                    );
                });
            });

            ui.add_space(8.0);
            ui.separator();
            ui.add_space(8.0);

            // Compact 3-step quick start (JR-01)
            egui::Frame::group(ui.style())
                .inner_margin(egui::Margin::same(10))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(egui::RichText::new("Quick Start").size(14.0).strong());
                    ui.add_space(4.0);
                    ui.label("1. Import Gerbers & Drills — drag a .zip/folder or press Ctrl+O");
                    ui.label(
                        "2. Check Pre-Flight — verify stackup, drill spans, and board outline",
                    );
                    ui.label(
                        "3. Compare Revisions — click Compare to inspect exact vector XOR diffs",
                    );
                });

            ui.add_space(8.0);

            // Collapsible legal notice (JR-01)
            egui::CollapsingHeader::new("Notice & Disclaimer")
                .default_open(false)
                .show(ui, |ui| {
                    ui.label(
                        egui::RichText::new(
                            "This software is provided free of charge as open-source software \
                             (AGPL-3.0) and is provided \"AS IS\", without warranty \
                             of any kind, express or implied, including but not limited to \
                             warranties of merchantability, fitness for a particular purpose, \
                             or non-infringement. Always verify critical manufacturing files \
                             against your PCB fabricator's final engineering review.",
                        )
                        .size(12.5),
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
                    if primary_button(ui, "Get Started").clicked() {
                        ok_clicked = true;
                    }
                    if ui
                        .button("Open Sample Board")
                        .on_hover_text("Load a built-in minimal 2-layer demo board")
                        .clicked()
                    {
                        open_sample_clicked = true;
                    }
                });
            });
        });

        if open_sample_clicked || ok_clicked {
            self.welcome_modal_open = false;
            if !self.config.theme_prompt_completed {
                self.theme_prompt_selection = ThemeMode::Dark;
                self.theme_prompt_modal_open = true;
            }
            if open_sample_clicked {
                self.open_sample_board(ctx.clone());
            }
        }
    }

    pub(super) fn show_theme_prompt_modal(&mut self, ctx: &egui::Context) {
        if !self.theme_prompt_modal_open {
            return;
        }
        let mut save_clicked = false;
        let mut selection_changed = false;

        app_modal(ctx, egui::Id::unique("gerberkit_theme_prompt_modal")).show(ctx, |ui| {
            ui.set_width(380.0);
            let sec_col = secondary_text_color(ui.visuals().dark_mode);

            ui.label(
                egui::RichText::new("Choose Your Theme")
                    .size(FONT_SIZE_HERO)
                    .strong(),
            );
            ui.add_space(4.0);
            ui.label(
                egui::RichText::new(
                    "Select how GerberKit should look. You can change this anytime in Settings.",
                )
                .size(FONT_SIZE_BODY)
                .color(sec_col),
            );

            ui.add_space(8.0);
            ui.separator();
            ui.add_space(8.0);

            ui.scope(|ui| {
                ui.spacing_mut().item_spacing.y = 8.0;
                if ui
                    .radio_value(
                        &mut self.theme_prompt_selection,
                        ThemeMode::Dark,
                        "Dark (Recommended)",
                    )
                    .changed()
                {
                    selection_changed = true;
                }
                if ui
                    .radio_value(&mut self.theme_prompt_selection, ThemeMode::Light, "Light")
                    .changed()
                {
                    selection_changed = true;
                }
                if ui
                    .radio_value(
                        &mut self.theme_prompt_selection,
                        ThemeMode::System,
                        "System",
                    )
                    .on_hover_text("Follow your operating system theme")
                    .changed()
                {
                    selection_changed = true;
                }
            });

            ui.add_space(12.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if primary_button(ui, "Save").clicked() {
                    save_clicked = true;
                }
            });
        });

        if selection_changed {
            crate::widgets::apply_theme(ctx, self.theme_prompt_selection);
        }
        if save_clicked {
            self.config.theme_prompt_completed = true;
            self.apply_theme_visuals(ctx, self.theme_prompt_selection);
            if let Err(err) = self.config.save() {
                tracing::warn!("Failed to save theme preference: {err}");
            }
            self.theme_prompt_modal_open = false;
        }
    }

    pub(super) fn show_about_modal(&mut self, ctx: &egui::Context) {
        if !self.about_modal_open {
            return;
        }
        let mut close_clicked = false;

        let modal = app_modal(ctx, egui::Id::unique("gerberkit_about_modal")).show(ctx, |ui| {
            ui.set_min_width(440.0);
            let sec_col = secondary_text_color(ui.visuals().dark_mode);

            ui.horizontal(|ui| {
                ui.add(app_logo(56.0));
                ui.add_space(8.0);
                ui.vertical(|ui| {
                    ui.label(egui::RichText::new("GerberKit").size(20.0).strong());
                    ui.colored_label(
                        sec_col,
                        format!("Version {} · Anders Brandt", env!("CARGO_PKG_VERSION")),
                    );
                });
            });
            ui.add_space(6.0);
            ui.separator();
            ui.add_space(4.0);
            egui::Grid::new("about_gpu_grid")
                .num_columns(2)
                .spacing([16.0, 4.0])
                .show(ui, |ui| {
                    ui.colored_label(sec_col, "Author:");
                    ui.label("Anders Brandt");
                    ui.end_row();

                    ui.colored_label(sec_col, "License:");
                    ui.label("AGPL-3.0");
                    ui.end_row();

                    if let Some(info) = &self.gpu_info {
                        ui.colored_label(sec_col, "GPU Adapter:");
                        ui.monospace(&info.name);
                        ui.end_row();

                        ui.colored_label(sec_col, "Backend:");
                        ui.monospace(format!("{:?} ({:?})", info.backend, info.device_type));
                        ui.end_row();

                        if !info.driver.is_empty() {
                            ui.colored_label(sec_col, "Driver:");
                            ui.monospace(format!("{} {}", info.driver, info.driver_info));
                            ui.end_row();
                        }
                    } else {
                        ui.colored_label(sec_col, "GPU Adapter:");
                        ui.monospace("Unavailable");
                        ui.end_row();
                    }
                    if UserConfig::is_portable_mode() {
                        ui.colored_label(sec_col, "Mode:");
                        ui.label("Portable Mode");
                        ui.end_row();
                    }
                    if let Some(cfg_path) = UserConfig::config_path() {
                        ui.colored_label(sec_col, "Config:");
                        ui.monospace(cfg_path.display().to_string());
                        ui.end_row();
                    }
                    ui.colored_label(sec_col, "Icons:");
                    ui.label("Lucide Icons (ISC License; Feather portions MIT)");
                    ui.end_row();
                });

            ui.add_space(12.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if primary_button(ui, "OK").clicked() {
                    close_clicked = true;
                }
            });
        });

        if close_clicked || modal.should_close() {
            self.about_modal_open = false;
        }
    }
}
