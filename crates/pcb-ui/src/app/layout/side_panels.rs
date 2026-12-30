//! Left activity rail, compact left drawer, right Inspector dock, and inline drill fix card.

use pcb_ir::PointNm;

use crate::diff_mode::{DiffUiAction, show_diff_layers_panel, show_drill_diff_panel};
use crate::icons::{Icon, icon_button};
use crate::panels::{
    ActiveSelection, CodeReportTab, DrcUiAction, DrillsAndAperturesStats, InlineDrillFixOutcome,
    InspectorAction, NetsPanelAction, PreflightUiAction, collect_highlighted_features,
    show_apertures_panel, show_drc_panel, show_drills_panel, show_inline_drill_format_card,
    show_inspector_panel, show_layers_panel, show_nets_panel, show_preflight_panel,
};

use super::{GerberKitApp, LeftTab};

impl GerberKitApp {
    pub(super) fn render_side_panels(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        pending_diff_actions: &mut Vec<DiffUiAction>,
    ) {
        let has_board = self.board.is_some();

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
                    ui.add_enabled_ui(has_board, |ui| {
                        let dark = ui.visuals().dark_mode;
                        let status_dot_for_counts = |errors: usize, warnings: usize| {
                            if errors > 0 {
                                if dark {
                                    egui::Color32::from_rgb(245, 105, 105)
                                } else {
                                    egui::Color32::from_rgb(210, 45, 45)
                                }
                            } else if warnings > 0 {
                                crate::widgets::warning_amber(dark)
                            } else if dark {
                                egui::Color32::from_rgb(120, 225, 145)
                            } else {
                                egui::Color32::from_rgb(22, 125, 55)
                            }
                        };
                        let preflight_status_dot = if !has_board {
                            None
                        } else {
                            self.preflight_report.as_ref().map(|rep| {
                                status_dot_for_counts(rep.error_count, rep.warning_count)
                            })
                        };
                        let drc_status_dot = if !has_board {
                            None
                        } else {
                            self.drc_report.as_ref().map(|rep| {
                                status_dot_for_counts(rep.error_count, rep.warning_count)
                            })
                        };
                        for (tab, label, tip) in [
                            (LeftTab::Layers, "Layers", "Layers"),
                            (LeftTab::Drills, "Drills", "Drills & Spans"),
                            (LeftTab::Apertures, "Apts", "Gerber Apertures"),
                            (LeftTab::Nets, "Nets", "Nets & Test Points (IPC-D-356)"),
                            (LeftTab::PreFlight, "Audit", "Pre-Flight Audit"),
                            (LeftTab::Drc, "DRC", "Design Rule Check (DRC)"),
                        ] {
                            let active = has_board && self.left_drawer_open && self.left_tab == tab;
                            let badge_dot = match tab {
                                LeftTab::PreFlight => preflight_status_dot,
                                LeftTab::Drc => drc_status_dot,
                                _ => None,
                            };
                            if left_rail_icon_tab(ui, tab, label, tip, active, badge_dot).clicked()
                            {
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
                    });
                    ui.with_layout(egui::Layout::bottom_up(egui::Align::Center), |ui| {
                        ui.add_space(4.0);
                        if left_rail_settings_button(ui, self.settings_dialog.open).clicked() {
                            if self.settings_dialog.open {
                                self.settings_dialog.cancel_and_close();
                            } else {
                                self.settings_dialog.open = true;
                            }
                        }
                    });
                });
            });

        // Collapsible left compact drawer (auto-hidden when no board is loaded)
        if has_board && self.left_drawer_open {
            let mut layer_actions = Vec::new();
            let mut jump_to_highlight: Option<PointNm> = None;
            let mut nets_action: Option<NetsPanelAction> = None;
            let mut preflight_action: Option<PreflightUiAction> = None;
            let mut drc_action: Option<DrcUiAction> = None;

            egui::Panel::left("left_drawer")
                .resizable(true)
                .default_size(if self.diff_session.is_some() {
                    300.0
                } else {
                    275.0
                })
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
                                &mut self.config.viewport.show_refdes_labels,
                                &mut self.component_refdes_visible,
                                &mut self.show_board_profile,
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
                    LeftTab::PreFlight => {
                        let selected_idx = match self.active_selection {
                            ActiveSelection::PreflightFinding(i) => Some(i),
                            _ => None,
                        };
                        preflight_action = show_preflight_panel(
                            ui,
                            self.board.as_deref(),
                            self.preflight_report.as_ref(),
                            self.preflight_run.is_some(),
                            &mut self.preflight_filter,
                            selected_idx,
                            self.solo_layer,
                            &mut self.preflight_checklist_open,
                            &self.config.units,
                        );
                    }
                    LeftTab::Drc => {
                        let selected_idx = match self.active_selection {
                            ActiveSelection::DrcViolation(i) => Some(i),
                            _ => None,
                        };
                        let prog = self.drc_run.as_ref().map(|r| &r.progress);
                        drc_action = show_drc_panel(
                            ui,
                            self.board.as_deref(),
                            &self.drc_preset_name,
                            self.drc_report.as_ref(),
                            prog,
                            self.drc_stale,
                            self.drc_profile_stale,
                            &mut self.drc_filter,
                            selected_idx,
                            self.drc_waivers.waivers.len(),
                            self.drc_waivers_dirty,
                            self.drc_waivers_path.as_deref(),
                            &self.config.units,
                        );
                    }
                });

            if !layer_actions.is_empty() {
                self.apply_layer_actions(layer_actions, ctx);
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
                        self.start_physical_net_extraction(ctx);
                    }
                }
            }
            if let Some(act) = preflight_action {
                self.apply_preflight_action(act, ctx);
            }
            if let Some(act) = drc_action {
                self.handle_drc_panel_action(act);
            }
        }

        // Collapsible right Inspector dock (auto-hidden when no board is loaded)
        if has_board && self.inspector_open {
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
                        self.drc_report.as_ref(),
                        self.netlist_index.as_ref(),
                        self.physical_nets.netlist.as_deref(),
                        self.solo_layer,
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
                    self.copy_selected_feature(ctx);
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
                Some(InspectorAction::ToggleDrcWaiver(idx)) => {
                    self.toggle_drc_violation_waiver(idx);
                }
                Some(InspectorAction::OpenExcellonFormatOverride(layer_idx)) => {
                    self.apply_preflight_action(
                        PreflightUiAction::OpenExcellonFormatOverride { layer_idx },
                        ctx,
                    );
                }
                Some(InspectorAction::AutoAlignDrillLayer(layer_idx)) => {
                    self.apply_preflight_action(
                        PreflightUiAction::AutoAlignDrillLayer { layer_idx },
                        ctx,
                    );
                }
                Some(InspectorAction::OpenDefineOutline) => {
                    self.apply_preflight_action(PreflightUiAction::OpenDefineOutline, ctx);
                }
                Some(InspectorAction::ConfirmGuessedOutline) => {
                    self.apply_preflight_action(PreflightUiAction::ConfirmGuessedOutline, ctx);
                }
                Some(InspectorAction::SoloLayer(layer_idx)) => {
                    self.apply_preflight_action(PreflightUiAction::SoloLayer { layer_idx }, ctx);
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
    }
}

