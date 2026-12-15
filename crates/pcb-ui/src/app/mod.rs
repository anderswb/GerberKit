//! Hybrid Workbench `egui` desktop shell (`GerberKitApp`).

mod import;
mod layout;
mod menu;
mod modals;
mod physical_nets;
mod project_ops;
mod sample_board;
mod shortcuts;
mod status_bar;
mod toolbar;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::Receiver;
use std::time::Instant;

use egui::{Pos2, Rect};
use pcb_drc::{PreflightReport, PreflightSeverity};
use pcb_geom::{EdgeGapResult, LayerSpatialIndex, NetlistSpatialIndex, SnapTarget};
use pcb_import::{ImportMode, ImportPlan};
use pcb_ir::{Board, Layer, LayerDisplay, LayerId, ParseWarning, PointNm};
use pcb_render::{Camera2D, RealisticStyle, RenderMode};

use crate::config::{FitMode, InputDeviceMode, LoadLayerPreset, ThemeMode, UserConfig};
use crate::diff_mode::{DiffSessionState, DiffUiAction, SnapAlignState};
use crate::import_dialog::ImportDialogState;
use crate::panels::{
    ActiveSelection, ApertureSortColumn, CodeReportState, DiagnosticsTab, DrillsAndAperturesStats,
    InlineDrillFixState, LayerGroup, LayerTransformDialogState, NetsPanelFilter, PreflightUiAction,
    ToolHighlight, TwoObjectAlignState, format_selected_feature_summary,
};
use crate::project::{MissingProjectFile, ProjectOriginMode};
use crate::settings_dialog::SettingsDialogState;
use crate::viewport::{clear_viewport_overlay_caches, init_gpu_resource};

