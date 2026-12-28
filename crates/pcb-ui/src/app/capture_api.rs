//! Headless sync loaders and UI visual-capture helpers for `GerberKitApp`.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use pcb_drc::netlist::{DetectedNetlistSource, LogicalNetlistSource};
use pcb_drc::{
    ExtractionConfig, PreflightReport, PreflightSeverity, extract_physical_netlist, run_drc,
};
use pcb_geom::{LayerSpatialIndex, NetlistSpatialIndex};
use pcb_ir::{
    CoordUnits, CoordinateFormat, LayerDisplay, LayerTransform, PointNm, ZeroSuppression,
};
use pcb_render::RenderMode;

use crate::config::ThemeMode;
use crate::diff_mode::DiffSessionState;
use crate::drc_dialog::DrcDialogCategory;
use crate::panels::{
    ActiveSelection, CodeReportTab, ExportFormat, InlineDrillFixState, NetlistModalState,
    NetsPanelView, PreflightFilterState, TwoObjectAlignState,
};
use crate::session::PendingBoardAction;
use crate::viewport::clear_viewport_overlay_caches;

use super::*;

impl GerberKitApp {
    /// Load a board synchronously (used by headless UI screenshot capture).
    pub(crate) fn load_board_sync(&mut self, paths: &[PathBuf]) -> Result<(), String> {
        let plan = pcb_import::stage_paths(paths).map_err(|e| e.to_string())?;
        let mut board = pcb_import::import_plan(&plan).map_err(|e| e.to_string())?;
        let default_opacity = self
            .config
            .appearance
            .default_layer_opacity
            .clamp(0.05, 1.0);
        for layer in &mut board.layers {
            layer.display.color_rgb = self.config.layer_colors.color_for_role(layer.role);
            layer.display.opacity = default_opacity;
        }
        let spatial_indices: Vec<LayerSpatialIndex> = board
            .layers
            .iter()
            .map(LayerSpatialIndex::from_layer)
            .collect();
        let netlist_index = board
            .netlist
            .as_ref()
            .map(NetlistSpatialIndex::from_netlist);
        let preflight_report = pcb_drc::run_preflight(&board, &spatial_indices);
        let mut layer_displays: Vec<LayerDisplay> =
            board.layers.iter().map(|l| l.display).collect();
        Self::apply_default_load_preset(
            &board,
            &mut layer_displays,
            self.config.appearance.default_load_preset,
        );
        let n = board.layers.len();

        self.board = Some(Arc::new(board));
        self.active_plan = Some(Arc::new(plan));
        clear_viewport_overlay_caches();
        self.board_gen = self.board_gen.wrapping_add(1);
        self.layer_revs = vec![1; n];
        self.layer_displays = layer_displays;
        self.spatial_indices = Arc::new(spatial_indices);
        self.netlist_index = netlist_index;
        self.preflight_report = Some(preflight_report);
        self.preflight_banner_dismissed_gen = None;
        self.preflight_banner_elapsed_secs = 0.0;
        self.preflight_filter = PreflightFilterState::default();
        self.inline_drill_fix = None;
        self.sync_component_refdes_defaults();
        self.collapsed_layer_groups.clear();
        self.expanded_layers = vec![false; n];
        self.solo_layer = None;
        self.pre_solo_visibility.clear();
        self.selected_net = None;
        self.clear_selection_and_tools();
        self.needs_fit_on_next_frame = true;
        self.last_import_paths = paths.to_vec();
        self.auto_load_board_waivers(None);
        Ok(())
    }

