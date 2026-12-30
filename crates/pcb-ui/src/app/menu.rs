//! Classic top menu bar (`File | Edit | View | Layers | Tools | Help`).

use pcb_render::{DiffViewMode, RenderMode, SilkscreenColor, SolderMaskColor, SurfaceFinish};

use crate::config::{DisplayUnit, InputDeviceMode, ThemeMode};
use crate::panels::{
    CodeReportTab, ExportFormat, LayerPanelAction, LayerPreset, ToolHighlight,
    layer_preset_available,
};
use crate::session::PendingBoardAction;
use crate::widgets::{
    menu_checkbox_with_shortcut, menu_gutter_button, menu_gutter_spacer, menu_radio_with_shortcut,
};

use super::{GerberKitApp, RulerMode};

fn display_shortcut(binding: &str) -> &str {
    if binding.eq_ignore_ascii_case("escape") {
        "Esc"
    } else {
        binding
    }
}

impl GerberKitApp {
    pub(super) fn show_menu_bar(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let has_board = self.board.is_some();
        let has_layers = self.board.as_ref().is_some_and(|b| !b.layers.is_empty());
        let has_netlist = self.board.as_ref().is_some_and(|b| b.netlist.is_some());
        let in_diff_mode = self.diff_session.is_some();
        let can_reload = !self.last_import_paths.is_empty() && self.pending_import.is_none();
        let has_selection = has_board && self.overlap_stack.get(self.overlap_index).is_some();
        let has_clearable = !self.overlap_stack.is_empty()
            || !self.multi_selection.is_empty()
            || self.tool_highlight != ToolHighlight::None
            || self.ruler_mode != RulerMode::Off
            || self.overlap_popup_pos.is_some()
            || self.two_object_align.active
            || self.picking_custom_datum;
        let has_any_hidden = self.layer_displays.iter().any(|d| !d.visible);
        let has_any_visible = self.layer_displays.iter().any(|d| d.visible);
        let has_any_collapsed = self.board.as_ref().is_some_and(|b| {
            self.expanded_layers.len() < b.layers.len() || self.expanded_layers.iter().any(|&e| !e)
        });
        let has_any_expanded = self.expanded_layers.iter().any(|&e| e);
        let kb = self.config.keybindings.clone();

        egui::MenuBar::new().ui(ui, |ui| {
            // ── File ──────────────────────────────────────────────────────────────
            let file_menu_resp = ui.menu_button("File", |ui| {
                ui.set_min_width(220.0);
                if ui.button("New Project").clicked() {
                    ui.close();
                    self.request_board_action(PendingBoardAction::NewProject, ctx);
                }
                if ui
                    .add(egui::Button::new("Open Project...").shortcut_text("Ctrl+Shift+O"))
                    .clicked()
                {
                    ui.close();
                    self.request_board_action(PendingBoardAction::OpenProjectDialog, ctx);
                }
                if ui
                    .add_enabled(
                        has_board,
                        egui::Button::new("Save Project").shortcut_text(&kb.save_session),
                    )
                    .clicked()
                {
                    ui.close();
                    self.save_project(ctx.clone());
                }
                if ui
                    .add_enabled(
                        has_board,
                        egui::Button::new("Save Project As...").shortcut_text("Ctrl+Shift+S"),
                    )
                    .clicked()
                {
                    ui.close();
                    self.save_project_as(ctx.clone());
                }

                ui.separator();
                if ui
                    .add(egui::Button::new("Import...").shortcut_text("Ctrl+O"))
                    .clicked()
                {
                    ui.close();
                    self.open_import_dialog();
                }
                if ui
                    .add_enabled(has_board, egui::Button::new("Compare Revisions..."))
                    .clicked()
                {
                    ui.close();
                    self.open_diff_import_dialog();
                }

                ui.separator();
                ui.add_enabled_ui(has_board, |ui| {
                    ui.menu_button("Export", |ui| {
                        ui.set_min_width(205.0);
                        if ui
                            .add(egui::Button::new("Image (PNG)...").shortcut_text("Ctrl+Shift+E"))
                            .clicked()
                        {
                            ui.close();
                            self.open_export_dialog(ExportFormat::Png);
                        }
                        if ui.button("Vector (SVG)...").clicked() {
                            ui.close();
                            self.open_export_dialog(ExportFormat::Svg);
                        }
                    });
                });

                let recent = self.config.recent_sessions.clone();
                ui.menu_button("Open Recent", |ui| {
                    if recent.is_empty() {
                        ui.label(
                            egui::RichText::new("No recent projects or sessions").color(
                                crate::widgets::secondary_text_color(ui.visuals().dark_mode),
                            ),
                        );
                    } else {
                        for entry in &recent {
                            let display_label = if entry.is_autosave {
                                format!("{} (auto-save)", entry.label)
                            } else {
                                entry.label.clone()
                            };
                            let hover = entry.session_path.display().to_string();
                            if ui.button(display_label).on_hover_text(hover).clicked() {
                                ui.close();
                                self.request_board_action(
                                    PendingBoardAction::OpenRecent(entry.session_path.clone()),
                                    ctx,
                                );
                            }
                        }
                        ui.separator();
                        if ui.button("Clear Recent").clicked() {
                            ui.close();
                            self.config.clear_recent_sessions();
                            self.session.clear_autosave_state();
                            self.settings_dialog.invalidate_autosave_count();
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
                    self.request_board_action(PendingBoardAction::CloseBoard, ctx);
                }

                ui.separator();
                if ui
                    .add(egui::Button::new("Exit").shortcut_text("Ctrl+Q"))
                    .clicked()
                {
                    ui.close();
                    self.request_board_action(PendingBoardAction::CloseApp, ctx);
                }
            });
            self.menu_button_rects
                .insert("File", file_menu_resp.response.rect);

            // ── Edit ──────────────────────────────────────────────────────────────
            let edit_menu_resp = ui.menu_button("Edit", |ui| {
                ui.set_min_width(250.0);
                if ui
                    .add(
                        egui::Button::new("Command Palette / Find...")
                            .shortcut_text(&kb.command_palette),
                    )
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
                        egui::Button::new("Copy Selected Feature").shortcut_text("Ctrl+C"),
                    )
                    .clicked()
                {
                    ui.close();
                    self.copy_selected_feature(ctx);
                }

                ui.separator();
                if ui
                    .add_enabled(
                        has_clearable,
                        egui::Button::new("Clear Selection & Tools")
                            .shortcut_text(display_shortcut(&kb.cancel)),
                    )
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
            self.menu_button_rects
                .insert("Edit", edit_menu_resp.response.rect);

            // ── View ──────────────────────────────────────────────────────────────
            let view_menu_resp = ui.menu_button("View", |ui| {
                ui.set_min_width(230.0);
                ui.set_max_width(265.0);
                if ui
                    .add_enabled(
                        has_board,
                        menu_gutter_button("Fit Board to View").shortcut_text(&kb.fit_view),
                    )
                    .clicked()
                {
                    ui.close();
                    self.fit_board_to_view();
                }
                if ui
                    .add_enabled(has_board, menu_gutter_button("Zoom In").shortcut_text("+"))
                    .clicked()
                {
                    self.zoom_viewport(1.25);
                }
                if ui
                    .add_enabled(has_board, menu_gutter_button("Zoom Out").shortcut_text("-"))
                    .clicked()
                {
                    self.zoom_viewport(1.0 / 1.25);
                }
                ui.add_enabled_ui(has_board, |ui| {
                    let mut flipped = self.camera.flipped_x;
                    if menu_checkbox_with_shortcut(
                        ui,
                        &mut flipped,
                        "Flip View (Top / Bottom)",
                        &kb.flip_view,
                    )
                    .changed()
                    {
                        self.set_flipped_x(flipped);
                        ui.close();
                    }
                });

                ui.separator();
                ui.add_enabled_ui(has_board, |ui| {
                    if menu_checkbox_with_shortcut(
                        ui,
                        &mut self.config.viewport.show_grid,
                        "Show Grid",
                        &kb.toggle_grid,
                    )
                    .changed()
                    {
                        let _ = self.config.save();
                    }
                });
                if menu_checkbox_with_shortcut(
                    ui,
                    &mut self.show_board_profile,
                    "Show Board Profile",
                    "",
                )
                .changed()
                {
                    self.config.show_board_profile = self.show_board_profile;
                    let _ = self.config.save();
                    self.mark_project_dirty();
                }
                ui.add_enabled_ui(has_netlist, |ui| {
                    menu_checkbox_with_shortcut(
                        ui,
                        &mut self.show_ipc356_overlay,
                        "IPC-D-356 Test Points",
                        "",
                    );
                    menu_checkbox_with_shortcut(
                        ui,
                        &mut self.show_ipc356_ratsnest,
                        "Selected Net Ratsnest",
                        "",
                    );
                });

                ui.menu_button((menu_gutter_spacer(), "Units"), |ui| {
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
                    if ui
                        .radio_value(
                            &mut self.config.units.primary,
                            DisplayUnit::Inch,
                            "Inches (in)",
                        )
                        .clicked()
                    {
                        let _ = self.config.save();
                        ui.close();
                    }
                });

                ui.menu_button((menu_gutter_spacer(), "Input Device"), |ui| {
                    if ui
                        .radio_value(
                            &mut self.config.viewport.input_device,
                            InputDeviceMode::Mouse,
                            "Mouse (Scroll Zooms)",
                        )
                        .clicked()
                    {
                        let _ = self.config.save();
                        ui.close();
                    }
                    if ui
                        .radio_value(
                            &mut self.config.viewport.input_device,
                            InputDeviceMode::Trackpad,
                            "Trackpad (2-Finger Scroll Pans)",
                        )
                        .clicked()
                    {
                        let _ = self.config.save();
                        ui.close();
                    }
                });

                ui.menu_button((menu_gutter_spacer(), "Theme"), |ui| {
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
                    ui.menu_button((menu_gutter_spacer(), "Revision Diff"), |ui| {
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
                        if ui.button("Swap Old / New").clicked() {
                            swap_revs = true;
                            ui.close();
                        }
                        if ui.button("Exit Diff").clicked() {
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

                ui.add_enabled_ui(has_board && !in_diff_mode, |ui| {
                    ui.menu_button((menu_gutter_spacer(), "Render Mode"), |ui| {
                        ui.set_min_width(175.0);
                        if menu_radio_with_shortcut(
                            ui,
                            self.render_mode == RenderMode::CamXRay,
                            "CAM X-Ray",
                            "",
                        )
                        .clicked()
                        {
                            self.set_render_mode(RenderMode::CamXRay);
                            ui.close();
                        }
                        if menu_radio_with_shortcut(
                            ui,
                            self.render_mode == RenderMode::Realistic2D,
                            "Realistic 2D PCB",
                            &kb.toggle_realistic,
                        )
                        .clicked()
                        {
                            self.set_render_mode(RenderMode::Realistic2D);
                            ui.close();
                        }
                    });
                });

                ui.add_enabled_ui(
                    has_board && self.render_mode == RenderMode::Realistic2D,
                    |ui| {
                        ui.menu_button((menu_gutter_spacer(), "Board Appearance"), |ui| {
                            ui.menu_button("Solder Mask", |ui| {
                                if ui
                                    .radio(
                                        self.realistic_style.mask_color.is_none(),
                                        "Auto (.gbrjob)",
                                    )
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
                                        .radio(
                                            self.realistic_style.silkscreen_color == silk,
                                            silk.label(),
                                        )
                                        .clicked()
                                    {
                                        self.realistic_style.silkscreen_color = silk;
                                        ui.close();
                                    }
                                }
                            });
                        });
                    },
                );

                ui.separator();
                if menu_checkbox_with_shortcut(
                    ui,
                    &mut self.config.viewport.show_refdes_labels,
                    "Show Refdes Labels",
                    "",
                )
                .changed()
                {
                    let _ = self.config.save();
                }
                menu_checkbox_with_shortcut(ui, &mut self.show_toolbar, "Toolbar", "");
                menu_checkbox_with_shortcut(
                    ui,
                    &mut self.left_drawer_open,
                    "Left Sidebar",
                    "Ctrl+B",
                );
                menu_checkbox_with_shortcut(ui, &mut self.inspector_open, "Right Sidebar", "");
                menu_checkbox_with_shortcut(
                    ui,
                    &mut self.diagnostics_open,
                    "Diagnostics Drawer",
                    "Ctrl+J",
                );
            });
            self.menu_button_rects
                .insert("View", view_menu_resp.response.rect);

            // ── Layers ────────────────────────────────────────────────────────────
            let layers_menu_resp = ui.menu_button("Layers", |ui| {
                ui.set_min_width(255.0);
                for (label, preset) in [
                    ("Top Side", LayerPreset::Top),
                    ("Bottom Side", LayerPreset::Bottom),
                    ("Copper Only", LayerPreset::Copper),
                    ("Drills Only", LayerPreset::Drills),
                ] {
                    let enabled = !in_diff_mode
                        && self.board.as_deref().is_some_and(|b| {
                            layer_preset_available(b, &self.layer_displays, preset)
                        });
                    if ui.add_enabled(enabled, egui::Button::new(label)).clicked() {
                        ui.close();
                        self.apply_layer_actions(vec![LayerPanelAction::Preset(preset)], ctx);
                    }
                }

                ui.separator();
                if ui
                    .add_enabled(
                        has_layers && !in_diff_mode && has_any_hidden,
                        egui::Button::new("Show All Layers"),
                    )
                    .clicked()
                {
                    ui.close();
                    self.apply_layer_actions(vec![LayerPanelAction::Preset(LayerPreset::All)], ctx);
                }
                if ui
                    .add_enabled(
                        has_layers && !in_diff_mode && has_any_visible,
                        egui::Button::new("Hide All Layers"),
                    )
                    .clicked()
                {
                    ui.close();
                    self.apply_layer_actions(vec![LayerPanelAction::Preset(LayerPreset::Off)], ctx);
                }
                if ui
                    .add_enabled(
                        self.solo_layer.is_some() && !in_diff_mode,
                        egui::Button::new("Exit Solo Mode"),
                    )
                    .clicked()
                {
                    ui.close();
                    self.exit_solo_mode();
                }

                ui.separator();
                let target_layer = self.active_layer_idx.or_else(|| has_layers.then_some(0));
                let target_drill_layer = self.default_drill_layer_idx();
                if ui
                    .add_enabled(
                        target_layer.is_some() && !in_diff_mode,
                        egui::Button::new("Transform Layer..."),
                    )
                    .clicked()
                {
                    ui.close();
                    if let Some(li) = target_layer {
                        self.open_layer_transform_dialog(li);
                    }
                }
                if ui
                    .add_enabled(
                        target_drill_layer.is_some() && !in_diff_mode,
                        egui::Button::new("Auto-Align Drill to Copper"),
                    )
                    .clicked()
                {
                    ui.close();
                    if let Some(li) = target_drill_layer {
                        self.auto_align_drill_layer(li);
                    }
                }
                if ui
                    .add_enabled(
                        target_layer.is_some() && !in_diff_mode,
                        egui::Button::new("Invert Display (Negative)"),
                    )
                    .clicked()
                {
                    ui.close();
                    if let Some(li) = target_layer {
                        self.toggle_layer_inverted(li);
                    }
                }
                if ui
                    .add_enabled(
                        target_layer.is_some() && !in_diff_mode,
                        egui::Button::new("Reload Active Layer").shortcut_text("F5"),
                    )
                    .clicked()
                {
                    ui.close();
                    if let Some(li) = target_layer {
                        self.reload_single_layer(li, ctx.clone());
                    }
                }

                ui.separator();
                let can_edit_stackup = has_board && !in_diff_mode && self.active_plan.is_some();
                if ui
                    .add_enabled(
                        can_edit_stackup,
                        egui::Button::new("Edit Stackup & Formats...")
                            .shortcut_text("Ctrl+Shift+I"),
                    )
                    .clicked()
                {
                    ui.close();
                    self.open_stackup_editor(None, None);
                }

                ui.separator();
                if ui
                    .add_enabled(
                        has_layers && !in_diff_mode && has_any_collapsed,
                        egui::Button::new("Expand All Details"),
                    )
                    .clicked()
                {
                    ui.close();
                    self.set_all_layers_expanded(true);
                }
                if ui
                    .add_enabled(
                        has_layers && !in_diff_mode && has_any_expanded,
                        egui::Button::new("Collapse All Details"),
                    )
                    .clicked()
                {
                    ui.close();
                    self.set_all_layers_expanded(false);
                }
            });
            self.menu_button_rects
                .insert("Layers", layers_menu_resp.response.rect);

            // ── Tools ─────────────────────────────────────────────────────────────
            let tools_menu_resp = ui.menu_button("Tools", |ui| {
                ui.set_min_width(255.0);
                ui.add_enabled_ui(has_board, |ui| {
                    if menu_radio_with_shortcut(
                        ui,
                        self.ruler_mode == RulerMode::Off,
                        "Select / Inspect",
                        display_shortcut(&kb.cancel),
                    )
                    .clicked()
                    {
                        ui.close();
                        self.set_ruler_mode(RulerMode::Off);
                    }
                    if menu_radio_with_shortcut(
                        ui,
                        self.ruler_mode == RulerMode::PointToPoint,
                        "Measure: Point-to-Point",
                        &kb.ruler_toggle,
                    )
                    .clicked()
                    {
                        ui.close();
                        self.set_ruler_mode(RulerMode::PointToPoint);
                    }
                    if menu_radio_with_shortcut(
                        ui,
                        self.ruler_mode == RulerMode::MinEdgeGap,
                        "Measure: Min Edge Gap",
                        &kb.ruler_cycle_mode,
                    )
                    .clicked()
                    {
                        ui.close();
                        self.set_ruler_mode(RulerMode::MinEdgeGap);
                    }
                });

                ui.separator();
                if ui
                    .add_enabled(
                        has_board && !in_diff_mode,
                        menu_gutter_button("Define Board Outline…"),
                    )
                    .clicked()
                {
                    ui.close();
                    self.enter_define_outline_mode();
                }
                if ui
                    .add_enabled(
                        has_layers && !in_diff_mode,
                        menu_gutter_button("Align Layer by Two Objects..."),
                    )
                    .clicked()
                {
                    ui.close();
                    self.start_two_object_align(false);
                }
                let tools_drill_layer = self.default_drill_layer_idx();
                if ui
                    .add_enabled(
                        tools_drill_layer.is_some() && !in_diff_mode,
                        menu_gutter_button("Auto-Align Drill to Copper"),
                    )
                    .clicked()
                {
                    ui.close();
                    if let Some(li) = tools_drill_layer {
                        self.auto_align_drill_layer(li);
                    }
                }
                if ui
                    .add_enabled(
                        has_layers,
                        menu_gutter_button("Gerber & Drill Code Report..."),
                    )
                    .clicked()
                {
                    ui.close();
                    self.code_report.open = true;
                    self.code_report.tab = CodeReportTab::Gerber;
                }

                ui.separator();
                if ui
                    .add_enabled(
                        has_board && !in_diff_mode && self.preflight_run.is_none(),
                        menu_gutter_button("Pre-Flight Audit"),
                    )
                    .clicked()
                {
                    ui.close();
                    self.run_preflight_audit(ctx);
                }
                if ui.add(menu_gutter_button("DRC Rules & Presets…")).clicked() {
                    ui.close();
                    self.open_drc_dialog();
                }
                if ui
                    .add_enabled(
                        has_board && !in_diff_mode && self.drc_run.is_none(),
                        menu_gutter_button("Run DRC").shortcut_text("Ctrl+Shift+D"),
                    )
                    .clicked()
                {
                    ui.close();
                    self.start_drc_run();
                }
                if ui
                    .add_enabled(
                        has_board && !in_diff_mode && !self.physical_nets.is_extracting(),
                        menu_gutter_button("Extract Physical Nets"),
                    )
                    .clicked()
                {
                    ui.close();
                    self.reextract_physical_nets(ui.ctx());
                }
            });
            self.menu_button_rects
                .insert("Tools", tools_menu_resp.response.rect);

            // ── Help ──────────────────────────────────────────────────────────────
            let help_menu_resp = ui.menu_button("Help", |ui| {
                ui.set_min_width(190.0);
                if ui
                    .add(egui::Button::new("Keyboard Shortcuts...").shortcut_text("F1"))
                    .clicked()
                {
                    ui.close();
                    self.shortcuts_modal_open = true;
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
            self.menu_button_rects
                .insert("Help", help_menu_resp.response.rect);
        });
    }
}
