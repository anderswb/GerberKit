//! Hybrid Workbench `egui` desktop shell (`GerberKitApp`).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use egui::{Color32, Key, Pos2, Rect, Sense};
use pcb_geom::{
    EdgeGapResult, LayerSpatialIndex, NetlistSpatialIndex, SnapTarget, find_nearest_snap_indexed,
    min_edge_gap,
};
use pcb_import::allegro::AllegroCompanionData;
use pcb_import::excellon::parse_excellon_with_companion;
use pcb_import::{
    DetectedFileKind, ImportMode, ImportPlan, import_plan, merge_board, stage_paths,
};
use pcb_ir::coords::{nm_to_mil, nm_to_mm};
use pcb_ir::{Board, LayerDisplay, NetRef, ParseWarning, PointNm, WarningCategory, WarningSeverity};
use pcb_render::{
    Camera2D, RealisticStyle, RenderMode, SilkscreenColor, SolderMaskColor, SurfaceFinish,
};
use rayon::prelude::*;

use crate::component::{expand_selection_group, resolve_component_selection};
use crate::config::{DisplayUnit, FitMode, PanMode, ThemeMode, UserConfig};
use crate::icons::{Icon, app_logo, icon_button, icon_text_button, tinted_icon_button};
use crate::import_dialog::ImportDialogState;
use crate::panels::{
    DrillsAndAperturesStats, InspectorAction, LayerPanelAction, LayerPreset, NcLayerSource,
    NetsPanelAction, NetsPanelFilter, PaletteAction, ToolHighlight, apply_layer_preset,
    collect_highlighted_features, format_selected_feature_summary, primitive_kind_title,
    show_apertures_panel, show_command_palette, show_drills_panel, show_inspector_panel,
    show_layers_panel, show_nets_panel,
};
use crate::settings_dialog::{SettingsDialogState, show_settings_dialog};
use crate::viewport::{
    BoardViewportCallback, canvas_bg_is_dark, init_gpu_resource, paint_canvas_background,
    paint_edge_gap_ruler, paint_feature_highlights, paint_grid, paint_netlist_overlay,
    paint_p2p_ruler, paint_snap_indicator, screen_to_world,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LeftTab {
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

#[derive(Debug, Default)]
struct RoamPanState {
    active: bool,
    /// Pointer position (in egui logical points) where MMB was pressed so we can restore it on release.
    anchor_pos: Option<Pos2>,
}

struct CompletedImport {
    board: Board,
    spatial_indices: Vec<LayerSpatialIndex>,
    netlist_index: Option<NetlistSpatialIndex>,
    nc_sources: Vec<Option<NcLayerSource>>,
    companion: AllegroCompanionData,
    mode: ImportMode,
}

pub struct GerberKitApp {
    config: UserConfig,
    board: Option<Arc<Board>>,
    board_gen: u64,
    layer_revs: Vec<u64>,
    layer_displays: Vec<LayerDisplay>,
    spatial_indices: Vec<LayerSpatialIndex>,
    netlist_index: Option<NetlistSpatialIndex>,
    nc_sources: Vec<Option<NcLayerSource>>,
    companion: AllegroCompanionData,

    // Background import job
    pending_import: Option<Receiver<Result<CompletedImport, String>>>,
    pending_import_name: Option<String>,
    pending_import_paths: Vec<PathBuf>,
    staged_import_paths: Vec<PathBuf>,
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
    diagnostics_file_filter: String,
    expanded_layers: Vec<bool>,
    solo_layer: Option<usize>,
    pre_solo_visibility: Vec<bool>,
    format_popover_layer: Option<usize>,

    // Modals & status feedback
    settings_dialog: SettingsDialogState,
    shortcuts_modal_open: bool,
    about_modal_open: bool,
    welcome_modal_open: bool,
    welcome_dont_show_again: bool,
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
    startup_warnings: Vec<ParseWarning>,
    import_dialog: ImportDialogState,
}

impl GerberKitApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        egui_extras::install_image_loaders(&cc.egui_ctx);
        cc.egui_ctx.all_styles_mut(|style| {
            style.interaction.selectable_labels = false;
        });
        let gpu_info = init_gpu_resource(cc);

        let (config, config_warning) = UserConfig::load();
        match config.appearance.theme {
            ThemeMode::Dark => cc.egui_ctx.set_visuals(egui::Visuals::dark()),
            ThemeMode::Light => cc.egui_ctx.set_visuals(egui::Visuals::light()),
            ThemeMode::System => {}
        }

        let mut startup_warnings = Vec::new();
        if let Some(w) = config_warning {
            startup_warnings.push(w);
        }

        let initial_render_mode = config.appearance.default_render_mode.to_render_mode();
        let welcome_modal_open = config.show_welcome_on_startup;
        let welcome_dont_show_again = !config.show_welcome_on_startup;

        Self {
            config,
            board: None,
            board_gen: 0,
            layer_revs: Vec::new(),
            layer_displays: Vec::new(),
            spatial_indices: Vec::new(),
            netlist_index: None,
            nc_sources: Vec::new(),
            companion: AllegroCompanionData::default(),
            pending_import: None,
            pending_import_name: None,
            pending_import_paths: Vec::new(),
            staged_import_paths: Vec::new(),
            last_import_paths: Vec::new(),
            camera: Camera2D::default(),
            prev_camera: Camera2D::default(),
            last_camera_motion: None,
            last_viewport_rect: Rect::from_min_size(Pos2::ZERO, egui::vec2(800.0, 600.0)),
            last_ppp: 1.0,
            needs_fit_on_next_frame: false,
            render_mode: initial_render_mode,
            realistic_style: RealisticStyle::default(),
            roam_pan: RoamPanState::default(),
            show_toolbar: true,
            left_tab: LeftTab::Layers,
            left_drawer_open: true,
            inspector_open: true,
            diagnostics_open: false,
            diagnostics_file_filter: String::new(),
            expanded_layers: Vec::new(),
            solo_layer: None,
            pre_solo_visibility: Vec::new(),
            format_popover_layer: None,
            settings_dialog: SettingsDialogState::default(),
            shortcuts_modal_open: false,
            about_modal_open: false,
            welcome_modal_open,
            welcome_dont_show_again,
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
            startup_warnings,
            import_dialog: ImportDialogState::default(),
        }
    }

    fn warning_count(&self) -> usize {
        self.startup_warnings.len() + self.board.as_ref().map_or(0, |b| b.warnings.len())
    }

    fn stage_import_paths(&mut self, paths: &[PathBuf]) {
        if paths.is_empty() {
            return;
        }
        match stage_paths(paths) {
            Ok(plan) => {
                self.staged_import_paths = paths.to_vec();
                self.import_dialog.stage(plan, self.board.as_deref());
            }
            Err(err) => {
                self.startup_warnings.push(ParseWarning {
                    file: paths[0].display().to_string(),
                    line: None,
                    severity: WarningSeverity::Error,
                    category: WarningCategory::Syntax,
                    message: format!("Import staging failed: {err}"),
                    location_nm: None,
                });
                self.diagnostics_open = true;
            }
        }
    }

    fn start_background_import(
        &mut self,
        plan: ImportPlan,
        mode: ImportMode,
        source_paths: Vec<PathBuf>,
        ctx: egui::Context,
    ) {
        let board_name = plan.board_name.clone();
        let (tx, rx) = mpsc::channel();
        self.pending_import = Some(rx);
        self.pending_import_name = Some(board_name);
        self.pending_import_paths = source_paths;

        std::thread::spawn(move || {
            let result = import_plan(&plan)
                .map_err(|e| e.to_string())
                .map(|board| {
                    // Build per-layer spatial R-trees in parallel via rayon off the UI thread
                    let spatial_indices: Vec<LayerSpatialIndex> = board
                        .layers
                        .par_iter()
                        .map(LayerSpatialIndex::from_layer)
                        .collect();

                    // Map NC drill/rout raw bytes & formats to each parsed layer for live overrides
                    let mut nc_by_file: HashMap<String, NcLayerSource> = HashMap::new();
                    for sf in &plan.files {
                        if sf.include
                            && matches!(
                                sf.kind,
                                DetectedFileKind::NcDrill | DetectedFileKind::NcRout
                            )
                            && let Some(fmt) = sf.format
                        {
                            nc_by_file.insert(
                                sf.relative_path.clone(),
                                NcLayerSource {
                                    bytes: sf.bytes.clone(),
                                    format: fmt,
                                },
                            );
                        }
                    }
                    let nc_sources = board
                        .layers
                        .iter()
                        .map(|l| nc_by_file.get(&l.source_filename).cloned())
                        .collect();

                    let netlist_index = board
                        .netlist
                        .as_ref()
                        .map(NetlistSpatialIndex::from_netlist);

                    CompletedImport {
                        board,
                        spatial_indices,
                        netlist_index,
                        nc_sources,
                        companion: plan.companion.clone(),
                        mode,
                    }
                });
            let _ = tx.send(result);
            ctx.request_repaint();
        });
    }

    fn poll_background_import(&mut self) {
        let Some(rx) = &self.pending_import else {
            return;
        };
        let Ok(result) = rx.try_recv() else {
            return;
        };
        self.pending_import = None;
        self.pending_import_name = None;
        let imported_paths = std::mem::take(&mut self.pending_import_paths);

        match result {
            Ok(mut done) => {
                let default_opacity = self.config.appearance.default_layer_opacity.clamp(0.05, 1.0);
                for layer in &mut done.board.layers {
                    layer.display.color_rgb = self.config.layer_colors.color_for_role(layer.role);
                    layer.display.opacity = default_opacity;
                }

                let board_label = done.board.name.clone();
                if done.mode == ImportMode::Replace || self.board.is_none() {
                    let layer_displays: Vec<LayerDisplay> =
                        done.board.layers.iter().map(|l| l.display).collect();
                    let n = done.board.layers.len();
                    self.board = Some(Arc::new(done.board));
                    self.board_gen = self.board_gen.wrapping_add(1);
                    self.layer_revs = vec![1; n];
                    self.layer_displays = layer_displays;
                    self.spatial_indices = done.spatial_indices;
                    self.netlist_index = done.netlist_index;
                    self.selected_net = None;
                    self.nc_sources = done.nc_sources;
                    self.companion = done.companion;
                    self.expanded_layers = vec![false; n];
                    self.solo_layer = None;
                    self.pre_solo_visibility.clear();
                    self.format_popover_layer = None;
                    self.clear_selection_and_tools();
                    self.needs_fit_on_next_frame = true;
                    if !imported_paths.is_empty() {
                        self.last_import_paths = imported_paths.clone();
                        self.config.record_recent(board_label, imported_paths);
                    }
                } else if let Some(board_arc) = &mut self.board {
                    // Incremental Append or OverwriteMatching: preserve camera, colors, and visibility.
                    let mut nc_by_file: HashMap<String, NcLayerSource> = HashMap::new();
                    for (layer, nc) in done.board.layers.iter().zip(done.nc_sources) {
                        if let Some(src) = nc {
                            nc_by_file.insert(layer.source_filename.clone(), src);
                        }
                    }

                    let board = Arc::make_mut(board_arc);
                    let report = merge_board(board, done.board, done.mode);

                    // Update companion metadata if the incoming package supplied any
                    if done.companion.art_param.is_some() {
                        self.companion.art_param = done.companion.art_param;
                    }
                    if done.companion.nc_param.is_some() {
                        self.companion.nc_param = done.companion.nc_param;
                    }
                    self.companion.drill_tools.extend(done.companion.drill_tools);
                    self.companion.rout_tools.extend(done.companion.rout_tools);

                    for &idx in &report.overwritten_indices {
                        if let Some(layer) = board.layers.get(idx) {
                            if let Some(si) = self.spatial_indices.get_mut(idx) {
                                *si = LayerSpatialIndex::from_layer(layer);
                            }
                            if let Some(nc_slot) = self.nc_sources.get_mut(idx) {
                                *nc_slot = nc_by_file.get(&layer.source_filename).cloned();
                            }
                            if let Some(rev) = self.layer_revs.get_mut(idx) {
                                *rev = rev.wrapping_add(1);
                            }
                        }
                    }
                    for &idx in &report.appended_indices {
                        if let Some(layer) = board.layers.get(idx) {
                            self.spatial_indices
                                .push(LayerSpatialIndex::from_layer(layer));
                            self.layer_displays.push(layer.display);
                            self.nc_sources
                                .push(nc_by_file.get(&layer.source_filename).cloned());
                            self.expanded_layers.push(false);
                            self.layer_revs.push(1);
                        }
                    }
                    self.board_gen = self.board_gen.wrapping_add(1);
                    self.netlist_index = board
                        .netlist
                        .as_ref()
                        .map(NetlistSpatialIndex::from_netlist);
                    self.selected_net = None;
                    self.solo_layer = None;
                    self.pre_solo_visibility.clear();
                }
            }
            Err(err) => {
                self.startup_warnings.push(ParseWarning {
                    file: "Import".into(),
                    line: None,
                    severity: WarningSeverity::Error,
                    category: WarningCategory::Syntax,
                    message: format!("Board import failed: {err}"),
                    location_nm: None,
                });
                self.diagnostics_open = true;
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

    fn trigger_file_import(&mut self) {
        if let Some(files) = rfd::FileDialog::new()
            .set_title("Import Gerber / Excellon / Zip Package")
            .pick_files()
        {
            self.stage_import_paths(&files);
        }
    }

    fn trigger_folder_import(&mut self) {
        if let Some(folder) = rfd::FileDialog::new()
            .set_title("Import Manufacturing Folder")
            .pick_folder()
        {
            self.stage_import_paths(&[folder]);
        }
    }

    fn show_toast(&mut self, msg: impl Into<String>) {
        self.status_toast = Some((msg.into(), Instant::now()));
    }

    fn close_board(&mut self) {
        self.board = None;
        self.board_gen = self.board_gen.wrapping_add(1);
        self.layer_revs.clear();
        self.layer_displays.clear();
        self.spatial_indices.clear();
        self.nc_sources.clear();
        self.companion = AllegroCompanionData::default();
        self.expanded_layers.clear();
        self.solo_layer = None;
        self.pre_solo_visibility.clear();
        self.format_popover_layer = None;
        self.cached_stats_key = None;
        self.cached_stats = DrillsAndAperturesStats::default();
        self.netlist_index = None;
        self.selected_net = None;
        self.clear_selection_and_tools();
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

    fn reload_board(&mut self, ctx: egui::Context) {
        if self.last_import_paths.is_empty() || self.pending_import.is_some() {
            return;
        }
        let paths = self.last_import_paths.clone();
        match stage_paths(&paths) {
            Ok(plan) => {
                self.start_background_import(plan, ImportMode::Replace, paths, ctx);
                self.show_toast("Reloading board...");
            }
            Err(err) => {
                self.startup_warnings.push(ParseWarning {
                    file: paths[0].display().to_string(),
                    line: None,
                    severity: WarningSeverity::Error,
                    category: WarningCategory::Syntax,
                    message: format!("Reload failed: {err}"),
                    location_nm: None,
                });
                self.diagnostics_open = true;
            }
        }
    }

    fn zoom_viewport(&mut self, factor: f64) {
        if self.board.is_none() {
            return;
        }
        let w_px = (self.last_viewport_rect.width() * self.last_ppp).max(1.0) as f64;
        let h_px = (self.last_viewport_rect.height() * self.last_ppp).max(1.0) as f64;
        self.camera
            .zoom_at(factor, w_px * 0.5, h_px * 0.5, w_px, h_px);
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
        let text = match self.config.units.primary {
            DisplayUnit::Mm => {
                let d = self.config.units.mm_decimals as usize;
                format!(
                    "{:.d$}, {:.d$} mm",
                    nm_to_mm(self.cursor_world_nm.x),
                    nm_to_mm(self.cursor_world_nm.y)
                )
            }
            DisplayUnit::Mil => {
                let d = self.config.units.mil_decimals as usize;
                format!(
                    "{:.d$}, {:.d$} mil",
                    nm_to_mil(self.cursor_world_nm.x),
                    nm_to_mil(self.cursor_world_nm.y)
                )
            }
        };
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
        if let Some(summary) = format_selected_feature_summary(board, li, pi) {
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
        let opacity = self.config.appearance.default_layer_opacity.clamp(0.05, 1.0);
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

    fn dismiss_welcome_modal(&mut self) {
        self.welcome_modal_open = false;
        let new_show = !self.welcome_dont_show_again;
        if self.config.show_welcome_on_startup != new_show {
            self.config.show_welcome_on_startup = new_show;
            if let Err(err) = self.config.save() {
                tracing::warn!("Failed to save welcome screen preference: {err}");
            }
        }
    }

    fn begin_camera_roam(&mut self, ctx: &egui::Context, anchor_pos: Pos2) {
        self.roam_pan.active = true;
        self.roam_pan.anchor_pos = Some(anchor_pos);
        ctx.send_viewport_cmd(egui::ViewportCommand::CursorVisible(false));
        #[cfg(target_os = "windows")]
        ctx.send_viewport_cmd(egui::ViewportCommand::CursorGrab(
            egui::CursorGrab::Confined,
        ));
        #[cfg(not(target_os = "windows"))]
        ctx.send_viewport_cmd(egui::ViewportCommand::CursorGrab(
            egui::CursorGrab::Locked,
        ));
    }

    fn end_camera_roam(&mut self, ctx: &egui::Context, restore_cursor: bool) {
        if !self.roam_pan.active {
            return;
        }
        self.roam_pan.active = false;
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

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        if ctx.egui_wants_keyboard_input() || self.settings_dialog.is_capturing_key() {
            return;
        }
        let kb = self.config.keybindings.clone();

        // Standard desktop application shortcuts
        if shortcut_pressed(ctx, "Ctrl+Shift+O") {
            self.trigger_folder_import();
            return;
        }
        if shortcut_pressed(ctx, "Ctrl+O") {
            self.trigger_file_import();
            return;
        }
        if shortcut_pressed(ctx, "Ctrl+R") || ctx.input(|i| i.key_pressed(Key::F5) && i.modifiers.is_none())
        {
            self.reload_board(ctx.clone());
            return;
        }
        if shortcut_pressed(ctx, "Ctrl+W") && self.board.is_some() {
            self.close_board();
            return;
        }
        if shortcut_pressed(ctx, "Ctrl+Q") {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        if shortcut_pressed(ctx, "Ctrl+Shift+C") && self.board.is_some() {
            self.copy_cursor_coords(ctx);
            return;
        }
        if shortcut_pressed(ctx, "Ctrl+C") && self.overlap_stack.get(self.overlap_index).is_some() {
            self.copy_selected_feature(ctx);
            return;
        }
        if ctx.input(|i| i.modifiers.command && !i.modifiers.shift && !i.modifiers.alt && i.key_pressed(Key::Comma)) {
            if self.settings_dialog.open {
                self.settings_dialog.cancel_and_close();
            } else {
                self.settings_dialog.open = true;
            }
            return;
        }
        if shortcut_pressed(ctx, "Ctrl+B") {
            self.left_drawer_open = !self.left_drawer_open;
            return;
        }
        if shortcut_pressed(ctx, "Ctrl+J") {
            self.diagnostics_open = !self.diagnostics_open;
            return;
        }
        if ctx.input(|i| i.key_pressed(Key::F1) && i.modifiers.is_none()) {
            self.shortcuts_modal_open = !self.shortcuts_modal_open;
            return;
        }
        if ctx.input(|i| {
            !i.modifiers.command
                && !i.modifiers.alt
                && (i.key_pressed(Key::Plus) || i.key_pressed(Key::Equals))
        }) {
            self.zoom_viewport(1.25);
        }
        if ctx.input(|i| !i.modifiers.command && !i.modifiers.alt && i.key_pressed(Key::Minus)) {
            self.zoom_viewport(1.0 / 1.25);
        }

        if shortcut_pressed(ctx, &kb.command_palette) || ctx.input(|i| i.key_pressed(Key::Slash)) {
            self.palette_open = true;
            return;
        }
        if shortcut_pressed(ctx, &kb.search) {
            self.palette_open = true;
            return;
        }
        if shortcut_pressed(ctx, &kb.cancel) {
            if self.roam_pan.active {
                self.end_camera_roam(ctx, true);
            } else if self.settings_dialog.handle_escape() {
                // handled
            } else if self.shortcuts_modal_open {
                self.shortcuts_modal_open = false;
            } else if self.welcome_modal_open {
                self.dismiss_welcome_modal();
            } else if self.about_modal_open {
                self.about_modal_open = false;
            } else if self.palette_open {
                self.palette_open = false;
            } else if self.overlap_popup_pos.is_some() {
                self.overlap_popup_pos = None;
            } else {
                self.clear_selection_and_tools();
            }
            return;
        }
        if shortcut_pressed(ctx, &kb.fit_view) {
            self.fit_board_to_view();
        }
        if shortcut_pressed(ctx, &kb.flip_view) {
            self.camera.flipped_x = !self.camera.flipped_x;
        }
        if shortcut_pressed(ctx, &kb.toggle_grid) {
            self.config.viewport.show_grid = !self.config.viewport.show_grid;
        }
        if ctx.input(|i| i.key_pressed(Key::R) && i.modifiers.is_none()) {
            self.render_mode = match self.render_mode {
                RenderMode::CamXRay => RenderMode::Realistic2D,
                RenderMode::Realistic2D => RenderMode::CamXRay,
            };
        }
        if shortcut_pressed(ctx, &kb.ruler_cycle_mode) {
            let next = match self.ruler_mode {
                RulerMode::Off | RulerMode::MinEdgeGap => RulerMode::PointToPoint,
                RulerMode::PointToPoint => RulerMode::MinEdgeGap,
            };
            self.set_ruler_mode(next);
        } else if shortcut_pressed(ctx, &kb.ruler_toggle) {
            let next = if self.ruler_mode == RulerMode::Off {
                RulerMode::PointToPoint
            } else {
                RulerMode::Off
            };
            self.set_ruler_mode(next);
        }
        if !self.overlap_stack.is_empty() {
            if shortcut_pressed(ctx, &kb.cycle_overlap_prev) {
                let n = self.overlap_stack.len();
                self.overlap_index = (self.overlap_index + n - 1) % n;
            } else if shortcut_pressed(ctx, &kb.cycle_overlap_next) {
                self.overlap_index = (self.overlap_index + 1) % self.overlap_stack.len();
            }
        }

        // Quick layer visibility toggle (keys 1..9)
        if !self.layer_displays.is_empty() {
            let num_keys = [
                Key::Num1,
                Key::Num2,
                Key::Num3,
                Key::Num4,
                Key::Num5,
                Key::Num6,
                Key::Num7,
                Key::Num8,
                Key::Num9,
            ];
            for (idx, key) in num_keys.into_iter().enumerate() {
                if ctx.input(|i| i.key_pressed(key) && i.modifiers.is_none())
                    && let Some(disp) = self.layer_displays.get_mut(idx)
                {
                    disp.visible = !disp.visible;
                    self.solo_layer = None;
                }
            }
        }
    }

    fn apply_layer_actions(&mut self, actions: Vec<LayerPanelAction>) {
        for action in actions {
            match action {
                LayerPanelAction::Reorder { from, to } => {
                    if let Some(board_arc) = &mut self.board {
                        let board = Arc::make_mut(board_arc);
                        if from < board.layers.len() && to < board.layers.len() && from != to {
                            board.layers.swap(from, to);
                            self.layer_displays.swap(from, to);
                            self.spatial_indices.swap(from, to);
                            self.nc_sources.swap(from, to);
                            self.expanded_layers.swap(from, to);
                            self.layer_revs.swap(from, to);
                            self.board_gen = self.board_gen.wrapping_add(1);
                        }
                    }
                }
                LayerPanelAction::Solo(idx) => {
                    if self.solo_layer == Some(idx) {
                        for (i, disp) in self.layer_displays.iter_mut().enumerate() {
                            if let Some(&vis) = self.pre_solo_visibility.get(i) {
                                disp.visible = vis;
                            }
                        }
                        self.solo_layer = None;
                        self.pre_solo_visibility.clear();
                    } else {
                        if self.solo_layer.is_none() {
                            self.pre_solo_visibility =
                                self.layer_displays.iter().map(|d| d.visible).collect();
                        }
                        for (i, disp) in self.layer_displays.iter_mut().enumerate() {
                            disp.visible = i == idx;
                        }
                        self.solo_layer = Some(idx);
                    }
                }
                LayerPanelAction::Preset(preset) => {
                    self.solo_layer = None;
                    self.pre_solo_visibility.clear();
                    if let Some(board) = &self.board {
                        apply_layer_preset(board, &mut self.layer_displays, preset);
                    }
                }
                LayerPanelAction::OverrideExcellon { layer_idx, format } => {
                    if let (Some(board_arc), Some(Some(src))) =
                        (&mut self.board, self.nc_sources.get(layer_idx))
                    {
                        let board = Arc::make_mut(board_arc);
                        if let Some(existing) = board.layers.get(layer_idx) {
                            let id = existing.id;
                            let name = existing.name.clone();
                            let filename = existing.source_filename.clone();
                            let role = existing.role;
                            let display = self
                                .layer_displays
                                .get(layer_idx)
                                .copied()
                                .unwrap_or(existing.display);
                            let mut new_warnings = Vec::new();
                            let mut reparsed = parse_excellon_with_companion(
                                &src.bytes,
                                id,
                                name,
                                filename,
                                role,
                                Some(format),
                                Some(&self.companion),
                                &mut board.interner,
                                &mut board.meta,
                                &mut new_warnings,
                            );
                            reparsed.display = display;
                            let new_spatial = LayerSpatialIndex::from_layer(&reparsed);
                            board.layers[layer_idx] = reparsed;
                            board.warnings.extend(new_warnings);
                            if let Some(si) = self.spatial_indices.get_mut(layer_idx) {
                                *si = new_spatial;
                            }
                            if let Some(rev) = self.layer_revs.get_mut(layer_idx) {
                                *rev = rev.wrapping_add(1);
                            }
                        }
                    }
                }
            }
        }
    }

    fn show_menu_bar(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let has_board = self.board.is_some();
        let can_reload = !self.last_import_paths.is_empty() && self.pending_import.is_none();
        let has_selection = self.overlap_stack.get(self.overlap_index).is_some();
        let kb = self.config.keybindings.clone();

        egui::MenuBar::new().ui(ui, |ui| {
            // ── File ──────────────────────────────────────────────────────────────
            ui.menu_button("File", |ui| {
                if ui
                    .add(egui::Button::new("Import Files / Archive...").shortcut_text("Ctrl+O"))
                    .clicked()
                {
                    ui.close();
                    self.trigger_file_import();
                }
                if ui
                    .add(egui::Button::new("Import Folder...").shortcut_text("Ctrl+Shift+O"))
                    .clicked()
                {
                    ui.close();
                    self.trigger_folder_import();
                }

                let recent = self.config.recent_imports.clone();
                ui.menu_button("Open Recent", |ui| {
                    if recent.is_empty() {
                        ui.weak("No recent imports");
                    } else {
                        for entry in &recent {
                            let hover = entry
                                .paths
                                .first()
                                .map(|p| p.display().to_string())
                                .unwrap_or_default();
                            if ui
                                .button(&entry.label)
                                .on_hover_text(hover)
                                .clicked()
                            {
                                ui.close();
                                self.stage_import_paths(&entry.paths);
                            }
                        }
                        ui.separator();
                        if ui.button("Clear Recent").clicked() {
                            ui.close();
                            self.config.clear_recent();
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
                    self.close_board();
                }

                ui.separator();
                if ui
                    .add(egui::Button::new("Exit").shortcut_text("Ctrl+Q"))
                    .clicked()
                {
                    ui.close();
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            });

            // ── Edit ──────────────────────────────────────────────────────────────
            ui.menu_button("Edit", |ui| {
                if ui
                    .add(egui::Button::new("Find / Jump to...").shortcut_text(&kb.search))
                    .clicked()
                {
                    ui.close();
                    self.palette_open = true;
                }
                if ui
                    .add(
                        egui::Button::new("Command Palette...")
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
                        egui::Button::new("Copy Selected Feature Info").shortcut_text("Ctrl+C"),
                    )
                    .clicked()
                {
                    ui.close();
                    self.copy_selected_feature(ctx);
                }

                ui.separator();
                if ui
                    .add(egui::Button::new("Clear Selection & Tools").shortcut_text(&kb.cancel))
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

            // ── View ──────────────────────────────────────────────────────────────
            ui.menu_button("View", |ui| {
                if ui
                    .add_enabled(
                        has_board,
                        egui::Button::new("Fit Board to View").shortcut_text(&kb.fit_view),
                    )
                    .clicked()
                {
                    ui.close();
                    self.fit_board_to_view();
                }
                if ui
                    .add_enabled(has_board, egui::Button::new("Zoom In").shortcut_text("+"))
                    .clicked()
                {
                    self.zoom_viewport(1.25);
                }
                if ui
                    .add_enabled(has_board, egui::Button::new("Zoom Out").shortcut_text("-"))
                    .clicked()
                {
                    self.zoom_viewport(1.0 / 1.25);
                }
                if ui
                    .checkbox(
                        &mut self.camera.flipped_x,
                        format!("Flip View (Top / Bottom)  [{}]", kb.flip_view),
                    )
                    .changed()
                {
                    ui.close();
                }

                ui.separator();
                if ui
                    .checkbox(
                        &mut self.config.viewport.show_grid,
                        format!("Show Grid  [{}]", kb.toggle_grid),
                    )
                    .changed()
                {
                    let _ = self.config.save();
                }
                ui.checkbox(&mut self.show_ipc356_overlay, "IPC-356 Test Points");
                ui.checkbox(&mut self.show_ipc356_ratsnest, "Selected Net Ratsnest");

                ui.menu_button("Units", |ui| {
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
                });

                ui.menu_button("Theme", |ui| {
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

                ui.menu_button("Render Mode", |ui| {
                    if ui
                        .radio(self.render_mode == RenderMode::CamXRay, "CAM X-Ray")
                        .clicked()
                    {
                        self.render_mode = RenderMode::CamXRay;
                        ui.close();
                    }
                    if ui
                        .radio(
                            self.render_mode == RenderMode::Realistic2D,
                            "Realistic 2D PCB  [R]",
                        )
                        .clicked()
                    {
                        self.render_mode = RenderMode::Realistic2D;
                        ui.close();
                    }
                });

                ui.menu_button("Board Appearance", |ui| {
                    ui.menu_button("Solder Mask", |ui| {
                        if ui
                            .radio(self.realistic_style.mask_color.is_none(), "Auto (.gbrjob)")
                            .clicked()
                        {
                            self.realistic_style.mask_color = None;
                            ui.close();
                        }
                        ui.separator();
                        for &color in SolderMaskColor::ALL {
                            if ui
                                .radio(self.realistic_style.mask_color == Some(color), color.label())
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
                                .radio(self.realistic_style.silkscreen_color == silk, silk.label())
                                .clicked()
                            {
                                self.realistic_style.silkscreen_color = silk;
                                ui.close();
                            }
                        }
                    });
                });

                ui.separator();
                ui.checkbox(&mut self.show_toolbar, "Toolbar");
                ui.checkbox(&mut self.left_drawer_open, "Left Drawer  [Ctrl+B]");
                ui.checkbox(&mut self.inspector_open, "Inspector Panel");
                ui.checkbox(&mut self.diagnostics_open, "Diagnostics Drawer  [Ctrl+J]");
            });

            // ── Layers ────────────────────────────────────────────────────────────
            ui.menu_button("Layers", |ui| {
                for (label, preset) in [
                    ("Top Side", LayerPreset::Top),
                    ("Bottom Side", LayerPreset::Bottom),
                    ("Copper Only", LayerPreset::Copper),
                    ("Drills Only", LayerPreset::Drills),
                ] {
                    if ui
                        .add_enabled(has_board, egui::Button::new(label))
                        .clicked()
                    {
                        ui.close();
                        self.apply_layer_actions(vec![LayerPanelAction::Preset(preset)]);
                    }
                }

                ui.separator();
                if ui
                    .add_enabled(has_board, egui::Button::new("Show All Layers"))
                    .clicked()
                {
                    ui.close();
                    self.apply_layer_actions(vec![LayerPanelAction::Preset(LayerPreset::All)]);
                }
                if ui
                    .add_enabled(has_board, egui::Button::new("Hide All Layers"))
                    .clicked()
                {
                    ui.close();
                    self.apply_layer_actions(vec![LayerPanelAction::Preset(LayerPreset::Off)]);
                }
                if ui
                    .add_enabled(
                        self.solo_layer.is_some(),
                        egui::Button::new("Exit Solo Mode"),
                    )
                    .clicked()
                {
                    ui.close();
                    self.exit_solo_mode();
                }

                ui.separator();
                if ui
                    .add_enabled(has_board, egui::Button::new("Expand All Details"))
                    .clicked()
                {
                    ui.close();
                    self.set_all_layers_expanded(true);
                }
                if ui
                    .add_enabled(has_board, egui::Button::new("Collapse All Details"))
                    .clicked()
                {
                    ui.close();
                    self.set_all_layers_expanded(false);
                }
            });

            // ── Tools ─────────────────────────────────────────────────────────────
            ui.menu_button("Tools", |ui| {
                if ui
                    .radio(
                        self.ruler_mode == RulerMode::Off,
                        format!("Select / Inspect  [{}]", kb.cancel),
                    )
                    .clicked()
                {
                    ui.close();
                    self.set_ruler_mode(RulerMode::Off);
                }
                if ui
                    .radio(
                        self.ruler_mode == RulerMode::PointToPoint,
                        format!("Measure: Point-to-Point  [{}]", kb.ruler_toggle),
                    )
                    .clicked()
                {
                    ui.close();
                    self.set_ruler_mode(RulerMode::PointToPoint);
                }
                if ui
                    .radio(
                        self.ruler_mode == RulerMode::MinEdgeGap,
                        format!("Measure: Min Edge Gap  [{}]", kb.ruler_cycle_mode),
                    )
                    .clicked()
                {
                    ui.close();
                    self.set_ruler_mode(RulerMode::MinEdgeGap);
                }

                ui.separator();
                if ui.button("Drills").clicked() {
                    ui.close();
                    self.left_tab = LeftTab::Drills;
                    self.left_drawer_open = true;
                }
                if ui.button("Apertures").clicked() {
                    ui.close();
                    self.left_tab = LeftTab::Apertures;
                    self.left_drawer_open = true;
                }
            });

            // ── Help ──────────────────────────────────────────────────────────────
            ui.menu_button("Help", |ui| {
                if ui
                    .add(egui::Button::new("Keyboard Shortcuts...").shortcut_text("F1"))
                    .clicked()
                {
                    ui.close();
                    self.shortcuts_modal_open = true;
                }
                if ui
                    .add(
                        egui::Button::new(format!(
                            "Parse Warnings & Diagnostics ({})",
                            self.warning_count()
                        ))
                        .shortcut_text("Ctrl+J"),
                    )
                    .clicked()
                {
                    ui.close();
                    self.diagnostics_open = true;
                }
                if ui.button("Open Config Folder").clicked() {
                    ui.close();
                    self.open_config_folder();
                }

                ui.separator();
                if ui.button("Welcome Screen").clicked() {
                    ui.close();
                    self.welcome_dont_show_again = !self.config.show_welcome_on_startup;
                    self.welcome_modal_open = true;
                }
                if ui.button("About GerberKit").clicked() {
                    ui.close();
                    self.about_modal_open = true;
                }
            });
        });
    }

    fn show_shortcuts_modal(&mut self, ctx: &egui::Context) {
        if !self.shortcuts_modal_open {
            return;
        }
        let kb = self.config.keybindings.clone();
        let mut open = self.shortcuts_modal_open;
        egui::Window::new("Keyboard Shortcuts")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                egui::Grid::new("shortcuts_grid")
                    .num_columns(2)
                    .spacing([24.0, 6.0])
                    .striped(true)
                    .show(ui, |ui| {
                        let rows: &[(&str, &str)] = &[
                            ("Import Files / Archive", "Ctrl+O"),
                            ("Import Folder", "Ctrl+Shift+O"),
                            ("Reload Board", "Ctrl+R / F5"),
                            ("Close Board", "Ctrl+W"),
                            ("Find / Jump to...", &kb.search),
                            ("Command Palette", &kb.command_palette),
                            ("Copy Cursor Coordinates", "Ctrl+Shift+C"),
                            ("Copy Selected Feature", "Ctrl+C"),
                            ("Open Settings", "Ctrl+,"),
                            ("Fit Board to View", &kb.fit_view),
                            ("Zoom In / Out", "+ / -"),
                            ("Flip View (Top / Bottom)", &kb.flip_view),
                            ("Toggle Realistic 2D / X-Ray", "R"),
                            ("Toggle Grid", &kb.toggle_grid),
                            ("Toggle Ruler (P2P)", &kb.ruler_toggle),
                            ("Cycle Ruler Mode (P2P / Edge Gap)", &kb.ruler_cycle_mode),
                            ("Cycle Overlapping Hits", &format!("{} / {}", kb.cycle_overlap_next, kb.cycle_overlap_prev)),
                            ("Toggle Layer 1–9", "1 – 9"),
                            ("Toggle Left Drawer", "Ctrl+B"),
                            ("Toggle Diagnostics", "Ctrl+J"),
                            ("Clear Selection / Close Popup", &kb.cancel),
                            (
                                "Pan Canvas",
                                match self.config.viewport.pan_mode {
                                    PanMode::CameraRoam => "Hold Middle Mouse (Camera Roam)",
                                    PanMode::CanvasDrag => "Middle Mouse Drag (Canvas Drag)",
                                },
                            ),
                        ];
                        for &(action, keys) in rows {
                            ui.label(action);
                            ui.monospace(keys);
                            ui.end_row();
                        }
                    });
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.weak("Customize shortcuts and mouse controls in Settings.");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Open Settings...").clicked() {
                            self.settings_dialog.open = true;
                        }
                    });
                });
            });
        self.shortcuts_modal_open = open;
    }

    fn show_welcome_modal(&mut self, ctx: &egui::Context) {
        if !self.welcome_modal_open {
            return;
        }
        let mut open = self.welcome_modal_open;
        let mut ok_clicked = false;
        egui::Window::new("Welcome to GerberKit")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .fixed_size(egui::vec2(460.0, 0.0))
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.add(app_logo(64.0));
                    ui.add_space(8.0);
                    ui.vertical(|ui| {
                        ui.label(egui::RichText::new("GerberKit").size(22.0).strong());
                        ui.label(format!(
                            "Version {} · A. Brandt Consult",
                            env!("CARGO_PKG_VERSION")
                        ));
                        ui.weak("Developed by Anders Brandt");
                    });
                });

                ui.add_space(6.0);
                ui.separator();
                ui.add_space(4.0);

                ui.label(
                    "Native Rust + wgpu PCB CAM viewer, inspector, and verification workbench \
                     for Gerber, Excellon/XNC, and IPC-D-356 manufacturing packages.",
                );

                ui.add_space(8.0);
                egui::Frame::group(ui.style())
                    .inner_margin(egui::Margin::same(10))
                    .show(ui, |ui| {
                        ui.strong("Notice & Disclaimer");
                        ui.add_space(3.0);
                        ui.label(
                            egui::RichText::new(
                                "This software is provided free of charge as open-source software \
                                 (MIT OR Apache-2.0) and is provided \"AS IS\", without warranty \
                                 of any kind, express or implied, including but not limited to \
                                 warranties of merchantability, fitness for a particular purpose, \
                                 or non-infringement. Always verify critical manufacturing files \
                                 against your PCB fabricator's final engineering review.",
                            )
                            .small(),
                        );
                    });

                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    ui.checkbox(&mut self.welcome_dont_show_again, "Don't show this again");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add(egui::Button::new("OK").min_size(egui::vec2(88.0, 26.0)))
                            .clicked()
                        {
                            ok_clicked = true;
                        }
                    });
                });
            });

        if ok_clicked || !open {
            self.dismiss_welcome_modal();
        }
    }

    fn show_about_modal(&mut self, ctx: &egui::Context) {
        if !self.about_modal_open {
            return;
        }
        let mut open = self.about_modal_open;
        egui::Window::new("About GerberKit")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.add(app_logo(56.0));
                    ui.add_space(8.0);
                    ui.vertical(|ui| {
                        ui.label(egui::RichText::new("GerberKit").size(20.0).strong());
                        ui.weak(format!(
                            "Version {} · A. Brandt Consult",
                            env!("CARGO_PKG_VERSION")
                        ));
                    });
                });
                ui.add_space(6.0);
                ui.label("Native Rust + wgpu PCB CAM viewer, inspector, and verification workbench.");
                ui.separator();
                egui::Grid::new("about_gpu_grid")
                    .num_columns(2)
                    .spacing([16.0, 4.0])
                    .show(ui, |ui| {
                        ui.weak("Author:");
                        ui.label("Anders Brandt");
                        ui.end_row();

                        ui.weak("Publisher:");
                        ui.label("A. Brandt Consult");
                        ui.end_row();

                        ui.weak("License:");
                        ui.label("MIT OR Apache-2.0");
                        ui.end_row();

                        if let Some(info) = &self.gpu_info {
                            ui.weak("GPU Adapter:");
                            ui.monospace(&info.name);
                            ui.end_row();

                            ui.weak("Backend:");
                            ui.monospace(format!("{:?} ({:?})", info.backend, info.device_type));
                            ui.end_row();

                            if !info.driver.is_empty() {
                                ui.weak("Driver:");
                                ui.monospace(format!("{} {}", info.driver, info.driver_info));
                                ui.end_row();
                            }
                        } else {
                            ui.weak("GPU Adapter:");
                            ui.monospace("Unavailable");
                            ui.end_row();
                        }
                        if let Some(cfg_path) = UserConfig::config_path() {
                            ui.weak("Config:");
                            ui.monospace(cfg_path.display().to_string());
                            ui.end_row();
                        }
                        ui.weak("Icons:");
                        ui.label("Lucide Icons (ISC License; Feather portions MIT)");
                        ui.end_row();
                    });
            });
        self.about_modal_open = open;
    }
}