    /// Start a Revision Diff session synchronously against the loaded Old board (for capture).
    pub(crate) fn start_diff_sync(
        &mut self,
        new_paths: &[PathBuf],
        ctx: &egui::Context,
    ) -> Result<(), String> {
        let board_old = self
            .board
            .as_ref()
            .ok_or_else(|| "No Old board loaded".to_string())?;
        let plan = pcb_import::stage_paths(new_paths).map_err(|e| e.to_string())?;
        let board_new = pcb_import::import_plan(&plan).map_err(|e| e.to_string())?;
        let spatial_indices_new: Vec<LayerSpatialIndex> = board_new
            .layers
            .iter()
            .map(LayerSpatialIndex::from_layer)
            .collect();
        self.diff_board_gen = self.diff_board_gen.wrapping_add(1).max(1);
        let mut session = DiffSessionState::new_with_options(
            board_old,
            Arc::new(board_new),
            self.diff_board_gen,
            spatial_indices_new,
            new_paths.to_vec(),
            pcb_diff::AlignmentOffset::ZERO,
            std::collections::HashMap::new(),
            ctx.clone(),
        );
        session.style.palette = self.config.appearance.diff_palette.to_diff_palette();
        session.style.unchanged_opacity = self
            .config
            .appearance
            .diff_unchanged_opacity
            .clamp(0.05, 0.85);
        session.changes_drawer_open = true;
        self.diff_session = Some(session);
        self.render_mode = RenderMode::Diff;
        self.left_drawer_open = true;
        self.left_tab = LeftTab::Layers;
        self.clear_selection_and_tools();
        Ok(())
    }

    pub(crate) fn set_capture_theme(&mut self, ctx: &egui::Context, theme: ThemeMode) {
        self.config.appearance.theme = theme;
        match theme {
            ThemeMode::Dark => ctx.set_visuals(egui::Visuals::dark()),
            ThemeMode::Light => ctx.set_visuals(egui::Visuals::light()),
            ThemeMode::System => {}
        }
    }

    pub(crate) fn capture_close_all_modals(&mut self) {
        self.welcome_modal_open = false;
        self.about_modal_open = false;
        self.shortcuts_modal_open = false;
        self.palette_open = false;
        self.import_dialog.close();
        self.settings_dialog.cancel_and_close();
        self.drc_dialog.close();
        self.export_dialog.open = false;
        self.code_report.open = false;
        self.layer_transform_dialog.open = false;
        self.pending_unload_layer = None;
        self.session.pending_unsaved_action = None;
        self.physical_nets.modal = None;
        self.inline_drill_fix = None;
        self.two_object_align = TwoObjectAlignState::default();
        self.overlap_popup_pos = None;
        self.input_mode = InputMode::Normal;
        self.outline_tool.reset_transient();
        self.ruler_mode = RulerMode::Off;
        self.p2p_start = None;
        self.p2p_end = None;
        self.gap_feature_a = None;
        self.gap_feature_b = None;
        self.gap_result = None;
    }

    pub(crate) fn capture_open_drc_rules(&mut self, category: DrcDialogCategory) {
        self.open_drc_dialog();
        self.drc_dialog.set_category(category);
    }

    pub(crate) fn capture_open_export(&mut self, format: ExportFormat) {
        self.open_export_dialog(format);
    }

    pub(crate) fn capture_open_code_report(&mut self, tab: CodeReportTab) {
        self.code_report.open = true;
        self.code_report.tab = tab;
    }

    pub(crate) fn capture_open_layer_transform(&mut self) {
        let Some(board) = &self.board else {
            return;
        };
        let target_idx = board
            .layers
            .iter()
            .position(|l| matches!(l.role, pcb_ir::LayerRole::Copper { .. }))
            .unwrap_or(0);
        self.layer_transform_dialog.open = true;
        self.layer_transform_dialog.target_layer_idx = target_idx;
        self.layer_transform_dialog.draft = LayerTransform {
            translate_nm: PointNm::new(250_000, -150_000),
            ..LayerTransform::default()
        };
    }

    pub(crate) fn capture_open_two_object_align(&mut self) {
        let Some(board) = &self.board else {
            return;
        };
        let mut layers_with_prims = board
            .layers
            .iter()
            .enumerate()
            .filter(|(_, l)| !l.primitives.is_empty())
            .map(|(i, _)| i);
        let target_li = layers_with_prims.next().unwrap_or(0);
        let source_li = layers_with_prims.next().unwrap_or(target_li);
        let center = board.bbox.map_or(PointNm::ZERO, pcb_ir::BBoxNm::center);
        let delta = PointNm::new(125_000, -80_000);
        self.two_object_align = TwoObjectAlignState {
            active: true,
            target: Some((target_li, 0, center)),
            source: Some((
                source_li,
                0,
                PointNm::new(center.x - delta.x, center.y - delta.y),
            )),
            preview_delta: Some(delta),
            pre_preview_transform: None,
        };
    }

