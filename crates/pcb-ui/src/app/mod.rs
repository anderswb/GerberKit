//! Hybrid Workbench `egui` desktop shell (`GerberKitApp`).

mod import;
mod menu;
mod modals;
mod shortcuts;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use egui::{Color32, Pos2, Rect, Sense};
use pcb_drc::{PreflightReport, PreflightSeverity};
use pcb_geom::{
    EdgeGapResult, LayerSpatialIndex, NetlistSpatialIndex, SnapTarget, find_nearest_snap_indexed,
    min_edge_gap,
};
use pcb_import::{ImportMode, ImportPlan};
use pcb_ir::{Board, LayerDisplay, NetRef, ParseWarning, PointNm, WarningSeverity};
use pcb_render::{
    Camera2D, RealisticStyle, RenderMode, SilkscreenColor, SolderMaskColor, SurfaceFinish,
};

use crate::component::{expand_selection_group, resolve_component_selection};
use crate::config::{DisplayUnit, FitMode, InputDeviceMode, PanMode, ThemeMode, UserConfig};
use crate::diff_mode::{
    DiffSessionState, DiffUiAction, SnapAlignState, show_changes_drawer, show_diff_controls_bar,
    show_diff_layers_panel, show_drill_diff_panel,
};
use crate::icons::{Icon, app_logo, icon_button, icon_text_button, tinted_icon_button};
use crate::import_dialog::{FormatPopoverKind, ImportDialogState};
use crate::panels::{
    DiagnosticsTab, DrillsAndAperturesStats, InspectorAction, LayerGroup, NetsPanelAction,
    NetsPanelFilter, PaletteAction, PreflightUiAction, ToolHighlight, collect_highlighted_features,
    format_selected_feature_summary, primitive_kind_title, show_apertures_panel,
    show_command_palette, show_drills_panel, show_inspector_panel, show_layers_panel,
    show_nets_panel, show_preflight_banner, show_preflight_drawer_tab,
    show_preflight_header_filters, show_preflight_status_pill,
};
use crate::settings_dialog::{SettingsDialogState, show_settings_dialog};
use crate::viewport::{
    BoardViewportCallback, DiffViewportPayload, canvas_bg_is_dark, clear_viewport_overlay_caches,
    init_gpu_resource, paint_canvas_background, paint_diff_highlight, paint_edge_gap_ruler,
    paint_feature_highlights, paint_grid, paint_netlist_overlay, paint_p2p_ruler,
    paint_snap_indicator, screen_to_world,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LeftTab {
    Layers,
    Drills,
    Apertures,
    Nets,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RulerMode {
    Off,
    PointToPoint,
    MinEdgeGap,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RoamTrigger {
    MiddleMouse,
    Key,
}

#[derive(Debug, Default)]
struct RoamPanState {
    active: bool,
    trigger: Option<RoamTrigger>,
    /// Pointer position (in egui logical points) where roam began so we can restore it on release.
    anchor_pos: Option<Pos2>,
    /// Whether any pointer motion occurred during this roam session.
    moved: bool,
}

struct CompletedImport {
    board: Board,
    plan: ImportPlan,
    spatial_indices: Vec<LayerSpatialIndex>,
    netlist_index: Option<NetlistSpatialIndex>,
    mode: ImportMode,
    is_edit_loaded: bool,
    diff_links: HashMap<usize, Option<usize>>,
    preflight_report: PreflightReport,
}

pub struct GerberKitApp {
    config: UserConfig,
    board: Option<Arc<Board>>,
    active_plan: Option<Arc<ImportPlan>>,
    board_gen: u64,
    layer_revs: Vec<u64>,
    layer_displays: Vec<LayerDisplay>,
    spatial_indices: Vec<LayerSpatialIndex>,
    netlist_index: Option<NetlistSpatialIndex>,

    // Background import job
    pending_import: Option<Receiver<Result<CompletedImport, String>>>,
    pending_import_name: Option<String>,
    pending_import_paths: Vec<PathBuf>,
    last_import_paths: Vec<PathBuf>,

    // Camera & viewport state
    camera: Camera2D,
    prev_camera: Camera2D,
    last_camera_motion: Option<Instant>,
    last_viewport_rect: Rect,
    last_ppp: f32,
    needs_fit_on_next_frame: bool,
    render_mode: RenderMode,
    realistic_style: RealisticStyle,
    roam_pan: RoamPanState,

    // Panels & tools
    show_toolbar: bool,
    left_tab: LeftTab,
    left_drawer_open: bool,
    inspector_open: bool,
    diagnostics_open: bool,
    diagnostics_tab: DiagnosticsTab,
    diagnostics_file_filter: String,
    preflight_report: Option<PreflightReport>,
    preflight_banner_dismissed_gen: Option<u64>,
    preflight_severity_filter: Option<PreflightSeverity>,
    preflight_selected_row: Option<usize>,
    expanded_layers: Vec<bool>,
    collapsed_layer_groups: HashSet<LayerGroup>,
    solo_layer: Option<usize>,
    pre_solo_visibility: Vec<bool>,

    // Modals & status feedback
    settings_dialog: SettingsDialogState,
    shortcuts_modal_open: bool,
    pub(super) menu_button_rects: HashMap<&'static str, egui::Rect>,
    about_modal_open: bool,
    welcome_modal_open: bool,
    gpu_info: Option<wgpu::AdapterInfo>,
    status_toast: Option<(String, Instant)>,

    // Selection & overlapping hits
    overlap_stack: Vec<(usize, usize)>,
    overlap_index: usize,
    overlap_popup_pos: Option<Pos2>,

    // Drills & Apertures highlight and cached stats
    tool_highlight: ToolHighlight,
    highlighted_features: Vec<(usize, usize)>,
    highlight_zoom_cursor: usize,
    cached_stats_key: Option<(u64, Vec<u64>)>,
    cached_stats: DrillsAndAperturesStats,

    // IPC-D-356 / Logical Netlist UI state
    selected_net: Option<u32>,
    nets_search: String,
    nets_filter: NetsPanelFilter,
    show_ipc356_overlay: bool,
    show_ipc356_ratsnest: bool,

    // Dual-mode measurement ruler
    ruler_mode: RulerMode,
    p2p_start: Option<PointNm>,
    p2p_end: Option<PointNm>,
    active_snap: Option<SnapTarget>,
    gap_feature_a: Option<(usize, usize)>,
    gap_feature_b: Option<(usize, usize)>,
    gap_result: Option<EdgeGapResult>,

    // Command & Jump Palette
    palette_open: bool,
    palette_query: String,

    // Status bar telemetry
    cursor_world_nm: PointNm,
    last_frame_instant: Instant,
    last_frame_was_active: bool,
    smoothed_frame_ms: f32,

    // Active Gerber Revision Diff session (Old = self.board, New = diff_session.board_new)
    diff_session: Option<DiffSessionState>,
    diff_board_gen: u64,
    startup_warnings: Vec<ParseWarning>,
    import_dialog: ImportDialogState,
}

impl GerberKitApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let gpu_info = init_gpu_resource(cc);
        let (config, config_warning) = UserConfig::load();
        Self::new_with_config(&cc.egui_ctx, gpu_info, config, config_warning)
    }

    pub(crate) fn new_headless(
        ctx: &egui::Context,
        gpu_info: Option<wgpu::AdapterInfo>,
        config: UserConfig,
    ) -> Self {
        Self::new_with_config(ctx, gpu_info, config, None)
    }

    fn new_with_config(
        ctx: &egui::Context,
        gpu_info: Option<wgpu::AdapterInfo>,
        config: UserConfig,
        config_warning: Option<ParseWarning>,
    ) -> Self {
        egui_extras::install_image_loaders(ctx);
        ctx.all_styles_mut(|style| {
            style.interaction.selectable_labels = false;
        });

        match config.appearance.theme {
            ThemeMode::Dark => ctx.set_visuals(egui::Visuals::dark()),
            ThemeMode::Light => ctx.set_visuals(egui::Visuals::light()),
            ThemeMode::System => {}
        }

        let mut startup_warnings = Vec::new();
        if let Some(w) = config_warning {
            startup_warnings.push(w);
        }

        let initial_render_mode = config.appearance.default_render_mode.to_render_mode();
        let initial_realistic_style = config.appearance.to_realistic_style();
        let welcome_modal_open = config.show_welcome_on_startup;

        Self {
            config,
            board: None,
            active_plan: None,
            board_gen: 0,
            layer_revs: Vec::new(),
            layer_displays: Vec::new(),
            spatial_indices: Vec::new(),
            netlist_index: None,
            pending_import: None,
            pending_import_name: None,
            pending_import_paths: Vec::new(),
            last_import_paths: Vec::new(),
            camera: Camera2D::default(),
            prev_camera: Camera2D::default(),
            last_camera_motion: None,
            last_viewport_rect: Rect::from_min_size(Pos2::ZERO, egui::vec2(800.0, 600.0)),
            last_ppp: 1.0,
            needs_fit_on_next_frame: false,
            render_mode: initial_render_mode,
            realistic_style: initial_realistic_style,
            roam_pan: RoamPanState::default(),
            show_toolbar: true,
            left_tab: LeftTab::Layers,
            left_drawer_open: true,
            inspector_open: true,
            diagnostics_open: false,
            diagnostics_tab: DiagnosticsTab::PreFlight,
            diagnostics_file_filter: String::new(),
            preflight_report: None,
            preflight_banner_dismissed_gen: None,
            preflight_severity_filter: None,
            preflight_selected_row: None,
            expanded_layers: Vec::new(),
            collapsed_layer_groups: HashSet::new(),
            solo_layer: None,
            pre_solo_visibility: Vec::new(),
            settings_dialog: SettingsDialogState::default(),
            shortcuts_modal_open: false,
            menu_button_rects: HashMap::new(),
            about_modal_open: false,
            welcome_modal_open,
            gpu_info,
            status_toast: None,
            overlap_stack: Vec::new(),
            overlap_index: 0,
            overlap_popup_pos: None,
            tool_highlight: ToolHighlight::None,
            highlighted_features: Vec::new(),
            highlight_zoom_cursor: 0,
            cached_stats_key: None,
            cached_stats: DrillsAndAperturesStats::default(),
            selected_net: None,
            nets_search: String::new(),
            nets_filter: NetsPanelFilter::Named,
            show_ipc356_overlay: false,
            show_ipc356_ratsnest: true,
            ruler_mode: RulerMode::Off,
            p2p_start: None,
            p2p_end: None,
            active_snap: None,
            gap_feature_a: None,
            gap_feature_b: None,
            gap_result: None,
            palette_open: false,
            palette_query: String::new(),
            cursor_world_nm: PointNm::ZERO,
            last_frame_instant: Instant::now(),
            last_frame_was_active: false,
            smoothed_frame_ms: 16.6,
            diff_session: None,
            diff_board_gen: 0,
            startup_warnings,
            import_dialog: ImportDialogState::default(),
        }
    }

    fn warning_count(&self) -> usize {
        self.startup_warnings.len() + self.board.as_ref().map_or(0, |b| b.warnings.len())
    }

    pub(super) fn run_preflight_audit(&mut self) {
        if let Some(board) = &self.board {
            let report = pcb_drc::run_preflight(board, &self.spatial_indices);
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
            self.preflight_selected_row = None;
            self.diagnostics_open = true;
            self.diagnostics_tab = DiagnosticsTab::PreFlight;
            self.show_toast(toast);
        }
    }

    fn apply_preflight_action(&mut self, action: PreflightUiAction) {
        match action {
            PreflightUiAction::Jump {
                location_nm,
                affected_features,
            } => {
                self.exit_diff_mode();
                self.jump_camera_to(location_nm);
                self.tool_highlight = ToolHighlight::None;
                self.highlighted_features = affected_features;
            }
            PreflightUiAction::OpenExcellonFormatOverride { layer_idx } => {
                self.exit_diff_mode();
                let focus_file = self
                    .board
                    .as_ref()
                    .and_then(|b| b.layers.get(layer_idx))
                    .map(|l| l.source_filename.clone());
                self.open_stackup_editor(focus_file.as_deref(), Some(FormatPopoverKind::Drill));
            }
            PreflightUiAction::FocusLayer { layer_idx } => {
                self.exit_diff_mode();
                self.left_drawer_open = true;
                self.left_tab = LeftTab::Layers;
                if let Some(layer) = self.board.as_ref().and_then(|b| b.layers.get(layer_idx)) {
                    self.collapsed_layer_groups
                        .remove(&LayerGroup::from_role(layer.role));
                }
                if layer_idx < self.layer_displays.len() {
                    if self.solo_layer.is_none() {
                        self.pre_solo_visibility =
                            self.layer_displays.iter().map(|d| d.visible).collect();
                    }
                    for (i, disp) in self.layer_displays.iter_mut().enumerate() {
                        disp.visible = i == layer_idx;
                    }
                    self.solo_layer = Some(layer_idx);
                }
                if let Some(exp) = self.expanded_layers.get_mut(layer_idx) {
                    *exp = true;
                }
            }
            PreflightUiAction::OpenDrawerOnPreFlight => {
                self.diagnostics_open = true;
                self.diagnostics_tab = DiagnosticsTab::PreFlight;
            }
            PreflightUiAction::DismissBanner => {
                self.preflight_banner_dismissed_gen = Some(self.board_gen);
            }
        }
    }

    fn clear_selection_and_tools(&mut self) {
        self.overlap_stack.clear();
        self.overlap_index = 0;
        self.overlap_popup_pos = None;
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

    fn fit_board_to_view(&mut self) {
        let Some(bbox) = self.fit_target_bbox() else {
            return;
        };
        let w_px = (self.last_viewport_rect.width() * self.last_ppp).max(1.0) as f64;
        let h_px = (self.last_viewport_rect.height() * self.last_ppp).max(1.0) as f64;
        self.camera.fit_bbox(bbox, w_px, h_px, 0.05);
    }

    fn jump_camera_to(&mut self, pt: PointNm) {
        self.camera.center_x_nm = pt.x as f64;
        self.camera.center_y_nm = pt.y as f64;
        if self.camera.nm_per_pixel > 25_000.0 {
            self.camera.nm_per_pixel = 10_000.0; // zoom in to ~10 um/px
        }
    }

    fn show_toast(&mut self, msg: impl Into<String>) {
        self.status_toast = Some((msg.into(), Instant::now()));
    }

    fn close_board(&mut self) {
        self.exit_diff_mode();
        self.board = None;
        self.active_plan = None;
        clear_viewport_overlay_caches();
        self.board_gen = self.board_gen.wrapping_add(1);
        self.layer_revs.clear();
        self.layer_displays.clear();
        self.spatial_indices.clear();
        self.expanded_layers.clear();
        self.collapsed_layer_groups.clear();
        self.solo_layer = None;
        self.pre_solo_visibility.clear();
        self.cached_stats_key = None;
        self.cached_stats = DrillsAndAperturesStats::default();
        self.netlist_index = None;
        self.preflight_report = None;
        self.preflight_banner_dismissed_gen = None;
        self.preflight_selected_row = None;
        self.selected_net = None;
        self.clear_selection_and_tools();
    }

    pub(super) fn exit_diff_mode(&mut self) {
        if let Some(mut s) = self.diff_session.take() {
            s.cancel_worker();
        }
        if self.render_mode == RenderMode::Diff {
            self.render_mode = RenderMode::CamXRay;
        }
    }

    pub(super) fn swap_diff_revisions(&mut self, ctx: egui::Context) {
        let (Some(old_board), Some(session)) = (self.board.take(), self.diff_session.take()) else {
            return;
        };
        let mut session = session;
        session.cancel_worker();

        let new_old_board = session.board_new;
        let new_old_displays = session.layer_displays_new;
        let new_old_spatial = session.spatial_indices_new;

        let new_new_board = old_board;
        let new_new_spatial = std::mem::take(&mut self.spatial_indices);

        let n = new_old_board.layers.len();
        self.board = Some(Arc::clone(&new_old_board));
        self.board_gen = self.board_gen.wrapping_add(1);
        self.layer_revs = vec![1; n];
        self.layer_displays = new_old_displays;
        self.spatial_indices = new_old_spatial;
        self.preflight_report = Some(pcb_drc::run_preflight(
            &new_old_board,
            &self.spatial_indices,
        ));
        self.expanded_layers = vec![false; n];
        self.solo_layer = None;
        self.pre_solo_visibility.clear();

        self.diff_board_gen = self.diff_board_gen.wrapping_add(1).max(1);
        let mut swapped = DiffSessionState::new(
            &new_old_board,
            new_new_board,
            self.diff_board_gen,
            new_new_spatial,
            HashMap::new(),
            ctx,
        );
        swapped.alignment = session.alignment.negated();
        swapped.global_mode = session.global_mode;
        swapped.style = session.style;
        self.diff_session = Some(swapped);
        self.show_toast("Swapped Old ↔ New revisions");
    }

    pub(super) fn fit_bbox_to_view(&mut self, bbox: pcb_ir::BBoxNm) {
        let w_px = (self.last_viewport_rect.width() * self.last_ppp).max(1.0) as f64;
        let h_px = (self.last_viewport_rect.height() * self.last_ppp).max(1.0) as f64;
        let pad_x = (bbox.width().max(500_000) as f64 * 0.4).round() as i64;
        let pad_y = (bbox.height().max(500_000) as f64 * 0.4).round() as i64;
        let padded = pcb_ir::BBoxNm::new(
            PointNm::new(
                bbox.min.x.saturating_sub(pad_x),
                bbox.min.y.saturating_sub(pad_y),
            ),
            PointNm::new(
                bbox.max.x.saturating_add(pad_x),
                bbox.max.y.saturating_add(pad_y),
            ),
        );
        self.camera.fit_bbox(padded, w_px, h_px, 0.12);
    }

    pub(super) fn apply_diff_action(&mut self, action: DiffUiAction, ctx: &egui::Context) {
        match action {
            DiffUiAction::JumpToBBox { bbox, pair_id } => {
                if let (Some(pid), Some(session)) = (pair_id, &mut self.diff_session)
                    && let Some(st) = session.pair_states.get_mut(pid)
                {
                    st.visible = true;
                }
                self.fit_bbox_to_view(bbox);
            }
            DiffUiAction::JumpToPoint { point } => {
                self.camera.center_x_nm = point.x as f64;
                self.camera.center_y_nm = point.y as f64;
                let max_nm_per_px = 50_000.0; // zoom in to comfortable inspection scale
                if self.camera.nm_per_pixel > max_nm_per_px {
                    self.camera.nm_per_pixel = max_nm_per_px;
                }
            }
            DiffUiAction::SwapRevisions => self.swap_diff_revisions(ctx.clone()),
            DiffUiAction::ExitDiff => self.exit_diff_mode(),
            DiffUiAction::StartSnapAlign => {
                if let Some(session) = &mut self.diff_session {
                    session.snap_align = SnapAlignState::PickOld;
                    self.show_toast("Click reference feature on OLD board");
                }
            }
            DiffUiAction::CancelSnapAlign => {
                if let Some(session) = &mut self.diff_session {
                    session.snap_align = SnapAlignState::Off;
                }
            }
            DiffUiAction::SetAlignment(offset) => {
                if let (Some(board_old), Some(session)) = (&self.board, &mut self.diff_session) {
                    session.alignment = offset;
                    session.snap_align = SnapAlignState::Off;
                    session.restart_worker(board_old, ctx.clone());
                }
            }
            DiffUiAction::RelinkPair { rev_b, new_rev_a } => {
                if let (Some(board_old), Some(session)) = (&self.board, &mut self.diff_session) {
                    session.relink_pair(board_old, rev_b, new_rev_a, ctx.clone());
                }
            }
            DiffUiAction::StepRegion(delta) => {
                let target = self
                    .diff_session
                    .as_mut()
                    .and_then(|s| s.step_region(delta));
                if let Some((pid, bbox)) = target {
                    if let Some(session) = &mut self.diff_session
                        && let Some(st) = session.pair_states.get_mut(pid)
                    {
                        st.visible = true;
                    }
                    self.fit_bbox_to_view(bbox);
                }
            }
        }
    }

    fn fit_net_to_view(&mut self, net_idx: u32) {
        let Some(board) = &self.board else {
            return;
        };
        let Some(nl) = &board.netlist else {
            return;
        };
        let Some(net) = nl.nets.get(net_idx as usize) else {
            return;
        };
        let mut bb: Option<pcb_ir::BBoxNm> = None;
        for &pi in &net.padstack_indices {
            if let Some(ps) = nl.padstacks.get(pi as usize) {
                let pbb = pcb_ir::BBoxNm::from_point(nl.registered_position(ps));
                bb = Some(match bb {
                    Some(acc) => acc.union(pbb),
                    None => pbb,
                });
            }
        }
        let Some(bb) = bb else {
            return;
        };
        if bb.width() < 500_000 && bb.height() < 500_000 {
            self.jump_camera_to(bb.center());
        } else {
            let w_px = (self.last_viewport_rect.width() * self.last_ppp).max(1.0) as f64;
            let h_px = (self.last_viewport_rect.height() * self.last_ppp).max(1.0) as f64;
            let pad = (bb.width().max(bb.height()) as i64 / 5).max(1_000_000);
            let padded = pcb_ir::BBoxNm {
                min: PointNm::new(bb.min.x - pad, bb.min.y - pad),
                max: PointNm::new(bb.max.x + pad, bb.max.y + pad),
            };
            self.camera.fit_bbox(padded, w_px, h_px, 0.08);
        }
    }

    fn zoom_viewport(&mut self, factor: f64) {
        self.zoom_viewport_at(factor, None);
    }

    fn zoom_viewport_at(&mut self, factor: f64, anchor: Option<Pos2>) {
        if self.board.is_none() {
            return;
        }
        let rect = self.last_viewport_rect;
        let ppp = self.last_ppp;
        let w_px = (rect.width() * ppp).max(1.0) as f64;
        let h_px = (rect.height() * ppp).max(1.0) as f64;
        let (sx, sy) = match anchor {
            Some(pos) if rect.contains(pos) => (
                ((pos.x - rect.left()) * ppp) as f64,
                ((pos.y - rect.top()) * ppp) as f64,
            ),
            _ => (w_px * 0.5, h_px * 0.5),
        };
        self.camera.zoom_at(factor, sx, sy, w_px, h_px);
    }

    fn pan_viewport_fraction(&mut self, dx_frac: f64, dy_frac: f64) {
        if self.board.is_none() {
            return;
        }
        let rect = self.last_viewport_rect;
        let ppp = self.last_ppp;
        let w_px = (rect.width() * ppp).max(1.0) as f64;
        let h_px = (rect.height() * ppp).max(1.0) as f64;
        let flip = if self.camera.flipped_x { -1.0 } else { 1.0 };
        self.camera.center_x_nm += dx_frac * w_px * self.camera.nm_per_pixel * flip;
        self.camera.center_y_nm += dy_frac * h_px * self.camera.nm_per_pixel;
    }

    fn toggle_input_device(&mut self) {
        self.config.viewport.input_device = match self.config.viewport.input_device {
            InputDeviceMode::Mouse => InputDeviceMode::Trackpad,
            InputDeviceMode::Trackpad => InputDeviceMode::Mouse,
        };
        let _ = self.config.save();
        let msg = match self.config.viewport.input_device {
            InputDeviceMode::Mouse => "Input Mode: Mouse (scroll zooms)",
            InputDeviceMode::Trackpad => "Input Mode: Trackpad (2-finger scroll pans, pinch zooms)",
        };
        self.show_toast(msg);
    }

    fn apply_theme(&mut self, ctx: &egui::Context, theme: ThemeMode) {
        self.config.appearance.theme = theme;
        match theme {
            ThemeMode::Dark => ctx.set_visuals(egui::Visuals::dark()),
            ThemeMode::Light => ctx.set_visuals(egui::Visuals::light()),
            ThemeMode::System => {
                let visuals = match ctx.system_theme() {
                    Some(egui::Theme::Light) => egui::Visuals::light(),
                    _ => egui::Visuals::dark(),
                };
                ctx.set_visuals(visuals);
            }
        }
        let _ = self.config.save();
    }

    fn set_ruler_mode(&mut self, mode: RulerMode) {
        self.ruler_mode = mode;
        self.p2p_start = None;
        self.p2p_end = None;
        self.active_snap = None;
        self.gap_feature_a = None;
        self.gap_feature_b = None;
        self.gap_result = None;
    }

    fn copy_cursor_coords(&mut self, ctx: &egui::Context) {
        let u = &self.config.units;
        let text = format!(
            "{}, {} {}",
            u.format_val(self.cursor_world_nm.x),
            u.format_val(self.cursor_world_nm.y),
            u.suffix()
        );
        ctx.copy_text(text.clone());
        self.show_toast(format!("Copied coordinates: {text}"));
    }

    fn copy_selected_feature(&mut self, ctx: &egui::Context) {
        let Some(board) = &self.board else {
            return;
        };
        let Some(&(li, pi)) = self.overlap_stack.get(self.overlap_index) else {
            return;
        };
        if let Some(summary) = format_selected_feature_summary(
            board,
            li,
            pi,
            self.netlist_index.as_ref(),
            &self.config.units,
        ) {
            ctx.copy_text(summary);
            self.show_toast("Copied selected feature info");
        }
    }

    fn open_config_file(&mut self) {
        match self.config.ensure_config_file() {
            Ok(path) => {
                if let Err(err) = open_path_in_os(&path) {
                    self.show_toast(format!("Could not open config.toml: {err}"));
                } else {
                    self.show_toast(format!("Opened {}", path.display()));
                }
            }
            Err(err) => self.show_toast(format!("Could not create config.toml: {err}")),
        }
    }

    fn open_config_folder(&mut self) {
        let _ = self.config.ensure_config_file();
        if let Some(dir) = UserConfig::config_dir() {
            if let Err(err) = open_path_in_os(&dir) {
                self.show_toast(format!("Could not open config folder: {err}"));
            }
        } else {
            self.show_toast("Config folder unavailable on this OS");
        }
    }

    fn apply_layer_colors_to_loaded_board(&mut self) {
        let Some(board) = &self.board else {
            return;
        };
        for (layer, disp) in board.layers.iter().zip(self.layer_displays.iter_mut()) {
            disp.color_rgb = self.config.layer_colors.color_for_role(layer.role);
        }
        self.show_toast("Applied layer color palette to loaded board");
    }

    fn apply_opacity_to_loaded_board(&mut self) {
        let opacity = self
            .config
            .appearance
            .default_layer_opacity
            .clamp(0.05, 1.0);
        for disp in &mut self.layer_displays {
            disp.opacity = opacity;
        }
        self.show_toast(format!(
            "Applied {:.0}% opacity to loaded board",
            opacity * 100.0
        ));
    }

    fn any_modal_open(&self) -> bool {
        self.settings_dialog.open
            || self.shortcuts_modal_open
            || self.about_modal_open
            || self.welcome_modal_open
            || self.palette_open
            || self.import_dialog.open
    }

    fn begin_camera_roam(&mut self, ctx: &egui::Context, anchor_pos: Pos2, trigger: RoamTrigger) {
        self.roam_pan.active = true;
        self.roam_pan.trigger = Some(trigger);
        self.roam_pan.anchor_pos = Some(anchor_pos);
        self.roam_pan.moved = false;
        ctx.send_viewport_cmd(egui::ViewportCommand::CursorVisible(false));
        #[cfg(target_os = "windows")]
        ctx.send_viewport_cmd(egui::ViewportCommand::CursorGrab(
            egui::CursorGrab::Confined,
        ));
        #[cfg(not(target_os = "windows"))]
        ctx.send_viewport_cmd(egui::ViewportCommand::CursorGrab(egui::CursorGrab::Locked));
    }

    fn end_camera_roam(&mut self, ctx: &egui::Context, restore_cursor: bool) {
        if !self.roam_pan.active {
            return;
        }
        self.roam_pan.active = false;
        self.roam_pan.trigger = None;
        self.roam_pan.moved = false;
        ctx.send_viewport_cmd(egui::ViewportCommand::CursorGrab(egui::CursorGrab::None));
        if restore_cursor && let Some(anchor) = self.roam_pan.anchor_pos.take() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CursorPosition(anchor));
        } else {
            self.roam_pan.anchor_pos = None;
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::CursorVisible(true));
    }

    fn exit_solo_mode(&mut self) {
        if self.solo_layer.is_some() {
            for (i, disp) in self.layer_displays.iter_mut().enumerate() {
                if let Some(&vis) = self.pre_solo_visibility.get(i) {
                    disp.visible = vis;
                }
            }
            self.solo_layer = None;
            self.pre_solo_visibility.clear();
        }
    }

    fn set_all_layers_expanded(&mut self, expanded: bool) {
        if let Some(board) = &self.board {
            self.expanded_layers.resize(board.layers.len(), false);
            self.expanded_layers.fill(expanded);
        }
    }

    fn hit_test_all_visible(&self, world_pt: PointNm) -> Vec<(usize, usize)> {
        let Some(board) = &self.board else {
            return Vec::new();
        };
        let tol_nm = (4.0 * self.camera.nm_per_pixel).round() as i64;
        let mut hits = Vec::new();
        for (li, layer) in board.layers.iter().enumerate() {
            if !self.layer_displays.get(li).is_some_and(|d| d.visible) {
                continue;
            }
            if let Some(index) = self.spatial_indices.get(li)
                && let Some(hit) = index.hit_test_layer(layer, world_pt, tol_nm)
            {
                hits.push((li, hit.primitive_index));
            }
        }
        hits
    }
}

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
        let layer_displays: Vec<LayerDisplay> = board.layers.iter().map(|l| l.display).collect();
        let n = board.layers.len();

        self.board = Some(Arc::new(board));
        self.active_plan = Some(Arc::new(plan));
        clear_viewport_overlay_caches();
        self.board_gen = self.board_gen.wrapping_add(1);
        self.layer_revs = vec![1; n];
        self.layer_displays = layer_displays;
        self.spatial_indices = spatial_indices;
        self.netlist_index = netlist_index;
        self.preflight_report = Some(preflight_report);
        self.preflight_banner_dismissed_gen = None;
        self.preflight_selected_row = None;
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
                    title: format!("Drill registration mismatch ({drill_name})"),
                    detail: "Drill extents exceed 2.5x the board envelope (likely mm/inch or missing-decimal scale mismatch).".into(),
                    layer_idx: Some(nc_drill_idx),
                    file: drill_file,
                    location_nm: Some(center),
                    affected_features: Vec::new(),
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

    pub(crate) fn render_ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();

        // Update frame time / FPS telemetry (only sample continuous active bursts; ignore reactive idle gaps)
        let now = Instant::now();
        let dt_ms = (now - self.last_frame_instant).as_secs_f32() * 1000.0;
        self.last_frame_instant = now;
        let camera_before = self.camera;

        // Poll background import completion and diff XOR worker
        self.poll_background_import(&ctx);
        if let Some(session) = &mut self.diff_session {
            session.poll_worker();
            session.tick_auto_blink(&ctx);
        }

        // Handle OS drag-and-drop onto window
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
            self.stage_import_paths(&dropped);
        }

        // Global keyboard shortcuts
        self.handle_shortcuts(&ctx);

        // Classic top menu bar
        egui::Panel::top("menu_bar").show(ui, |ui| {
            self.show_menu_bar(ui, &ctx);
        });

        // Contextual Diff Controls bar (shown directly below menu bar / toolbar while Diff Mode is active)
        let mut pending_diff_actions: Vec<DiffUiAction> = Vec::new();
        if let (Some(board_old), Some(session)) = (&self.board, &mut self.diff_session) {
            let units = self.config.units.clone();
            egui::Panel::top("diff_controls_bar").show(ui, |ui| {
                pending_diff_actions.extend(show_diff_controls_bar(ui, session, board_old, &units));
            });
        }

        // Compact action toolbar (toggleable via View -> Toolbar)
        if self.show_toolbar {
            egui::Panel::top("top_toolbar").show(ui, |ui| {
                ui.horizontal(|ui| {
                    if ui
                        .button("Import...")
                        .on_hover_text("Import files, folder, or archive (Ctrl+O)")
                        .clicked()
                    {
                        self.open_import_dialog();
                    }
                    ui.separator();
                    let title = self
                        .board
                        .as_ref()
                        .map_or("No board loaded", |b| b.name.as_str());
                    ui.strong(title);
                    if let Some(board) = &self.board {
                        ui.weak(format!("({} layers)", board.layers.len()));
                    }
                    if let Some(loading_name) = &self.pending_import_name {
                        ui.separator();
                        ui.spinner();
                        ui.label(format!("Importing {loading_name}..."));
                    }
                    ui.separator();
                    let has_board = self.board.is_some();
                    let in_diff_mode = self.diff_session.is_some();
                    ui.add_enabled_ui(has_board, |ui| {
                        if icon_text_button(ui, Icon::Maximize2, 14.0, "Fit (F)", false).clicked() {
                            self.fit_board_to_view();
                        }
                        let ruler_label = match self.ruler_mode {
                            RulerMode::Off => "Ruler (M)",
                            RulerMode::PointToPoint => "Ruler: P2P (Shift+M)",
                            RulerMode::MinEdgeGap => "Ruler: Edge Gap (Shift+M)",
                        };
                        if icon_text_button(
                            ui,
                            Icon::Ruler,
                            14.0,
                            ruler_label,
                            has_board && self.ruler_mode != RulerMode::Off,
                        )
                        .clicked()
                        {
                            let next = match self.ruler_mode {
                                RulerMode::Off => RulerMode::PointToPoint,
                                RulerMode::PointToPoint => RulerMode::MinEdgeGap,
                                RulerMode::MinEdgeGap => RulerMode::Off,
                            };
                            self.set_ruler_mode(next);
                        }
                        if icon_text_button(
                            ui,
                            Icon::FlipHorizontal2,
                            14.0,
                            "Flip (V)",
                            has_board && self.camera.flipped_x,
                        )
                        .clicked()
                        {
                            self.camera.flipped_x = !self.camera.flipped_x;
                        }
                    });
                    if icon_text_button(
                        ui,
                        Icon::Grid3x3,
                        14.0,
                        "Grid (G)",
                        self.config.viewport.show_grid,
                    )
                    .clicked()
                    {
                        self.config.viewport.show_grid = !self.config.viewport.show_grid;
                        let _ = self.config.save();
                    }
                    ui.separator();
                    let is_realistic = self.render_mode == RenderMode::Realistic2D;
                    ui.add_enabled_ui(has_board && !in_diff_mode, |ui| {
                        if icon_text_button(
                            ui,
                            Icon::CircuitBoard,
                            14.0,
                            "Realistic (R)",
                            has_board && !in_diff_mode && is_realistic,
                        )
                        .on_hover_text("Toggle Realistic 2D PCB Preview / CAM X-Ray (R)")
                        .clicked()
                        {
                            self.render_mode = if is_realistic {
                                RenderMode::CamXRay
                            } else {
                                RenderMode::Realistic2D
                            };
                        }
                    });
                    if has_board && is_realistic {
                        let (eff_mask, eff_finish) = self.realistic_style.resolve_materials(
                            self.board.as_deref().and_then(|b| b.specs.as_ref()),
                        );
                        let badge = format!("{} · {}", eff_mask.label(), eff_finish.label());
                        ui.menu_button(badge, |ui| {
                            ui.strong("Solder Mask");
                            if ui
                                .radio(self.realistic_style.mask_color.is_none(), "Auto (.gbrjob)")
                                .clicked()
                            {
                                self.realistic_style.mask_color = None;
                            }
                            for &color in SolderMaskColor::ALL {
                                if ui
                                    .radio(
                                        self.realistic_style.mask_color == Some(color),
                                        color.label(),
                                    )
                                    .clicked()
                                {
                                    self.realistic_style.mask_color = Some(color);
                                }
                            }
                            ui.separator();
                            ui.strong("Surface Finish");
                            if ui
                                .radio(
                                    self.realistic_style.surface_finish.is_none(),
                                    "Auto (.gbrjob)",
                                )
                                .clicked()
                            {
                                self.realistic_style.surface_finish = None;
                            }
                            for &finish in SurfaceFinish::ALL {
                                if ui
                                    .radio(
                                        self.realistic_style.surface_finish == Some(finish),
                                        finish.label(),
                                    )
                                    .clicked()
                                {
                                    self.realistic_style.surface_finish = Some(finish);
                                }
                            }
                            ui.separator();
                            ui.strong("Silkscreen");
                            for &silk in SilkscreenColor::ALL {
                                if ui
                                    .radio(
                                        self.realistic_style.silkscreen_color == silk,
                                        silk.label(),
                                    )
                                    .clicked()
                                {
                                    self.realistic_style.silkscreen_color = silk;
                                }
                            }
                        });
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let search_label = if has_board {
                            "Jump / Search (Ctrl+K)"
                        } else {
                            "Commands (Ctrl+K)"
                        };
                        if icon_text_button(ui, Icon::Search, 14.0, search_label, false).clicked() {
                            self.palette_open = true;
                        }
                    });
                });
            });
        }

        // Dismissible CAM Intake Pre-Flight banner (only when errors or warnings exist)
        let mut preflight_action: Option<PreflightUiAction> = None;
        if self.board.is_some()
            && self.diff_session.is_none()
            && self.preflight_banner_dismissed_gen != Some(self.board_gen)
            && let Some(report) = &self.preflight_report
            && !report.is_clean()
        {
            egui::Panel::top("preflight_banner")
                .frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(6, 3)))
                .show(ui, |ui| {
                    preflight_action = show_preflight_banner(ui, report);
                });
        }
        if let Some(act) = preflight_action.take() {
            self.apply_preflight_action(act);
        }

        // Bottom status bar
        egui::Panel::bottom("status_bar").show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.monospace(self.config.units.format_xy(self.cursor_world_nm));
                ui.separator();
                if ui
                    .button(match self.config.units.primary {
                        DisplayUnit::Mm => "Units: mm",
                        DisplayUnit::Mil => "Units: mil",
                    })
                    .on_hover_text("Click to switch display units (mm / mil)")
                    .clicked()
                {
                    self.config.units.primary = match self.config.units.primary {
                        DisplayUnit::Mm => DisplayUnit::Mil,
                        DisplayUnit::Mil => DisplayUnit::Mm,
                    };
                }
                ui.separator();
                if ui
                    .button(match self.config.viewport.input_device {
                        InputDeviceMode::Mouse => "Input: Mouse",
                        InputDeviceMode::Trackpad => "Input: Trackpad",
                    })
                    .on_hover_text(
                        "Click to switch between Mouse (scroll zooms) and Trackpad (2-finger scroll pans, pinch zooms)",
                    )
                    .clicked()
                {
                    self.toggle_input_device();
                }
                ui.separator();
                ui.label(match (self.render_mode, self.camera.flipped_x) {
                    (RenderMode::CamXRay, false) => "TOP VIEW",
                    (RenderMode::CamXRay, true) => "BOTTOM FLIPPED",
                    (RenderMode::Realistic2D, false) => "TOP REALISTIC",
                    (RenderMode::Realistic2D, true) => "BOTTOM REALISTIC",
                    (RenderMode::Diff, false) => "TOP DIFF",
                    (RenderMode::Diff, true) => "BOTTOM DIFF",
                });
                ui.separator();
                ui.monospace(format!("{:.2} µm/px", self.camera.nm_per_pixel / 1000.0));
                if let Some((msg, at)) = &self.status_toast {
                    if at.elapsed() < Duration::from_secs(3) {
                        ui.separator();
                        let toast_col = if ui.visuals().dark_mode {
                            Color32::from_rgb(120, 210, 255)
                        } else {
                            Color32::from_rgb(0, 102, 180)
                        };
                        ui.colored_label(toast_col, msg);
                    } else {
                        self.status_toast = None;
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let count = self.warning_count();
                    if icon_text_button(
                        ui,
                        Icon::TriangleAlert,
                        13.0,
                        format!("Diagnostics ({count})"),
                        self.diagnostics_open
                            && self.diagnostics_tab == DiagnosticsTab::ParseWarnings,
                    )
                    .clicked()
                    {
                        if self.diagnostics_open
                            && self.diagnostics_tab == DiagnosticsTab::ParseWarnings
                        {
                            self.diagnostics_open = false;
                        } else {
                            self.diagnostics_open = true;
                            self.diagnostics_tab = DiagnosticsTab::ParseWarnings;
                        }
                    }
                    if let Some(report) = &self.preflight_report {
                        let pf_active = self.diagnostics_open
                            && self.diagnostics_tab == DiagnosticsTab::PreFlight;
                        if show_preflight_status_pill(ui, report, pf_active).clicked() {
                            if pf_active {
                                self.diagnostics_open = false;
                            } else {
                                self.diagnostics_open = true;
                                self.diagnostics_tab = DiagnosticsTab::PreFlight;
                            }
                        }
                    }
                    ui.separator();
                    let fps = (1000.0 / self.smoothed_frame_ms.max(0.1)).min(999.0);
                    ui.weak(format!("{fps:.0} FPS ({:.1} ms)", self.smoothed_frame_ms));
                });
            });
        });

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
                            egui::RichText::new(format!("Parse Warnings ({warn_count})"))
                                .strong()
                                .color(ui.visuals().selection.stroke.color)
                        } else {
                            egui::RichText::new(format!("Parse Warnings ({warn_count})")).strong()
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
                                ui.label(
                                    egui::RichText::new(format!(
                                        "{} checks run",
                                        report.checks_run
                                    ))
                                    .size(11.5)
                                    .color(ui.visuals().text_color().gamma_multiply(0.75)),
                                );
                            }
                        });
                    });
                    ui.separator();

                    match self.diagnostics_tab {
                        DiagnosticsTab::PreFlight => {
                            drawer_preflight_action = show_preflight_drawer_tab(
                                ui,
                                self.preflight_report.as_ref(),
                                self.preflight_severity_filter,
                                &mut self.preflight_selected_row,
                                &self.config.units,
                                has_board,
                            );
                        }
                        DiagnosticsTab::ParseWarnings => {
                            let filter_low = self.diagnostics_file_filter.to_ascii_lowercase();
                            egui::ScrollArea::vertical()
                                .id_salt(egui::IdSalt::new("parse_warnings_scroll"))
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
                                                WarningSeverity::Warning if dark => {
                                                    Color32::from_rgb(255, 200, 80)
                                                }
                                                WarningSeverity::Warning => {
                                                    Color32::from_rgb(161, 98, 7)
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

        // Slim left activity rail
        egui::Panel::left("activity_rail")
            .resizable(false)
            .exact_size(52.0)
            .frame(
                egui::Frame::side_top_panel(ui.style()).inner_margin(egui::Margin::symmetric(4, 6)),
            )
            .show(ui, |ui| {
                ui.vertical_centered(|ui| {
                    let rail_tab = |ui: &mut egui::Ui, active: bool, text: &str, tip: &str| {
                        ui.add(
                            egui::Button::selectable(
                                active,
                                egui::RichText::new(text).strong().small(),
                            )
                            .wrap_mode(egui::TextWrapMode::Extend),
                        )
                        .on_hover_text(tip)
                    };
                    if rail_tab(
                        ui,
                        self.left_drawer_open && self.left_tab == LeftTab::Layers,
                        "LAY",
                        "Layers",
                    )
                    .clicked()
                    {
                        self.left_tab = LeftTab::Layers;
                        self.left_drawer_open = true;
                    }
                    if rail_tab(
                        ui,
                        self.left_drawer_open && self.left_tab == LeftTab::Drills,
                        "DRL",
                        "Drills",
                    )
                    .clicked()
                    {
                        self.left_tab = LeftTab::Drills;
                        self.left_drawer_open = true;
                    }
                    if rail_tab(
                        ui,
                        self.left_drawer_open && self.left_tab == LeftTab::Apertures,
                        "APR",
                        "Apertures",
                    )
                    .clicked()
                    {
                        self.left_tab = LeftTab::Apertures;
                        self.left_drawer_open = true;
                    }
                    if rail_tab(
                        ui,
                        self.left_drawer_open && self.left_tab == LeftTab::Nets,
                        "NET",
                        "Nets & Test Points (IPC-356)",
                    )
                    .clicked()
                    {
                        self.left_tab = LeftTab::Nets;
                        self.left_drawer_open = true;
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
                            jump_to_highlight = if is_drills {
                                show_drills_panel(
                                    ui,
                                    board,
                                    &self.cached_stats,
                                    &mut self.tool_highlight,
                                    &self.highlighted_features,
                                    &mut self.highlight_zoom_cursor,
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
                                    &self.config.units,
                                )
                            };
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
                            nets_action = show_nets_panel(
                                ui,
                                board,
                                self.selected_net,
                                &mut self.nets_search,
                                &mut self.nets_filter,
                                &self.config.units,
                            );
                        } else {
                            ui.strong("Nets & Test Points");
                            ui.separator();
                            ui.weak("No board loaded.");
                        }
                    }
                });

            if !layer_actions.is_empty() {
                self.apply_layer_actions(layer_actions);
            }
            if let Some(pt) = jump_to_highlight {
                self.jump_camera_to(pt);
            }
            if let Some(act) = nets_action {
                match act {
                    NetsPanelAction::SelectNet(ni) => {
                        self.selected_net = Some(ni);
                    }
                    NetsPanelAction::ClearNet => {
                        self.selected_net = None;
                    }
                    NetsPanelAction::FitNet(ni) => {
                        self.selected_net = Some(ni);
                        self.fit_net_to_view(ni);
                    }
                    NetsPanelAction::JumpToPoint(pt) => {
                        self.jump_camera_to(pt);
                    }
                    NetsPanelAction::ImportNetlist => {
                        self.open_append_import_dialog();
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
                        self.netlist_index.as_ref(),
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
                Some(InspectorAction::CopyAll) => {
                    self.copy_selected_feature(&ctx);
                }
                Some(InspectorAction::CopyValue { text, label }) => {
                    ctx.copy_text(text);
                    self.show_toast(format!("Copied: {label}"));
                }
                _ => {}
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

                paint_canvas_background(ui.painter(), rect, &self.config.appearance);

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
                    let canvas_dark = canvas_bg_is_dark(&self.config.appearance);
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
                        if ui
                            .add(
                                egui::Button::new("Import... (Ctrl+O)")
                                    .min_size(egui::vec2(160.0, 30.0)),
                            )
                            .clicked()
                        {
                            open_import_clicked = true;
                        }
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

                // Click / double-click interactions
                if !self.roam_pan.active
                    && response.double_clicked_by(egui::PointerButton::Primary)
                    && let Some(pos) = response.interact_pointer_pos()
                {
                    let world_pt = screen_to_world(pos, &self.camera, rect, ppp);
                    let hits = self.hit_test_all_visible(world_pt);
                    if !hits.is_empty() {
                        self.overlap_stack = hits;
                        self.overlap_index = 0;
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
                                if self.gap_feature_a.is_none() || self.gap_feature_b.is_some() {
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
                        RulerMode::Off => {
                            self.overlap_stack = self.hit_test_all_visible(world_pt);
                            self.overlap_index = 0;
                        }
                        }
                    }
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
                            layer_displays: self.layer_displays.clone(),
                            camera: self.camera,
                            viewport_px,
                            use_msaa,
                            render_mode: self.render_mode,
                            realistic_style: self.realistic_style,
                            diff_payload,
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
                    if self.config.viewport.show_grid {
                        paint_grid(
                            &painter,
                            rect,
                            &self.camera,
                            ppp,
                            self.config.units.primary,
                            canvas_bg_is_dark(&self.config.appearance),
                        );
                    }

                    // 3. Highlighted Drills & Apertures instances
                    if !self.highlighted_features.is_empty() {
                        paint_feature_highlights(
                            &painter,
                            board,
                            &self.layer_displays,
                            &self.highlighted_features,
                            &self.camera,
                            rect,
                            ppp,
                            Color32::from_rgb(255, 215, 75),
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
                            Color32::from_rgb(120, 235, 255),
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
                            Color32::from_rgb(120, 255, 150),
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
                            Color32::from_rgb(120, 255, 150),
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
                    self.overlap_stack = vec![(li, pi)];
                    self.overlap_index = 0;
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
                    self.left_tab = LeftTab::Nets;
                    self.left_drawer_open = true;
                    self.fit_net_to_view(ni);
                }
            }
        }

        // Settings dialog modal (Edit -> Settings... / Ctrl+,)
        let settings_outcome = show_settings_dialog(
            &ctx,
            &mut self.settings_dialog,
            &mut self.config,
            self.board.is_some(),
        );
        if let Some(theme) = settings_outcome.theme_changed {
            self.apply_theme(&ctx, theme);
        } else if settings_outcome.saved {
            let _ = self.config.save();
        }
        if settings_outcome.apply_layer_colors_to_board {
            self.apply_layer_colors_to_loaded_board();
        }
        if settings_outcome.apply_opacity_to_board {
            self.apply_opacity_to_loaded_board();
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

        // Help & startup modals
        self.show_welcome_modal(&ctx);
        self.show_shortcuts_modal(&ctx);
        self.show_about_modal(&ctx);

        let active_now = self.camera != camera_before || self.pending_import.is_some();
        if self.last_frame_was_active && active_now && dt_ms > 0.1 && dt_ms < 500.0 {
            self.smoothed_frame_ms = self.smoothed_frame_ms * 0.85 + dt_ms * 0.15;
        } else if !active_now && dt_ms > 0.1 && dt_ms < 40.0 {
            self.smoothed_frame_ms = self.smoothed_frame_ms * 0.90 + dt_ms * 0.10;
        }
        self.last_frame_was_active = active_now;
    }
}

impl eframe::App for GerberKitApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.render_ui(ui);
    }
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

/// Open a file or directory using the OS default handler (Explorer / Finder / xdg-open).
fn open_path_in_os(path: &std::path::Path) -> std::io::Result<()> {
    #[cfg(target_os = "windows")]
    {
        if path.is_dir() {
            std::process::Command::new("explorer").arg(path).spawn()?;
        } else {
            std::process::Command::new("cmd")
                .args(["/C", "start", ""])
                .arg(path)
                .spawn()?;
        }
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open").arg(path).spawn()?;
        Ok(())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::process::Command::new("xdg-open").arg(path).spawn()?;
        Ok(())
    }
}
