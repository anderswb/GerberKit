//! Board, origin, layer display, and preflight operations for `GerberKitApp`.

use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

use pcb_drc::PreflightReport;

use pcb_import::ImportMode;
use pcb_ir::{Board, LayerDisplay, PointNm};
use pcb_render::RenderMode;

use crate::config::{FitMode, LoadLayerPreset};
use crate::panels::{
    ActiveSelection, DrillsAndAperturesStats, InlineDrillFixState, LayerGroup, LayerPreset,
    PreflightFilterState, PreflightUiAction, ToolHighlight, TwoObjectAlignState,
    apply_layer_preset,
};
use crate::project::ProjectOriginMode;
use crate::viewport::clear_viewport_overlay_caches;

use super::*;

/// Active background Pre-Flight audit run handle stored on [`GerberKitApp`].
pub(super) struct PreflightRunState {
    rx: Receiver<PreflightReport>,
    board_gen: u64,
    layer_revs: Vec<u64>,
}

impl GerberKitApp {
    /// Resolve the board envelope from `BoardProfile::outer` when present, falling back to `Board::bbox`.
    pub(super) fn profile_or_board_bbox(board: &Board) -> Option<pcb_ir::BBoxNm> {
        if let Some(prof) = &board.profile
            && !prof.outer.segments.is_empty()
        {
            let mut bb: Option<pcb_ir::BBoxNm> = None;
            for seg in &prof.outer.segments {
                let (a, b) = match *seg {
                    pcb_ir::ContourSegment::Line { start, end }
                    | pcb_ir::ContourSegment::Arc { start, end, .. } => (start, end),
                };
                match &mut bb {
                    Some(box_nm) => {
                        *box_nm = box_nm.expand_point(a).expand_point(b);
                    }
                    None => {
                        bb = Some(pcb_ir::BBoxNm::from_point(a).expand_point(b));
                    }
                }
            }
            if bb.is_some() {
                return bb;
            }
        }
        board.bbox
    }

    /// Resolve the currently active coordinate origin datum (`CAM-04`).
    pub(super) fn active_origin_nm(&self) -> PointNm {
        match self.project_origin_mode {
            ProjectOriginMode::GerberZero => PointNm::ZERO,
            ProjectOriginMode::BoardLowerLeft => self
                .board
                .as_deref()
                .and_then(Self::profile_or_board_bbox)
                .map_or(PointNm::ZERO, |bb| bb.min),
            ProjectOriginMode::UserDatum => self.user_datum_nm,
        }
    }

    /// Compute board `(width_nm, height_nm)` from `BoardProfile` or `Board::bbox` (`CAM-04`).
    pub(super) fn board_dimensions_nm(&self) -> Option<(i64, i64)> {
        let bb = Self::profile_or_board_bbox(self.board.as_deref()?)?;
        Some((bb.width() as i64, bb.height() as i64))
    }

    /// Compute effective per-layer display state for GPU rendering, applying:
    /// - Subtle 35% opacity on unselected solder mask layers in CAM X-Ray (`CAM-10`).
    /// - Temporary 25% dimming on non-drill layers when inspecting a highlighted drill tool (`CAM-06`).
    pub(super) fn effective_layer_displays(&self) -> Vec<LayerDisplay> {
        let Some(board) = &self.board else {
            return self.layer_displays.clone();
        };
        let dim_masks =
            self.config.appearance.dim_unselected_masks && self.render_mode == RenderMode::CamXRay;
        let dim_non_drills = self.dim_non_drill_on_highlight
            && matches!(self.tool_highlight, ToolHighlight::DrillDiameter { .. });
        self.layer_displays
            .iter()
            .enumerate()
            .map(|(i, &d)| {
                let mut eff = d;
                if let Some(layer) = board.layers.get(i) {
                    if dim_masks
                        && matches!(layer.role, pcb_ir::LayerRole::SolderMask { .. })
                        && self.solo_layer != Some(i)
                        && !self.expanded_layers.get(i).copied().unwrap_or(false)
                    {
                        eff.opacity = eff.opacity.min(0.35);
                    }
                    if dim_non_drills && !matches!(layer.role, pcb_ir::LayerRole::Drill { .. }) {
                        eff.opacity = eff.opacity.min(0.25);
                    }
                }
                eff
            })
            .collect()
    }