    pub(crate) fn capture_open_inline_drill_fix(&mut self) {
        let Some(board) = &self.board else {
            return;
        };
        let layer_idx = board
            .layers
            .iter()
            .position(|l| matches!(l.role, pcb_ir::LayerRole::Drill { .. }))
            .unwrap_or(0);
        let file_name = board
            .layers
            .get(layer_idx)
            .map_or_else(|| "drill.drl".to_owned(), |l| l.source_filename.clone());
        self.inline_drill_fix = Some(InlineDrillFixState {
            layer_idx,
            file_name,
            draft: CoordinateFormat {
                units: CoordUnits::Millimeters,
                integer_digits: 3,
                decimal_digits: 3,
                zero_suppression: ZeroSuppression::Leading,
            },
        });
    }

    pub(crate) fn capture_set_nets_view(&mut self, view: NetsPanelView) {
        self.physical_nets.panel.view = view;
    }

    pub(crate) fn capture_extract_and_select_physical_net(&mut self) {
        let Some(board) = self.board.clone() else {
            return;
        };
        if self.physical_nets.netlist.is_none() {
            let cancel = AtomicBool::new(false);
            let cfg = ExtractionConfig {
                touch_tolerance_nm: self.config.netlist.touch_tolerance_nm(),
                ..ExtractionConfig::default()
            };
            if let Ok(nl) = extract_physical_netlist(&board, cfg, &cancel, |_| {}) {
                self.physical_nets.netlist = Some(Arc::new(nl));
                self.physical_nets.key = Some((self.board_gen, self.layer_revs.clone()));
                self.physical_nets.netlist_gen = self.physical_nets.netlist_gen.wrapping_add(1);
            }
        }
        self.physical_nets.panel.view = NetsPanelView::Physical;
        if let Some(nl) = self.physical_nets.netlist.clone() {
            let pick = nl
                .nets
                .iter()
                .find(|n| n.resolved_name.is_some())
                .or_else(|| nl.nets.iter().max_by_key(|n| n.island_indices.len()));
            if let Some(net) = pick {
                self.highlight_physical_net(net.id);
            }
        }
    }

    pub(crate) fn capture_set_preflight_checklist(&mut self, open: bool) {
        self.preflight_checklist_open = open;
    }

    pub(crate) fn capture_run_and_show_drc(&mut self) {
        let Some(board) = self.board.clone() else {
            return;
        };
        if self.drc_report.is_none() {
            let cancel = AtomicBool::new(false);
            let netlist_ref = self.physical_nets.netlist.as_deref();
            if let Ok(mut report) = run_drc(&board, netlist_ref, &self.drc_deck, &cancel, |_| {}) {
                report.preset_name = self.drc_preset_name.clone();
                if !self.drc_waivers.is_empty() {
                    pcb_drc::apply_waivers(&mut report, &self.drc_waivers);
                }
                self.drc_report = Some(report);
                self.drc_stale = false;
            }
        }
        self.left_tab = LeftTab::Drc;
        self.left_drawer_open = true;
        self.diagnostics_open = false;
        self.drc_filter.collapsed_categories.clear();
        self.drc_filter.expanded_rules.clear();
        if let Some(rep) = &self.drc_report
            && !rep.violations.is_empty()
        {
            // Expand one compact rule group (<= 6 findings) if available so the capture
            // showcases both expanded findings and collapsed violation types together.
            let mut counts: std::collections::HashMap<pcb_drc::DrcRuleId, (usize, usize)> =
                std::collections::HashMap::new();
            for (idx, v) in rep.violations.iter().enumerate() {
                counts
                    .entry(v.rule_id)
                    .and_modify(|(c, _)| *c += 1)
                    .or_insert((1, idx));
            }
            if let Some((rule_id, (_, first_idx))) = counts
                .into_iter()
                .filter(|(_, (c, _))| *c <= 6)
                .min_by_key(|(r, _)| *r)
            {
                self.drc_filter.expanded_rules.insert(rule_id);
                self.active_selection = ActiveSelection::DrcViolation(first_idx);
            } else {
                self.active_selection = ActiveSelection::DrcViolation(0);
            }
        }
    }

