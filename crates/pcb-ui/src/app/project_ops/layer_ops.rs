//! Single-layer reload, unload, transform baking, and two-object alignment.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{self, TryRecvError};

use pcb_geom::{LayerSpatialIndex, primitive_reference_point};
use pcb_ir::{LayerRole, LayerTransform, PointNm};

use crate::panels::{
    LayerTransformAction, LayerTransformDialogState, TransformScope, TwoObjectAlignAction,
    TwoObjectAlignState,
};
use crate::project::GkProject;

use super::GerberKitApp;

use super::worker::{is_zip_path, parse_single_layer_from_disk, rebuild_board_profile_from_layers};

impl GerberKitApp {
    /// Resolve the on-disk path for `board.layers[layer_idx]`, if available (loose files only).
    pub(in crate::app) fn resolve_layer_source_path(&self, layer_idx: usize) -> Option<PathBuf> {
        if let Some(Some(p)) = self.layer_source_paths.get(layer_idx)
            && p.is_file()
            && !is_zip_path(p)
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
    pub(in crate::app) fn locate_missing_project_file(
        &mut self,
        missing_idx: usize,
        ctx: egui::Context,
    ) {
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
    pub(in crate::app) fn toggle_layer_inverted(&mut self, layer_idx: usize) {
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
    pub(in crate::app) fn apply_inline_drill_format(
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
    pub(in crate::app) fn reload_single_layer(&mut self, layer_idx: usize, ctx: egui::Context) {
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

    pub(in crate::app) fn poll_pending_layer_reload(&mut self) {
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
                        crate::app::spatial_indices_mut(&mut self.spatial_indices, &board.layers)
                            [done.layer_index] = done.spatial_index;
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
                    self.mark_drc_stale();
                    self.show_toast(format!("Reloaded '{name}' and re-ran Pre-Flight"));
                } else {
                    // Appended from "Locate Missing File..."
                    let new_id = pcb_ir::LayerId(board.layers.len() as u32);
                    let mut new_layer = done.layer;
                    new_layer.id = new_id;
                    let is_comp = matches!(new_layer.role, LayerRole::Component { .. });
                    let disp = new_layer.display;
                    let name = new_layer.name.clone();
                    board.layers.push(new_layer);
                    if is_comp {
                        self.component_refdes_visible.insert(new_id);
                    }
                    board.recompute_bounds();
                    self.layer_displays.push(disp);
                    self.pre_realistic_visibility.clear();
                    self.layer_revs.push(1);
                    crate::app::spatial_indices_mut(&mut self.spatial_indices, &board.layers)
                        .push(done.spatial_index);
                    self.expanded_layers.push(false);
                    self.layer_source_paths.push(Some(done.source_path));
                    self.board_gen = self.board_gen.wrapping_add(1);
                    self.cached_stats_key = None;
                    self.mark_drc_stale();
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
    pub(in crate::app) fn request_unload_layer(&mut self, layer_idx: usize) {
        if self.project_dirty {
            self.pending_unload_layer = Some(layer_idx);
        } else {
            self.unload_layer_now(layer_idx);
        }
    }

    /// Immediately remove a layer from the active board and rebuild GPU/bounds/stats (§6.3).
    pub(in crate::app) fn unload_layer_now(&mut self, layer_idx: usize) {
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
            if !self.excluded_files.contains(&removed.source_filename) {
                self.excluded_files.push(removed.source_filename.clone());
            }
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
            self.pre_realistic_visibility.clear();
        }
        if layer_idx < self.layer_revs.len() {
            self.layer_revs.remove(layer_idx);
        }
        if layer_idx < self.spatial_indices.len() {
            crate::app::spatial_indices_mut(&mut self.spatial_indices, &board.layers)
                .remove(layer_idx);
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
        }
        self.mark_drc_stale();
        self.mark_project_dirty();
        self.show_toast(format!("Unloaded layer '{}'", removed.name));
    }

    /// Open the Per-Layer Transform dialog for `layer_idx` (§6.2).
    pub(in crate::app) fn open_layer_transform_dialog(&mut self, layer_idx: usize) {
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
    pub(in crate::app) fn bake_transform_for_layer(
        &mut self,
        layer_idx: usize,
        new_tf: LayerTransform,
    ) {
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
            crate::app::spatial_indices_mut(&mut self.spatial_indices, &board.layers)[layer_idx] =
                new_spatial;
        }
        if layer_idx < self.layer_revs.len() {
            self.layer_revs[layer_idx] = self.layer_revs[layer_idx].wrapping_add(1);
        }
        self.cached_stats_key = None;
    }

    /// Handle actions emitted by `show_layer_transform_dialog` (§6.2).
    pub(in crate::app) fn handle_layer_transform_action(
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
                self.mark_drc_stale();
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
                self.mark_drc_stale();
                self.mark_project_dirty();
            }
        }
    }

    /// Start Two-Object Per-Layer Alignment (`Tools → Align Layer by Two Objects…`, §6.4).
    /// If a single feature is already selected, pre-locks it as the target on Layer B.
    pub(in crate::app) fn start_two_object_align(&mut self, use_current_selection_as_target: bool) {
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
    pub(in crate::app) fn handle_two_object_align_pick(
        &mut self,
        layer_idx: usize,
        prim_idx: usize,
    ) {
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
    pub(in crate::app) fn handle_two_object_align_action(&mut self, action: TwoObjectAlignAction) {
        match action {
            TwoObjectAlignAction::ApplyToSourceLayer => {
                // Already baked as live preview on source layer!
                self.two_object_align = TwoObjectAlignState::default();
                if let Some(board_ref) = self.board.as_deref() {
                    self.preflight_report =
                        Some(pcb_drc::run_preflight(board_ref, &self.spatial_indices));
                }
                self.mark_drc_stale();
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
                    self.mark_drc_stale();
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

    /// Pick the default drill layer target for menu actions: active layer if it is a drill layer,
    /// otherwise the first plated drill layer, otherwise the first drill layer on the board.
    pub(in crate::app) fn default_drill_layer_idx(&self) -> Option<usize> {
        let board = self.board.as_deref()?;
        self.active_layer_idx
            .filter(|&i| {
                board
                    .layers
                    .get(i)
                    .is_some_and(|l| matches!(l.role, LayerRole::Drill { .. }))
            })
            .or_else(|| {
                board
                    .layers
                    .iter()
                    .position(|l| matches!(l.role, LayerRole::Drill { plated: true, .. }))
            })
            .or_else(|| {
                board
                    .layers
                    .iter()
                    .position(|l| matches!(l.role, LayerRole::Drill { .. }))
            })
    }

    /// Automatically translate a drill layer (and any PTH/NPTH sibling split from the same
    /// source file) so its drill hits align with flashed copper pads.
    pub(in crate::app) fn auto_align_drill_layer(&mut self, layer_idx: usize) {
        if self.two_object_align.active {
            self.handle_two_object_align_action(TwoObjectAlignAction::Cancel);
        }
        let Some(board_arc) = self.board.as_ref() else {
            return;
        };
        let Some(target) = board_arc.layers.get(layer_idx) else {
            return;
        };
        if !matches!(target.role, LayerRole::Drill { .. }) {
            self.show_toast("Auto-Align Drill requires a drill layer");
            return;
        }

        // Pair sibling layers split from the same source drill file (e.g. PTH + NPTH).
        let source_file = target.source_filename.clone();
        let target_name = target.name.clone();
        let sibling_indices: Vec<usize> = if !source_file.is_empty() {
            board_arc
                .layers
                .iter()
                .enumerate()
                .filter_map(|(i, l)| {
                    (matches!(l.role, LayerRole::Drill { .. }) && l.source_filename == source_file)
                        .then_some(i)
                })
                .collect()
        } else {
            vec![layer_idx]
        };

        let Some(res) = pcb_geom::auto_align_drill_to_copper(board_arc, &sibling_indices) else {
            self.show_toast(
                "No confident drill-to-copper offset found (layer may already be aligned or have a scale mismatch)",
            );
            return;
        };

        for &idx in &sibling_indices {
            let mut tf = self
                .board
                .as_ref()
                .and_then(|b| b.layers.get(idx))
                .map(|l| l.transform)
                .unwrap_or_default();
            tf.translate_nm = PointNm::new(
                tf.translate_nm.x.saturating_add(res.delta_nm.x),
                tf.translate_nm.y.saturating_add(res.delta_nm.y),
            );
            self.bake_transform_for_layer(idx, tf);
        }

        if let Some(board_ref) = self.board.as_deref() {
            self.preflight_report = Some(pcb_drc::run_preflight(board_ref, &self.spatial_indices));
        }
        self.mark_drc_stale();
        self.mark_project_dirty();

        let delta_str = self.config.units.format_point(res.delta_nm);
        if sibling_indices.len() > 1 {
            self.show_toast(format!(
                "Auto-aligned {} drill layers by {delta_str} ({}/{} hits matched)",
                sibling_indices.len(),
                res.matched_hits,
                res.total_hits
            ));
        } else {
            self.show_toast(format!(
                "Auto-aligned '{target_name}' by {delta_str} ({}/{} hits matched)",
                res.matched_hits, res.total_hits
            ));
        }
    }
}