/// Stacked icon + compact label button for the left activity rail (`JR-03`).
fn left_rail_icon_tab(
    ui: &mut egui::Ui,
    tab: LeftTab,
    label: &str,
    tooltip: &str,
    active: bool,
    badge_dot: Option<egui::Color32>,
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

        let enabled = ui.is_enabled();
        let tint = if !enabled {
            visuals.text_color().gamma_multiply(0.55)
        } else if active {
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
            LeftTab::PreFlight => {
                // Clipboard outline with checkmark inside
                let s = egui::Stroke::new(1.3, tint);
                let cx = icon_center.x;
                let cy = icon_center.y;
                ui.painter().rect_stroke(
                    egui::Rect::from_center_size(egui::pos2(cx, cy + 0.8), egui::vec2(10.0, 12.0)),
                    1.5,
                    s,
                    egui::StrokeKind::Inside,
                );
                ui.painter().rect_stroke(
                    egui::Rect::from_center_size(egui::pos2(cx, cy - 5.2), egui::vec2(5.0, 2.4)),
                    1.0,
                    s,
                    egui::StrokeKind::Inside,
                );
                ui.painter().line_segment(
                    [
                        egui::pos2(cx - 2.3, cy + 1.0),
                        egui::pos2(cx - 0.5, cy + 2.8),
                    ],
                    s,
                );
                ui.painter().line_segment(
                    [
                        egui::pos2(cx - 0.5, cy + 2.8),
                        egui::pos2(cx + 2.6, cy - 0.8),
                    ],
                    s,
                );
            }
            LeftTab::Drc => {
                // Shield outline with checkmark inside
                let s = egui::Stroke::new(1.3, tint);
                let cx = icon_center.x;
                let cy = icon_center.y;
                let pts = [
                    egui::pos2(cx, cy - 6.5),
                    egui::pos2(cx + 5.5, cy - 4.2),
                    egui::pos2(cx + 4.8, cy + 1.5),
                    egui::pos2(cx, cy + 6.2),
                    egui::pos2(cx - 4.8, cy + 1.5),
                    egui::pos2(cx - 5.5, cy - 4.2),
                    egui::pos2(cx, cy - 6.5),
                ];
                for pair in pts.windows(2) {
                    ui.painter().line_segment([pair[0], pair[1]], s);
                }
                ui.painter().line_segment(
                    [
                        egui::pos2(cx - 2.3, cy + 0.2),
                        egui::pos2(cx - 0.5, cy + 2.0),
                    ],
                    s,
                );
                ui.painter().line_segment(
                    [
                        egui::pos2(cx - 0.5, cy + 2.0),
                        egui::pos2(cx + 2.7, cy - 1.8),
                    ],
                    s,
                );
            }
        }

        if let Some(dot_col) = badge_dot {
            ui.painter().circle_filled(
                egui::pos2(rect.right() - 9.0, rect.top() + 8.0),
                3.2,
                dot_col,
            );
        }

        let galley = ui.painter().layout_no_wrap(
            label.to_owned(),
            egui::FontId::proportional(crate::widgets::FONT_SIZE_META),
            tint,
        );
        ui.painter().galley(
            egui::pos2(
                rect.center().x - galley.size().x * 0.5,
                rect.bottom() - galley.size().y - 3.5,
            ),
            galley,
            tint,
        );
    }
    let resp = if ui.is_enabled() {
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        resp
    };
    resp.on_hover_text(tooltip)
}

/// Bottom-left activity-rail Settings gear using the same subtle tint + left accent bar as tabs.
fn left_rail_settings_button(ui: &mut egui::Ui, active: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(54.0, 34.0), egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let visuals = ui.visuals();
        if active {
            ui.painter().rect_filled(
                rect,
                egui::CornerRadius::same(5),
                visuals.selection.bg_fill.gamma_multiply(0.38),
            );
            let bar = egui::Rect::from_min_size(
                egui::pos2(rect.left() + 1.0, rect.top() + 6.0),
                egui::vec2(3.0, rect.height() - 12.0),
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
        let icon_rect = egui::Rect::from_center_size(rect.center(), egui::vec2(18.0, 18.0));
        Icon::Settings.image(18.0, tint).paint_at(ui, icon_rect);
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text("Settings (Ctrl+,)")
}
