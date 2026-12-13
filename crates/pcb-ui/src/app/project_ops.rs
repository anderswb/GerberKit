//! Native `.gkproj` save/load (§6.1), per-layer transforms (§6.2), invert/reload/unload (§6.3),
//! and two-object per-layer alignment (§6.4).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, TryRecvError};

use pcb_geom::{LayerSpatialIndex, NetlistSpatialIndex, primitive_reference_point};
use pcb_import::{ImportPlan, import_plan, stage_paths};
use pcb_ir::{
    Board, CoordinateFormat, FilePolarity, Layer, LayerDisplay, LayerRole, LayerTransform,
    ParseWarning, PointNm, WarningCategory, WarningSeverity,
};
use rayon::prelude::*;

use crate::panels::{
    LayerTransformAction, LayerTransformDialogState, TransformScope, TwoObjectAlignAction,
    TwoObjectAlignState,
};
use crate::project::{GkProject, MissingProjectFile};
use crate::viewport::clear_viewport_overlay_caches;

use super::GerberKitApp;

pub(super) struct CompletedProjectLoad {
    pub project_path: PathBuf,
    pub project: GkProject,
    pub board: Board,
    pub plan: ImportPlan,
    pub spatial_indices: Vec<LayerSpatialIndex>,
    pub netlist_index: Option<NetlistSpatialIndex>,
    pub preflight_report: pcb_drc::PreflightReport,
    pub resolved_paths: Vec<Option<PathBuf>>,
    pub missing_files: Vec<MissingProjectFile>,
}

pub(super) struct CompletedLayerReload {
    pub layer_index: usize,
    pub layer: Layer,
    pub base_snapshot: Option<Layer>,
    pub spatial_index: LayerSpatialIndex,
    pub source_path: PathBuf,
    pub warnings: Vec<ParseWarning>,
}

impl GerberKitApp {
    /// Mark the current project/session as having unsaved changes.
    pub(super) fn mark_project_dirty(&mut self) {
        if self.board.is_some() {
            self.project_dirty = true;
        }
    }