    /// Apply configured post-import visibility preset (`TopSide` vs `AllLayers`, `CAM-10`).
    pub(super) fn apply_default_load_preset(
        board: &Board,
        layer_displays: &mut [LayerDisplay],
        preset: LoadLayerPreset,
    ) {
        if preset == LoadLayerPreset::AllLayers {
            for d in layer_displays.iter_mut() {
                d.visible = true;
            }
            return;
        }
        let mut any_visible = false;
        for (layer, disp) in board.layers.iter().zip(layer_displays.iter_mut()) {
            let vis = matches!(
                layer.role,
                pcb_ir::LayerRole::Copper {
                    side: pcb_ir::CopperSide::Top,
                    ..
                } | pcb_ir::LayerRole::SolderMask {
                    side: pcb_ir::Side::Top,
                    ..
                } | pcb_ir::LayerRole::Silkscreen {
                    side: pcb_ir::Side::Top,
                    ..
                } | pcb_ir::LayerRole::Outline { .. }
                    | pcb_ir::LayerRole::Cutout
                    | pcb_ir::LayerRole::Drill { .. }
            );
            disp.visible = vis;
            any_visible |= vis;
        }
        // Fallback: if no top/outline/drill layer matched (e.g. single bottom/inner file), show all
        if !any_visible {
            for d in layer_displays.iter_mut() {
                d.visible = true;
            }
        }
    }

    /// Load the built-in minimal synthetic 2-layer demo board (`JR-01`, `JR-02`).
    pub(super) fn open_sample_board(&mut self, ctx: egui::Context) {
        match sample_board::build_sample_board_plan() {
            Ok(plan) => {
                self.start_background_import(plan, ImportMode::Replace, Vec::new(), false, ctx);
                self.show_toast("Loading built-in sample board...");
            }
            Err(err) => {
                self.show_toast(format!("Failed to build sample board: {err}"));
            }
        }
    }

    pub(super) fn warning_count(&self) -> usize {
        self.startup_warnings.len() + self.board.as_ref().map_or(0, |b| b.warnings.len())
    }

    pub(super) fn run_preflight_audit(&mut self, ctx: &egui::Context) {
        if self.board.is_none() {
            return;
        }
        self.left_tab = LeftTab::PreFlight;
        self.left_drawer_open = true;
        if self.preflight_run.is_some() {
            return;
        }
        let Some(board) = self.board.clone() else {
            return;
        };
        let spatial_indices = Arc::clone(&self.spatial_indices);
        let board_gen = self.board_gen;
        let layer_revs = self.layer_revs.clone();
        let (tx, rx) = mpsc::channel();
        let ctx_bg = ctx.clone();

        self.preflight_run = Some(PreflightRunState {
            rx,
            board_gen,
            layer_revs,
        });

        thread::spawn(move || {
            let report = pcb_drc::run_preflight(&board, &spatial_indices);
            let _ = tx.send(report);
            ctx_bg.request_repaint();
        });
    }

    pub(super) fn poll_preflight_worker(&mut self, ctx: &egui::Context) {
        let mut finished: Option<(PreflightReport, u64, Vec<u64>)> = None;
        let mut disconnected = false;

        if let Some(run) = &self.preflight_run {
            match run.rx.try_recv() {
                Ok(report) => {
                    finished = Some((report, run.board_gen, run.layer_revs.clone()));
                }
                Err(TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(50));
                }
                Err(TryRecvError::Disconnected) => {
                    disconnected = true;
                }
            }
        }