    pub(crate) fn capture_open_netlist_verify_modal(&mut self) {
        let ipc_count = self
            .board
            .as_ref()
            .and_then(|b| b.netlist.as_ref())
            .map_or(142, |n| n.nets.len());
        self.physical_nets.modal = Some(NetlistModalState::new(vec![
            DetectedNetlistSource {
                source: LogicalNetlistSource::Ipc356,
                net_count: ipc_count,
            },
            DetectedNetlistSource {
                source: LogicalNetlistSource::GerberX2,
                net_count: ipc_count.saturating_sub(4).max(12),
            },
        ]));
    }

    pub(crate) fn capture_open_unsaved_changes_modal(&mut self) {
        self.session.pending_unsaved_action = Some(PendingBoardAction::CloseBoard);
    }

    pub(crate) fn capture_open_unload_layer_modal(&mut self) {
        if self.board.as_ref().is_some_and(|b| !b.layers.is_empty()) {
            self.pending_unload_layer = Some(0);
        }
    }

    pub(crate) fn capture_show_sample_ruler(&mut self) {
        let Some(board) = &self.board else {
            return;
        };
        let Some(bb) = board.bbox else {
            return;
        };
        let w = bb.max.x - bb.min.x;
        let h = bb.max.y - bb.min.y;
        self.ruler_mode = RulerMode::PointToPoint;
        self.p2p_start = Some(PointNm::new(bb.min.x + w / 4, bb.min.y + (h * 2) / 5));
        self.p2p_end = Some(PointNm::new(
            bb.min.x + (w * 11) / 20,
            bb.min.y + (h * 3) / 5,
        ));
    }

    pub(crate) fn capture_clear_drc_and_reset_selection(&mut self) {
        self.drc_report = None;
        self.drc_stale = false;
        self.diagnostics_open = false;
        self.physical_nets.highlighted = None;
        self.capture_select_sample_feature();
    }

    pub(crate) fn capture_show_overlap_hits_popup(&mut self) {
        let Some(board) = &self.board else {
            return;
        };
        let mut stack = Vec::new();
        for (li, layer) in board.layers.iter().enumerate() {
            if !layer.primitives.is_empty() {
                stack.push((li, 0));
                if stack.len() >= 4 {
                    break;
                }
            }
        }
        if !stack.is_empty() {
            self.overlap_stack = stack;
            self.overlap_index = 0;
            self.overlap_popup_pos = Some(egui::pos2(680.0, 380.0));
        }
    }

    pub(crate) fn capture_set_welcome(&mut self, open: bool) {
        self.welcome_modal_open = open;
    }

    pub(crate) fn capture_set_about(&mut self, open: bool) {
        self.about_modal_open = open;
    }

    pub(crate) fn capture_set_shortcuts(&mut self, open: bool) {
        self.shortcuts_modal_open = open;
    }

    pub(crate) fn capture_set_palette(&mut self, open: bool, query: &str) {
        self.palette_open = open;
        self.palette_query = query.to_owned();
    }

    pub(crate) fn capture_open_import_empty(&mut self) {
        self.import_dialog.open_empty(self.board.as_deref());
    }

    pub(crate) fn capture_open_import_staged(&mut self, paths: &[PathBuf]) {
        self.import_dialog
            .stage_fresh(paths, self.board.as_deref(), None);
    }

    pub(crate) fn capture_open_import_layer_info(&mut self) {
        self.import_dialog.capture_open_layer_info();
    }

    pub(crate) fn capture_open_import_advisor(&mut self) {
        self.import_dialog.capture_open_advisor();
    }