    /// Update the OS window title when board name, project path, or dirty flag changes.
    pub(super) fn sync_window_title(&mut self, ctx: &egui::Context) {
        let title = if let Some(board) = &self.board {
            let name = self
                .project_path
                .as_ref()
                .and_then(|p| p.file_name())
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| board.name.clone());
            let star = if self.project_dirty { "*" } else { "" };
            format!("GerberKit — {name}{star}")
        } else {
            "GerberKit".to_owned()
        };
        if title != self.last_window_title {
            self.last_window_title = title.clone();
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title));
        }
    }

    /// `File → New Project`: closes current board and resets project state.
    pub(super) fn new_project(&mut self) {
        self.close_board();
        self.project_path = None;
        self.project_dirty = false;
        self.missing_project_files.clear();
        self.layer_source_paths.clear();
        self.base_layer_snapshots.clear();
        self.active_layer_idx = None;
        self.layer_transform_dialog.open = false;
        self.two_object_align = TwoObjectAlignState::default();
        self.pending_unload_layer = None;
        self.show_toast("Started new project");
    }

    /// `File → Open Project…` (`Ctrl+Shift+O`).
    pub(super) fn open_project_dialog(&mut self, ctx: egui::Context) {
        let picked = rfd::FileDialog::new()
            .set_title("Open GerberKit Project")
            .add_filter("GerberKit Project", &["gkproj"])
            .pick_file();
        if let Some(path) = picked {
            self.open_project_from_path(path, ctx);
        }
    }

    /// Load a `.gkproj` TOML project file on a background thread (§6.1).
    pub(super) fn open_project_from_path(&mut self, project_path: PathBuf, ctx: egui::Context) {
        let project = match GkProject::load_from_file(&project_path) {
            Ok(p) => p,
            Err(err) => {
                self.startup_warnings.push(ParseWarning {
                    file: project_path.display().to_string(),
                    line: None,
                    severity: WarningSeverity::Error,
                    category: WarningCategory::Config,
                    message: err.clone(),
                    location_nm: None,
                });
                self.diagnostics_open = true;
                self.show_toast(err);
                return;
            }
        };

        let (tx, rx) = mpsc::channel();
        self.pending_project_load = Some(rx);
        self.pending_import_name = Some(project.board_name.clone());

        std::thread::spawn(move || {
            let res = load_project_worker(project_path, project);
            let _ = tx.send(res);
            ctx.request_repaint();
        });
    }

    pub(super) fn poll_pending_project_load(&mut self) {
        let Some(rx) = &self.pending_project_load else {
            return;
        };
        let res = match rx.try_recv() {
            Ok(r) => r,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => {
                self.pending_project_load = None;
                self.pending_import_name = None;
                return;
            }
        };
        self.pending_project_load = None;
        self.pending_import_name = None;

        match res {
            Ok(done) => {
                if let Some(prev) = &mut self.diff_session {
                    prev.cancel_worker();
                }
                self.diff_session = None;
                self.render_mode = done.project.render_mode.into();
                self.project_origin_mode = done.project.origin_mode;
                self.user_datum_nm =
                    PointNm::new(done.project.user_datum_nm[0], done.project.user_datum_nm[1]);

                let n = done.board.layers.len();
                let layer_displays: Vec<LayerDisplay> =
                    done.board.layers.iter().map(|l| l.display).collect();
                let label = done
                    .project_path
                    .file_name()
                    .map(|f| f.to_string_lossy().into_owned())
                    .unwrap_or_else(|| done.board.name.clone());
                let recent_path = done.project_path.clone();

                self.board = Some(Arc::new(done.board));
                self.active_plan = Some(Arc::new(done.plan));
                clear_viewport_overlay_caches();
                self.board_gen = self.board_gen.wrapping_add(1);
                self.layer_revs = vec![1; n];
                self.layer_displays = layer_displays;
                self.layer_source_paths = done.resolved_paths;
                self.spatial_indices = done.spatial_indices;
                self.netlist_index = done.netlist_index;
                self.preflight_report = Some(done.preflight_report);
                self.preflight_banner_dismissed_gen = None;
                self.preflight_banner_elapsed_secs = 0.0;
                self.preflight_selected_row = None;
                self.last_import_paths =
                    self.layer_source_paths.iter().flatten().cloned().collect();
                self.selected_net = None;
                self.expanded_layers = vec![false; n];
                self.collapsed_layer_groups.clear();
                self.solo_layer = None;
                self.pre_solo_visibility.clear();
                self.base_layer_snapshots.clear();
                self.active_layer_idx = if n > 0 { Some(0) } else { None };
                self.project_path = Some(done.project_path);
                self.project_dirty = false;
                self.missing_project_files = done.missing_files;
                self.clear_selection_and_tools();
                self.needs_fit_on_next_frame = true;

                self.config.record_recent(label, vec![recent_path]);
                if !self.missing_project_files.is_empty() {
                    self.diagnostics_open = true;
                    self.diagnostics_tab = crate::panels::DiagnosticsTab::ParseWarnings;
                    self.show_toast(format!(
                        "Project opened with {} missing file(s)",
                        self.missing_project_files.len()
                    ));
                } else {
                    self.show_toast("Project opened");
                }
            }
            Err(err) => {
                self.startup_warnings.push(ParseWarning {
                    file: "Project".into(),
                    line: None,
                    severity: WarningSeverity::Error,
                    category: WarningCategory::Config,
                    message: err.clone(),
                    location_nm: None,
                });
                self.diagnostics_open = true;
                self.show_toast(err);
            }
        }
    }

    /// `File → Save Project` (`Ctrl+S`).
    pub(super) fn save_project(&mut self) {
        if let Some(path) = self.project_path.clone() {
            self.write_project_to_path(&path);
        } else {
            self.save_project_as();
        }
    }

    /// `File → Save Project As…` (`Ctrl+Shift+S`).
    pub(super) fn save_project_as(&mut self) {
        let default_name = self
            .board
            .as_ref()
            .map(|b| format!("{}.gkproj", b.name))
            .unwrap_or_else(|| "project.gkproj".into());
        let picked = rfd::FileDialog::new()
            .set_title("Save GerberKit Project")
            .set_file_name(&default_name)
            .add_filter("GerberKit Project", &["gkproj"])
            .save_file();
        if let Some(mut path) = picked {
            if path.extension().is_none() {
                path.set_extension("gkproj");
            }
            self.write_project_to_path(&path);
        }
    }

    fn write_project_to_path(&mut self, path: &Path) {
        let Some(board) = &self.board else {
            return;
        };
        let resolved_paths: Vec<Option<PathBuf>> = (0..board.layers.len())
            .map(|i| self.resolve_layer_source_path(i))
            .collect();
        let format_overrides: Vec<Option<CoordinateFormat>> = board
            .layers
            .iter()
            .map(|layer| {
                self.active_plan.as_ref().and_then(|plan| {
                    plan.files
                        .iter()
                        .find(|sf| sf.relative_path == layer.source_filename)
                        .and_then(|sf| sf.format_override)
                })
            })
            .collect();

        let proj = GkProject::from_session(
            path,
            board,
            &self.layer_displays,
            &resolved_paths,
            &format_overrides,
            self.render_mode,
            self.project_origin_mode,
            self.user_datum_nm,
            None,
        );
        match proj.save_to_file(path) {
            Ok(()) => {
                self.project_path = Some(path.to_path_buf());
                self.project_dirty = false;
                let label = path
                    .file_name()
                    .map(|f| f.to_string_lossy().into_owned())
                    .unwrap_or_else(|| board.name.clone());
                self.config.record_recent(label, vec![path.to_path_buf()]);
                self.show_toast(format!("Saved project to {}", path.display()));
            }
            Err(err) => {
                self.show_toast(err);
            }
        }
    }

    /// Resolve the on-disk path for `board.layers[layer_idx]`, if available.
    pub(super) fn resolve_layer_source_path(&self, layer_idx: usize) -> Option<PathBuf> {
        if let Some(Some(p)) = self.layer_source_paths.get(layer_idx)
            && p.is_file()
        {
            return Some(p.clone());
        }
        let board = self.board.as_ref()?;
        let layer = board.layers.get(layer_idx)?;
        let rel = &layer.source_filename;

        // Try direct path
        let direct = PathBuf::from(rel);
        if direct.is_file() {
            return Some(direct);
        }
        // Try relative to last_import_paths (folders or sibling files)
        for base in &self.last_import_paths {
            if base.is_dir() {
                let cand = base.join(rel);
                if cand.is_file() {
                    return Some(cand);
                }
            } else if base.is_file() {
                if base
                    .file_name()
                    .is_some_and(|n| n.to_string_lossy() == rel.as_str())
                {
                    return Some(base.clone());
                }
                if let Some(parent) = base.parent() {
                    let cand = parent.join(rel);
                    if cand.is_file() {
                        return Some(cand);
                    }
                }
            }
        }
        // Try relative to current project_path
        if let Some(proj_path) = &self.project_path
            && let Some(p) = GkProject::resolve_layer_path(proj_path, rel)
        {
            return Some(p);
        }
        None
    }

    /// `"Locate Missing File…"` action from Diagnostics drawer for a missing `.gkproj` entry (§6.1).
    pub(super) fn locate_missing_project_file(&mut self, missing_idx: usize, ctx: egui::Context) {
        let Some(missing) = self.missing_project_files.get(missing_idx).cloned() else {
            return;
        };
        let picked = rfd::FileDialog::new()
            .set_title(format!("Locate Missing File: {}", missing.recorded_path))
            .pick_file();
        let Some(new_path) = picked else {
            return;
        };

        let entry = missing.entry;
        let (tx, rx) = mpsc::channel();
        let target_idx = self.board.as_ref().map_or(0, |b| b.layers.len());
        self.missing_project_files.remove(missing_idx);

        // Append the relocated layer via background parse
        self.pending_layer_reload = Some(rx);
        std::thread::spawn(move || {
            let res = parse_single_layer_from_disk(
                target_idx,
                &new_path,
                entry.role,
                entry.file_polarity,
                entry.layer_display(),
                entry.format_override,
                entry.layer_transform(),
            );
            let _ = tx.send(res);
            ctx.request_repaint();
        });
    }

    /// Toggle `LayerDisplay::inverted` for a single layer (§6.3, `#70`).
    pub(super) fn toggle_layer_inverted(&mut self, layer_idx: usize) {
        if let Some(disp) = self.layer_displays.get_mut(layer_idx) {
            disp.inverted = !disp.inverted;
            let state_str = if disp.inverted { "Inverted" } else { "Normal" };
            if let Some(board_arc) = &mut self.board {
                let board = Arc::make_mut(board_arc);
                if let Some(layer) = board.layers.get_mut(layer_idx) {
                    layer.display.inverted = disp.inverted;
                }
            }
            self.mark_project_dirty();
            self.show_toast(format!("Layer display: {state_str}"));
        }
    }

    /// Re-parse a single drill layer in place with an explicit [`pcb_ir::CoordinateFormat`]
    /// override (`Flow-2` inline workbench fix). Falls back to re-running the active import plan
    /// when the layer came from an archive rather than a loose file on disk.
    pub(super) fn apply_inline_drill_format(
        &mut self,
        layer_idx: usize,
        fmt: pcb_ir::CoordinateFormat,
        ctx: egui::Context,
    ) {
        let source_filename = self
            .board
            .as_ref()
            .and_then(|b| b.layers.get(layer_idx))
            .map(|l| l.source_filename.clone());
        if let (Some(plan), Some(fname)) = (&mut self.active_plan, source_filename.as_deref()) {
            for sf in &mut Arc::make_mut(plan).files {
                if sf.relative_path == fname {
                    sf.format_override = Some(fmt);
                }
            }
        }
        if self.resolve_layer_source_path(layer_idx).is_some() {
            self.reload_single_layer(layer_idx, ctx);
        } else if let Some(plan) = &self.active_plan {
            let paths = self.last_import_paths.clone();
            self.start_background_import(
                (**plan).clone(),
                pcb_import::ImportMode::Replace,
                paths,
                true,
                ctx,
            );
        } else {
            self.show_toast("Cannot re-parse drill layer: source file not available on disk");
        }
    }

    /// Single-Layer Reload from Disk (`F5` or Layers context menu, §6.3, `#71`).
    pub(super) fn reload_single_layer(&mut self, layer_idx: usize, ctx: egui::Context) {
        let Some(board) = &self.board else {
            return;
        };
        let Some(layer) = board.layers.get(layer_idx) else {
            return;
        };
        let Some(source_path) = self.resolve_layer_source_path(layer_idx) else {
            self.show_toast(format!(
                "Cannot reload '{}': source file path not found on disk (archive or moved)",
                layer.name
            ));
            return;
        };
        let role = layer.role;
        let polarity = layer.file_polarity;
        let display = self
            .layer_displays
            .get(layer_idx)
            .copied()
            .unwrap_or(layer.display);
        let transform = layer.transform;
        let format_override = self.active_plan.as_ref().and_then(|plan| {
            plan.files
                .iter()
                .find(|sf| sf.relative_path == layer.source_filename)
                .and_then(|sf| sf.format_override)
        });

        let (tx, rx) = mpsc::channel();
        self.pending_layer_reload = Some(rx);
        std::thread::spawn(move || {
            let res = parse_single_layer_from_disk(
                layer_idx,
                &source_path,
                role,
                polarity,
                display,
                format_override,
                transform,
            );
            let _ = tx.send(res);
            ctx.request_repaint();
        });
    }

    pub(super) fn poll_pending_layer_reload(&mut self) {
        let Some(rx) = &self.pending_layer_reload else {
            return;
        };
        let res = match rx.try_recv() {
            Ok(r) => r,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => {
                self.pending_layer_reload = None;
                return;
            }
        };
        self.pending_layer_reload = None;

        match res {
            Ok(done) => {
                let Some(board_arc) = &mut self.board else {
                    return;
                };
                let board = Arc::make_mut(board_arc);
                if done.layer_index < board.layers.len() {
                    let prev_id = board.layers[done.layer_index].id;
                    let prev_source_filename =
                        board.layers[done.layer_index].source_filename.clone();
                    let prev_role = board.layers[done.layer_index].role;
                    let mut new_layer = done.layer;
                    new_layer.id = prev_id;
                    let parsed_filename = new_layer.source_filename.clone();
                    new_layer.source_filename = prev_source_filename.clone();
                    let new_role = new_layer.role;
                    let name = new_layer.name.clone();
                    if let Some(mut base) = done.base_snapshot {
                        base.id = prev_id;
                        base.source_filename = prev_source_filename.clone();
                        self.base_layer_snapshots.insert(prev_id, base);
                    } else {
                        self.base_layer_snapshots.remove(&prev_id);
                    }
                    board.layers[done.layer_index] = new_layer;

                    // Purge stale warnings for this layer's file and append newly parsed warnings
                    board
                        .warnings
                        .retain(|w| w.file != prev_source_filename && w.file != parsed_filename);
                    for mut w in done.warnings {
                        if w.file == parsed_filename {
                            w.file = prev_source_filename.clone();
                        }
                        board.warnings.push(w);
                    }

                    if matches!(prev_role, LayerRole::Outline { .. } | LayerRole::Cutout)
                        || matches!(new_role, LayerRole::Outline { .. } | LayerRole::Cutout)
                    {
                        rebuild_board_profile_from_layers(board);
                    }

                    // Recompute bbox without shifting board_origin_nm so single-layer GPU upload stays aligned
                    let prev_origin = board.board_origin_nm;
                    board.recompute_bounds();
                    board.board_origin_nm = prev_origin;

                    if done.layer_index < self.spatial_indices.len() {
                        self.spatial_indices[done.layer_index] = done.spatial_index;
                    }
                    if done.layer_index < self.layer_revs.len() {
                        self.layer_revs[done.layer_index] =
                            self.layer_revs[done.layer_index].wrapping_add(1);
                    }
                    if done.layer_index < self.layer_source_paths.len() {
                        self.layer_source_paths[done.layer_index] = Some(done.source_path);
                    }
                    self.cached_stats_key = None;
                    if let Some(board_ref) = self.board.as_deref() {
                        let report = pcb_drc::run_preflight(board_ref, &self.spatial_indices);
                        // Close inline drill fix if its target layer no longer has format/truncation findings
                        if let Some(fix) = &self.inline_drill_fix
                            && fix.layer_idx == done.layer_index
                        {
                            let still_flagged = report.findings.iter().any(|f| {
                                f.layer_idx == Some(done.layer_index)
                                    && matches!(
                                        f.rule_id,
                                        pcb_drc::PreflightRuleId::PF017InferredExcellonFormat
                                            | pcb_drc::PreflightRuleId::PF009TruncatedFile
                                    )
                            });
                            if !still_flagged {
                                self.inline_drill_fix = None;
                            }
                        }
                        self.preflight_report = Some(report);
                    }
                    self.show_toast(format!("Reloaded '{name}' and re-ran Pre-Flight"));
                } else {
                    // Appended from "Locate Missing File..."
                    let new_id = pcb_ir::LayerId(board.layers.len() as u32);
                    let mut new_layer = done.layer;
                    new_layer.id = new_id;
                    let disp = new_layer.display;
                    let name = new_layer.name.clone();
                    board.layers.push(new_layer);
                    board.recompute_bounds();
                    self.layer_displays.push(disp);
                    self.layer_revs.push(1);
                    self.spatial_indices.push(done.spatial_index);
                    self.expanded_layers.push(false);
                    self.layer_source_paths.push(Some(done.source_path));
                    self.board_gen = self.board_gen.wrapping_add(1);
                    self.cached_stats_key = None;
                    self.mark_project_dirty();
                    self.show_toast(format!("Loaded missing layer '{name}'"));
                }
            }
            Err(err) => {
                self.show_toast(err);
            }
        }
    }

    /// Request unloading a layer (prompts for confirmation if project is dirty, §6.3, `#71`).
    pub(super) fn request_unload_layer(&mut self, layer_idx: usize) {
        if self.project_dirty {
            self.pending_unload_layer = Some(layer_idx);
        } else {
            self.unload_layer_now(layer_idx);
        }
    }

    /// Immediately remove a layer from the active board and rebuild GPU/bounds/stats (§6.3).
    pub(super) fn unload_layer_now(&mut self, layer_idx: usize) {
        let Some(board_arc) = &mut self.board else {
            return;
        };
        let board = Arc::make_mut(board_arc);
        if layer_idx >= board.layers.len() {
            return;
        }
        let removed = board.layers.remove(layer_idx);
        let still_uses_file = board
            .layers
            .iter()
            .any(|l| l.source_filename == removed.source_filename);
        if !still_uses_file {
            board.warnings.retain(|w| w.file != removed.source_filename);
            if let Some(plan_arc) = &mut self.active_plan {
                Arc::make_mut(plan_arc)
                    .files
                    .retain(|sf| sf.relative_path != removed.source_filename);
            }
        }
        if matches!(removed.role, LayerRole::Outline { .. } | LayerRole::Cutout) {
            rebuild_board_profile_from_layers(board);
        }
        board.recompute_bounds();
        self.base_layer_snapshots.remove(&removed.id);

        if layer_idx < self.layer_displays.len() {
            self.layer_displays.remove(layer_idx);
        }
        if layer_idx < self.layer_revs.len() {
            self.layer_revs.remove(layer_idx);
        }
        if layer_idx < self.spatial_indices.len() {
            self.spatial_indices.remove(layer_idx);
        }
        if layer_idx < self.expanded_layers.len() {
            self.expanded_layers.remove(layer_idx);
        }
        if layer_idx < self.layer_source_paths.len() {
            self.layer_source_paths.remove(layer_idx);
        }
        if self.solo_layer == Some(layer_idx) {
            self.solo_layer = None;
            self.pre_solo_visibility.clear();
        } else if let Some(s) = self.solo_layer
            && s > layer_idx
        {
            self.solo_layer = Some(s - 1);
        }
        if self.active_layer_idx == Some(layer_idx) {
            self.active_layer_idx = None;
        } else if let Some(a) = self.active_layer_idx
            && a > layer_idx
        {
            self.active_layer_idx = Some(a - 1);
        }
        if let Some(fix) = &mut self.inline_drill_fix {
            if fix.layer_idx == layer_idx {
                self.inline_drill_fix = None;
            } else if fix.layer_idx > layer_idx {
                fix.layer_idx -= 1;
            }
        }
        self.clear_selection_and_tools();
        self.board_gen = self.board_gen.wrapping_add(1);
        self.cached_stats_key = None;
        if let Some(board_ref) = self.board.as_deref() {
            self.preflight_report = Some(pcb_drc::run_preflight(board_ref, &self.spatial_indices));
            self.preflight_selected_row = None;
        }
        self.mark_project_dirty();
        self.show_toast(format!("Unloaded layer '{}'", removed.name));
    }

    /// Open the Per-Layer Transform dialog for `layer_idx` (§6.2).
    pub(super) fn open_layer_transform_dialog(&mut self, layer_idx: usize) {
        let Some(board) = &self.board else {
            return;
        };
        let Some(layer) = board.layers.get(layer_idx) else {
            return;
        };
        let initial_transforms: Vec<(usize, LayerTransform)> = board
            .layers
            .iter()
            .enumerate()
            .map(|(i, l)| (i, l.transform))
            .collect();
        self.active_layer_idx = Some(layer_idx);
        self.layer_transform_dialog = LayerTransformDialogState {
            open: true,
            target_layer_idx: layer_idx,
            scope: TransformScope::ActiveLayer,
            draft: layer.transform,
            lock_xy_scale: (layer.transform.scale_x - layer.transform.scale_y).abs() < 1e-6,
            initial_transforms,
        };
    }

    /// Bake `new_tf` into `board.layers[layer_idx]` from its untransformed base snapshot,
    /// updating only that layer's spatial index and GPU mesh (`layer_revs[layer_idx]`).
    pub(super) fn bake_transform_for_layer(&mut self, layer_idx: usize, new_tf: LayerTransform) {
        let Some(board_arc) = &mut self.board else {
            return;
        };
        let board = Arc::make_mut(board_arc);
        let Some(layer) = board.layers.get_mut(layer_idx) else {
            return;
        };

        // Ensure we have the untransformed base snapshot for exact non-drifting re-baking
        let base = self
            .base_layer_snapshots
            .entry(layer.id)
            .or_insert_with(|| {
                let mut snap = layer.clone();
                snap.transform = LayerTransform::default();
                snap
            })
            .clone();

        let mut rebuilt = base;
        rebuilt.display = layer.display;
        new_tf.bake_into_layer(&mut rebuilt);
        rebuilt.bbox = pcb_geom::compute_layer_bbox(&rebuilt);

        let is_profile_layer =
            matches!(rebuilt.role, LayerRole::Outline { .. } | LayerRole::Cutout);
        let new_spatial = LayerSpatialIndex::from_layer(&rebuilt);
        *layer = rebuilt;

        if is_profile_layer {
            rebuild_board_profile_from_layers(board);
        }

        // Recompute board.bbox while keeping board_origin_nm stable for single-layer GPU upload
        let prev_origin = board.board_origin_nm;
        board.recompute_bounds();
        board.board_origin_nm = prev_origin;

        if layer_idx < self.spatial_indices.len() {
            self.spatial_indices[layer_idx] = new_spatial;
        }
        if layer_idx < self.layer_revs.len() {
            self.layer_revs[layer_idx] = self.layer_revs[layer_idx].wrapping_add(1);
        }
        self.cached_stats_key = None;
    }

    /// Handle actions emitted by `show_layer_transform_dialog` (§6.2).
    pub(super) fn handle_layer_transform_action(
        &mut self,
        action: LayerTransformAction,
        ctx: egui::Context,
    ) {
        let target_indices: Vec<usize> = match self.layer_transform_dialog.scope {
            TransformScope::ActiveLayer => vec![self.layer_transform_dialog.target_layer_idx],
            TransformScope::AllVisibleLayers => self
                .layer_displays
                .iter()
                .enumerate()
                .filter_map(|(i, d)| d.visible.then_some(i))
                .collect(),
        };

        match action {
            LayerTransformAction::LivePreview => {
                // First restore any layers outside current scope that might have been previewed
                let initials = self.layer_transform_dialog.initial_transforms.clone();
                for (i, tf) in initials {
                    if !target_indices.contains(&i)
                        && self
                            .board
                            .as_ref()
                            .and_then(|b| b.layers.get(i))
                            .is_some_and(|l| l.transform != tf)
                    {
                        self.bake_transform_for_layer(i, tf);
                    }
                }
                let draft = self.layer_transform_dialog.draft;
                for idx in target_indices {
                    self.bake_transform_for_layer(idx, draft);
                }
            }
            LayerTransformAction::Apply => {
                let draft = self.layer_transform_dialog.draft;
                for idx in target_indices {
                    self.bake_transform_for_layer(idx, draft);
                }
                self.layer_transform_dialog.open = false;
                if let Some(board_ref) = self.board.as_deref() {
                    self.preflight_report =
                        Some(pcb_drc::run_preflight(board_ref, &self.spatial_indices));
                }
                self.mark_project_dirty();
                self.show_toast("Applied layer transform");
            }
            LayerTransformAction::Cancel => {
                let initials = self.layer_transform_dialog.initial_transforms.clone();
                for (i, tf) in initials {
                    if self
                        .board
                        .as_ref()
                        .and_then(|b| b.layers.get(i))
                        .is_some_and(|l| l.transform != tf)
                    {
                        self.bake_transform_for_layer(i, tf);
                    }
                }
                self.layer_transform_dialog.open = false;
            }
            LayerTransformAction::Reset => {
                let single_idx = self.layer_transform_dialog.target_layer_idx;
                let can_reload_from_disk = target_indices.len() == 1
                    && self.resolve_layer_source_path(single_idx).is_some()
                    && !self
                        .board
                        .as_ref()
                        .and_then(|b| b.layers.get(single_idx))
                        .is_some_and(|l| self.base_layer_snapshots.contains_key(&l.id));

                if can_reload_from_disk {
                    // Loaded from .gkproj with baked transform: reset transform to identity and reload from disk (§2.2)
                    if let Some(board_arc) = &mut self.board {
                        let board = Arc::make_mut(board_arc);
                        if let Some(l) = board.layers.get_mut(single_idx) {
                            l.transform = LayerTransform::default();
                        }
                    }
                    self.reload_single_layer(single_idx, ctx);
                } else {
                    for idx in target_indices {
                        self.bake_transform_for_layer(idx, LayerTransform::default());
                    }
                    if let Some(board_ref) = self.board.as_deref() {
                        self.preflight_report =
                            Some(pcb_drc::run_preflight(board_ref, &self.spatial_indices));
                    }
                }
                self.mark_project_dirty();
            }
        }
    }

    /// Start Two-Object Per-Layer Alignment (`Tools → Align Layer by Two Objects…`, §6.4).
    /// If a single feature is already selected, pre-locks it as the target on Layer B.
    pub(super) fn start_two_object_align(&mut self, use_current_selection_as_target: bool) {
        let mut target = None;
        if use_current_selection_as_target
            && let Some(board) = &self.board
            && let Some(&(li, pi)) = self.overlap_stack.get(self.overlap_index)
            && let Some(layer) = board.layers.get(li)
            && let Some(pt) = primitive_reference_point(layer, pi)
        {
            target = Some((li, pi, pt));
        }
        self.two_object_align = TwoObjectAlignState {
            active: true,
            target,
            source: None,
            preview_delta: None,
            pre_preview_transform: None,
        };
    }

    /// Handle a canvas pick while Two-Object Alignment mode is active (§6.4).
    pub(super) fn handle_two_object_align_pick(&mut self, layer_idx: usize, prim_idx: usize) {
        let Some(board) = &self.board else {
            return;
        };
        let Some(layer) = board.layers.get(layer_idx) else {
            return;
        };
        let Some(pt) = primitive_reference_point(layer, prim_idx) else {
            return;
        };

        if self.two_object_align.target.is_none() {
            self.two_object_align.target = Some((layer_idx, prim_idx, pt));
            self.show_toast(format!(
                "Target locked on '{}'. Now click matching feature on layer to align.",
                layer.name
            ));
        } else {
            // Revert any previous live preview first
            if let (Some((prev_li, _, _)), Some(prev_tf)) = (
                self.two_object_align.source,
                self.two_object_align.pre_preview_transform,
            ) {
                self.bake_transform_for_layer(prev_li, prev_tf);
            }
            let Some((_, _, target_pt)) = self.two_object_align.target else {
                return;
            };
            let delta = PointNm::new(
                target_pt.x.saturating_sub(pt.x),
                target_pt.y.saturating_sub(pt.y),
            );
            let orig_tf = self
                .board
                .as_ref()
                .and_then(|b| b.layers.get(layer_idx))
                .map(|l| l.transform)
                .unwrap_or_default();
            let mut preview_tf = orig_tf;
            preview_tf.translate_nm = PointNm::new(
                preview_tf.translate_nm.x.saturating_add(delta.x),
                preview_tf.translate_nm.y.saturating_add(delta.y),
            );
            self.two_object_align.source = Some((layer_idx, prim_idx, pt));
            self.two_object_align.preview_delta = Some(delta);
            self.two_object_align.pre_preview_transform = Some(orig_tf);
            self.bake_transform_for_layer(layer_idx, preview_tf);
        }
    }

    /// Handle Apply/Cancel actions from `show_two_object_align_bar` (§6.4).
    pub(super) fn handle_two_object_align_action(&mut self, action: TwoObjectAlignAction) {
        match action {
            TwoObjectAlignAction::ApplyToSourceLayer => {
                // Already baked as live preview on source layer!
                self.two_object_align = TwoObjectAlignState::default();
                if let Some(board_ref) = self.board.as_deref() {
                    self.preflight_report =
                        Some(pcb_drc::run_preflight(board_ref, &self.spatial_indices));
                }
                self.mark_project_dirty();
                self.show_toast("Aligned layer by two objects");
            }
            TwoObjectAlignAction::ApplyToAllVisible => {
                if let (Some((src_li, _, _)), Some(delta)) = (
                    self.two_object_align.source,
                    self.two_object_align.preview_delta,
                ) {
                    let tgt_li = self.two_object_align.target.map(|(t, _, _)| t);
                    let visible_others: Vec<usize> = self
                        .layer_displays
                        .iter()
                        .enumerate()
                        .filter_map(|(i, d)| {
                            (d.visible && i != src_li && Some(i) != tgt_li).then_some(i)
                        })
                        .collect();
                    for idx in visible_others {
                        let mut tf = self
                            .board
                            .as_ref()
                            .and_then(|b| b.layers.get(idx))
                            .map(|l| l.transform)
                            .unwrap_or_default();
                        tf.translate_nm = PointNm::new(
                            tf.translate_nm.x.saturating_add(delta.x),
                            tf.translate_nm.y.saturating_add(delta.y),
                        );
                        self.bake_transform_for_layer(idx, tf);
                    }
                    if let Some(board_ref) = self.board.as_deref() {
                        self.preflight_report =
                            Some(pcb_drc::run_preflight(board_ref, &self.spatial_indices));
                    }
                    self.mark_project_dirty();
                    self.show_toast("Aligned all visible layers");
                }
                self.two_object_align = TwoObjectAlignState::default();
            }
            TwoObjectAlignAction::Cancel => {
                if let (Some((src_li, _, _)), Some(orig_tf)) = (
                    self.two_object_align.source,
                    self.two_object_align.pre_preview_transform,
                ) {
                    self.bake_transform_for_layer(src_li, orig_tf);
                }
                self.two_object_align = TwoObjectAlignState::default();
            }
        }
    }
}

