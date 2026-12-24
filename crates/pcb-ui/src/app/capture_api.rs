//! Headless sync loaders and UI visual-capture helpers for `GerberKitApp`.

use std::path::PathBuf;
use std::sync::Arc;

use pcb_drc::{PreflightReport, PreflightSeverity};
use pcb_geom::{LayerSpatialIndex, NetlistSpatialIndex};
use pcb_ir::{LayerDisplay, PointNm};
use pcb_render::RenderMode;

use crate::config::ThemeMode;
use crate::diff_mode::DiffSessionState;
use crate::panels::{ActiveSelection, DiagnosticsTab};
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
        self.preflight_selected_row = None;
        self.inline_drill_fix = None;
        self.component_refdes_visible.clear();
        self.collapsed_layer_groups.clear();
        self.expanded_layers = vec![false; n];
        self.solo_layer = None;
        self.pre_solo_visibility.clear();
        self.selected_net = None;
        self.clear_selection_and_tools();
        self.needs_fit_on_next_frame = true;
        self.last_import_paths = paths.to_vec();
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
        let mut session = DiffSessionState::new(
            board_old,
            Arc::new(board_new),
            self.diff_board_gen,
            spatial_indices_new,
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
        self.camera.flipped_x = flipped;
    }

    pub(crate) fn capture_open_diagnostics_tab(
        &mut self,
        open: bool,
        tab: crate::panels::DiagnosticsTab,
    ) {
        self.diagnostics_open = open;
        self.diagnostics_tab = tab;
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
        self.render_mode = mode;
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
            checks_run: 20,
            error_count: 1,
            warning_count: 1,
            info_count: 1,
        };
        self.preflight_report = Some(report);
        self.preflight_banner_dismissed_gen = None;
        self.preflight_banner_elapsed_secs = 0.0;
        self.preflight_severity_filter = None;
        self.preflight_selected_row = Some(0);
        self.diagnostics_open = true;
        self.diagnostics_tab = DiagnosticsTab::PreFlight;
    }

    pub(crate) fn capture_restore_preflight(&mut self) {
        if let Some(board) = &self.board {
            self.preflight_report = Some(pcb_drc::run_preflight(board, &self.spatial_indices));
        }
        self.preflight_selected_row = None;
        self.diagnostics_open = false;
    }
}
