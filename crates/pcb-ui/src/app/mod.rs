//! Hybrid Workbench `egui` desktop shell (`GerberKitApp`).

mod board_ops;
mod capture_api;
mod drc_ops;
mod export_ops;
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
mod update_ops;
mod viewport;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::Receiver;
use std::time::Instant;

use egui::{Pos2, Rect};
use pcb_drc::{DrcReport, DrcRuleDeck, DrcWaiverFile, PreflightReport};
use pcb_geom::{EdgeGapResult, LayerSpatialIndex, NetlistSpatialIndex, SnapTarget};
use pcb_import::{ImportMode, ImportPlan};
use pcb_ir::{Board, Layer, LayerDisplay, LayerId, LayerRole, ParseWarning, PointNm};
use pcb_render::{Camera2D, RealisticStyle, RenderMode};

use crate::config::{ThemeMode, UserConfig};
use crate::diff_mode::DiffSessionState;
use crate::drc_dialog::DrcRulesDialog;
use crate::import_dialog::ImportDialogState;
use crate::panels::{
    ActiveSelection, ApertureSortColumn, CodeReportState, DrcFilterState, DrillsAndAperturesStats,
    ExportDialogState, InlineDrillFixState, LayerGroup, LayerTransformDialogState, NetsPanelFilter,
    PreflightFilterState, ToolHighlight, TwoObjectAlignState,
};
use crate::project::{MissingProjectFile, ProjectOriginMode};
use crate::settings_dialog::SettingsDialogState;
use crate::viewport::init_gpu_resource;

