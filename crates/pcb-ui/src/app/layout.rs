//! Main workbench panel layout, central viewport wiring, and modal orchestration.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::{Color32, Rect, Sense};
use pcb_geom::{find_nearest_snap_indexed, min_edge_gap};
use pcb_ir::{NetRef, PointNm, WarningSeverity};

use crate::component::{expand_selection_group, resolve_component_selection};
use crate::config::{InputDeviceMode, PanMode};
use crate::diff_mode::{
    DiffUiAction, SnapAlignState, show_changes_drawer, show_diff_controls_bar,
    show_diff_layers_panel, show_drill_diff_panel,
};
use crate::icons::{Icon, app_logo, icon_button, tinted_icon_button};
use crate::panels::{
    ActiveSelection, CodeReportTab, DiagnosticsTab, DrillsAndAperturesStats, InlineDrillFixOutcome,
    InspectorAction, NetsPanelAction, PaletteAction, PreflightUiAction,
    collect_highlighted_features, primitive_kind_title, show_apertures_panel,
    show_code_report_window, show_command_palette, show_drills_panel,
    show_inline_drill_format_card, show_inspector_panel, show_layer_transform_dialog,
    show_layers_panel, show_nets_panel, show_preflight_banner, show_preflight_drawer_tab,
    show_preflight_header_filters, show_two_object_align_bar,
};
use crate::settings_dialog::show_settings_dialog;
use crate::viewport::{
    BoardViewportCallback, DiffViewportPayload, canvas_bg_is_dark, paint_canvas_background,
    paint_component_refdes_overlay, paint_diff_highlight, paint_edge_gap_ruler,
    paint_feature_highlights, paint_grid, paint_netlist_overlay, paint_p2p_ruler,
    paint_preflight_marker, paint_snap_indicator, screen_to_world,
};

use super::{GerberKitApp, LeftTab, RoamTrigger, RulerMode, shortcuts};

impl GerberKitApp {
    pub(crate) fn render_ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();

        // Update frame time / FPS telemetry (only sample continuous active bursts; ignore reactive idle gaps)
        let now = Instant::now();
        let dt_ms = (now - self.last_frame_instant).as_secs_f32() * 1000.0;
        self.last_frame_instant = now;
        let camera_before = self.camera;

        // Poll background import, project load, single-layer reload, and diff XOR worker
        self.poll_background_import(&ctx);
        self.poll_pending_project_load();
        self.poll_pending_layer_reload();
        self.sync_window_title(&ctx);
        if let Some(session) = &mut self.diff_session {
            session.poll_worker();
            session.tick_auto_blink(&ctx);
        }

