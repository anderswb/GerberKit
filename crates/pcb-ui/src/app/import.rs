//! Background board import, staging, reloading, and live layer/Excellon override actions.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{self, TryRecvError};

use pcb_geom::{LayerSpatialIndex, NetlistSpatialIndex};
use pcb_import::excellon::parse_excellon_with_companion;
use pcb_import::{DetectedFileKind, ImportMode, ImportPlan, import_plan, merge_board, stage_paths};
use pcb_ir::{
    LayerDisplay, LayerRole, ParseWarning, PrimitiveKind, WarningCategory, WarningSeverity,
};
use rayon::prelude::*;

use crate::diff_mode::DiffSessionState;
use crate::panels::{LayerPanelAction, NcLayerSource, apply_layer_preset};
use crate::viewport::clear_viewport_overlay_caches;

use super::{CompletedImport, GerberKitApp, LeftTab};

impl GerberKitApp {
    pub(super) fn stage_import_paths(&mut self, paths: &[PathBuf]) {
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

    pub(super) fn stage_diff_paths(&mut self, paths: &[PathBuf]) {
        if paths.is_empty() {
            return;
        }
        let Some(existing) = self.board.as_deref() else {
            self.stage_import_paths(paths);
            return;
        };
        match stage_paths(paths) {
            Ok(plan) => {
                self.staged_import_paths = paths.to_vec();
                self.import_dialog.stage_for_diff(plan, existing);
            }
            Err(err) => {
                self.startup_warnings.push(ParseWarning {
                    file: paths[0].display().to_string(),
                    line: None,
                    severity: WarningSeverity::Error,
                    category: WarningCategory::Syntax,
                    message: format!("Diff staging failed: {err}"),
                    location_nm: None,
                });
                self.diagnostics_open = true;
            }
        }
    }

    pub(super) fn start_background_import(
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
            let result = import_plan(&plan).map_err(|e| e.to_string()).map(|board| {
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

                // Resolve Import Dialog New <-> Old links (keyed by parsed new layer index)
                let mut diff_links: HashMap<usize, Option<usize>> = HashMap::new();
                if mode == ImportMode::Diff {
                    let mut staged_by_path: HashMap<&str, Option<usize>> = HashMap::new();
                    for sf in &plan.files {
                        if sf.include {
                            staged_by_path.insert(sf.relative_path.as_str(), sf.compare_old_layer);
                        }
                    }
                    let mut claimed_old: std::collections::HashSet<usize> =
                        std::collections::HashSet::new();
                    for (new_idx, layer) in board.layers.iter().enumerate() {
                        if let Some(&target_old) =
                            staged_by_path.get(layer.source_filename.as_str())
                        {
                            match target_old {
                                Some(oi) if claimed_old.insert(oi) => {
                                    diff_links.insert(new_idx, Some(oi));
                                }
                                None => {
                                    diff_links.insert(new_idx, None);
                                }
                                // Split mixed drill second half: let match_layers auto-match opposite plating
                                _ => {}
                            }
                        }
                    }
                }

                CompletedImport {
                    board,
                    spatial_indices,
                    netlist_index,
                    nc_sources,
                    companion: plan.companion.clone(),
                    mode,
                    diff_links,
                }
            });
            let _ = tx.send(result);
            ctx.request_repaint();
        });
    }

    pub(super) fn poll_background_import(&mut self, ctx: &egui::Context) {
        let Some(rx) = &self.pending_import else {
            return;
        };
        let result = match rx.try_recv() {
            Ok(res) => res,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => {
                self.pending_import = None;
                self.pending_import_name = None;
                self.pending_import_paths.clear();
                self.startup_warnings.push(ParseWarning {
                    file: "Import".into(),
                    line: None,
                    severity: WarningSeverity::Error,
                    category: WarningCategory::Syntax,
                    message: "Background import worker terminated unexpectedly".into(),
                    location_nm: None,
                });
                self.diagnostics_open = true;
                return;
            }
        };
        self.pending_import = None;
        self.pending_import_name = None;
        let imported_paths = std::mem::take(&mut self.pending_import_paths);

        match result {
            Ok(mut done) => {
                let default_opacity = self
                    .config
                    .appearance
                    .default_layer_opacity
                    .clamp(0.05, 1.0);
                for layer in &mut done.board.layers {
                    layer.display.color_rgb = self.config.layer_colors.color_for_role(layer.role);
                    layer.display.opacity = default_opacity;
                }

                let board_label = done.board.name.clone();
                if done.mode == ImportMode::Diff
                    && let Some(board_old) = &self.board
                {
                    if let Some(prev) = &mut self.diff_session {
                        prev.cancel_worker();
                    }
                    self.diff_board_gen = self.diff_board_gen.wrapping_add(1).max(1);
                    let session = DiffSessionState::new(
                        board_old,
                        Arc::new(done.board),
                        self.diff_board_gen,
                        done.spatial_indices,
                        done.diff_links,
                        ctx.clone(),
                    );
                    let linked_n = session
                        .pairs
                        .iter()
                        .filter(|p| matches!(p.kind, pcb_diff::LayerPairKind::Matched { .. }))
                        .count();
                    self.diff_session = Some(session);
                    self.render_mode = pcb_render::RenderMode::Diff;
                    self.left_drawer_open = true;
                    self.left_tab = LeftTab::Layers;
                    self.clear_selection_and_tools();
                    self.show_toast(format!(
                        "Diff started vs \"{board_label}\" ({linked_n} linked pairs)"
                    ));
                } else if done.mode == ImportMode::Replace || self.board.is_none() {
                    if let Some(prev) = &mut self.diff_session {
                        prev.cancel_worker();
                    }
                    self.diff_session = None;
                    if self.render_mode == pcb_render::RenderMode::Diff {
                        self.render_mode = pcb_render::RenderMode::CamXRay;
                    }
                    let layer_displays: Vec<LayerDisplay> =
                        done.board.layers.iter().map(|l| l.display).collect();
                    let n = done.board.layers.len();
                    self.board = Some(Arc::new(done.board));
                    clear_viewport_overlay_caches();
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
                    let board = Arc::make_mut(board_arc);
                    let existing_len = board.layers.len();
                    let report = merge_board(board, done.board, done.mode);

                    // Update companion metadata if the incoming package supplied any
                    if done.companion.art_param.is_some() {
                        self.companion.art_param = done.companion.art_param;
                    }
                    if done.companion.nc_param.is_some() {
                        self.companion.nc_param = done.companion.nc_param;
                    }
                    self.companion
                        .drill_tools
                        .extend(done.companion.drill_tools);
                    self.companion.rout_tools.extend(done.companion.rout_tools);

                    // Reuse worker-built spatial indices and NC sources aligned by incoming_destinations
                    // (symbol/meta remapping does not change geometry or bboxes).
                    for ((dest_idx, si), nc) in report
                        .incoming_destinations
                        .iter()
                        .copied()
                        .zip(done.spatial_indices)
                        .zip(done.nc_sources)
                    {
                        if dest_idx < existing_len {
                            if let Some(slot) = self.spatial_indices.get_mut(dest_idx) {
                                *slot = si;
                            }
                            if let Some(nc_slot) = self.nc_sources.get_mut(dest_idx) {
                                *nc_slot = nc;
                            }
                            if let Some(rev) = self.layer_revs.get_mut(dest_idx) {
                                *rev = rev.wrapping_add(1);
                            }
                        } else if let Some(layer) = board.layers.get(dest_idx) {
                            self.spatial_indices.push(si);
                            self.layer_displays.push(layer.display);
                            self.nc_sources.push(nc);
                            self.expanded_layers.push(false);
                            self.layer_revs.push(1);
                        }
                    }
                    clear_viewport_overlay_caches();
                    self.board_gen = self.board_gen.wrapping_add(1);
                    self.netlist_index = board
                        .netlist
                        .as_ref()
                        .map(NetlistSpatialIndex::from_netlist);
                    if !report.overwritten_indices.is_empty() {
                        self.clear_selection_and_tools();
                        self.format_popover_layer = None;
                    }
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

    pub(super) fn trigger_file_import(&mut self) {
        if let Some(files) = rfd::FileDialog::new()
            .set_title("Import Gerber / Excellon / Zip Package")
            .pick_files()
        {
            self.stage_import_paths(&files);
        }
    }

    pub(super) fn trigger_diff_import(&mut self) {
        if let Some(files) = rfd::FileDialog::new()
            .set_title("Compare Revisions — Select New Package or Gerbers")
            .pick_files()
        {
            self.stage_diff_paths(&files);
        }
    }

    pub(super) fn trigger_diff_folder_import(&mut self) {
        if let Some(folder) = rfd::FileDialog::new()
            .set_title("Compare Revisions — Select New Manufacturing Folder")
            .pick_folder()
        {
            self.stage_diff_paths(&[folder]);
        }
    }

    pub(super) fn trigger_folder_import(&mut self) {
        if let Some(folder) = rfd::FileDialog::new()
            .set_title("Import Manufacturing Folder")
            .pick_folder()
        {
            self.stage_import_paths(&[folder]);
        }
    }

    pub(super) fn reload_board(&mut self, ctx: egui::Context) {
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

    pub(super) fn apply_layer_actions(&mut self, actions: Vec<LayerPanelAction>) {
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
                            if from < self.pre_solo_visibility.len()
                                && to < self.pre_solo_visibility.len()
                            {
                                self.pre_solo_visibility.swap(from, to);
                            }
                            let remap_opt = |slot: &mut Option<usize>| {
                                if *slot == Some(from) {
                                    *slot = Some(to);
                                } else if *slot == Some(to) {
                                    *slot = Some(from);
                                }
                            };
                            remap_opt(&mut self.solo_layer);
                            remap_opt(&mut self.format_popover_layer);
                            self.clear_selection_and_tools();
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
                                name.clone(),
                                filename.clone(),
                                role,
                                Some(format),
                                Some(&self.companion),
                                &mut board.interner,
                                &mut board.meta,
                                &mut new_warnings,
                            );
                            // If this layer is a split `(PTH)` or `(NPTH)` sub-layer of a mixed drill file,
                            // retain only primitives matching this sub-layer's plating flag.
                            if let LayerRole::Drill {
                                plated: want_plated,
                                mixed_plating: false,
                                ..
                            } = role
                                && (name.ends_with(" (PTH)") || name.ends_with(" (NPTH)"))
                            {
                                reparsed.primitives.retain(|p| match p.kind {
                                    PrimitiveKind::DrillHit { plated, .. }
                                    | PrimitiveKind::DrillSlot { plated, .. } => {
                                        plated == want_plated
                                    }
                                    _ => true,
                                });
                                reparsed.bbox = pcb_geom::compute_layer_bbox(&reparsed);
                            }
                            reparsed.display = display;
                            let new_spatial = LayerSpatialIndex::from_layer(&reparsed);
                            board.layers[layer_idx] = reparsed;
                            board.warnings.extend(new_warnings);
                            board.recompute_bounds();
                            if let Some(si) = self.spatial_indices.get_mut(layer_idx) {
                                *si = new_spatial;
                            }
                            if let Some(rev) = self.layer_revs.get_mut(layer_idx) {
                                *rev = rev.wrapping_add(1);
                            }
                            self.clear_selection_and_tools();
                        }
                    }
                }
            }
        }
    }
}