use board_ops::PreflightRunState;
pub(crate) use drc_ops::DrcRunProgress;
use drc_ops::{DrcRunState, resolve_drc_preset_tuple};
use project_ops::{CompletedLayerReload, CompletedProjectLoad, CompletedProjectSave};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LeftTab {
    Layers,
    Drills,
    Apertures,
    Nets,
    PreFlight,
    Drc,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum InputMode {
    #[default]
    Normal,
    DefineOutline,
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
    spatial_indices: Arc<Vec<LayerSpatialIndex>>,
    netlist_index: Option<NetlistSpatialIndex>,

    // Background import job
    pending_import: Option<Receiver<Result<CompletedImport, String>>>,
    pending_import_name: Option<String>,
    pending_import_paths: Vec<PathBuf>,
    last_import_paths: Vec<PathBuf>,
    pending_startup_paths: Vec<PathBuf>,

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
    diagnostics_file_filter: String,
    preflight_report: Option<PreflightReport>,
    preflight_run: Option<PreflightRunState>,
    preflight_banner_dismissed_gen: Option<u64>,
    preflight_banner_elapsed_secs: f32,
    preflight_filter: PreflightFilterState,
    preflight_checklist_open: bool,
    inline_drill_fix: Option<InlineDrillFixState>,
    expanded_layers: Vec<bool>,
    collapsed_layer_groups: HashSet<LayerGroup>,
    solo_layer: Option<usize>,
    pre_solo_visibility: Vec<bool>,
    pre_realistic_visibility: Vec<bool>,

    // Modals & status feedback
    settings_dialog: SettingsDialogState,
    shortcuts_modal_open: bool,
    pub(super) menu_button_rects: HashMap<&'static str, egui::Rect>,
    about_modal_open: bool,
    welcome_modal_open: bool,
    theme_prompt_modal_open: bool,
    theme_prompt_selection: ThemeMode,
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
    project_edit_gen: u64,
    session: crate::session::SessionState,
    project_origin_mode: ProjectOriginMode,
    user_datum_nm: PointNm,
    layer_source_paths: Vec<Option<PathBuf>>,
    excluded_files: Vec<String>,
    missing_project_files: Vec<MissingProjectFile>,
    pending_project_load: Option<Receiver<Result<CompletedProjectLoad, String>>>,
    pending_project_save: Option<Receiver<Result<CompletedProjectSave, String>>>,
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
    export_dialog: ExportDialogState,
    pending_export: Option<export_ops::PendingExport>,

    // Geometric DRC state & background worker
    drc_preset_id: String,
    drc_preset_name: String,
    drc_deck: DrcRuleDeck,
    drc_deck_custom: bool,
    drc_dialog: DrcRulesDialog,
    drc_report: Option<DrcReport>,
    drc_stale: bool,
    pub(crate) drc_profile_stale: bool,
    drc_filter: DrcFilterState,
    drc_run: Option<DrcRunState>,
    drc_waivers: DrcWaiverFile,
    drc_waivers_path: Option<PathBuf>,
    drc_waivers_dirty: bool,

    // Board Profile overlay & interactive DefineOutline tool
    pub show_board_profile: bool,
    pub(crate) profile_override_none: bool,
    pub(crate) input_mode: InputMode,
    pub(crate) outline_tool: crate::outline_tool::OutlineToolState,

    // Background version check & self-update state
    update: update_ops::UpdateState,
}

impl GerberKitApp {
    pub fn new(cc: &eframe::CreationContext<'_>, initial_paths: Vec<PathBuf>) -> Self {
        let gpu_info = init_gpu_resource(cc);
        let (mut config, config_warning) = UserConfig::load();
        config.prune_recent_sessions_on_startup();
        let mut app = Self::new_with_config(
            &cc.egui_ctx,
            gpu_info,
            config,
            config_warning,
            initial_paths,
            false,
        );
        app.init_startup_update_check(&cc.egui_ctx);
        app
    }

    pub(crate) fn new_headless(
        ctx: &egui::Context,
        gpu_info: Option<wgpu::AdapterInfo>,
        config: UserConfig,
    ) -> Self {
        Self::new_with_config(ctx, gpu_info, config, None, Vec::new(), true)
    }

    fn new_with_config(
        ctx: &egui::Context,
        gpu_info: Option<wgpu::AdapterInfo>,
        config: UserConfig,
        config_warning: Option<ParseWarning>,
        initial_paths: Vec<PathBuf>,
        is_headless: bool,
    ) -> Self {
        egui_extras::install_image_loaders(ctx);
        ctx.all_styles_mut(|style| {
            style.interaction.selectable_labels = false;
        });

        crate::widgets::apply_theme(ctx, config.appearance.theme);

        let mut startup_warnings = Vec::new();
        if let Some(w) = config_warning {
            startup_warnings.push(w);
        }

        let show_board_profile = config.show_board_profile;
        let initial_render_mode = config.appearance.default_render_mode.to_render_mode();
        let initial_realistic_style = config.appearance.to_realistic_style();
        let welcome_modal_open = config.show_welcome_on_startup && initial_paths.is_empty();
        let (drc_preset_id, drc_preset_name, drc_deck) =
            resolve_drc_preset_tuple(&config.drc.default_preset_id);

        Self {
            config,
            board: None,
            active_plan: None,
            board_gen: 0,
            layer_revs: Vec::new(),
            layer_displays: Vec::new(),
            spatial_indices: Arc::new(Vec::new()),
            netlist_index: None,
            pending_import: None,
            pending_import_name: None,
            pending_import_paths: Vec::new(),
            last_import_paths: Vec::new(),
            pending_startup_paths: initial_paths,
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
            diagnostics_file_filter: String::new(),
            preflight_report: None,
            preflight_run: None,
            preflight_banner_dismissed_gen: None,
            preflight_banner_elapsed_secs: 0.0,
            preflight_filter: PreflightFilterState::default(),
            preflight_checklist_open: false,
            inline_drill_fix: None,
            expanded_layers: Vec::new(),
            collapsed_layer_groups: HashSet::new(),
            solo_layer: None,
            pre_solo_visibility: Vec::new(),
            pre_realistic_visibility: Vec::new(),
            settings_dialog: SettingsDialogState::default(),
            shortcuts_modal_open: false,
            menu_button_rects: HashMap::new(),
            about_modal_open: false,
            welcome_modal_open,
            theme_prompt_modal_open: false,
            theme_prompt_selection: ThemeMode::Dark,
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
            project_edit_gen: 0,
            session: crate::session::SessionState::default(),
            project_origin_mode: ProjectOriginMode::default(),
            user_datum_nm: PointNm::ZERO,
            layer_source_paths: Vec::new(),
            excluded_files: Vec::new(),
            missing_project_files: Vec::new(),
            pending_project_load: None,
            pending_project_save: None,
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
            export_dialog: ExportDialogState::default(),
            pending_export: None,
            drc_preset_id,
            drc_preset_name,
            drc_deck,
            drc_deck_custom: false,
            drc_dialog: DrcRulesDialog::new(),
            drc_report: None,
            drc_stale: false,
            drc_profile_stale: false,
            drc_filter: DrcFilterState::default(),
            drc_run: None,
            drc_waivers: DrcWaiverFile::new(),
            drc_waivers_path: None,
            drc_waivers_dirty: false,
            show_board_profile,
            profile_override_none: false,
            input_mode: InputMode::Normal,
            outline_tool: crate::outline_tool::OutlineToolState::default(),
            update: update_ops::UpdateState::new(is_headless),
        }
    }

    /// Enable RefDes label overlays by default for every `LayerRole::Component` layer on the active board.
    pub(super) fn sync_component_refdes_defaults(&mut self) {
        self.component_refdes_visible.clear();
        if let Some(board) = &self.board {
            for layer in &board.layers {
                if matches!(layer.role, LayerRole::Component { .. }) {
                    self.component_refdes_visible.insert(layer.id);
                }
            }
        }
    }
}

impl eframe::App for GerberKitApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll_physical_nets(&ctx);
        self.render_ui(ui);
    }
}

/// Return a mutable reference to the spatial-index vector without requiring `Clone`.
/// If a background pre-flight worker still holds an `Arc` clone of the previous snapshot,
/// rebuild from `layers` into a fresh unique `Arc`.
pub(super) fn spatial_indices_mut<'a>(
    indices: &'a mut Arc<Vec<LayerSpatialIndex>>,
    layers: &[Layer],
) -> &'a mut Vec<LayerSpatialIndex> {
    if Arc::get_mut(indices).is_none() {
        let rebuilt = layers.iter().map(LayerSpatialIndex::from_layer).collect();
        *indices = Arc::new(rebuilt);
    }
    Arc::get_mut(indices).expect("just ensured unique Arc")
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