        // Handle OS drag-and-drop onto window (.gkproj opens directly; others stage via Import dialog)
        let (dropped, hovering_files): (Vec<PathBuf>, bool) = ctx.input(|i| {
            let paths = i
                .raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .collect();
            (paths, !i.raw.hovered_files.is_empty())
        });
        if !dropped.is_empty() {
            self.welcome_modal_open = false;
            if dropped.len() == 1
                && dropped[0]
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("gkproj"))
            {
                self.open_project_from_path(dropped[0].clone(), ctx.clone());
            } else {
                self.stage_import_paths(&dropped);
            }
        }

        // Global keyboard shortcuts
        self.handle_shortcuts(&ctx);

        // Classic top menu bar
        egui::Panel::top("menu_bar").show(ui, |ui| {
            self.show_menu_bar(ui, &ctx);
        });

        // Swap top toolbar in Diff Mode (§7.9 / UX-12): no double stacked toolbars
        let mut pending_diff_actions: Vec<DiffUiAction> = Vec::new();
        let mut coach_mark_dismissed = false;
        if let (Some(board_old), Some(session)) = (&self.board, &mut self.diff_session) {
            let units = self.config.units.clone();
            egui::Panel::top("diff_controls_bar").show(ui, |ui| {
                pending_diff_actions.extend(show_diff_controls_bar(
                    ui,
                    session,
                    board_old,
                    &units,
                    &mut self.config.seen_diff_coach_mark,
                    &mut coach_mark_dismissed,
                ));
            });
        } else {
            // Compact action toolbar (toggleable via View -> Toolbar)
            self.show_top_toolbar(ui);
        }
        if coach_mark_dismissed {
            let _ = self.config.save();
        }

        // Two-Object Per-Layer Alignment contextual bar (§6.4)
        if self.two_object_align.active
            && let Some(board) = self.board.clone()
            && let Some(act) =
                show_two_object_align_bar(ui, &self.two_object_align, &board, &self.config.units)
        {
            self.handle_two_object_align_action(act);
        }

        // Dismissible CAM Intake Pre-Flight banner (only when errors or warnings exist;
        // auto-collapses into the status-bar pill after 6 seconds, paused while hovered).
        let mut preflight_action: Option<PreflightUiAction> = None;
        let mut banner_hovered = false;
        if self.board.is_some()
            && self.diff_session.is_none()
            && self.preflight_banner_dismissed_gen != Some(self.board_gen)
            && let Some(report) = &self.preflight_report
            && !report.is_clean()
        {
            egui::Panel::top("preflight_banner")
                .frame(
                    egui::Frame::NONE
                        .fill(ui.visuals().panel_fill)
                        .inner_margin(egui::Margin::symmetric(6, 3)),
                )
                .show(ui, |ui| {
                    let (act, hov) = show_preflight_banner(ui, report);
                    preflight_action = act;
                    banner_hovered = hov;
                });
            if !banner_hovered {
                let dt = ctx.input(|i| i.stable_dt).clamp(0.0, 0.25);
                self.preflight_banner_elapsed_secs += dt;
                if self.preflight_banner_elapsed_secs >= 6.0 {
                    self.preflight_banner_dismissed_gen = Some(self.board_gen);
                } else {
                    ctx.request_repaint_after(Duration::from_millis(250));
                }
            }
        }
        if let Some(act) = preflight_action.take() {
            self.apply_preflight_action(act);
        }

        // Bottom status bar
        self.show_status_bar(ui);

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

        // Collapsible bottom diagnostics drawer (Two tabs: Pre-Flight | Parse Warnings)
        if self.diagnostics_open {
            let mut jump_target: Option<PointNm> = None;
            let mut drawer_preflight_action: Option<PreflightUiAction> = None;
            let pf_count = self
                .preflight_report
                .as_ref()
                .map_or(0, |r| r.findings.len());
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
                            .on_hover_text("Close drawer (Ctrl+J)")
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
                                    .on_hover_text(
                                        "Toggle pass/fail checklist for all 20 Pre-Flight checks",
                                    )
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
                                            ui.colored_label(
                                                sev_col,
                                                format!("[{:?}]", w.severity),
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
        }

        // Left activity rail with icon + compact label tabs (§7.8 / JR-03)
        egui::Panel::left("activity_rail")
            .resizable(false)
            .exact_size(62.0)
            .frame(
                egui::Frame::side_top_panel(ui.style()).inner_margin(egui::Margin::symmetric(3, 6)),
            )
            .show(ui, |ui| {
                ui.vertical_centered(|ui| {
                    ui.spacing_mut().item_spacing.y = 4.0;
                    for (tab, label, tip) in [
                        (LeftTab::Layers, "Layers", "Layers"),
                        (LeftTab::Drills, "Drills", "Drills & Spans"),
                        (LeftTab::Apertures, "Apts", "Gerber Apertures"),
                        (LeftTab::Nets, "Nets", "Nets & Test Points (IPC-356)"),
                    ] {
                        let active = self.left_drawer_open && self.left_tab == tab;
                        if left_rail_icon_tab(ui, tab, label, tip, active).clicked() {
                            self.left_tab = tab;
                            self.left_drawer_open = true;
                        }
                    }
                    ui.separator();
                    let drawer_icon = if self.left_drawer_open {
                        Icon::PanelLeftClose
                    } else {
                        Icon::PanelLeftOpen
                    };
                    if icon_button(ui, drawer_icon, 16.0, false)
                        .on_hover_text(if self.left_drawer_open {
                            "Collapse sidebar"
                        } else {
                            "Expand sidebar"
                        })
                        .clicked()
                    {
                        self.left_drawer_open = !self.left_drawer_open;
                    }
                    ui.with_layout(egui::Layout::bottom_up(egui::Align::Center), |ui| {
                        ui.add_space(6.0);
                        if icon_button(ui, Icon::Settings, 18.0, self.settings_dialog.open)
                            .on_hover_text("Settings (Ctrl+,)")
                            .clicked()
                        {
                            if self.settings_dialog.open {
                                self.settings_dialog.cancel_and_close();
                            } else {
                                self.settings_dialog.open = true;
                            }
                        }
                    });
                });
            });

        // Collapsible left compact drawer
        if self.left_drawer_open {
            let mut layer_actions = Vec::new();
            let mut jump_to_highlight: Option<PointNm> = None;
            let mut nets_action: Option<NetsPanelAction> = None;

            egui::Panel::left("left_drawer")
                .resizable(true)
                .default_size(275.0)
                .show(ui, |ui| match self.left_tab {
                    LeftTab::Layers => {
                        if let (Some(board_old), Some(session)) =
                            (&self.board, &mut self.diff_session)
                        {
                            pending_diff_actions
                                .extend(show_diff_layers_panel(ui, session, board_old));
                        } else if let Some(board) = &self.board {
                            layer_actions = show_layers_panel(
                                ui,
                                board,
                                &mut self.layer_displays,
                                &mut self.expanded_layers,
                                &mut self.collapsed_layer_groups,
                                self.solo_layer,
                                &mut self.layers_compact_badges,
                                &mut self.component_refdes_visible,
                                &self.config.units,
                            );
                        } else {
                            ui.strong("Layers");
                            ui.separator();
                            ui.weak("Drop a .zip or folder to load layers.");
                        }
                    }
                    LeftTab::Drills | LeftTab::Apertures => {
                        let is_drills = self.left_tab == LeftTab::Drills;
                        if is_drills && let Some(session) = &mut self.diff_session {
                            let units = self.config.units.clone();
                            pending_diff_actions.extend(show_drill_diff_panel(ui, session, &units));
                        } else if let Some(board) = &self.board {
                            let stats_dirty =
                                self.cached_stats_key.as_ref().is_none_or(|(gen_id, revs)| {
                                    *gen_id != self.board_gen || *revs != self.layer_revs
                                });
                            if stats_dirty {
                                self.cached_stats = DrillsAndAperturesStats::compute(board);
                                self.cached_stats_key =
                                    Some((self.board_gen, self.layer_revs.clone()));
                            }
                            let prev_hl = self.tool_highlight.clone();
                            let (jump, open_report) = if is_drills {
                                show_drills_panel(
                                    ui,
                                    board,
                                    &self.cached_stats,
                                    &mut self.tool_highlight,
                                    &self.highlighted_features,
                                    &mut self.highlight_zoom_cursor,
                                    &mut self.dim_non_drill_on_highlight,
                                    &self.config.units,
                                )
                            } else {
                                show_apertures_panel(
                                    ui,
                                    board,
                                    &self.cached_stats,
                                    &mut self.tool_highlight,
                                    &self.highlighted_features,
                                    &mut self.highlight_zoom_cursor,
                                    &mut self.apertures_group_by_layer,
                                    &mut self.apertures_sort_col,
                                    &mut self.apertures_sort_asc,
                                    &self.config.units,
                                )
                            };
                            jump_to_highlight = jump;
                            if open_report {
                                self.code_report.open = true;
                                self.code_report.tab = if is_drills {
                                    CodeReportTab::Drill
                                } else {
                                    CodeReportTab::Gerber
                                };
                            }
                            if self.tool_highlight != prev_hl {
                                self.highlighted_features = collect_highlighted_features(
                                    board,
                                    &self.layer_displays,
                                    &self.tool_highlight,
                                );
                            }
                        } else if is_drills {
                            ui.strong("Drills");
                            ui.separator();
                            ui.weak("No drill tools loaded.");
                        } else {
                            ui.strong("Apertures");
                            ui.separator();
                            ui.weak("No Gerber apertures loaded.");
                        }
                    }
                    LeftTab::Nets => {
                        if let Some(board) = &self.board {
                            let physical_input = self.physical_nets.panel_input();
                            let mut physical_panel = self.physical_nets.panel.clone();
                            nets_action = show_nets_panel(
                                ui,
                                board,
                                self.selected_net,
                                &mut self.nets_search,
                                &mut self.nets_filter,
                                &self.config.units,
                                physical_input,
                                &mut physical_panel,
                            );
                            self.physical_nets.panel = physical_panel;
                        } else {
                            ui.strong("Nets & Test Points");
                            ui.separator();
                            ui.weak("No board loaded.");
                        }
                    }
                });

            if !layer_actions.is_empty() {
                self.apply_layer_actions(layer_actions, &ctx);
            }
            if let Some(pt) = jump_to_highlight {
                self.jump_camera_to(pt);
            }
            if let Some(act) = nets_action {
                match act {
                    NetsPanelAction::SelectNet(ni) => {
                        self.selected_net = Some(ni);
                        self.overlap_stack.clear();
                        self.multi_selection.clear();
                        self.active_selection = ActiveSelection::Net(ni);
                    }
                    NetsPanelAction::ClearNet => {
                        self.selected_net = None;
                        if matches!(self.active_selection, ActiveSelection::Net(_)) {
                            self.active_selection = ActiveSelection::None;
                        }
                    }
                    NetsPanelAction::FitNet(ni) => {
                        self.selected_net = Some(ni);
                        self.overlap_stack.clear();
                        self.multi_selection.clear();
                        self.active_selection = ActiveSelection::Net(ni);
                        self.fit_net_to_view(ni);
                    }
                    NetsPanelAction::JumpToPoint(pt) => {
                        self.jump_camera_to(pt);
                    }
                    NetsPanelAction::ImportNetlist => {
                        self.open_append_import_dialog();
                    }
                    NetsPanelAction::HighlightPhysicalNet(id) => {
                        self.highlight_physical_net(id);
                    }
                    NetsPanelAction::FitPhysicalNet(id) => {
                        self.highlight_physical_net(id);
                        self.fit_physical_net_to_view(id);
                    }
                    NetsPanelAction::ClearPhysicalNet => {
                        self.clear_physical_net_highlight();
                    }
                    NetsPanelAction::ExtractPhysicalNets => {
                        self.start_physical_net_extraction(&ctx);
                    }
                }
            }
        }

        // Collapsible right Inspector dock
        if self.inspector_open {
            let mut inspector_action: Option<InspectorAction> = None;
            egui::Panel::right("right_inspector")
                .resizable(true)
                .default_size(300.0)
                .min_size(260.0)
                .show(ui, |ui| {
                    inspector_action = show_inspector_panel(
                        ui,
                        self.board.as_deref(),
                        &self.layer_displays,
                        &self.overlap_stack,
                        self.overlap_index,
                        &self.multi_selection,
                        &self.active_selection,
                        self.preflight_report.as_ref(),
                        self.netlist_index.as_ref(),
                        self.physical_nets.netlist.as_deref(),
                        &self.config.units,
                    );
                });
            match inspector_action {
                Some(InspectorAction::CycleOverlap(delta)) if !self.overlap_stack.is_empty() => {
                    let n = self.overlap_stack.len() as isize;
                    self.overlap_index =
                        (self.overlap_index as isize + delta).rem_euclid(n) as usize;
                }
                Some(InspectorAction::SelectNet(ni)) => {
                    self.selected_net = Some(ni);
                    self.left_tab = LeftTab::Nets;
                    self.left_drawer_open = true;
                }
                Some(InspectorAction::JumpToPoint(pt)) => {
                    self.jump_camera_to(pt);
                }
                Some(InspectorAction::CopyAll) => {
                    self.copy_selected_feature(&ctx);
                }
                Some(InspectorAction::CopyValue { text, label }) => {
                    ctx.copy_text(text);
                    self.show_toast(format!("Copied: {label}"));
                }
                Some(InspectorAction::AlignToSelection) => {
                    self.start_two_object_align(true);
                }
                Some(InspectorAction::HighlightPhysicalNet(id)) => {
                    self.highlight_physical_net(id);
                }
                Some(InspectorAction::FitPhysicalNet(id)) => {
                    self.fit_physical_net_to_view(id);
                }
                _ => {}
            }
        }

        // Docked inline Drill Units & Format fix side card next to the canvas (Flow-2)
        if self.inline_drill_fix.is_some() {
            let mut inline_outcome = InlineDrillFixOutcome::None;
            let mut apply_target: Option<(usize, pcb_ir::CoordinateFormat)> = None;
            let reloading = self.pending_layer_reload.is_some() || self.pending_import.is_some();
            egui::Panel::right("inline_drill_fix_card")
                .resizable(false)
                .exact_size(275.0)
                .show(ui, |ui| {
                    if let Some(state) = &mut self.inline_drill_fix {
                        inline_outcome = show_inline_drill_format_card(ui, state, reloading);
                        if let InlineDrillFixOutcome::ApplyAndRecheck(fmt) = inline_outcome {
                            apply_target = Some((state.layer_idx, fmt));
                        }
                    }
                });
            match inline_outcome {
                InlineDrillFixOutcome::ApplyAndRecheck(_) => {
                    if let Some((li, fmt)) = apply_target {
                        self.apply_inline_drill_format(li, fmt, ctx.clone());
                    }
                }
                InlineDrillFixOutcome::Close => {
                    self.inline_drill_fix = None;
                }
                InlineDrillFixOutcome::None => {}
            }
        }

        // Center GPU viewport canvas
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ui, |ui| {
                let rect = ui.available_rect_before_wrap();
                let ppp = ui.ctx().pixels_per_point();
                self.last_viewport_rect = rect;
                self.last_ppp = ppp;

                let ui_dark = ui.visuals().dark_mode;
                paint_canvas_background(ui.painter(), rect, &self.config.appearance, ui_dark);

                if self.needs_fit_on_next_frame && self.board.is_some() {
                    self.fit_board_to_view();
                    self.needs_fit_on_next_frame = false;
                }

                if self.board.is_none() {
                    if self.roam_pan.active {
                        self.end_camera_roam(&ctx, true);
                    }
                    let recent_preview: Vec<(String, Vec<PathBuf>)> = self
                        .config
                        .recent_imports
                        .iter()
                        .take(4)
                        .map(|r| (r.label.clone(), r.paths.clone()))
                        .collect();
                    let extra_h = if recent_preview.is_empty() {
                        0.0
                    } else {
                        28.0 + recent_preview.len() as f32 * 22.0
                    };
                    let top_pad = ((rect.height() - (210.0 + extra_h)) * 0.5).max(16.0);
                    let mut open_recent_paths: Option<Vec<PathBuf>> = None;
                    let mut open_import_clicked = false;
                    let mut open_sample_clicked = false;
                    let canvas_dark = canvas_bg_is_dark(&self.config.appearance, ui_dark);
                    let title_col = if canvas_dark {
                        Color32::from_rgb(240, 244, 250)
                    } else {
                        Color32::from_rgb(24, 30, 40)
                    };
                    let sub_col = if canvas_dark {
                        Color32::from_rgb(180, 194, 214)
                    } else {
                        Color32::from_rgb(72, 82, 98)
                    };
                    let link_col = if canvas_dark {
                        Color32::from_rgb(120, 195, 255)
                    } else {
                        Color32::from_rgb(0, 102, 195)
                    };
                    ui.vertical_centered(|ui| {
                        ui.add_space(top_pad);
                        ui.add(app_logo(72.0));
                        ui.add_space(8.0);
                        ui.label(
                            egui::RichText::new(format!(
                                "GerberKit v{}",
                                env!("CARGO_PKG_VERSION")
                            ))
                            .heading()
                            .strong()
                            .color(title_col),
                        );
                        ui.label(egui::RichText::new("Anders Brandt").color(sub_col));
                        ui.add_space(8.0);
                        ui.label(
                            egui::RichText::new(
                                "Drop a .zip archive, folder, or Gerber/Excellon files here — or use File > Import...",
                            )
                            .color(sub_col),
                        );
                        ui.add_space(12.0);
                        ui.horizontal(|ui| {
                            let btn_w = 160.0;
                            let gap = 10.0;
                            let total_w = btn_w * 2.0 + gap;
                            let left_pad = ((ui.available_width() - total_w) * 0.5).max(0.0);
                            ui.add_space(left_pad);
                            if ui
                                .add(
                                    egui::Button::new("Import... (Ctrl+O)")
                                        .min_size(egui::vec2(btn_w, 30.0)),
                                )
                                .clicked()
                            {
                                open_import_clicked = true;
                            }
                            ui.add_space(gap);
                            if ui
                                .add(
                                    egui::Button::new("Open Sample Board")
                                        .min_size(egui::vec2(btn_w, 30.0)),
                                )
                                .on_hover_text("Load a built-in minimal 2-layer demo board")
                                .clicked()
                            {
                                open_sample_clicked = true;
                            }
                        });
                        if !recent_preview.is_empty() {
                            ui.add_space(14.0);
                            ui.label(egui::RichText::new("Recent").strong().color(sub_col));
                            ui.add_space(4.0);
                            for (label, paths) in &recent_preview {
                                let hover = paths
                                    .first()
                                    .map(|p| p.display().to_string())
                                    .unwrap_or_default();
                                if ui
                                    .link(egui::RichText::new(label).color(link_col))
                                    .on_hover_text(hover)
                                    .clicked()
                                {
                                    open_recent_paths = Some(paths.clone());
                                }
                            }
                        }
                    });
                    if hovering_files && !self.import_dialog.open {
                        paint_drop_overlay(ui.painter(), rect);
                    }
                    if open_import_clicked {
                        self.open_import_dialog();
                    } else if open_sample_clicked {
                        self.open_sample_board(ctx.clone());
                    } else if let Some(paths) = open_recent_paths {
                        self.import_dialog.stage_fresh(&paths, None, None);
                    }
                    return;
                }

                let response = ui.allocate_rect(rect, Sense::click_and_drag());

                // Safety invariant: always exit Camera Roam if window loses focus, modal opens,
                // or the active trigger (Middle Mouse Button or Roam Hold key) is released.
                let roam_binding = self.config.keybindings.roam_hold.clone();
                let can_use_roam_key = !ctx.egui_wants_keyboard_input()
                    && !self.any_modal_open()
                    && !self.settings_dialog.is_capturing_key();
                let roam_key_pressed =
                    can_use_roam_key && shortcuts::shortcut_pressed(&ctx, &roam_binding);
                let roam_key_down =
                    can_use_roam_key && shortcuts::binding_key_down(&ctx, &roam_binding);

                let (window_focused, mmb_down, mmb_pressed, raw_mouse_delta) = ctx.input(|i| {
                    let mut raw = egui::Vec2::ZERO;
                    for ev in &i.events {
                        if let egui::Event::MouseMoved(d) = ev {
                            raw += *d;
                        }
                    }
                    (
                        i.focused,
                        i.pointer.button_down(egui::PointerButton::Middle),
                        i.pointer.button_pressed(egui::PointerButton::Middle),
                        raw,
                    )
                });
                if self.roam_pan.active {
                    let should_exit = match self.roam_pan.trigger {
                        Some(RoamTrigger::MiddleMouse) => {
                            !window_focused
                                || !mmb_down
                                || self.any_modal_open()
                                || self.config.viewport.pan_mode != PanMode::CameraRoam
                        }
                        Some(RoamTrigger::Key) => {
                            !window_focused || !roam_key_down || !can_use_roam_key
                        }
                        None => true,
                    };
                    if should_exit {
                        let was_unmoved_space_tap = self.roam_pan.trigger == Some(RoamTrigger::Key)
                            && !self.roam_pan.moved
                            && !roam_key_down
                            && roam_binding.eq_ignore_ascii_case("Space");
                        self.end_camera_roam(&ctx, window_focused);
                        // In Diff Mode, a quick Space tap (no pointer motion) blinks Old <-> New.
                        if was_unmoved_space_tap && let Some(session) = &mut self.diff_session {
                            session.auto_blink_hz = None;
                            let next_new = !session.style.blink_override.unwrap_or(false);
                            session.blink_show_new = next_new;
                            session.style.blink_override = Some(next_new);
                        }
                    }
                }

                // Cursor world tracking + magnetic snap preview for P2P ruler (paused during Camera Roam)
                if !self.roam_pan.active
                    && let Some(pointer) = response.hover_pos()
                {
                    let world_pt = screen_to_world(pointer, &self.camera, rect, ppp);
                    self.cursor_world_nm = world_pt;

                    let snap_px = self.config.viewport.snap_radius_px.clamp(4.0, 32.0) as f64;
                    if let Some(session) = &self.diff_session
                        && session.snap_align != SnapAlignState::Off
                        && let Some(board_old) = &self.board
                    {
                        let snap_radius_nm = (snap_px * self.camera.nm_per_pixel).round() as i64;
                        self.active_snap = match session.snap_align {
                            SnapAlignState::PickOld => find_nearest_snap_indexed(
                                &board_old.layers,
                                &self.spatial_indices,
                                board_old.profile.as_ref(),
                                world_pt,
                                snap_radius_nm,
                            ),
                            SnapAlignState::PickNew { .. } => {
                                let unshifted = session.alignment.unapply(world_pt);
                                find_nearest_snap_indexed(
                                    &session.board_new.layers,
                                    &session.spatial_indices_new,
                                    session.board_new.profile.as_ref(),
                                    unshifted,
                                    snap_radius_nm,
                                )
                                .map(|mut s| {
                                    s.point = session.alignment.apply(s.point);
                                    s
                                })
                            }
                            SnapAlignState::Off => None,
                        };
                    } else if self.ruler_mode == RulerMode::PointToPoint
                        && self.config.viewport.magnetic_snap
                        && let Some(board) = &self.board
                    {
                        let snap_radius_nm = (snap_px * self.camera.nm_per_pixel).round() as i64;
                        self.active_snap = find_nearest_snap_indexed(
                            &board.layers,
                            &self.spatial_indices,
                            board.profile.as_ref(),
                            world_pt,
                            snap_radius_nm,
                        );
                    } else {
                        self.active_snap = None;
                    }
                }

                // Smooth cursor-centered zoom (pinch / Ctrl+scroll in all modes; scroll wheel in Mouse mode)
                // and 2-finger scroll panning in Trackpad mode.
                let flip = if self.camera.flipped_x { -1.0 } else { 1.0 };
                if !self.roam_pan.active && response.hovered() {
                    let (pinch_zoom, scroll_delta) =
                        ui.input(|i| (i.zoom_delta() as f64, i.smooth_scroll_delta));
                    if (pinch_zoom - 1.0).abs() > 1e-4
                        && let Some(pointer) = response.hover_pos()
                    {
                        let sx = ((pointer.x - rect.left()) * ppp) as f64;
                        let sy = ((pointer.y - rect.top()) * ppp) as f64;
                        let w_px = (rect.width() * ppp).max(1.0) as f64;
                        let h_px = (rect.height() * ppp).max(1.0) as f64;
                        self.camera.zoom_at(pinch_zoom, sx, sy, w_px, h_px);
                    } else {
                        match self.config.viewport.input_device {
                            InputDeviceMode::Mouse => {
                                let scroll_y = scroll_delta.y;
                                if scroll_y.abs() > 0.01
                                    && let Some(pointer) = response.hover_pos()
                                {
                                    let sens =
                                        self.config.viewport.zoom_sensitivity.clamp(1.02, 2.0)
                                            as f64;
                                    let dir = if self.config.viewport.invert_scroll_zoom {
                                        -1.0
                                    } else {
                                        1.0
                                    };
                                    let factor = sens.powf((scroll_y as f64 / 40.0) * dir);
                                    let sx = ((pointer.x - rect.left()) * ppp) as f64;
                                    let sy = ((pointer.y - rect.top()) * ppp) as f64;
                                    let w_px = (rect.width() * ppp).max(1.0) as f64;
                                    let h_px = (rect.height() * ppp).max(1.0) as f64;
                                    self.camera.zoom_at(factor, sx, sy, w_px, h_px);
                                }
                            }
                            InputDeviceMode::Trackpad => {
                                if scroll_delta.x.abs() > 0.01 || scroll_delta.y.abs() > 0.01 {
                                    self.camera.center_x_nm -= (scroll_delta.x * ppp) as f64
                                        * self.camera.nm_per_pixel
                                        * flip;
                                    self.camera.center_y_nm +=
                                        (scroll_delta.y * ppp) as f64 * self.camera.nm_per_pixel;
                                }
                            }
                        }
                    }
                }

                // Pan: Hold-Key Camera Roam, Middle Mouse Button (CameraRoam / CanvasDrag), and Right-Drag Pan
                if !self.roam_pan.active
                    && roam_key_pressed
                    && response.hovered()
                    && let Some(pointer) = response.hover_pos()
                {
                    self.begin_camera_roam(&ctx, pointer, RoamTrigger::Key);
                } else if !self.roam_pan.active
                    && self.config.viewport.pan_mode == PanMode::CameraRoam
                    && mmb_pressed
                    && !self.any_modal_open()
                    && let Some(pointer) = response.hover_pos()
                {
                    self.begin_camera_roam(&ctx, pointer, RoamTrigger::MiddleMouse);
                } else if self.roam_pan.active && raw_mouse_delta != egui::Vec2::ZERO {
                    self.roam_pan.moved = true;
                    let roam_sens = self.config.viewport.roam_sensitivity.clamp(0.5, 10.0) as f64;
                    let scale = self.camera.nm_per_pixel * roam_sens;
                    // Camera Roam: moving mouse up (-y) moves view up (+center_y);
                    // moving mouse right (+x) moves view right (+center_x, flipped when bottom view).
                    self.camera.center_x_nm += raw_mouse_delta.x as f64 * scale * flip;
                    self.camera.center_y_nm -= raw_mouse_delta.y as f64 * scale;
                    #[cfg(target_os = "windows")]
                    ctx.send_viewport_cmd(egui::ViewportCommand::CursorPosition(rect.center()));
                } else if !self.roam_pan.active {
                    let mmb_drag = self.config.viewport.pan_mode == PanMode::CanvasDrag
                        && response.dragged_by(egui::PointerButton::Middle);
                    let rmb_drag = self.config.viewport.right_drag_pan
                        && response.dragged_by(egui::PointerButton::Secondary);
                    if mmb_drag || rmb_drag {
                        ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
                        let delta = response.drag_delta();
                        self.camera.center_x_nm -=
                            (delta.x * ppp) as f64 * self.camera.nm_per_pixel * flip;
                        self.camera.center_y_nm +=
                            (delta.y * ppp) as f64 * self.camera.nm_per_pixel;
                    }
                }

                // Marquee (Box) Multi-Select via Shift + Left-Drag (§6.5, #74)
                let shift_held = ctx.input(|i| i.modifiers.shift);
                if !self.roam_pan.active
                    && self.ruler_mode == RulerMode::Off
                    && self.diff_session.is_none()
                    && !self.two_object_align.active
                {
                    if shift_held && response.drag_started_by(egui::PointerButton::Primary) {
                        self.marquee_drag_start = response.interact_pointer_pos();
                        self.marquee_drag_current = self.marquee_drag_start;
                    }
                    if self.marquee_drag_start.is_some()
                        && response.dragged_by(egui::PointerButton::Primary)
                    {
                        self.marquee_drag_current = response.interact_pointer_pos();
                    }
                    if let (Some(start), Some(end)) =
                        (self.marquee_drag_start, self.marquee_drag_current)
                        && response.drag_stopped_by(egui::PointerButton::Primary)
                    {
                        self.marquee_drag_start = None;
                        self.marquee_drag_current = None;
                        if (end - start).length() > 4.0
                            && let Some(board) = &self.board
                        {
                            let p0 = screen_to_world(start, &self.camera, rect, ppp);
                            let p1 = screen_to_world(end, &self.camera, rect, ppp);
                            let bbox = pcb_ir::BBoxNm::new(
                                PointNm::new(p0.x.min(p1.x), p0.y.min(p1.y)),
                                PointNm::new(p0.x.max(p1.x), p0.y.max(p1.y)),
                            );
                            let fully_enclosed = end.x >= start.x;
                            let mut selected = Vec::new();
                            for (li, layer) in board.layers.iter().enumerate() {
                                if !self.layer_displays.get(li).is_some_and(|d| d.visible) {
                                    continue;
                                }
                                if let Some(index) = self.spatial_indices.get(li) {
                                    for hit in index.query_bbox_features(layer, bbox, fully_enclosed) {
                                        selected.push((li, hit.primitive_index));
                                    }
                                }
                            }
                            if selected.len() == 1 {
                                let (li, pi) = selected[0];
                                self.overlap_stack = selected;
                                self.overlap_index = 0;
                                self.multi_selection.clear();
                                self.active_selection = ActiveSelection::Primitive(li, pi);
                            } else if selected.len() > 1 {
                                self.overlap_stack.clear();
                                self.overlap_index = 0;
                                self.active_selection = ActiveSelection::Multi(selected.clone());
                                self.multi_selection = selected;
                            } else {
                                self.overlap_stack.clear();
                                self.overlap_index = 0;
                                self.multi_selection.clear();
                                self.active_selection = ActiveSelection::None;
                            }
                        }
                    }
                }

                // Click / double-click interactions
                if !self.roam_pan.active
                    && response.double_clicked_by(egui::PointerButton::Primary)
                    && let Some(pos) = response.interact_pointer_pos()
                {
                    let world_pt = screen_to_world(pos, &self.camera, rect, ppp);
                    let hits = self.hit_test_all_visible(world_pt);
                    if !hits.is_empty() {
                        let first = hits[0];
                        self.multi_selection.clear();
                        self.overlap_stack = hits;
                        self.overlap_index = 0;
                        self.active_selection = ActiveSelection::Primitive(first.0, first.1);
                        if self.overlap_stack.len() > 1 {
                            self.overlap_popup_pos = Some(pos);
                        }
                    }
                } else if !self.roam_pan.active
                    && response.clicked_by(egui::PointerButton::Primary)
                    && let Some(pos) = response.interact_pointer_pos()
                {
                    let world_pt = screen_to_world(pos, &self.camera, rect, ppp);
                    self.overlap_popup_pos = None;

                    // Intercept click for 2-Point Snap Alignment in Diff Mode
                    let handled_snap_align = if let Some(session) = &mut self.diff_session
                        && session.snap_align != SnapAlignState::Off
                    {
                        let snapped = self.active_snap.map_or(world_pt, |s| s.point);
                        match session.snap_align {
                            SnapAlignState::PickOld => {
                                session.snap_align = SnapAlignState::PickNew { p_old: snapped };
                                self.show_toast("Now click the matching feature on the NEW board");
                            }
                            SnapAlignState::PickNew { p_old } => {
                                let p_new_unshifted = session.alignment.unapply(snapped);
                                let offset =
                                    pcb_diff::align_from_two_points(p_old, p_new_unshifted);
                                pending_diff_actions.push(DiffUiAction::SetAlignment(offset));
                                self.show_toast("2-Point Snap Alignment applied");
                            }
                            SnapAlignState::Off => {}
                        }
                        true
                    } else {
                        false
                    };

                    if !handled_snap_align {
                        if self.picking_custom_datum {
                            let pt = self.active_snap.map_or(world_pt, |s| s.point);
                            self.user_datum_nm = pt;
                            self.project_origin_mode = crate::project::ProjectOriginMode::UserDatum;
                            self.picking_custom_datum = false;
                            self.mark_project_dirty();
                            self.show_toast(format!(
                                "Custom Datum set to {}",
                                self.config.units.format_point(pt)
                            ));
                        } else if self.two_object_align.active {
                            let hits = self.hit_test_all_visible(world_pt);
                            let picked = if let Some((src_li, _, _)) = self.two_object_align.source
                            {
                                hits.iter()
                                    .copied()
                                    .find(|&(li, _)| li != src_li)
                                    .or_else(|| hits.first().copied())
                            } else {
                                hits.first().copied()
                            };
                            if let Some((li, pi)) = picked {
                                self.handle_two_object_align_pick(li, pi);
                            }
                        } else {
                            match self.ruler_mode {
                                RulerMode::PointToPoint => {
                                    let pt = self.active_snap.map_or(world_pt, |s| s.point);
                                    if self.p2p_start.is_none() || self.p2p_end.is_some() {
                                        self.p2p_start = Some(pt);
                                        self.p2p_end = None;
                                    } else {
                                        self.p2p_end = Some(pt);
                                    }
                                }
                                RulerMode::MinEdgeGap => {
                                    let hits = self.hit_test_all_visible(world_pt);
                                    if let Some(&picked) = hits.first() {
                                        if self.gap_feature_a.is_none()
                                            || self.gap_feature_b.is_some()
                                        {
                                            self.gap_feature_a = Some(picked);
                                            self.gap_feature_b = None;
                                            self.gap_result = None;
                                        } else if let (Some(fa), Some(board)) =
                                            (self.gap_feature_a, &self.board)
                                        {
                                            self.gap_feature_b = Some(picked);
                                            self.gap_result = min_edge_gap(
                                                &board.layers[fa.0],
                                                fa.1,
                                                &board.layers[picked.0],
                                                picked.1,
                                            );
                                        }
                                    }
                                }
                                RulerMode::Off if ctx.input(|i| i.modifiers.command) => {
                                    self.handle_ctrl_click_net(world_pt);
                                }
                                RulerMode::Off => {
                                    let hits = self.hit_test_all_visible(world_pt);
                                    if shift_held {
                                        if let Some(&picked) = hits.first() {
                                            if self.multi_selection.is_empty()
                                                && let Some(&cur) =
                                                    self.overlap_stack.get(self.overlap_index)
                                            {
                                                self.multi_selection.push(cur);
                                            }
                                            if let Some(pos_idx) = self
                                                .multi_selection
                                                .iter()
                                                .position(|&x| x == picked)
                                            {
                                                self.multi_selection.remove(pos_idx);
                                            } else {
                                                self.multi_selection.push(picked);
                                            }
                                            if self.multi_selection.len() > 1 {
                                                self.overlap_stack.clear();
                                                self.overlap_index = 0;
                                                self.active_selection = ActiveSelection::Multi(
                                                    self.multi_selection.clone(),
                                                );
                                            } else if let Some(&(li, pi)) =
                                                self.multi_selection.first()
                                            {
                                                self.overlap_stack = vec![(li, pi)];
                                                self.overlap_index = 0;
                                                self.multi_selection.clear();
                                                self.active_selection =
                                                    ActiveSelection::Primitive(li, pi);
                                            } else {
                                                self.overlap_stack.clear();
                                                self.overlap_index = 0;
                                                self.active_selection = ActiveSelection::None;
                                            }
                                        }
                                    } else {
                                        self.multi_selection.clear();
                                        self.overlap_stack = hits;
                                        self.overlap_index = 0;
                                        self.active_selection = self
                                            .overlap_stack
                                            .first()
                                            .map_or(ActiveSelection::None, |&(li, pi)| {
                                                ActiveSelection::Primitive(li, pi)
                                            });
                                    }
                                }
                            }
                        }
                    }
                }

                // Short right-click canvas context menu (net highlight / extraction)
                if !self.roam_pan.active && self.diff_session.is_none() {
                    let world_pt = response
                        .interact_pointer_pos()
                        .map(|p| screen_to_world(p, &self.camera, rect, ppp));
                    self.show_canvas_context_menu(&ctx, &response, world_pt);
                }

                // 1. Schedule GPU BoardRenderer wgpu paint callback
                // Use fast 1x single-pass Stencil8 during active pan/zoom, automatically upgrading
                // to crisp 4x MSAA 100 ms after camera motion settles.
                if self.camera != self.prev_camera {
                    self.prev_camera = self.camera;
                    self.last_camera_motion = Some(Instant::now());
                }
                let use_msaa = self
                    .last_camera_motion
                    .is_none_or(|t| t.elapsed() >= Duration::from_millis(100));
                if !use_msaa {
                    ui.ctx().request_repaint_after(Duration::from_millis(110));
                }

                if let Some(board) = &self.board {
                    let viewport_px = (
                        (rect.width() * ppp).round().max(1.0) as u32,
                        (rect.height() * ppp).round().max(1.0) as u32,
                    );
                    let diff_payload = self.diff_session.as_ref().map(|session| {
                        DiffViewportPayload {
                            board_new: Arc::clone(&session.board_new),
                            board_new_gen: session.board_new_gen,
                            alignment_nm: PointNm::new(
                                session.alignment.dx_nm,
                                session.alignment.dy_nm,
                            ),
                            items: session.build_render_items(&self.layer_displays),
                            style: session.style,
                        }
                    });
                    let cb = egui_wgpu::Callback::new_paint_callback(
                        rect,
                        BoardViewportCallback {
                            board: Arc::clone(board),
                            board_gen: self.board_gen,
                            layer_revs: self.layer_revs.clone(),
                            layer_displays: self.effective_layer_displays(),
                            camera: self.camera,
                            viewport_px,
                            use_msaa,
                            render_mode: self.render_mode,
                            realistic_style: self.realistic_style,
                            diff_payload,
                            highlighted_physical_net: self.viewport_net_highlight(),
                        },
                    );
                    ui.painter().add(cb);

                    let painter = ui.painter_at(rect);

                    // Diff active region / drill change highlight box
                    if let Some(session) = &self.diff_session
                        && (session.highlight_bbox.is_some() || session.highlight_point.is_some())
                    {
                        paint_diff_highlight(
                            &painter,
                            rect,
                            &self.camera,
                            ppp,
                            session.highlight_bbox,
                            session.highlight_point,
                        );
                    }

                    // 2. Auto-scaling CAD grid
                    let canvas_dark = canvas_bg_is_dark(&self.config.appearance, ui_dark);
                    if self.config.viewport.show_grid {
                        paint_grid(
                            &painter,
                            rect,
                            &self.camera,
                            ppp,
                            self.config.units.primary,
                            canvas_dark,
                        );
                    }

                    // 3. Highlighted Drills & Apertures instances
                    let gold_hl = if canvas_dark {
                        Color32::from_rgb(255, 215, 75)
                    } else {
                        Color32::from_rgb(185, 110, 0)
                    };
                    let cyan_hl = if canvas_dark {
                        Color32::from_rgb(120, 235, 255)
                    } else {
                        Color32::from_rgb(0, 110, 195)
                    };
                    let green_hl = if canvas_dark {
                        Color32::from_rgb(120, 255, 150)
                    } else {
                        Color32::from_rgb(18, 130, 62)
                    };
                    if !self.highlighted_features.is_empty() {
                        paint_feature_highlights(
                            &painter,
                            board,
                            &self.layer_displays,
                            &self.highlighted_features,
                            &self.camera,
                            rect,
                            ppp,
                            gold_hl,
                        );
                    }

                    // 4. Selected feature highlight (and Edge-Gap A/B features)
                    if let Some(&sel) = self.overlap_stack.get(self.overlap_index) {
                        let sel_group = expand_selection_group(board, sel);
                        paint_feature_highlights(
                            &painter,
                            board,
                            &self.layer_displays,
                            &sel_group,
                            &self.camera,
                            rect,
                            ppp,
                            cyan_hl,
                        );
                    }
                    if !self.multi_selection.is_empty() {
                        paint_feature_highlights(
                            &painter,
                            board,
                            &self.layer_displays,
                            &self.multi_selection,
                            &self.camera,
                            rect,
                            ppp,
                            cyan_hl,
                        );
                    }
                    if let (Some(ms), Some(me)) =
                        (self.marquee_drag_start, self.marquee_drag_current)
                    {
                        let mrect = Rect::from_two_pos(ms, me);
                        painter.rect_filled(
                            mrect,
                            egui::CornerRadius::ZERO,
                            Color32::from_rgba_unmultiplied(
                                cyan_hl.r(),
                                cyan_hl.g(),
                                cyan_hl.b(),
                                36,
                            ),
                        );
                        painter.rect_stroke(
                            mrect,
                            egui::CornerRadius::ZERO,
                            egui::Stroke::new(1.5, cyan_hl),
                            egui::StrokeKind::Inside,
                        );
                    }
                    if let Some(fa) = self.gap_feature_a {
                        paint_feature_highlights(
                            &painter,
                            board,
                            &self.layer_displays,
                            &[fa],
                            &self.camera,
                            rect,
                            ppp,
                            green_hl,
                        );
                    }
                    if let Some(fb) = self.gap_feature_b {
                        paint_feature_highlights(
                            &painter,
                            board,
                            &self.layer_displays,
                            &[fb],
                            &self.camera,
                            rect,
                            ppp,
                            green_hl,
                        );
                    }

                    // 4.2. Selected Pre-Flight finding canvas markers (CAM-03)
                    if self.diagnostics_open
                        && self.diagnostics_tab == DiagnosticsTab::PreFlight
                        && let Some(sel_row) = self.preflight_selected_row
                        && let Some(finding) = self
                            .preflight_report
                            .as_ref()
                            .and_then(|r| r.findings.get(sel_row))
                    {
                        let is_reg = matches!(
                            finding.rule_id,
                            pcb_drc::PreflightRuleId::PF003DrillRegistrationMismatch
                                | pcb_drc::PreflightRuleId::PF004LayerExtentsOutsideProfile
                        );
                        let profile_bb = if is_reg {
                            board.profile.as_ref().and_then(|p| {
                                let mut bb: Option<pcb_ir::BBoxNm> = None;
                                for seg in &p.outer.segments {
                                    let (s, e) = match *seg {
                                        pcb_ir::ContourSegment::Line { start, end }
                                        | pcb_ir::ContourSegment::Arc { start, end, .. } => {
                                            (start, end)
                                        }
                                    };
                                    bb = Some(match bb {
                                        Some(b) => b.expand_point(s).expand_point(e),
                                        None => pcb_ir::BBoxNm::from_point(s).expand_point(e),
                                    });
                                }
                                bb
                            })
                        } else {
                            None
                        };
                        let offending_bb = if is_reg {
                            finding
                                .layer_idx
                                .and_then(|li| board.layers.get(li))
                                .and_then(|l| l.bbox)
                        } else {
                            None
                        };
                        let time_secs = ctx.input(|i| i.time);
                        paint_preflight_marker(
                            &painter,
                            rect,
                            &self.camera,
                            ppp,
                            finding.location_nm,
                            finding.rule_id.code(),
                            finding.severity == pcb_drc::PreflightSeverity::Error,
                            profile_bb,
                            offending_bb,
                            time_secs,
                            canvas_dark,
                        );
                        if finding.location_nm.is_some() {
                            ctx.request_repaint_after(Duration::from_millis(60));
                        }
                    }

                    // 4.4. Per-layer Component RefDes labels (independent of origin marker eye toggle)
                    if !self.component_refdes_visible.is_empty() && self.diff_session.is_none() {
                        paint_component_refdes_overlay(
                            &painter,
                            board,
                            &self.layer_displays,
                            &self.component_refdes_visible,
                            &self.camera,
                            rect,
                            ppp,
                            canvas_dark,
                        );
                    }

                    // 4.5. IPC-D-356 test-point markers, selected-net halo & MST ratsnest
                    if self.show_ipc356_overlay || self.selected_net.is_some() {
                        paint_netlist_overlay(
                            &painter,
                            board,
                            self.netlist_index.as_ref(),
                            self.show_ipc356_overlay,
                            self.selected_net,
                            self.show_ipc356_ratsnest,
                            &self.camera,
                            rect,
                            ppp,
                        );
                    }

                    // 5. Magnetic snap & Ruler overlays
                    if let Some(snap) = self.active_snap {
                        paint_snap_indicator(&painter, snap, &self.camera, rect, ppp);
                    }
                    if self.ruler_mode == RulerMode::PointToPoint
                        && let Some(start) = self.p2p_start
                    {
                        let end = self
                            .p2p_end
                            .or_else(|| self.active_snap.map(|s| s.point))
                            .unwrap_or(self.cursor_world_nm);
                        paint_p2p_ruler(
                            &painter,
                            start,
                            end,
                            &self.camera,
                            rect,
                            ppp,
                            &self.config.units,
                        );
                    }
                    if self.ruler_mode == RulerMode::MinEdgeGap
                        && let Some(gap) = self.gap_result
                    {
                        paint_edge_gap_ruler(
                            &painter,
                            gap,
                            &self.camera,
                            rect,
                            ppp,
                            &self.config.units,
                        );
                    }
                }
            });

        // Double-click Overlapping Hits cursor-anchored popup
        if let (Some(popup_pos), Some(board)) = (self.overlap_popup_pos, &self.board) {
            let mut close_popup = false;
            egui::Area::new(egui::Id::from(ctx.viewport_id()).with("overlap_hits_popup"))
                .fixed_pos(popup_pos + egui::vec2(10.0, 10.0))
                .order(egui::Order::Foreground)
                .show(&ctx, |ui| {
                    egui::Frame::popup(ui.style()).show(ui, |ui| {
                        ui.strong("Overlapping Hits");
                        ui.separator();
                        for (i, &(li, pi)) in self.overlap_stack.iter().enumerate() {
                            let Some(layer) = board.layers.get(li) else {
                                continue;
                            };
                            let Some(prim) = layer.primitives.get(pi) else {
                                continue;
                            };
                            let label =
                                if let Some(comp) = resolve_component_selection(board, li, pi) {
                                    if let Some(refdes) = &comp.refdes {
                                        format!(
                                            "{} — {refdes} ({})",
                                            comp.part_kind.label(),
                                            layer.name
                                        )
                                    } else {
                                        format!("{} — {}", comp.part_kind.label(), layer.name)
                                    }
                                } else {
                                    let net_s = if prim.meta_id.is_none() {
                                        String::new()
                                    } else {
                                        match &board.meta.get(prim.meta_id).nets {
                                            NetRef::Nets(syms) => syms
                                                .first()
                                                .and_then(|&s| board.interner.resolve(s))
                                                .map(|n| format!(" [{n}]"))
                                                .unwrap_or_default(),
                                            _ => String::new(),
                                        }
                                    };
                                    format!(
                                        "{} — {}{}",
                                        primitive_kind_title(&prim.kind),
                                        layer.name,
                                        net_s
                                    )
                                };
                            let selected = i == self.overlap_index;
                            let resp = ui.selectable_label(selected, label);
                            if resp.hovered() {
                                self.overlap_index = i;
                            }
                            if resp.clicked() {
                                self.overlap_index = i;
                                close_popup = true;
                            }
                        }
                    });
                });
            if close_popup {
                self.overlap_popup_pos = None;
            }
        }

        // Command & Jump Palette modal (Ctrl+K / / / Ctrl+F)
        if let Some(action) = show_command_palette(
            &ctx,
            &mut self.palette_open,
            &mut self.palette_query,
            self.board.as_deref(),
            &self.config.units,
        ) {
            match action {
                PaletteAction::JumpToPoint(pt) => self.jump_camera_to(pt),
                PaletteAction::FocusLayer(li) => {
                    if let Some(disp) = self.layer_displays.get_mut(li) {
                        disp.visible = true;
                    }
                    if li < self.expanded_layers.len() {
                        self.expanded_layers[li] = true;
                    }
                    self.left_tab = LeftTab::Layers;
                    self.left_drawer_open = true;
                }
                PaletteAction::SelectFeature(li, pi, pt) => {
                    self.multi_selection.clear();
                    self.overlap_stack = vec![(li, pi)];
                    self.overlap_index = 0;
                    self.active_selection = ActiveSelection::Primitive(li, pi);
                    self.jump_camera_to(pt);
                }
                PaletteAction::OpenImport => {
                    self.open_import_dialog();
                }
                PaletteAction::EditStackup => {
                    self.open_stackup_editor(None, None);
                }
                PaletteAction::OpenDiff => {
                    self.open_diff_import_dialog();
                }
                PaletteAction::OpenSettings => {
                    self.settings_dialog.open = true;
                }
                PaletteAction::ToggleInputDevice => {
                    self.toggle_input_device();
                }
                PaletteAction::SelectNet(ni) => {
                    self.selected_net = Some(ni);
                    self.active_selection = ActiveSelection::Net(ni);
                    self.left_tab = LeftTab::Nets;
                    self.left_drawer_open = true;
                    self.fit_net_to_view(ni);
                }
            }
        }

        // Settings dialog modal (Edit -> Settings... / Ctrl+,)
        let touch_tol_before = self.config.netlist.touch_tolerance_um;
        let settings_outcome = show_settings_dialog(
            &ctx,
            &mut self.settings_dialog,
            &mut self.config,
            self.board.is_some(),
        );
        if let Some(theme) = settings_outcome.theme_changed {
            self.apply_theme_visuals(&ctx, theme);
        }
        if settings_outcome.saved {
            let _ = self.config.save();
            if self.config.netlist.touch_tolerance_um != touch_tol_before && self.board.is_some() {
                self.reextract_physical_nets(&ctx);
            }
        }
        if settings_outcome.apply_layer_colors_to_board {
            self.apply_layer_colors_to_loaded_board(settings_outcome.saved);
        }
        if settings_outcome.apply_opacity_to_board {
            self.apply_opacity_to_loaded_board(settings_outcome.saved);
        }
        if settings_outcome.realistic_defaults_changed {
            self.realistic_style = self.config.appearance.to_realistic_style();
        }
        if settings_outcome.diff_defaults_changed
            && let Some(session) = &mut self.diff_session
        {
            session.style.palette = self.config.appearance.diff_palette.to_diff_palette();
            session.style.unchanged_opacity = self
                .config
                .appearance
                .diff_unchanged_opacity
                .clamp(0.05, 0.85);
        }
        if settings_outcome.saved {
            self.show_toast("Settings saved");
        }
        if settings_outcome.open_config_file {
            self.open_config_file();
        }

        // Process deferred Diff UI actions (jumps, alignment, relink, swap, exit)
        for act in pending_diff_actions {
            self.apply_diff_action(act, &ctx);
        }

        // Unified Import / Edit Stackup modal dialog -> launches parallel background import thread
        if let Some(commit) = self.import_dialog.show(&ctx, self.board.as_deref()) {
            self.start_background_import(
                commit.plan,
                commit.mode,
                commit.sources,
                commit.is_edit_loaded,
                ctx.clone(),
            );
        }

        if hovering_files && self.board.is_some() && !self.import_dialog.open {
            paint_drop_overlay(
                &ctx.layer_painter(egui::LayerId::new(
                    egui::Order::Foreground,
                    egui::Id::unique("main_window_drop_overlay"),
                )),
                self.last_viewport_rect,
            );
        }

        // Help, transform, code report & unload modals
        if self.layer_transform_dialog.open
            && let Some(board) = self.board.clone()
            && let Some(act) = show_layer_transform_dialog(
                &ctx,
                &mut self.layer_transform_dialog,
                &board,
                &self.config.units,
            )
        {
            self.handle_layer_transform_action(act, ctx.clone());
        }
        show_code_report_window(
            &ctx,
            &mut self.code_report,
            self.board.as_deref(),
            &self.config.units,
        );
        if let Some(unload_idx) = self.pending_unload_layer {
            let layer_name = self
                .board
                .as_ref()
                .and_then(|b| b.layers.get(unload_idx))
                .map(|l| l.name.clone())
                .unwrap_or_else(|| "this layer".into());
            let mut confirm_unload = false;
            let mut cancel_unload = false;
            let modal = crate::widgets::app_modal(egui::Id::unique("unload_layer_modal")).show(
                &ctx,
                |ui| {
                    ui.set_min_width(320.0);
                    ui.strong("Unload Layer?");
                    ui.add_space(4.0);
                    ui.label(format!(
                    "Remove '{layer_name}' from the active board? Unsaved project changes exist."
                ));
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.button("Cancel").clicked() {
                            cancel_unload = true;
                        }
                        if crate::widgets::danger_outline_button(ui, "Unload Layer").clicked() {
                            confirm_unload = true;
                        }
                    });
                },
            );
            if confirm_unload {
                self.pending_unload_layer = None;
                self.unload_layer_now(unload_idx);
            } else if cancel_unload || modal.should_close() {
                self.pending_unload_layer = None;
            }
        }
        self.show_welcome_modal(&ctx);
        self.show_shortcuts_modal(&ctx);
        self.show_about_modal(&ctx);
        self.show_netlist_verify_modal(&ctx);

        let active_now = self.camera != camera_before || self.pending_import.is_some();
        if self.last_frame_was_active && active_now && dt_ms > 0.1 && dt_ms < 500.0 {
            self.smoothed_frame_ms = self.smoothed_frame_ms * 0.85 + dt_ms * 0.15;
        } else if !active_now && dt_ms > 0.1 && dt_ms < 40.0 {
            self.smoothed_frame_ms = self.smoothed_frame_ms * 0.90 + dt_ms * 0.10;
        }
        self.last_frame_was_active = active_now;
    }
}