    pub(crate) fn capture_open_import_format_popover(
        &mut self,
        kind: crate::import_dialog::FormatPopoverKind,
    ) {
        self.import_dialog.capture_open_format_popover(kind);
    }

    pub(crate) fn capture_open_edit_stackup(&mut self) {
        self.open_stackup_editor(None, None);
    }

    pub(crate) fn capture_set_flipped(&mut self, flipped: bool) {
        self.set_flipped_x(flipped);
    }

    pub(crate) fn capture_set_diagnostics_open(&mut self, open: bool) {
        self.diagnostics_open = open;
    }

    pub(crate) fn capture_menu_button_center(&self, name: &str) -> Option<egui::Pos2> {
        self.menu_button_rects.get(name).map(|r| r.center())
    }

    pub(crate) fn capture_open_settings(
        &mut self,
        category: crate::settings_dialog::SettingsCategory,
    ) {
        self.settings_dialog.open = true;
        self.settings_dialog.category = category;
    }

    pub(crate) fn capture_set_render_mode(&mut self, mode: RenderMode) {
        self.set_render_mode(mode);
    }

    pub(crate) fn capture_set_left_tab(&mut self, tab: LeftTab) {
        self.left_drawer_open = true;
        self.left_tab = tab;
    }

    pub(crate) fn capture_select_sample_feature(&mut self) {
        let Some(board) = &self.board else {
            return;
        };
        // Prefer a drill hit or pad flash so Inspector shows Geometry + IPC-356 Netlist
        let mut pick: Option<(usize, usize)> = None;
        for (li, layer) in board.layers.iter().enumerate() {
            for (pi, prim) in layer.primitives.iter().enumerate() {
                if matches!(prim.kind, pcb_ir::PrimitiveKind::DrillHit { .. }) {
                    pick = Some((li, pi));
                    break;
                }
            }
            if pick.is_some() {
                break;
            }
        }
        if pick.is_none() {
            for (li, layer) in board.layers.iter().enumerate() {
                if !layer.primitives.is_empty() {
                    pick = Some((li, 0));
                    break;
                }
            }
        }
        if let Some((li, pi)) = pick {
            self.overlap_stack = vec![(li, pi)];
            self.overlap_index = 0;
            self.active_selection = ActiveSelection::Primitive(li, pi);
        }
    }

    pub(crate) fn capture_select_first_named_net(&mut self) {
        self.physical_nets.panel.view = NetsPanelView::Logical;
        let Some(board) = &self.board else {
            return;
        };
        let Some(nl) = &board.netlist else {
            return;
        };
        for (ni, net) in nl.nets.iter().enumerate() {
            if net.kind != pcb_ir::NetKind::Unconnected && !net.padstack_indices.is_empty() {
                self.selected_net = Some(ni as u32);
                self.active_selection = ActiveSelection::Net(ni as u32);
                break;
            }
        }
    }

    pub(crate) fn capture_diff_worker_running(&self) -> bool {
        self.diff_session.as_ref().is_some_and(|s| s.worker_running)
    }

    pub(crate) fn capture_exit_diff(&mut self) {
        self.exit_diff_mode();
    }