fn load_project_worker(
    project_path: PathBuf,
    project: GkProject,
) -> Result<CompletedProjectLoad, String> {
    let mut found_entries: Vec<(usize, PathBuf)> = Vec::new();
    let mut missing_files: Vec<MissingProjectFile> = Vec::new();

    for (idx, entry) in project.layers.iter().enumerate() {
        if let Some(resolved) = GkProject::resolve_layer_path(&project_path, &entry.path) {
            found_entries.push((idx, resolved));
        } else {
            missing_files.push(MissingProjectFile {
                recorded_path: entry.path.clone(),
                entry: entry.clone(),
            });
        }
    }

    let paths_to_stage: Vec<PathBuf> = found_entries.iter().map(|(_, p)| p.clone()).collect();
    let mut plan = if paths_to_stage.is_empty() {
        ImportPlan {
            board_name: project.board_name.clone(),
            ..ImportPlan::default()
        }
    } else {
        let mut staged = stage_paths(&paths_to_stage).map_err(|e| e.to_string())?;
        staged.board_name = project.board_name.clone();
        // Match staged files to project layer entries and apply saved role/polarity/format_override
        for (entry_idx, resolved_path) in &found_entries {
            let entry = &project.layers[*entry_idx];
            let fname = resolved_path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            if let Some(sf) = staged.files.iter_mut().find(|sf| {
                sf.relative_path == fname
                    || sf.relative_path == entry.path
                    || sf.relative_path.ends_with(&fname)
            }) {
                sf.include = true;
                sf.role = entry.role;
                sf.polarity = entry.file_polarity;
                sf.format_override = entry.format_override;
            }
        }
        staged
    };

    let mut board = if plan.files.iter().any(|f| f.include) {
        import_plan(&plan).map_err(|e| e.to_string())?
    } else {
        Board::new(&project.board_name)
    };
    board.name = project.board_name.clone();

    // Apply saved display settings & bake non-identity transforms, matching layers back to entries
    // while preserving split mixed-plating drill layers and saved .gkproj layer order.
    let mut used_entries = vec![false; found_entries.len()];
    let mut paired_layers: Vec<(usize, Layer, Option<PathBuf>)> =
        Vec::with_capacity(board.layers.len());
    let mut any_profile_transformed = false;

    for mut layer in board.layers.drain(..) {
        let match_pos = found_entries
            .iter()
            .enumerate()
            .find(|(fi, (ei, p))| {
                if used_entries[*fi] {
                    return false;
                }
                let entry = &project.layers[*ei];
                let fname = p
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let path_ok = layer.source_filename == fname
                    || layer.source_filename == entry.path
                    || layer.source_filename.ends_with(&fname);
                path_ok && layer.role == entry.role
            })
            .or_else(|| {
                found_entries.iter().enumerate().find(|(fi, (ei, p))| {
                    if used_entries[*fi] {
                        return false;
                    }
                    let entry = &project.layers[*ei];
                    let fname = p
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    layer.source_filename == fname
                        || layer.source_filename == entry.path
                        || layer.source_filename.ends_with(&fname)
                })
            })
            .map(|(fi, _)| fi);

        if let Some(fi) = match_pos {
            used_entries[fi] = true;
            let (entry_idx, abs_path) = &found_entries[fi];
            let entry = &project.layers[*entry_idx];
            layer.display = entry.layer_display();
            layer.file_polarity = entry.file_polarity;
            let tf = entry.layer_transform();
            if !tf.is_identity() {
                tf.bake_into_layer(&mut layer);
                layer.bbox = pcb_geom::compute_layer_bbox(&layer);
                if matches!(layer.role, LayerRole::Outline { .. } | LayerRole::Cutout) {
                    any_profile_transformed = true;
                }
            }
            paired_layers.push((*entry_idx, layer, Some(abs_path.clone())));
        } else {
            paired_layers.push((usize::MAX, layer, None));
        }
    }

    paired_layers.sort_by_key(|(ei, _, _)| *ei);
    let mut resolved_paths: Vec<Option<PathBuf>> = Vec::with_capacity(paired_layers.len());
    for (idx, (_, mut layer, abs_path)) in paired_layers.into_iter().enumerate() {
        layer.id = pcb_ir::LayerId(idx as u32);
        board.layers.push(layer);
        resolved_paths.push(abs_path);
    }

    if any_profile_transformed {
        rebuild_board_profile_from_layers(&mut board);
    }

    for missing in &missing_files {
        board.warnings.push(ParseWarning {
            file: missing.recorded_path.clone(),
            line: None,
            severity: WarningSeverity::Warning,
            category: WarningCategory::Config,
            message: format!(
                "Missing project file '{}' — use 'Locate Missing File...' to relink.",
                missing.recorded_path
            ),
            location_nm: None,
        });
    }

    board.recompute_bounds();
    let spatial_indices: Vec<LayerSpatialIndex> = board
        .layers
        .par_iter()
        .map(LayerSpatialIndex::from_layer)
        .collect();
    let netlist_index = board
        .netlist
        .as_ref()
        .map(NetlistSpatialIndex::from_netlist);
    let preflight_report = pcb_drc::run_preflight(&board, &spatial_indices);

    // Ensure plan.board_name stays in sync
    plan.board_name = board.name.clone();

    Ok(CompletedProjectLoad {
        project_path,
        project,
        board,
        plan,
        spatial_indices,
        netlist_index,
        preflight_report,
        resolved_paths,
        missing_files,
    })
}

