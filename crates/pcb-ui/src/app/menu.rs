//! Classic top menu bar (`File | Edit | View | Layers | Tools | Help`).

use pcb_render::{DiffViewMode, RenderMode, SilkscreenColor, SolderMaskColor, SurfaceFinish};

use crate::config::{DisplayUnit, ThemeMode};
use crate::panels::{LayerPanelAction, LayerPreset};

use super::{GerberKitApp, LeftTab, RulerMode};

impl GerberKitApp {
    pub(super) fn show_menu_bar(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let has_board = self.board.is_some();
        let can_reload = !self.last_import_paths.is_empty() && self.pending_import.is_none();
        let has_selection = self.overlap_stack.get(self.overlap_index).is_some();
        let kb = self.config.keybindings.clone();

        egui::MenuBar::new().ui(ui, |ui| {
            // ── File ──────────────────────────────────────────────────────────────
            ui.menu_button("File", |ui| {
                if ui
                    .add(egui::Button::new("Import Files / Archive...").shortcut_text("Ctrl+O"))
                    .clicked()
                {
                    ui.close();
                    self.trigger_file_import();
                }
                if ui
                    .add(egui::Button::new("Import Folder...").shortcut_text("Ctrl+Shift+O"))
                    .clicked()
                {
                    ui.close();
                    self.trigger_folder_import();
                }
                if ui
                    .add_enabled(
                        has_board,
                        egui::Button::new("Compare Revisions (Files / Zip)..."),
                    )
                    .clicked()
                {
                    ui.close();
                    self.trigger_diff_import();
                }
                if ui
                    .add_enabled(
                        has_board,
                        egui::Button::new("Compare Revisions (Folder)..."),
                    )
                    .clicked()
                {
                    ui.close();
                    self.trigger_diff_folder_import();
                }

                let recent = self.config.recent_imports.clone();
                ui.menu_button("Open Recent", |ui| {
                    if recent.is_empty() {
                        ui.weak("No recent imports");
                    } else {
                        for entry in &recent {
                            let hover = entry
                                .paths
                                .first()
                                .map(|p| p.display().to_string())
                                .unwrap_or_default();
                            if ui.button(&entry.label).on_hover_text(hover).clicked() {
                                ui.close();
                                self.stage_import_paths(&entry.paths);
                            }
                        }
                        ui.separator();
                        if ui.button("Clear Recent").clicked() {
                            ui.close();
                            self.config.clear_recent();
                        }
                    }
                });

                ui.separator();
                if ui
                    .add_enabled(
                        can_reload,
                        egui::Button::new("Reload Board").shortcut_text("Ctrl+R"),
                    )
                    .clicked()
                {
                    ui.close();
                    self.reload_board(ctx.clone());
                }
                if ui
                    .add_enabled(
                        has_board,
                        egui::Button::new("Close Board").shortcut_text("Ctrl+W"),
                    )
                    .clicked()
                {
                    ui.close();
                    self.close_board();
                }

                ui.separator();
                if ui
                    .add(egui::Button::new("Exit").shortcut_text("Ctrl+Q"))
                    .clicked()
                {
                    ui.close();
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            });

            // ── Edit ──────────────────────────────────────────────────────────────
            ui.menu_button("Edit", |ui| {
                if ui
                    .add(egui::Button::new("Find / Jump to...").shortcut_text(&kb.search))
                    .clicked()
                {
                    ui.close();
                    self.palette_open = true;
                }
                if ui
                    .add(egui::Button::new("Command Palette...").shortcut_text(&kb.command_palette))
                    .clicked()
                {
                    ui.close();
                    self.palette_open = true;
                }

                ui.separator();
                if ui
                    .add_enabled(
                        has_board,
                        egui::Button::new("Copy Cursor Coordinates").shortcut_text("Ctrl+Shift+C"),
                    )
                    .clicked()
                {
                    ui.close();
                    self.copy_cursor_coords(ctx);
                }
                if ui
                    .add_enabled(
                        has_selection,
                        egui::Button::new("Copy Selected Feature Info").shortcut_text("Ctrl+C"),
                    )
                    .clicked()
                {
                    ui.close();
                    self.copy_selected_feature(ctx);
                }

                ui.separator();
                if ui
                    .add(egui::Button::new("Clear Selection & Tools").shortcut_text(&kb.cancel))
                    .clicked()
                {
                    ui.close();
                    self.clear_selection_and_tools();
                }

                ui.separator();
                if ui
                    .add(egui::Button::new("Settings...").shortcut_text("Ctrl+,"))
                    .clicked()
                {
                    ui.close();
                    self.settings_dialog.open = true;
                }
            });

            // ── View ──────────────────────────────────────────────────────────────
            ui.menu_button("View", |ui| {
                if ui
                    .add_enabled(
                        has_board,
                        egui::Button::new("Fit Board to View").shortcut_text(&kb.fit_view),
                    )
                    .clicked()
                {
                    ui.close();
                    self.fit_board_to_view();
                }
                if ui
                    .add_enabled(has_board, egui::Button::new("Zoom In").shortcut_text("+"))
                    .clicked()
                {
                    self.zoom_viewport(1.25);
                }
                if ui
                    .add_enabled(has_board, egui::Button::new("Zoom Out").shortcut_text("-"))
                    .clicked()
                {
                    self.zoom_viewport(1.0 / 1.25);
                }
                if ui
                    .checkbox(
                        &mut self.camera.flipped_x,
                        format!("Flip View (Top / Bottom)  [{}]", kb.flip_view),
                    )
                    .changed()
                {
                    ui.close();
                }

                ui.separator();
                if ui
                    .checkbox(
                        &mut self.config.viewport.show_grid,
                        format!("Show Grid  [{}]", kb.toggle_grid),
                    )
                    .changed()
                {
                    let _ = self.config.save();
                }
                ui.checkbox(&mut self.show_ipc356_overlay, "IPC-356 Test Points");
                ui.checkbox(&mut self.show_ipc356_ratsnest, "Selected Net Ratsnest");

                ui.menu_button("Units", |ui| {
                    if ui
                        .radio_value(
                            &mut self.config.units.primary,
                            DisplayUnit::Mm,
                            "Millimeters (mm)",
                        )
                        .clicked()
                    {
                        let _ = self.config.save();
                        ui.close();
                    }
                    if ui
                        .radio_value(
                            &mut self.config.units.primary,
                            DisplayUnit::Mil,
                            "Mils (mil)",
                        )
                        .clicked()
                    {
                        let _ = self.config.save();
                        ui.close();
                    }
                });

                ui.menu_button("Theme", |ui| {
                    for (mode, label) in [
                        (ThemeMode::Dark, "Dark"),
                        (ThemeMode::Light, "Light"),
                        (ThemeMode::System, "System"),
                    ] {
                        if ui
                            .radio(self.config.appearance.theme == mode, label)
                            .clicked()
                        {
                            self.apply_theme(ctx, mode);
                            ui.close();
                        }
                    }
                });

                if let Some(session) = &mut self.diff_session {
                    let mut exit_diff = false;
                    let mut swap_revs = false;
                    ui.menu_button("Diff Mode", |ui| {
                        for &mode in DiffViewMode::ALL {
                            if ui
                                .radio(session.global_mode == mode, mode.label())
                                .clicked()
                            {
                                session.global_mode = mode;
                                session.auto_blink_hz = None;
                                session.style.blink_override = None;
                                ui.close();
                            }
                        }
                        ui.separator();
                        if ui.button("Swap Old ↔ New").clicked() {
                            swap_revs = true;
                            ui.close();
                        }
                        if ui.button("Exit Diff Mode").clicked() {
                            exit_diff = true;
                            ui.close();
                        }
                    });
                    if swap_revs {
                        self.swap_diff_revisions(ctx.clone());
                    } else if exit_diff {
                        self.exit_diff_mode();
                    }
                }

                ui.menu_button("Render Mode", |ui| {
                    if ui
                        .radio(self.render_mode == RenderMode::CamXRay, "CAM X-Ray")
                        .clicked()
                    {
                        self.render_mode = RenderMode::CamXRay;
                        ui.close();
                    }
                    if ui
                        .radio(
                            self.render_mode == RenderMode::Realistic2D,
                            "Realistic 2D PCB  [R]",
                        )
                        .clicked()
                    {
                        self.render_mode = RenderMode::Realistic2D;
                        ui.close();
                    }
                });

                ui.menu_button("Board Appearance", |ui| {
                    ui.menu_button("Solder Mask", |ui| {
                        if ui
                            .radio(self.realistic_style.mask_color.is_none(), "Auto (.gbrjob)")
                            .clicked()
                        {
                            self.realistic_style.mask_color = None;
                            ui.close();
                        }
                        ui.separator();
                        for &color in SolderMaskColor::ALL {
                            if ui
                                .radio(
                                    self.realistic_style.mask_color == Some(color),
                                    color.label(),
                                )
                                .clicked()
                            {
                                self.realistic_style.mask_color = Some(color);
                                ui.close();
                            }
                        }
                    });
                    ui.menu_button("Surface Finish", |ui| {
                        if ui
                            .radio(
                                self.realistic_style.surface_finish.is_none(),
                                "Auto (.gbrjob)",
                            )
                            .clicked()
                        {
                            self.realistic_style.surface_finish = None;
                            ui.close();
                        }
                        ui.separator();
                        for &finish in SurfaceFinish::ALL {
                            if ui
                                .radio(
                                    self.realistic_style.surface_finish == Some(finish),
                                    finish.label(),
                                )
                                .clicked()
                            {
                                self.realistic_style.surface_finish = Some(finish);
                                ui.close();
                            }
                        }
                    });
                    ui.menu_button("Silkscreen Ink", |ui| {
                        for &silk in SilkscreenColor::ALL {
                            if ui
                                .radio(self.realistic_style.silkscreen_color == silk, silk.label())
                                .clicked()
                            {
                                self.realistic_style.silkscreen_color = silk;
                                ui.close();
                            }
                        }
                    });
                });

                ui.separator();
                ui.checkbox(&mut self.show_toolbar, "Toolbar");
                ui.checkbox(&mut self.left_drawer_open, "Left Drawer  [Ctrl+B]");
                ui.checkbox(&mut self.inspector_open, "Inspector Panel");
                ui.checkbox(&mut self.diagnostics_open, "Diagnostics Drawer  [Ctrl+J]");
            });

            // ── Layers ────────────────────────────────────────────────────────────
            ui.menu_button("Layers", |ui| {
                for (label, preset) in [
                    ("Top Side", LayerPreset::Top),
                    ("Bottom Side", LayerPreset::Bottom),
                    ("Copper Only", LayerPreset::Copper),
                    ("Drills Only", LayerPreset::Drills),
                ] {
                    if ui
                        .add_enabled(has_board, egui::Button::new(label))
                        .clicked()
                    {
                        ui.close();
                        self.apply_layer_actions(vec![LayerPanelAction::Preset(preset)]);
                    }
                }

                ui.separator();
                if ui
                    .add_enabled(has_board, egui::Button::new("Show All Layers"))
                    .clicked()
                {
                    ui.close();
                    self.apply_layer_actions(vec![LayerPanelAction::Preset(LayerPreset::All)]);
                }
                if ui
                    .add_enabled(has_board, egui::Button::new("Hide All Layers"))
                    .clicked()
                {
                    ui.close();
                    self.apply_layer_actions(vec![LayerPanelAction::Preset(LayerPreset::Off)]);
                }
                if ui
                    .add_enabled(
                        self.solo_layer.is_some(),
                        egui::Button::new("Exit Solo Mode"),
                    )
                    .clicked()
                {
                    ui.close();
                    self.exit_solo_mode();
                }

                ui.separator();
                if ui
                    .add_enabled(has_board, egui::Button::new("Expand All Details"))
                    .clicked()
                {
                    ui.close();
                    self.set_all_layers_expanded(true);
                }
                if ui
                    .add_enabled(has_board, egui::Button::new("Collapse All Details"))
                    .clicked()
                {
                    ui.close();
                    self.set_all_layers_expanded(false);
                }
            });

            // ── Tools ─────────────────────────────────────────────────────────────
            ui.menu_button("Tools", |ui| {
                if ui
                    .radio(
                        self.ruler_mode == RulerMode::Off,
                        format!("Select / Inspect  [{}]", kb.cancel),
                    )
                    .clicked()
                {
                    ui.close();
                    self.set_ruler_mode(RulerMode::Off);
                }
                if ui
                    .radio(
                        self.ruler_mode == RulerMode::PointToPoint,
                        format!("Measure: Point-to-Point  [{}]", kb.ruler_toggle),
                    )
                    .clicked()
                {
                    ui.close();
                    self.set_ruler_mode(RulerMode::PointToPoint);
                }
                if ui
                    .radio(
                        self.ruler_mode == RulerMode::MinEdgeGap,
                        format!("Measure: Min Edge Gap  [{}]", kb.ruler_cycle_mode),
                    )
                    .clicked()
                {
                    ui.close();
                    self.set_ruler_mode(RulerMode::MinEdgeGap);
                }

                ui.separator();
                if ui.button("Drills").clicked() {
                    ui.close();
                    self.left_tab = LeftTab::Drills;
                    self.left_drawer_open = true;
                }
                if ui.button("Apertures").clicked() {
                    ui.close();
                    self.left_tab = LeftTab::Apertures;
                    self.left_drawer_open = true;
                }
                ui.separator();
                if ui
                    .add_enabled(has_board, egui::Button::new("Gerber Diff..."))
                    .clicked()
                {
                    ui.close();
                    self.trigger_diff_import();
                }
            });

            // ── Help ──────────────────────────────────────────────────────────────
            ui.menu_button("Help", |ui| {
                if ui
                    .add(egui::Button::new("Keyboard Shortcuts...").shortcut_text("F1"))
                    .clicked()
                {
                    ui.close();
                    self.shortcuts_modal_open = true;
                }
                if ui
                    .add(
                        egui::Button::new(format!(
                            "Parse Warnings & Diagnostics ({})",
                            self.warning_count()
                        ))
                        .shortcut_text("Ctrl+J"),
                    )
                    .clicked()
                {
                    ui.close();
                    self.diagnostics_open = true;
                }
                if ui.button("Open Config Folder").clicked() {
                    ui.close();
                    self.open_config_folder();
                }

                ui.separator();
                if ui.button("Welcome Screen").clicked() {
                    ui.close();
                    self.welcome_modal_open = true;
                }
                if ui.button("About GerberKit").clicked() {
                    ui.close();
                    self.about_modal_open = true;
                }
            });
        });
    }
}