    /// Populate a representative Pre-Flight report (Error + Warning + Info) and open
    /// the bottom drawer on the `Pre-Flight` tab for visual QA capture.
    pub(crate) fn capture_show_sample_preflight(&mut self) {
        let Some(board) = &self.board else {
            return;
        };
        let center = board.bbox.map_or(PointNm::ZERO, pcb_ir::BBoxNm::center);
        let nc_drill_idx = board
            .layers
            .iter()
            .position(|l| matches!(l.role, pcb_ir::LayerRole::Drill { .. }))
            .unwrap_or(0);
        let drill_file = board
            .layers
            .get(nc_drill_idx)
            .map(|l| l.source_filename.clone());
        let drill_name = board
            .layers
            .get(nc_drill_idx)
            .map_or_else(|| "Drills".to_owned(), |l| l.name.clone());
        let top_cu_idx = board
            .layers
            .iter()
            .position(|l| matches!(l.role, pcb_ir::LayerRole::Copper { .. }))
            .unwrap_or(0);
        let top_file = board
            .layers
            .get(top_cu_idx)
            .map(|l| l.source_filename.clone());
        let top_name = board
            .layers
            .get(top_cu_idx)
            .map_or_else(|| "Top Copper".to_owned(), |l| l.name.clone());

        let report = PreflightReport {
            findings: vec![
                pcb_drc::PreflightFinding {
                    rule_id: pcb_drc::PreflightRuleId::PF003DrillRegistrationMismatch,
                    severity: PreflightSeverity::Error,
                    title: format!("[QA Demo] Drill registration mismatch ({drill_name})"),
                    detail: "[Synthetic QA Fixture] Drill extents exceed 2.5x the board envelope (likely mm/inch or missing-decimal scale mismatch).".into(),
                    layer_idx: Some(nc_drill_idx),
                    file: drill_file,
                    location_nm: Some(center),
                    affected_features: Vec::new(),
                    physical_nets: Vec::new(),
                    quick_action: Some(pcb_drc::PreflightQuickAction::OpenExcellonFormatOverride {
                        layer_idx: nc_drill_idx,
                    }),
                },
                pcb_drc::PreflightFinding {
                    rule_id: pcb_drc::PreflightRuleId::PF004LayerExtentsOutsideProfile,
                    severity: PreflightSeverity::Warning,
                    title: format!("Layer extends outside board profile ({top_name})"),
                    detail: "Bounding box extends 3.25 mm beyond the closed board profile (> 2.0 mm threshold).".into(),
                    layer_idx: Some(top_cu_idx),
                    file: top_file.clone(),
                    location_nm: Some(PointNm::new(center.x + 12_000_000, center.y + 8_000_000)),
                    affected_features: Vec::new(),
                    physical_nets: Vec::new(),
                    quick_action: Some(pcb_drc::PreflightQuickAction::FocusLayer {
                        layer_idx: top_cu_idx,
                    }),
                },
                pcb_drc::PreflightFinding {
                    rule_id: pcb_drc::PreflightRuleId::PF024GuessedOutline,
                    severity: PreflightSeverity::Warning,
                    title: "[QA Demo] Board outline guessed heuristically".into(),
                    detail: "No dedicated outline layer was found; inferred outline from fabrication drawing — verify or override before fabrication.".into(),
                    layer_idx: Some(top_cu_idx),
                    file: top_file.clone(),
                    location_nm: Some(center),
                    affected_features: Vec::new(),
                    physical_nets: Vec::new(),
                    quick_action: Some(pcb_drc::PreflightQuickAction::OpenDefineOutline),
                },
                pcb_drc::PreflightFinding {
                    rule_id: pcb_drc::PreflightRuleId::PF012PaintedPadsDetected,
                    severity: PreflightSeverity::Info,
                    title: format!("Painted (stroked) pads detected ({top_name})"),
                    detail: "Found 2 compact parallel-stroke cluster(s) resembling legacy painted pads instead of flashed apertures.".into(),
                    layer_idx: Some(top_cu_idx),
                    file: top_file,
                    location_nm: Some(PointNm::new(center.x - 5_000_000, center.y - 4_000_000)),
                    affected_features: Vec::new(),
                    physical_nets: Vec::new(),
                    quick_action: Some(pcb_drc::PreflightQuickAction::FocusLayer {
                        layer_idx: top_cu_idx,
                    }),
                },
            ],
            checks_run: 24,
            error_count: 1,
            warning_count: 2,
            info_count: 1,
        };
        self.preflight_report = Some(report);
        self.preflight_banner_dismissed_gen = None;
        self.preflight_banner_elapsed_secs = 0.0;
        self.preflight_filter = PreflightFilterState::default();
        self.preflight_filter
            .expanded_rules
            .insert(pcb_drc::PreflightRuleId::PF003DrillRegistrationMismatch);
        self.preflight_filter
            .expanded_rules
            .insert(pcb_drc::PreflightRuleId::PF024GuessedOutline);
        self.physical_nets.highlighted = None;
        self.active_selection = ActiveSelection::PreflightFinding(0);
        self.left_tab = LeftTab::PreFlight;
        self.left_drawer_open = true;
        self.diagnostics_open = false;
    }

