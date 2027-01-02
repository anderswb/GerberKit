//! Classic top menu bar (`File | Edit | View | Layers | Tools | Help`).

use pcb_render::{DiffViewMode, RenderMode, SilkscreenColor, SolderMaskColor, SurfaceFinish};

use crate::config::{DisplayUnit, InputDeviceMode, ThemeMode};
use crate::icons::Icon;
use crate::panels::{
    CodeReportTab, ExportFormat, LayerPanelAction, LayerPreset, ToolHighlight,
    layer_preset_available,
};
use crate::session::PendingBoardAction;
use crate::widgets::{
    menu_checkbox_with_shortcut, menu_gutter_button, menu_icon_button, menu_icon_button_enabled,
    menu_icon_submenu, menu_radio_with_shortcut,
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
                ui.set_min_width(236.0);
                if menu_icon_button(ui, Icon::FilePlus, "New Project", "").clicked() {
                    ui.close();
                    self.request_board_action(PendingBoardAction::NewProject, ctx);
                }
                if menu_icon_button(ui, Icon::FolderOpen, "Open Project...", "Ctrl+Shift+O")
                    .clicked()
                {
                    ui.close();
                    self.request_board_action(PendingBoardAction::OpenProjectDialog, ctx);
                }
                if menu_icon_button_enabled(
                    ui,
                    has_board,
                    Icon::Save,
                    "Save Project",
                    &kb.save_session,
                )
                .clicked()
                {
                    ui.close();
                    self.save_project(ctx.clone());
                }
                if ui
                    .add_enabled(
                        has_board,
                        menu_gutter_button("Save Project As...").shortcut_text("Ctrl+Shift+S"),
                    )
                    .clicked()
                {
                    ui.close();
                    self.save_project_as(ctx.clone());
                }

                ui.separator();
                if menu_icon_button(ui, Icon::Import, "Import...", "Ctrl+O").clicked() {
                    ui.close();
                    self.open_import_dialog();
                }
                if menu_icon_button_enabled(ui, has_board, Icon::Diff, "Compare Revisions...", "")
                    .clicked()
                {
                    ui.close();
                    self.open_diff_import_dialog();
                }

                ui.separator();
                let mut export_rect = None;
                ui.add_enabled_ui(has_board, |ui| {
                    let r = menu_icon_submenu(ui, Icon::FileOutput, "Export", |ui| {
                        ui.set_min_width(220.0);
                        if menu_icon_button(ui, Icon::Image, "Image (PNG)...", "Ctrl+Shift+E")
                            .clicked()
                        {
                            ui.close();
                            self.open_export_dialog(ExportFormat::Png);
                        }
                        if menu_icon_button(ui, Icon::PenTool, "Vector (SVG)...", "").clicked() {
                            ui.close();
                            self.open_export_dialog(ExportFormat::Svg);
                        }
                    });
                    export_rect = Some(r.response.rect);
                });
                if let Some(rect) = export_rect {
                    self.menu_button_rects.insert("File/Export", rect);
                }

                let recent = self.config.recent_sessions.clone();
                let recent_resp =
                    menu_icon_submenu(ui, Icon::Clock, "Open Recent", |ui| {
                        if recent.is_empty() {
                            ui.label(egui::RichText::new("No recent projects or sessions").color(
                                crate::widgets::secondary_text_color(ui.visuals().dark_mode),
                            ));
                        } else {
                            for entry in &recent {
                                let display_label = if entry.is_autosave {
                                    format!("{} (auto-save)", entry.label)
                                } else {
                                    entry.label.clone()
                                };
                                let hover = entry.session_path.display().to_string();
                                if ui
                                    .add(menu_gutter_button(&display_label))
                                    .on_hover_text(hover)
                                    .clicked()
                                {
                                    ui.close();
                                    self.request_board_action(
                                        PendingBoardAction::OpenRecent(entry.session_path.clone()),
                                        ctx,
                                    );
                                }
                            }
                            ui.separator();
                            if menu_icon_button(ui, Icon::Trash, "Clear Recent", "").clicked() {
                                ui.close();
                                self.config.clear_recent_sessions();
                                self.session.clear_autosave_state();
                                self.settings_dialog.invalidate_autosave_count();
                            }
                        }
                    });
                self.menu_button_rects
                    .insert("File/Open Recent", recent_resp.response.rect);

                ui.separator();
                if menu_icon_button_enabled(
                    ui,
                    can_reload,
                    Icon::RefreshCw,
                    "Reload Board",
                    "Ctrl+R",
                )
                .clicked()
                {
                    ui.close();
                    self.reload_board(ctx.clone());
                }
                if menu_icon_button_enabled(ui, has_board, Icon::X, "Close Board", "Ctrl+W")
                    .clicked()
                {
                    ui.close();
                    self.request_board_action(PendingBoardAction::CloseBoard, ctx);
                }

                ui.separator();
                if ui
                    .add(menu_gutter_button("Exit").shortcut_text("Ctrl+Q"))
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
                ui.set_min_width(266.0);
                if menu_icon_button(
                    ui,
                    Icon::Search,
                    "Command Palette / Find...",
                    &kb.command_palette,
                )
                .clicked()
                {
                    ui.close();
                    self.palette_open = true;
                }

                ui.separator();
                if menu_icon_button_enabled(
                    ui,
                    has_board,
                    Icon::Crosshair,
                    "Copy Cursor Coordinates",
                    "Ctrl+Shift+C",
                )
                .clicked()
                {
                    ui.close();
                    self.copy_cursor_coords(ctx);
                }
                if menu_icon_button_enabled(
                    ui,
                    has_selection,
                    Icon::Copy,
                    "Copy Selected Feature",
                    "Ctrl+C",
                )
                .clicked()
                {
                    ui.close();
                    self.copy_selected_feature(ctx);
                }

                ui.separator();
                if menu_icon_button_enabled(
                    ui,
                    has_clearable,
                    Icon::X,
                    "Clear Selection & Tools",
                    display_shortcut(&kb.cancel),
                )
                .clicked()
                {
                    ui.close();
                    self.clear_selection_and_tools();
                }

                ui.separator();
                if menu_icon_button(ui, Icon::Settings, "Settings...", "Ctrl+,").clicked() {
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
                if menu_icon_button_enabled(
                    ui,
                    has_board,
                    Icon::Focus,
                    "Fit Board to View",
                    &kb.fit_view,
                )
                .clicked()
                {
                    ui.close();
                    self.fit_board_to_view();
                }
                if menu_icon_button_enabled(ui, has_board, Icon::ZoomIn, "Zoom In", "+").clicked() {
                    self.zoom_viewport(1.25);
                }
                if menu_icon_button_enabled(ui, has_board, Icon::ZoomOut, "Zoom Out", "-").clicked()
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

                let units_resp = menu_icon_submenu(ui, Icon::Ruler, "Units", |ui| {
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
                self.menu_button_rects
                    .insert("View/Units", units_resp.response.rect);

                let input_resp = menu_icon_submenu(ui, Icon::MousePointer2, "Input Device", |ui| {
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
                self.menu_button_rects
                    .insert("View/Input Device", input_resp.response.rect);

                let theme_resp = menu_icon_submenu(ui, Icon::Palette, "Theme", |ui| {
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
                self.menu_button_rects
                    .insert("View/Theme", theme_resp.response.rect);

                let mut rev_diff_rect = None;
                if let Some(session) = &mut self.diff_session {
                    let mut exit_diff = false;
                    let mut swap_revs = false;
                    let r = menu_icon_submenu(ui, Icon::Diff, "Revision Diff", |ui| {
                        for &mode in DiffViewMode::ALL {
                            if menu_radio_with_shortcut(
                                ui,
                                session.global_mode == mode,
                                mode.label(),
                                "",
                            )
                            .clicked()
                            {
                                session.global_mode = mode;
                                session.auto_blink_hz = None;
                                session.style.blink_override = None;
                                ui.close();
                            }
                        }
                        ui.separator();
                        if menu_icon_button(ui, Icon::ArrowLeftRight, "Swap Old / New", "")
                            .clicked()
                        {
                            swap_revs = true;
                            ui.close();
                        }
                        if menu_icon_button(ui, Icon::X, "Exit Diff", "").clicked() {
                            exit_diff = true;
                            ui.close();
                        }
                    });
                    rev_diff_rect = Some(r.response.rect);
                    if swap_revs {
                        self.swap_diff_revisions(ctx.clone());
                    } else if exit_diff {
                        self.exit_diff_mode();
                    }
                }
                if let Some(rect) = rev_diff_rect {
                    self.menu_button_rects.insert("View/Revision Diff", rect);
                }

                let mut render_mode_rect = None;
                ui.add_enabled_ui(has_board && !in_diff_mode, |ui| {
                    let r = menu_icon_submenu(ui, Icon::Contrast, "Render Mode", |ui| {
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
                    render_mode_rect = Some(r.response.rect);
                });
                if let Some(rect) = render_mode_rect {
                    self.menu_button_rects.insert("View/Render Mode", rect);
                }

                let mut board_app_rect = None;
                let mut mask_rect = None;
                let mut finish_rect = None;
                let mut silk_rect = None;
                ui.add_enabled_ui(
                    has_board && self.render_mode == RenderMode::Realistic2D,
                    |ui| {
                        let r =
                            menu_icon_submenu(ui, Icon::CircuitBoard, "Board Appearance", |ui| {
                                let mr =
                                    menu_icon_submenu(ui, Icon::PaintRoller, "Solder Mask", |ui| {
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
                                mask_rect = Some(mr.response.rect);
                                let fr =
                                    menu_icon_submenu(ui, Icon::Sparkles, "Surface Finish", |ui| {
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
                                                    self.realistic_style.surface_finish
                                                        == Some(finish),
                                                    finish.label(),
                                                )
                                                .clicked()
                                            {
                                                self.realistic_style.surface_finish = Some(finish);
                                                ui.close();
                                            }
                                        }
                                    });
                                finish_rect = Some(fr.response.rect);
                                let sr =
                                    menu_icon_submenu(ui, Icon::Type, "Silkscreen Ink", |ui| {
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
                                silk_rect = Some(sr.response.rect);
                            });
                        board_app_rect = Some(r.response.rect);
                    },
                );
                if let Some(rect) = board_app_rect {
                    self.menu_button_rects.insert("View/Board Appearance", rect);
                }
                if let Some(rect) = mask_rect {
                    self.menu_button_rects.insert("View/Solder Mask", rect);
                }
                if let Some(rect) = finish_rect {
                    self.menu_button_rects.insert("View/Surface Finish", rect);
                }
                if let Some(rect) = silk_rect {
                    self.menu_button_rects.insert("View/Silkscreen Ink", rect);
                }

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
                ui.set_min_width(270.0);
                for (icon, label, preset) in [
                    (Icon::ArrowUpToLine, "Top Side", LayerPreset::Top),
                    (Icon::ArrowDownToLine, "Bottom Side", LayerPreset::Bottom),
                    (Icon::Route, "Copper Only", LayerPreset::Copper),
                    (Icon::CircleDot, "Drills Only", LayerPreset::Drills),
                ] {
                    let enabled = !in_diff_mode
                        && self.board.as_deref().is_some_and(|b| {
                            layer_preset_available(b, &self.layer_displays, preset)
                        });
                    if menu_icon_button_enabled(ui, enabled, icon, label, "").clicked() {
                        ui.close();
                        self.apply_layer_actions(vec![LayerPanelAction::Preset(preset)], ctx);
                    }
                }

                ui.separator();
                if menu_icon_button_enabled(
                    ui,
                    has_layers && !in_diff_mode && has_any_hidden,
                    Icon::Eye,
                    "Show All Layers",
                    "",
                )
                .clicked()
                {
                    ui.close();
                    self.apply_layer_actions(vec![LayerPanelAction::Preset(LayerPreset::All)], ctx);
                }
                if menu_icon_button_enabled(
                    ui,
                    has_layers && !in_diff_mode && has_any_visible,
                    Icon::EyeOff,
                    "Hide All Layers",
                    "",
                )
                .clicked()
                {
                    ui.close();
                    self.apply_layer_actions(vec![LayerPanelAction::Preset(LayerPreset::Off)], ctx);
                }
                if ui
                    .add_enabled(
                        self.solo_layer.is_some() && !in_diff_mode,
                        menu_gutter_button("Exit Solo Mode"),
                    )
                    .clicked()
                {
                    ui.close();
                    self.exit_solo_mode();
                }

                ui.separator();
                let target_layer = self.active_layer_idx.or_else(|| has_layers.then_some(0));
                let target_drill_layer = self.default_drill_layer_idx();
                if menu_icon_button_enabled(
                    ui,
                    target_layer.is_some() && !in_diff_mode,
                    Icon::Move,
                    "Transform Layer...",
                    "",
                )
                .clicked()
                {
                    ui.close();
                    if let Some(li) = target_layer {
                        self.open_layer_transform_dialog(li);
                    }
                }
                if menu_icon_button_enabled(
                    ui,
                    target_drill_layer.is_some() && !in_diff_mode,
                    Icon::Magnet,
                    "Auto-Align Drill to Copper",
                    "",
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
                        menu_gutter_button("Invert Display (Negative)"),
                    )
                    .clicked()
                {
                    ui.close();
                    if let Some(li) = target_layer {
                        self.toggle_layer_inverted(li);
                    }
                }
                if menu_icon_button_enabled(
                    ui,
                    target_layer.is_some() && !in_diff_mode,
                    Icon::RefreshCw,
                    "Reload Active Layer",
                    "F5",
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
                if menu_icon_button_enabled(
                    ui,
                    can_edit_stackup,
                    Icon::Layers,
                    "Edit Stackup & Formats...",
                    "Ctrl+Shift+I",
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
                        menu_gutter_button("Expand All Details"),
                    )
                    .clicked()
                {
                    ui.close();
                    self.set_all_layers_expanded(true);
                }
                if ui
                    .add_enabled(
                        has_layers && !in_diff_mode && has_any_expanded,
                        menu_gutter_button("Collapse All Details"),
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
                if menu_icon_button_enabled(
                    ui,
                    has_board && !in_diff_mode,
                    Icon::Frame,
                    "Define Board Outline…",
                    "",
                )
                .clicked()
                {
                    ui.close();
                    self.enter_define_outline_mode();
                }
                if menu_icon_button_enabled(
                    ui,
                    has_layers && !in_diff_mode,
                    Icon::Crosshair,
                    "Align Layer by Two Objects...",
                    "",
                )
                .clicked()
                {
                    ui.close();
                    self.start_two_object_align(false);
                }
                let tools_drill_layer = self.default_drill_layer_idx();
                if menu_icon_button_enabled(
                    ui,
                    tools_drill_layer.is_some() && !in_diff_mode,
                    Icon::Magnet,
                    "Auto-Align Drill to Copper",
                    "",
                )
                .clicked()
                {
                    ui.close();
                    if let Some(li) = tools_drill_layer {
                        self.auto_align_drill_layer(li);
                    }
                }
                if menu_icon_button_enabled(
                    ui,
                    has_layers,
                    Icon::FileCode,
                    "Gerber & Drill Code Report...",
                    "",
                )
                .clicked()
                {
                    ui.close();
                    self.code_report.open = true;
                    self.code_report.tab = CodeReportTab::Gerber;
                }

                ui.separator();
                if menu_icon_button_enabled(
                    ui,
                    has_board && !in_diff_mode && self.preflight_run.is_none(),
                    Icon::ClipboardCheck,
                    "Pre-Flight Audit",
                    "",
                )
                .clicked()
                {
                    ui.close();
                    self.run_preflight_audit(ctx);
                }
                if menu_icon_button(ui, Icon::SlidersHorizontal, "DRC Rules & Presets…", "")
                    .clicked()
                {
                    ui.close();
                    self.open_drc_dialog();
                }
                if menu_icon_button_enabled(
                    ui,
                    has_board && !in_diff_mode && self.drc_run.is_none(),
                    Icon::ShieldCheck,
                    "Run DRC",
                    "Ctrl+Shift+D",
                )
                .clicked()
                {
                    ui.close();
                    self.start_drc_run();
                }
                if menu_icon_button_enabled(
                    ui,
                    has_board && !in_diff_mode && !self.physical_nets.is_extracting(),
                    Icon::Waypoints,
                    "Extract Physical Nets",
                    "",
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
                ui.set_min_width(206.0);
                if menu_icon_button(ui, Icon::Keyboard, "Keyboard Shortcuts...", "F1").clicked() {
                    ui.close();
                    self.shortcuts_modal_open = true;
                }
                if menu_icon_button(ui, Icon::FolderOpen, "Open Config Folder", "").clicked() {
                    ui.close();
                    self.open_config_folder();
                }

                ui.separator();
                if ui.add(menu_gutter_button("Welcome Screen")).clicked() {
                    ui.close();
                    self.welcome_modal_open = true;
                }
                if menu_icon_button_enabled(
                    ui,
                    !self.update.is_busy(),
                    Icon::RefreshCw,
                    "Check for Updates",
                    "",
                )
                .clicked()
                {
                    ui.close();
                    self.start_update_check(true, ctx);
                }
                if menu_icon_button(ui, Icon::Info, "About GerberKit", "").clicked() {
                    ui.close();
                    self.about_modal_open = true;
                }
            });
            self.menu_button_rects
                .insert("Help", help_menu_resp.response.rect);

            // Right-aligned non-intrusive update pill (`docs/AUTO_UPDATE_SPEC.md` §6.1–6.2)
            self.show_menu_bar_update_pill(ui, ctx);
        });
    }
}