        if let Some((report, run_board_gen, revs)) = finished {
            self.preflight_run = None;
            if self.board.is_some() && self.board_gen == run_board_gen && self.layer_revs == revs {
                let toast = if report.is_clean() {
                    format!("Pre-Flight Audit: OK ({} checks)", report.checks_run)
                } else {
                    format!(
                        "Pre-Flight Audit: {} error(s), {} warning(s)",
                        report.error_count, report.warning_count
                    )
                };
                self.preflight_report = Some(report);
                self.preflight_banner_dismissed_gen = None;
                self.preflight_banner_elapsed_secs = 0.0;
                self.left_tab = LeftTab::PreFlight;
                self.left_drawer_open = true;
                self.show_toast(toast);
            }
        } else if disconnected {
            self.preflight_run = None;
            self.show_toast("Pre-Flight Audit worker stopped unexpectedly");
        }
    }

    pub(super) fn apply_preflight_action(
        &mut self,
        action: PreflightUiAction,
        ctx: &egui::Context,
    ) {
        match action {
            PreflightUiAction::RunAudit => {
                self.run_preflight_audit(ctx);
            }
            PreflightUiAction::SelectFinding(idx) => {
                self.overlap_stack.clear();
                self.multi_selection.clear();
                self.active_selection = ActiveSelection::PreflightFinding(idx);
                if let Some(finding) = self
                    .preflight_report
                    .as_ref()
                    .and_then(|r| r.findings.get(idx))
                    .cloned()
                {
                    if let Some(loc) = finding.location_nm {
                        self.jump_camera_to(loc);
                    }
                    if !finding.affected_features.is_empty() {
                        self.tool_highlight = ToolHighlight::None;
                        self.highlighted_features = finding.affected_features;
                    }
                }
            }
            PreflightUiAction::Jump {
                location_nm,
                affected_features,
                layer_idx,
                physical_nets,
            } => {
                self.exit_diff_mode();
                self.jump_camera_to(location_nm);
                self.tool_highlight = ToolHighlight::None;
                self.highlighted_features = affected_features;
                let highlight_net = physical_nets
                    .first()
                    .copied()
                    .filter(|_| self.physical_netlist().is_some());
                if highlight_net.is_some() {
                    if self.render_mode == RenderMode::Realistic2D {
                        self.show_toast("Switched to CAM X-Ray mode to highlight net");
                    }
                    self.set_render_mode(RenderMode::CamXRay);
                }
                if let Some(li) = layer_idx {
                    self.solo_layer_index(li);
                }
                if let Some(id) = highlight_net {
                    self.highlight_physical_net(id);
                }
            }
            PreflightUiAction::OpenExcellonFormatOverride { layer_idx } => {
                self.exit_diff_mode();
                let (file_name, draft) = self
                    .board
                    .as_ref()
                    .and_then(|b| b.layers.get(layer_idx))
                    .map(|l| {
                        let plan_sf = self.active_plan.as_ref().and_then(|plan| {
                            plan.files
                                .iter()
                                .find(|sf| sf.relative_path == l.source_filename)
                        });
                        let fmt = plan_sf
                            .and_then(|sf| sf.format_override)
                            .or_else(|| l.source_format.map(|(f, _)| f))
                            .or_else(|| plan_sf.and_then(|sf| sf.effective_format()))
                            .unwrap_or(pcb_ir::CoordinateFormat {
                                units: pcb_ir::CoordUnits::Millimeters,
                                integer_digits: 3,
                                decimal_digits: 3,
                                zero_suppression: pcb_ir::ZeroSuppression::Leading,
                            });
                        (l.source_filename.clone(), fmt)
                    })
                    .unwrap_or_else(|| {
                        (
                            format!("Layer {layer_idx}"),
                            pcb_ir::CoordinateFormat {
                                units: pcb_ir::CoordUnits::Millimeters,
                                integer_digits: 3,
                                decimal_digits: 3,
                                zero_suppression: pcb_ir::ZeroSuppression::Leading,
                            },
                        )
                    });
                self.inline_drill_fix = Some(InlineDrillFixState {
                    layer_idx,
                    file_name,
                    draft,
                });
            }
            PreflightUiAction::AutoAlignDrillLayer { layer_idx } => {
                self.exit_diff_mode();
                self.auto_align_drill_layer(layer_idx);
            }
            PreflightUiAction::FocusLayer { layer_idx } => {
                self.exit_diff_mode();
                if let Some(layer) = self.board.as_ref().and_then(|b| b.layers.get(layer_idx)) {
                    self.collapsed_layer_groups
                        .remove(&LayerGroup::from_role(layer.role));
                }
                self.solo_layer_index(layer_idx);
                if let Some(exp) = self.expanded_layers.get_mut(layer_idx) {
                    *exp = true;
                }
            }
            PreflightUiAction::SoloLayer { layer_idx } => {
                self.exit_diff_mode();
                if self.solo_layer == Some(layer_idx) {
                    self.exit_solo_mode();
                } else {
                    self.solo_layer_index(layer_idx);
                }
            }
            PreflightUiAction::OpenDefineOutline => {
                self.enter_define_outline_mode();
            }
            PreflightUiAction::ConfirmGuessedOutline => {
                self.confirm_guessed_outline();
            }
            PreflightUiAction::OpenDrawerOnPreFlight => {
                self.left_tab = LeftTab::PreFlight;
                self.left_drawer_open = true;
            }
            PreflightUiAction::DismissBanner => {
                self.preflight_banner_dismissed_gen = Some(self.board_gen);
            }
        }
    }

    pub(super) fn enter_define_outline_mode(&mut self) {
        if self.board.is_none() || self.diff_session.is_some() {
            return;
        }
        self.ruler_mode = RulerMode::Off;
        self.picking_custom_datum = false;
        self.two_object_align.active = false;
        self.overlap_popup_pos = None;
        self.outline_tool.reset_transient();
        self.input_mode = InputMode::DefineOutline;
    }

    pub(super) fn exit_define_outline_mode(&mut self) {
        self.input_mode = InputMode::Normal;
        self.outline_tool.reset_transient();
    }

    pub(super) fn apply_outline_tool_action(
        &mut self,
        action: crate::outline_tool::OutlineToolAction,
    ) {
        match action {
            crate::outline_tool::OutlineToolAction::SetProfile(profile) => {
                self.set_board_profile(profile);
            }
            crate::outline_tool::OutlineToolAction::ResetAuto => {
                self.reset_board_profile_auto();
            }
            crate::outline_tool::OutlineToolAction::ClearProfile => {
                self.clear_board_profile();
            }
            crate::outline_tool::OutlineToolAction::Done => {
                self.exit_define_outline_mode();
            }
        }
    }

    pub(super) fn confirm_guessed_outline(&mut self) {
        let Some(board_arc) = &mut self.board else {
            return;
        };
        let Some(prof) = board_arc.profile.as_ref() else {
            return;
        };
        if let pcb_ir::ProfileSource::Guessed { layer_name } = &prof.source {
            let confirmed_source = pcb_ir::ProfileSource::UserPicked {
                layer_name: Some(layer_name.clone()),
            };
            let board = Arc::make_mut(board_arc);
            if let Some(p) = &mut board.profile {
                p.source = confirmed_source;
            }
            self.profile_override_none = false;
            self.apply_board_profile_change();
            self.show_toast("Board outline confirmed");
        }
    }

    pub(super) fn set_board_profile(&mut self, profile: pcb_ir::BoardProfile) {
        let Some(board_arc) = &mut self.board else {
            return;
        };
        let board = Arc::make_mut(board_arc);
        board.profile = Some(profile);
        self.profile_override_none = false;
        self.apply_board_profile_change();
    }

    pub(super) fn reset_board_profile_auto(&mut self) {
        let Some(board_arc) = &mut self.board else {
            return;
        };
        let mut warnings = Vec::new();
        let reconstructed =
            pcb_import::profile::reconstruct_board_profile_for_board(board_arc, &mut warnings);
        let board = Arc::make_mut(board_arc);
        board.profile = reconstructed;
        self.profile_override_none = false;
        self.apply_board_profile_change();
        self.show_toast("Board outline reset to Auto");
    }

    pub(super) fn clear_board_profile(&mut self) {
        let Some(board_arc) = &mut self.board else {
            return;
        };
        let board = Arc::make_mut(board_arc);
        board.profile = None;
        self.profile_override_none = true;
        self.apply_board_profile_change();
        self.show_toast("Board outline cleared");
    }

    /// Downstream refresh after any `BoardProfile` mutation:
    /// 1. Mark GPU board renderer dirty (`board_gen` increment rebuilds `Stencil8` substrate mask).
    /// 2. Recompute board bounds / W×H & `BoardLowerLeft` datum.
    /// 3. Re-run Pre-Flight Audit.
    /// 4. Mark existing geometric DRC report stale (`drc_profile_stale = true`).
    /// 5. Mark project dirty.
    pub(super) fn apply_board_profile_change(&mut self) {
        if let Some(board_arc) = &mut self.board {
            Arc::make_mut(board_arc).recompute_bounds();
        }
        self.board_gen = self.board_gen.wrapping_add(1);
        self.outline_tool.invalidate_cache();
        if let Some(board) = &self.board {
            self.preflight_report = Some(pcb_drc::run_preflight(board, &self.spatial_indices));
        }
        if self.drc_report.is_some() {
            self.drc_profile_stale = true;
        }
        self.mark_project_dirty();
    }

    fn solo_layer_index(&mut self, layer_idx: usize) {
        if layer_idx < self.layer_displays.len() {
            if self.solo_layer.is_none() {
                self.pre_solo_visibility = self.layer_displays.iter().map(|d| d.visible).collect();
            }
            for (i, disp) in self.layer_displays.iter_mut().enumerate() {
                disp.visible = i == layer_idx;
            }
            self.solo_layer = Some(layer_idx);
        }
    }

    pub(super) fn clear_selection_and_tools(&mut self) {
        self.overlap_stack.clear();
        self.overlap_index = 0;
        self.overlap_popup_pos = None;
        self.multi_selection.clear();
        self.active_selection = ActiveSelection::None;
        self.physical_nets.highlighted = None;
        self.marquee_drag_start = None;
        self.marquee_drag_current = None;
        self.tool_highlight = ToolHighlight::None;
        self.highlighted_features.clear();
        self.highlight_zoom_cursor = 0;
        self.ruler_mode = RulerMode::Off;
        self.p2p_start = None;
        self.p2p_end = None;
        self.active_snap = None;
        self.gap_feature_a = None;
        self.gap_feature_b = None;
        self.gap_result = None;
        if self.two_object_align.active {
            self.handle_two_object_align_action(crate::panels::TwoObjectAlignAction::Cancel);
        }
    }

    fn profile_bbox(profile: &pcb_ir::BoardProfile) -> Option<pcb_ir::BBoxNm> {
        let pts = pcb_geom::linearize_contour(&profile.outer, pcb_geom::RENDER_ARC_TOL_NM);
        let first = *pts.first()?;
        let mut bbox = pcb_ir::BBoxNm::from_point(first);
        for &p in &pts[1..] {
            bbox = bbox.expand_point(p);
        }
        Some(bbox)
    }

    fn fit_target_bbox(&self) -> Option<pcb_ir::BBoxNm> {
        let board = self.board.as_deref()?;
        if self.config.viewport.fit_mode == FitMode::AllLayers {
            return board.bbox;
        }
        if self.render_mode == RenderMode::Realistic2D
            && let Some(profile) = &board.profile
            && let Some(pb) = Self::profile_bbox(profile)
        {
            return Some(pb);
        }

        let mut visible_bbox: Option<pcb_ir::BBoxNm> = None;
        for (layer, disp) in board.layers.iter().zip(self.layer_displays.iter()) {
            if !disp.visible || disp.opacity <= 0.0 {
                continue;
            }
            if let Some(lb) = layer.bbox {
                visible_bbox = Some(match visible_bbox {
                    Some(acc) => acc.union(lb),
                    None => lb,
                });
            }
        }

        visible_bbox
            .or_else(|| board.profile.as_ref().and_then(Self::profile_bbox))
            .or(board.bbox)
    }

    pub(super) fn fit_board_to_view(&mut self) {
        let Some(bbox) = self.fit_target_bbox() else {
            return;
        };
        let w_px = (self.last_viewport_rect.width() * self.last_ppp).max(1.0) as f64;
        let h_px = (self.last_viewport_rect.height() * self.last_ppp).max(1.0) as f64;
        self.camera.fit_bbox(bbox, w_px, h_px, 0.05);
    }

    pub(super) fn jump_camera_to(&mut self, pt: PointNm) {
        self.camera.center_x_nm = pt.x as f64;
        self.camera.center_y_nm = pt.y as f64;
        if self.camera.nm_per_pixel > 25_000.0 {
            self.camera.nm_per_pixel = 10_000.0; // zoom in to ~10 um/px
        }
    }

    pub(super) fn show_toast(&mut self, msg: impl Into<String>) {
        self.status_toast = Some((msg.into(), Instant::now()));
    }

    pub(super) fn set_render_mode(&mut self, mode: RenderMode) {
        if self.render_mode == mode {
            return;
        }
        match (self.render_mode, mode) {
            (RenderMode::CamXRay, RenderMode::Realistic2D) => {
                self.render_mode = RenderMode::Realistic2D;
                self.pre_realistic_visibility =
                    self.layer_displays.iter().map(|d| d.visible).collect();
                self.solo_layer = None;
                self.pre_solo_visibility.clear();
                if let Some(board) = self.board.as_deref() {
                    let preset = if self.camera.flipped_x {
                        LayerPreset::Bottom
                    } else {
                        LayerPreset::Top
                    };
                    apply_layer_preset(board, &mut self.layer_displays, preset);
                }
            }
            (RenderMode::Realistic2D, RenderMode::CamXRay) => {
                self.render_mode = RenderMode::CamXRay;
                if self.pre_realistic_visibility.len() == self.layer_displays.len() {
                    for (disp, vis) in self
                        .layer_displays
                        .iter_mut()
                        .zip(self.pre_realistic_visibility.iter().copied())
                    {
                        disp.visible = vis;
                    }
                }
                self.pre_realistic_visibility.clear();
                self.solo_layer = None;
                self.pre_solo_visibility.clear();
            }
            (_, next) => {
                self.render_mode = next;
            }
        }
    }

    pub(super) fn toggle_realistic_mode(&mut self) {
        match self.render_mode {
            RenderMode::CamXRay => self.set_render_mode(RenderMode::Realistic2D),
            RenderMode::Realistic2D => self.set_render_mode(RenderMode::CamXRay),
            RenderMode::Diff => {}
        }
    }

    pub(super) fn set_flipped_x(&mut self, flipped: bool) {
        self.camera.flipped_x = flipped;
        if self.render_mode == RenderMode::Realistic2D
            && self.diff_session.is_none()
            && let Some(board) = self.board.as_deref()
        {
            self.solo_layer = None;
            self.pre_solo_visibility.clear();
            let preset = if flipped {
                LayerPreset::Bottom
            } else {
                LayerPreset::Top
            };
            apply_layer_preset(board, &mut self.layer_displays, preset);
        }
    }

    pub(super) fn toggle_flip_view(&mut self) {
        self.set_flipped_x(!self.camera.flipped_x);
    }

    pub(super) fn close_board(&mut self) {
        self.exit_diff_mode();
        self.board = None;
        self.active_plan = None;
        clear_viewport_overlay_caches();
        self.board_gen = self.board_gen.wrapping_add(1);
        self.layer_revs.clear();
        self.layer_displays.clear();
        self.spatial_indices = Arc::new(Vec::new());
        self.expanded_layers.clear();
        self.collapsed_layer_groups.clear();
        self.solo_layer = None;
        self.pre_solo_visibility.clear();
        self.pre_realistic_visibility.clear();
        self.cached_stats_key = None;
        self.cached_stats = DrillsAndAperturesStats::default();
        self.netlist_index = None;
        self.preflight_report = None;
        self.preflight_run = None;
        self.preflight_banner_dismissed_gen = None;
        self.preflight_banner_elapsed_secs = 0.0;
        self.preflight_filter = PreflightFilterState::default();
        self.preflight_checklist_open = false;
        self.inline_drill_fix = None;
        self.clear_drc_state();
        self.reset_drc_waivers();
        self.component_refdes_visible.clear();
        self.selected_net = None;
        self.base_layer_snapshots.clear();
        self.layer_source_paths.clear();
        self.last_import_paths.clear();
        self.active_layer_idx = None;
        self.layer_transform_dialog.open = false;
        self.two_object_align = TwoObjectAlignState::default();
        self.pending_unload_layer = None;
        self.clear_selection_and_tools();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pcb_ir::{CopperSide, Layer, LayerId, LayerRole, Side};

    fn make_test_app() -> GerberKitApp {
        let mut app =
            GerberKitApp::new_headless(&egui::Context::default(), None, UserConfig::default());
        let mut board = Board::new("test");
        board.layers = vec![
            Layer::new(
                LayerId(0),
                "Top Copper".into(),
                "top.gtl".into(),
                LayerRole::Copper {
                    index: 1,
                    side: CopperSide::Top,
                    kind: None,
                },
            ),
            Layer::new(
                LayerId(1),
                "Bottom Copper".into(),
                "bot.gbl".into(),
                LayerRole::Copper {
                    index: 2,
                    side: CopperSide::Bottom,
                    kind: None,
                },
            ),
            Layer::new(
                LayerId(2),
                "Top Silk".into(),
                "top.gto".into(),
                LayerRole::Silkscreen {
                    side: Side::Top,
                    index: 0,
                },
            ),
            Layer::new(
                LayerId(3),
                "Bottom Silk".into(),
                "bot.gbo".into(),
                LayerRole::Silkscreen {
                    side: Side::Bottom,
                    index: 0,
                },
            ),
        ];
        app.layer_displays = board.layers.iter().map(|l| l.display).collect();
        app.board = Some(Arc::new(board));
        app.render_mode = RenderMode::CamXRay;
        app.camera.flipped_x = false;
        app
    }

    fn vis(app: &GerberKitApp) -> Vec<bool> {
        app.layer_displays.iter().map(|d| d.visible).collect()
    }

    #[test]
    fn realistic_enter_unflipped_applies_top_preset_and_saves_snapshot() {
        let mut app = make_test_app();
        // Custom initial visibility: only Bottom Copper + Top Silk visible
        for (i, d) in app.layer_displays.iter_mut().enumerate() {
            d.visible = matches!(i, 1 | 2);
        }
        let initial = vis(&app);

        app.set_render_mode(RenderMode::Realistic2D);

        assert_eq!(app.render_mode, RenderMode::Realistic2D);
        assert!(!app.camera.flipped_x);
        assert_eq!(app.pre_realistic_visibility, initial);
        assert_eq!(vis(&app), vec![true, false, true, false]);
    }

    #[test]
    fn realistic_enter_while_flipped_applies_bottom_preset_and_saves_snapshot() {
        let mut app = make_test_app();
        app.camera.flipped_x = true;
        let initial = vis(&app);

        app.set_render_mode(RenderMode::Realistic2D);

        assert_eq!(app.render_mode, RenderMode::Realistic2D);
        assert!(app.camera.flipped_x);
        assert_eq!(app.pre_realistic_visibility, initial);
        assert_eq!(vis(&app), vec![false, true, false, true]);
    }

    #[test]
    fn realistic_flip_toggles_top_and_bottom_presets() {
        let mut app = make_test_app();
        app.set_render_mode(RenderMode::Realistic2D);
        assert_eq!(vis(&app), vec![true, false, true, false]);

        app.toggle_flip_view();
        assert!(app.camera.flipped_x);
        assert_eq!(vis(&app), vec![false, true, false, true]);

        app.toggle_flip_view();
        assert!(!app.camera.flipped_x);
        assert_eq!(vis(&app), vec![true, false, true, false]);
    }

    #[test]
    fn focus_layer_keeps_preflight_tab_active_while_soloing() {
        let mut app = make_test_app();
        app.left_tab = LeftTab::PreFlight;
        app.left_drawer_open = true;
        let ctx = egui::Context::default();

        app.apply_preflight_action(PreflightUiAction::FocusLayer { layer_idx: 1 }, &ctx);

        assert_eq!(app.left_tab, LeftTab::PreFlight);
        assert_eq!(app.solo_layer, Some(1));
        assert_eq!(vis(&app), vec![false, true, false, false]);
    }

    #[test]
    fn realistic_flip_in_cam_xray_preserves_visibility() {
        let mut app = make_test_app();
        for (i, d) in app.layer_displays.iter_mut().enumerate() {
            d.visible = i == 0 || i == 3;
        }
        let initial = vis(&app);

        app.toggle_flip_view();

        assert!(app.camera.flipped_x);
        assert_eq!(app.render_mode, RenderMode::CamXRay);
        assert_eq!(vis(&app), initial);
    }

    #[test]
    fn realistic_exit_restores_saved_snapshot_after_flipping() {
        let mut app = make_test_app();
        for (i, d) in app.layer_displays.iter_mut().enumerate() {
            d.visible = matches!(i, 0 | 3);
        }
        let initial = vis(&app);

        app.set_render_mode(RenderMode::Realistic2D);
        app.toggle_flip_view();
        assert_eq!(vis(&app), vec![false, true, false, true]);

        app.set_render_mode(RenderMode::CamXRay);

        assert_eq!(app.render_mode, RenderMode::CamXRay);
        assert_eq!(vis(&app), initial);
        assert!(app.pre_realistic_visibility.is_empty());
    }

    #[test]
    fn realistic_exit_ignores_mismatched_snapshot_length() {
        let mut app = make_test_app();
        app.set_render_mode(RenderMode::Realistic2D);
        app.pre_realistic_visibility = vec![true, false]; // mismatched length
        let before_exit = vis(&app);

        app.set_render_mode(RenderMode::CamXRay);

        assert_eq!(app.render_mode, RenderMode::CamXRay);
        assert_eq!(vis(&app), before_exit);
        assert!(app.pre_realistic_visibility.is_empty());
    }
}