impl eframe::App for GerberKitApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();

        // Update frame time / FPS telemetry (only sample continuous active bursts; ignore reactive idle gaps)
        let now = Instant::now();
        let dt_ms = (now - self.last_frame_instant).as_secs_f32() * 1000.0;
        self.last_frame_instant = now;
        let camera_before = self.camera;

        // Poll background import completion
        self.poll_background_import();

        // Handle OS drag-and-drop onto window
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .collect()
        });
        if !dropped.is_empty() {
            self.stage_import_paths(&dropped);
        }

        // Global keyboard shortcuts
        self.handle_shortcuts(&ctx);

        // Classic top menu bar
        egui::Panel::top("menu_bar").show(ui, |ui| {
            self.show_menu_bar(ui, &ctx);
        });

        // Compact action toolbar (toggleable via View -> Toolbar)
        if self.show_toolbar {
            egui::Panel::top("top_toolbar").show(ui, |ui| {
                ui.horizontal(|ui| {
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
                        self.ruler_mode != RulerMode::Off,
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
                        self.camera.flipped_x,
                    )
                    .clicked()
                    {
                        self.camera.flipped_x = !self.camera.flipped_x;
                    }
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
                    }
                    ui.separator();
                    let is_realistic = self.render_mode == RenderMode::Realistic2D;
                    if icon_text_button(
                        ui,
                        Icon::CircuitBoard,
                        14.0,
                        "Realistic (R)",
                        is_realistic,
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
                    if is_realistic {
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
                        if icon_text_button(
                            ui,
                            Icon::Search,
                            14.0,
                            "Jump / Search (Ctrl+K)",
                            false,
                        )
                        .clicked()
                        {
                            self.palette_open = true;
                        }
                    });
                });
            });
        }

        // Bottom status bar
        egui::Panel::bottom("status_bar").show(ui, |ui| {
            ui.horizontal(|ui| {
                let x_mm = nm_to_mm(self.cursor_world_nm.x);
                let y_mm = nm_to_mm(self.cursor_world_nm.y);
                let x_mil = nm_to_mil(self.cursor_world_nm.x);
                let y_mil = nm_to_mil(self.cursor_world_nm.y);
                ui.monospace(format!(
                    "X {x_mm:.3} mm ({x_mil:.1} mil)  Y {y_mm:.3} mm ({y_mil:.1} mil)"
                ));
                ui.separator();
                if ui
                    .button(match self.config.units.primary {
                        DisplayUnit::Mm => "Units: mm",
                        DisplayUnit::Mil => "Units: mil",
                    })
                    .clicked()
                {
                    self.config.units.primary = match self.config.units.primary {
                        DisplayUnit::Mm => DisplayUnit::Mil,
                        DisplayUnit::Mil => DisplayUnit::Mm,
                    };
                }
                ui.separator();
                ui.label(match (self.render_mode, self.camera.flipped_x) {
                    (RenderMode::CamXRay, false) => "TOP VIEW",
                    (RenderMode::CamXRay, true) => "BOTTOM FLIPPED",
                    (RenderMode::Realistic2D, false) => "TOP REALISTIC",
                    (RenderMode::Realistic2D, true) => "BOTTOM REALISTIC",
                });
                ui.separator();
                ui.monospace(format!(
                    "{:.2} µm/px",
                    self.camera.nm_per_pixel / 1000.0
                ));
                if let Some((msg, at)) = &self.status_toast {
                    if at.elapsed() < Duration::from_secs(3) {
                        ui.separator();
                        ui.colored_label(Color32::from_rgb(120, 210, 255), msg);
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
                        self.diagnostics_open,
                    )
                    .clicked()
                    {
                        self.diagnostics_open = !self.diagnostics_open;
                    }
                    ui.separator();
                    let fps = (1000.0 / self.smoothed_frame_ms.max(0.1)).min(999.0);
                    ui.weak(format!("{fps:.0} FPS ({:.1} ms)", self.smoothed_frame_ms));
                });
            });
        });

        // Collapsible bottom diagnostics drawer
        if self.diagnostics_open {
            let mut jump_target: Option<PointNm> = None;
            egui::Panel::bottom("diagnostics_drawer")
                .resizable(true)
                .default_size(150.0)
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.strong("Parse Warnings & Diagnostics");
                        ui.separator();
                        ui.label("Filter file:");
                        ui.add(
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
                    });
                    ui.separator();
                    let filter_low = self.diagnostics_file_filter.to_ascii_lowercase();
                    egui::ScrollArea::vertical().show(ui, |ui| {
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
                                let sev_col = match w.severity {
                                    WarningSeverity::Error => Color32::from_rgb(255, 95, 95),
                                    WarningSeverity::Warning => Color32::from_rgb(255, 200, 80),
                                    WarningSeverity::Info => Color32::from_rgb(130, 190, 255),
                                };
                                ui.colored_label(sev_col, format!("[{:?}]", w.severity));
                                if ui.small_button(&w.file).on_hover_text("Filter by file").clicked()
                                {
                                    self.diagnostics_file_filter = w.file.clone();
                                }
                                if let Some(line) = w.line {
                                    ui.weak(format!("L{line}"));
                                }
                                ui.label(&w.message);
                                if let Some(loc) = w.location_nm
                                    && ui.small_button("Jump").clicked()
                                {
                                    jump_target = Some(loc);
                                }
                            });
                        }
                        if !any {
                            ui.weak("No matching warnings.");
                        }
                    });
                });
            if let Some(pt) = jump_target {
                self.jump_camera_to(pt);
            }
        }

        // Slim left activity rail
        egui::Panel::left("activity_rail")
            .resizable(false)
            .exact_size(52.0)
            .frame(
                egui::Frame::side_top_panel(ui.style())
                    .inner_margin(egui::Margin::symmetric(4, 6)),
            )
            .show(ui, |ui| {
                ui.vertical_centered(|ui| {
                    let rail_tab = |ui: &mut egui::Ui, active: bool, text: &str, tip: &str| {
                        ui.add(
                            egui::Button::selectable(active, egui::RichText::new(text).strong().small())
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
                        if let Some(board) = &self.board {
                            layer_actions = show_layers_panel(
                                ui,
                                board,
                                &mut self.layer_displays,
                                &mut self.expanded_layers,
                                self.solo_layer,
                                &mut self.nc_sources,
                                &mut self.format_popover_layer,
                            );
                        } else {
                            ui.strong("Layers");
                            ui.separator();
                            ui.weak("Drop a .zip or folder to load layers.");
                        }
                    }
                    LeftTab::Drills | LeftTab::Apertures => {
                        let is_drills = self.left_tab == LeftTab::Drills;
                        if let Some(board) = &self.board {
                            let stats_dirty = self.cached_stats_key.as_ref().is_none_or(
                                |(gen_id, revs)| *gen_id != self.board_gen || *revs != self.layer_revs,
                            );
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
                                )
                            } else {
                                show_apertures_panel(
                                    ui,
                                    board,
                                    &self.cached_stats,
                                    &mut self.tool_highlight,
                                    &self.highlighted_features,
                                    &mut self.highlight_zoom_cursor,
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
                }
            }
        }

        // Collapsible right Inspector dock
        if self.inspector_open {
            let mut inspector_action: Option<InspectorAction> = None;
            egui::Panel::right("right_inspector")
                .resizable(true)
                .default_size(280.0)
                .show(ui, |ui| {
                    inspector_action = show_inspector_panel(
                        ui,
                        self.board.as_deref(),
                        &self.layer_displays,
                        &self.overlap_stack,
                        self.overlap_index,
                        self.netlist_index.as_ref(),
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
                    let top_pad = ((rect.height() - 156.0) * 0.5).max(16.0);
                    ui.vertical_centered(|ui| {
                        ui.add_space(top_pad);
                        ui.add(app_logo(72.0));
                        ui.add_space(8.0);
                        ui.heading(format!("GerberKit v{}", env!("CARGO_PKG_VERSION")));
                        ui.weak("A. Brandt Consult");
                        ui.add_space(6.0);
                        ui.weak("Drop a .zip archive, folder, or Gerber/Excellon files here — or use File > Import...");
                    });
                    return;
                }

                let response = ui.allocate_rect(rect, Sense::click_and_drag());

                // Safety invariant: always exit Camera Roam if window loses focus, modal opens,
                // pan mode switched away, or Middle Mouse Button is released.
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
                if self.roam_pan.active
                    && (!window_focused
                        || !mmb_down
                        || self.any_modal_open()
                        || self.config.viewport.pan_mode != PanMode::CameraRoam)
                {
                    self.end_camera_roam(&ctx, window_focused);
                }

                // Cursor world tracking + magnetic snap preview for P2P ruler (paused during Camera Roam)
                if !self.roam_pan.active
                    && let Some(pointer) = response.hover_pos()
                {
                    let world_pt = screen_to_world(pointer, &self.camera, rect, ppp);
                    self.cursor_world_nm = world_pt;

                    if self.ruler_mode == RulerMode::PointToPoint
                        && let Some(board) = &self.board
                    {
                        let snap_radius_nm = (12.0 * self.camera.nm_per_pixel).round() as i64;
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

                // Smooth cursor-centered scroll zoom
                if !self.roam_pan.active && response.hovered() {
                    let scroll_y = ui.input(|i| i.smooth_scroll_delta.y);
                    if scroll_y.abs() > 0.01
                        && let Some(pointer) = response.hover_pos()
                    {
                        let sens = self.config.viewport.zoom_sensitivity.clamp(1.02, 2.0) as f64;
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

                // Pan: Middle Mouse Button ONLY in all modes
                let flip = if self.camera.flipped_x { -1.0 } else { 1.0 };
                match self.config.viewport.pan_mode {
                    PanMode::CameraRoam => {
                        if !self.roam_pan.active
                            && mmb_pressed
                            && !self.any_modal_open()
                            && let Some(pointer) = response.hover_pos()
                        {
                            self.begin_camera_roam(&ctx, pointer);
                        } else if self.roam_pan.active && raw_mouse_delta != egui::Vec2::ZERO {
                            let roam_sens =
                                self.config.viewport.roam_sensitivity.clamp(0.5, 10.0) as f64;
                            let scale = self.camera.nm_per_pixel * roam_sens;
                            // Camera Roam: moving mouse up (-y) moves view up (+center_y);
                            // moving mouse right (+x) moves view right (+center_x, flipped when bottom view).
                            self.camera.center_x_nm += raw_mouse_delta.x as f64 * scale * flip;
                            self.camera.center_y_nm -= raw_mouse_delta.y as f64 * scale;
                            #[cfg(target_os = "windows")]
                            ctx.send_viewport_cmd(egui::ViewportCommand::CursorPosition(
                                rect.center(),
                            ));
                        }
                    }
                    PanMode::CanvasDrag => {
                        // Canvas Drag always moves 1:1 with the cursor (1.0x).
                        if response.dragged_by(egui::PointerButton::Middle) {
                            let delta = response.drag_delta();
                            self.camera.center_x_nm -=
                                (delta.x * ppp) as f64 * self.camera.nm_per_pixel * flip;
                            self.camera.center_y_nm +=
                                (delta.y * ppp) as f64 * self.camera.nm_per_pixel;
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
                        },
                    );
                    ui.painter().add(cb);

                    let painter = ui.painter_at(rect);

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
                        paint_p2p_ruler(&painter, start, end, &self.camera, rect, ppp);
                    }
                    if self.ruler_mode == RulerMode::MinEdgeGap
                        && let Some(gap) = self.gap_result
                    {
                        paint_edge_gap_ruler(&painter, gap, &self.camera, rect, ppp);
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
                            let label = if let Some(comp) =
                                resolve_component_selection(board, li, pi)
                            {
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
                PaletteAction::OpenSettings => {
                    self.settings_dialog.open = true;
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
        if settings_outcome.saved {
            self.show_toast("Settings saved");
        }
        if settings_outcome.open_config_file {
            self.open_config_file();
        }

        // Import Review modal dialog -> launches parallel background import thread
        if let Some((plan, mode)) = self.import_dialog.show(&ctx, self.board.is_some()) {
            let source_paths = std::mem::take(&mut self.staged_import_paths);
            self.start_background_import(plan, mode, source_paths, ctx.clone());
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

/// Match a human-readable keybinding string from `config.toml` (e.g. `"Ctrl+K"`, `"Shift+M"`, `"F"`).
fn shortcut_pressed(ctx: &egui::Context, binding: &str) -> bool {
    let mut want_ctrl = false;
    let mut want_shift = false;
    let mut want_alt = false;
    let mut key_token = "";

    for part in binding.split('+').map(str::trim) {
        match part.to_ascii_lowercase().as_str() {
            "ctrl" | "control" | "cmd" | "command" => want_ctrl = true,
            "shift" => want_shift = true,
            "alt" => want_alt = true,
            _ => key_token = part,
        }
    }

    let Some(key) = Key::from_name(key_token) else {
        return false;
    };

    ctx.input(|i| {
        i.key_pressed(key)
            && i.modifiers.command == want_ctrl
            && i.modifiers.shift == want_shift
            && i.modifiers.alt == want_alt
    })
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