/// Stacked icon + compact label button for the left activity rail (`JR-03`).
fn left_rail_icon_tab(
    ui: &mut egui::Ui,
    tab: LeftTab,
    label: &str,
    tooltip: &str,
    active: bool,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(54.0, 42.0), egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let visuals = ui.visuals();
        if active {
            ui.painter().rect_filled(
                rect,
                egui::CornerRadius::same(5),
                visuals.selection.bg_fill.gamma_multiply(0.38),
            );
            let bar = egui::Rect::from_min_size(
                egui::pos2(rect.left() + 1.0, rect.top() + 7.0),
                egui::vec2(3.0, rect.height() - 14.0),
            );
            ui.painter().rect_filled(
                bar,
                egui::CornerRadius::same(2),
                visuals.selection.stroke.color,
            );
        } else if resp.hovered() {
            ui.painter().rect_filled(
                rect,
                egui::CornerRadius::same(5),
                visuals.widgets.hovered.weak_bg_fill,
            );
        }

        let tint = if active {
            visuals.strong_text_color()
        } else {
            visuals.text_color()
        };
        let icon_center = egui::pos2(rect.center().x, rect.top() + 15.0);
        match tab {
            LeftTab::Layers => {
                let icon_rect = egui::Rect::from_center_size(icon_center, egui::vec2(15.0, 15.0));
                Icon::Layers.image(15.0, tint).paint_at(ui, icon_rect);
            }
            LeftTab::Drills => {
                let s = egui::Stroke::new(1.3, tint);
                ui.painter().circle_stroke(icon_center, 5.5, s);
                ui.painter().circle_filled(icon_center, 1.8, tint);
                ui.painter().line_segment(
                    [
                        egui::pos2(icon_center.x - 7.5, icon_center.y),
                        egui::pos2(icon_center.x - 3.5, icon_center.y),
                    ],
                    s,
                );
                ui.painter().line_segment(
                    [
                        egui::pos2(icon_center.x + 3.5, icon_center.y),
                        egui::pos2(icon_center.x + 7.5, icon_center.y),
                    ],
                    s,
                );
            }
            LeftTab::Apertures => {
                let s = egui::Stroke::new(1.3, tint);
                ui.painter().rect_stroke(
                    egui::Rect::from_center_size(
                        egui::pos2(icon_center.x - 3.0, icon_center.y - 2.0),
                        egui::vec2(6.5, 6.5),
                    ),
                    1.0,
                    s,
                    egui::StrokeKind::Inside,
                );
                ui.painter().circle_stroke(
                    egui::pos2(icon_center.x + 3.5, icon_center.y + 2.5),
                    3.5,
                    s,
                );
            }
            LeftTab::Nets => {
                let s = egui::Stroke::new(1.3, tint);
                let p0 = egui::pos2(icon_center.x - 5.0, icon_center.y + 3.5);
                let p1 = egui::pos2(icon_center.x, icon_center.y - 4.0);
                let p2 = egui::pos2(icon_center.x + 5.0, icon_center.y + 3.5);
                ui.painter().line_segment([p0, p1], s);
                ui.painter().line_segment([p1, p2], s);
                ui.painter().circle_filled(p0, 2.0, tint);
                ui.painter().circle_filled(p1, 2.0, tint);
                ui.painter().circle_filled(p2, 2.0, tint);
            }
        }

        let galley =
            ui.painter()
                .layout_no_wrap(label.to_owned(), egui::FontId::proportional(10.0), tint);
        ui.painter().galley(
            egui::pos2(
                rect.center().x - galley.size().x * 0.5,
                rect.bottom() - galley.size().y - 3.5,
            ),
            galley,
            tint,
        );
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(tooltip)
}

/// Paint a translucent drop-zone cue over `rect` while OS files are hovered over the window.
fn paint_drop_overlay(painter: &egui::Painter, rect: Rect) {
    let inner = rect.shrink(12.0);
    painter.rect_filled(
        inner,
        egui::CornerRadius::same(10),
        Color32::from_rgba_unmultiplied(30, 110, 210, 36),
    );
    painter.rect_stroke(
        inner,
        egui::CornerRadius::same(10),
        egui::Stroke::new(2.0, Color32::from_rgb(90, 170, 255)),
        egui::StrokeKind::Inside,
    );
    painter.text(
        inner.center(),
        egui::Align2::CENTER_CENTER,
        "Drop files, folders, or .zip archives to import",
        egui::FontId::proportional(18.0),
        Color32::WHITE,
    );
}