    pub(crate) fn capture_restore_preflight(&mut self) {
        if let Some(board) = &self.board {
            self.preflight_report = Some(pcb_drc::run_preflight(board, &self.spatial_indices));
        }
        self.preflight_filter = PreflightFilterState::default();
        self.diagnostics_open = false;
    }

    pub(crate) fn capture_open_define_outline(
        &mut self,
        mode: crate::outline_tool::OutlineSubMode,
    ) {
        self.left_drawer_open = true;
        self.left_tab = LeftTab::Layers;
        self.input_mode = InputMode::DefineOutline;
        self.outline_tool.reset_transient();
        self.outline_tool.mode = mode;
        self.outline_tool.target = crate::outline_tool::OutlineTarget::Outer;

        let Some(board) = self.board.clone() else {
            return;
        };
        let env = Self::profile_or_board_bbox(&board).unwrap_or(pcb_ir::BBoxNm {
            min: PointNm::ZERO,
            max: PointNm::new(50_000_000, 30_000_000),
        });
        let w = env.max.x - env.min.x;
        let h = env.max.y - env.min.y;

        match mode {
            crate::outline_tool::OutlineSubMode::PickLoop => {
                if let Some(prof) = board.profile.as_ref() {
                    let layer_name = match &prof.source {
                        pcb_ir::ProfileSource::Auto {
                            layer_name: Some(n),
                        }
                        | pcb_ir::ProfileSource::Guessed { layer_name: n }
                        | pcb_ir::ProfileSource::UserPicked {
                            layer_name: Some(n),
                        } => n.clone(),
                        _ => "Outline".to_owned(),
                    };
                    self.outline_tool.hovered_loop = Some(crate::outline_tool::HoveredLoop {
                        layer_name,
                        contour: prof.outer.clone(),
                        width_nm: w,
                        height_nm: h,
                        seg_count: prof.outer.segments.len(),
                        anchor_world: PointNm::new(env.min.x + w / 2, env.max.y),
                    });
                }
            }
            crate::outline_tool::OutlineSubMode::FromLines => {
                let target_li = board
                    .layers
                    .iter()
                    .position(|l| {
                        matches!(
                            l.role,
                            pcb_ir::LayerRole::Outline { .. } | pcb_ir::LayerRole::Copper { .. }
                        ) && l.primitives.iter().any(|p| {
                            matches!(
                                p.kind,
                                pcb_ir::PrimitiveKind::TraceSegment { .. }
                                    | pcb_ir::PrimitiveKind::TraceArc { .. }
                            )
                        })
                    })
                    .unwrap_or(0);
                if let Some(layer) = board.layers.get(target_li) {
                    let mut picked: Vec<(usize, usize)> = layer
                        .primitives
                        .iter()
                        .enumerate()
                        .filter(|(_, p)| {
                            matches!(
                                p.kind,
                                pcb_ir::PrimitiveKind::TraceSegment { .. }
                                    | pcb_ir::PrimitiveKind::TraceArc { .. }
                            )
                        })
                        .take(12)
                        .map(|(pi, _)| (target_li, pi))
                        .collect();
                    if picked.len() >= 2 && matches!(layer.role, pcb_ir::LayerRole::Outline { .. })
                    {
                        picked.pop(); // leave one open gap so Close Gap button & amber markers show
                    }
                    self.outline_tool.selected_prims = picked;
                    self.outline_tool.recompute_from_lines(&board);
                }
            }
            crate::outline_tool::OutlineSubMode::DrawRect => {
                self.outline_tool.rect_corner1 =
                    Some(PointNm::new(env.min.x + w / 6, env.min.y + h / 6));
                self.cursor_world_nm =
                    PointNm::new(env.min.x + (w * 5) / 6, env.min.y + (h * 5) / 6);
            }
        }
    }
}