use project_ops::{CompletedLayerReload, CompletedProjectLoad};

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
    preflight_banner_elapsed_secs: f32,
    preflight_severity_filter: Option<PreflightSeverity>,
    preflight_selected_row: Option<usize>,
    preflight_checklist_open: bool,
    inline_drill_fix: Option<InlineDrillFixState>,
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
    component_refdes_visible: HashSet<LayerId>,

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

    // Native .gkproj project & per-layer operations (§6.1–6.7)
    project_path: Option<PathBuf>,
    project_dirty: bool,
    project_origin_mode: ProjectOriginMode,
    user_datum_nm: PointNm,
    layer_source_paths: Vec<Option<PathBuf>>,
    missing_project_files: Vec<MissingProjectFile>,
    pending_project_load: Option<Receiver<Result<CompletedProjectLoad, String>>>,
    pending_layer_reload: Option<Receiver<Result<CompletedLayerReload, String>>>,
    active_layer_idx: Option<usize>,
    base_layer_snapshots: HashMap<LayerId, Layer>,
    layer_transform_dialog: LayerTransformDialogState,
    two_object_align: TwoObjectAlignState,
    pending_unload_layer: Option<usize>,
    code_report: CodeReportState,
    multi_selection: Vec<(usize, usize)>,
    marquee_drag_start: Option<Pos2>,
    marquee_drag_current: Option<Pos2>,
    last_window_title: String,

    // Phase 5 UX & CAM workbench state (§7.7–7.10)
    picking_custom_datum: bool,
    layers_compact_badges: bool,
    dim_non_drill_on_highlight: bool,
    apertures_group_by_layer: bool,
    apertures_sort_col: ApertureSortColumn,
    apertures_sort_asc: bool,
    active_selection: ActiveSelection,
    physical_nets: physical_nets::PhysicalNetState,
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
        crate::widgets::configure_scroll_style(ctx);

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
            preflight_banner_elapsed_secs: 0.0,
            preflight_severity_filter: None,
            preflight_selected_row: None,
            preflight_checklist_open: false,
            inline_drill_fix: None,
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
            component_refdes_visible: HashSet::new(),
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
            project_path: None,
            project_dirty: false,
            project_origin_mode: ProjectOriginMode::default(),
            user_datum_nm: PointNm::ZERO,
            layer_source_paths: Vec::new(),
            missing_project_files: Vec::new(),
            pending_project_load: None,
            pending_layer_reload: None,
            active_layer_idx: None,
            base_layer_snapshots: HashMap::new(),
            layer_transform_dialog: LayerTransformDialogState::default(),
            two_object_align: TwoObjectAlignState::default(),
            pending_unload_layer: None,
            code_report: CodeReportState::default(),
            multi_selection: Vec::new(),
            marquee_drag_start: None,
            marquee_drag_current: None,
            last_window_title: String::new(),
            picking_custom_datum: false,
            layers_compact_badges: false,
            dim_non_drill_on_highlight: true,
            apertures_group_by_layer: false,
            apertures_sort_col: ApertureSortColumn::default(),
            apertures_sort_asc: true,
            active_selection: ActiveSelection::None,
            physical_nets: physical_nets::PhysicalNetState::default(),
        }
    }

    /// Resolve the board envelope from `BoardProfile::outer` when present, falling back to `Board::bbox`.
    fn profile_or_board_bbox(board: &Board) -> Option<pcb_ir::BBoxNm> {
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
            self.preflight_banner_elapsed_secs = 0.0;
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
                layer_idx,
                physical_nets,
            } => {
                self.exit_diff_mode();
                self.jump_camera_to(location_nm);
                self.tool_highlight = ToolHighlight::None;
                self.highlighted_features = affected_features;
                if let Some(li) = layer_idx {
                    self.solo_layer_index(li);
                }
                if let Some(&id) = physical_nets.first()
                    && self.physical_netlist().is_some()
                {
                    if self.render_mode == RenderMode::Realistic2D {
                        self.show_toast("Switched to CAM X-Ray mode to highlight net");
                    }
                    self.render_mode = RenderMode::CamXRay;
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
            PreflightUiAction::FocusLayer { layer_idx } => {
                self.exit_diff_mode();
                self.left_drawer_open = true;
                self.left_tab = LeftTab::Layers;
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
            PreflightUiAction::OpenDrawerOnPreFlight => {
                self.diagnostics_open = true;
                self.diagnostics_tab = DiagnosticsTab::PreFlight;
            }
            PreflightUiAction::DismissBanner => {
                self.preflight_banner_dismissed_gen = Some(self.board_gen);
            }
        }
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

    fn clear_selection_and_tools(&mut self) {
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
        self.preflight_banner_elapsed_secs = 0.0;
        self.preflight_selected_row = None;
        self.preflight_checklist_open = false;
        self.inline_drill_fix = None;
        self.component_refdes_visible.clear();
        self.selected_net = None;
        self.base_layer_snapshots.clear();
        self.layer_source_paths.clear();
        self.active_layer_idx = None;
        self.layer_transform_dialog.open = false;
        self.two_object_align = TwoObjectAlignState::default();
        self.pending_unload_layer = None;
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
        self.show_toast("Swapped Old <-> New revisions");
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

    fn apply_theme_visuals(&mut self, ctx: &egui::Context, theme: ThemeMode) {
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
        crate::widgets::configure_scroll_style(ctx);
    }

    fn apply_theme(&mut self, ctx: &egui::Context, theme: ThemeMode) {
        self.apply_theme_visuals(ctx, theme);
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

    fn apply_layer_colors_to_loaded_board(&mut self, show_toast: bool) {
        let Some(board) = &self.board else {
            return;
        };
        for (layer, disp) in board.layers.iter().zip(self.layer_displays.iter_mut()) {
            disp.color_rgb = self.config.layer_colors.color_for_role(layer.role);
        }
        if show_toast {
            self.show_toast("Applied layer color palette to loaded board");
        }
    }

    fn apply_opacity_to_loaded_board(&mut self, show_toast: bool) {
        let opacity = self
            .config
            .appearance
            .default_layer_opacity
            .clamp(0.05, 1.0);
        for disp in &mut self.layer_displays {
            disp.opacity = opacity;
        }
        if show_toast {
            self.show_toast(format!(
                "Applied {:.0}% opacity to loaded board",
                opacity * 100.0
            ));
        }
    }

    fn any_modal_open(&self) -> bool {
        self.settings_dialog.open
            || self.shortcuts_modal_open
            || self.about_modal_open
            || self.welcome_modal_open
            || self.palette_open
            || self.import_dialog.open
            || self.layer_transform_dialog.open
            || self.pending_unload_layer.is_some()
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
        self.spatial_indices = spatial_indices;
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

impl eframe::App for GerberKitApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll_physical_nets(&ctx);
        self.render_ui(ui);
    }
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