fn parse_single_layer_from_disk(
    layer_index: usize,
    source_path: &Path,
    role: LayerRole,
    file_polarity: FilePolarity,
    display: LayerDisplay,
    format_override: Option<CoordinateFormat>,
    transform: LayerTransform,
) -> Result<CompletedLayerReload, String> {
    let mut plan = stage_paths(&[source_path.to_path_buf()]).map_err(|e| e.to_string())?;
    for sf in &mut plan.files {
        sf.include = true;
        sf.role = role;
        sf.polarity = file_polarity;
        sf.format_override = format_override;
    }
    let mut temp_board = import_plan(&plan).map_err(|e| e.to_string())?;
    let mut layer = if let Some(pos) = temp_board.layers.iter().position(|l| l.role == role) {
        temp_board.layers.remove(pos)
    } else {
        temp_board
            .layers
            .drain(..)
            .next()
            .ok_or_else(|| format!("No layer parsed from {}", source_path.display()))?
    };
    layer.role = role;
    layer.file_polarity = file_polarity;
    layer.display = display;

    let base_snapshot = if !transform.is_identity() {
        let mut snap = layer.clone();
        snap.transform = LayerTransform::default();
        transform.bake_into_layer(&mut layer);
        layer.bbox = pcb_geom::compute_layer_bbox(&layer);
        Some(snap)
    } else {
        None
    };

    let spatial_index = LayerSpatialIndex::from_layer(&layer);
    Ok(CompletedLayerReload {
        layer_index,
        layer,
        base_snapshot,
        spatial_index,
        source_path: source_path.to_path_buf(),
        warnings: temp_board.warnings,
    })
}

/// Rebuild `board.profile` from current `Outline` (and `Cutout`) layers in `board.layers`.
fn rebuild_board_profile_from_layers(board: &mut Board) {
    let mut scratch_warnings = Vec::new();
    let mut profile: Option<pcb_ir::BoardProfile> = None;
    for layer in &board.layers {
        if matches!(layer.role, LayerRole::Outline { .. })
            && let Some(p) =
                pcb_import::profile::reconstruct_board_profile(layer, &mut scratch_warnings)
        {
            match &mut profile {
                None => profile = Some(p),
                Some(existing) => {
                    existing.cutouts.extend(p.cutouts);
                }
            }
        }
    }
    if let Some(ref mut p) = profile {
        for layer in &board.layers {
            if layer.role == LayerRole::Cutout
                && let Some(cp) =
                    pcb_import::profile::reconstruct_board_profile(layer, &mut scratch_warnings)
            {
                p.cutouts.push(cp.outer);
                p.cutouts.extend(cp.cutouts);
            }
        }
    }
    board.profile = profile;
}
