//! Background board import, staging, reloading, stackup editing, and layer view actions.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{self, TryRecvError};

use pcb_geom::{LayerSpatialIndex, NetlistSpatialIndex};
use pcb_import::{
    AdvisorLevel, DetectionSource, FormatOrigin, FormatSource, ImportAdvisorNote, ImportMode,
    ImportPlan, import_plan, merge_board, stage_paths,
};
use pcb_ir::{LayerDisplay, LayerRole, ParseWarning, WarningCategory, WarningSeverity};
use rayon::prelude::*;

use crate::diff_mode::DiffSessionState;
use crate::import_dialog::FormatPopoverKind;
use crate::panels::{LayerPanelAction, apply_layer_preset};
use crate::viewport::clear_viewport_overlay_caches;

use super::{CompletedImport, GerberKitApp, LeftTab};

impl GerberKitApp {
    pub(super) fn open_import_dialog(&mut self) {
        self.import_dialog.open_empty(self.board.as_deref());
    }

    pub(super) fn open_stackup_editor(
        &mut self,
        focus_file: Option<&str>,
        open_format_popover: Option<FormatPopoverKind>,
    ) {
        if let Some(plan) = &self.active_plan {
            self.import_dialog.open_edit_loaded_board(
                plan,
                &self.last_import_paths,
                focus_file,
                open_format_popover,
            );
        } else {
            self.show_toast("No active import plan available for stackup editing");
        }
    }

    pub(super) fn open_diff_import_dialog(&mut self) {
        self.import_dialog.open_for_diff(self.board.as_deref());
    }

    pub(super) fn open_append_import_dialog(&mut self) {
        self.import_dialog.open_for_append(self.board.as_deref());
    }

    pub(super) fn stage_import_paths(&mut self, paths: &[PathBuf]) {
        if paths.is_empty() {
            return;
        }
        if self.import_dialog.open {
            self.import_dialog.add_paths(paths, self.board.as_deref());
        } else {
            self.import_dialog
                .stage_fresh(paths, self.board.as_deref(), None);
        }
    }

    pub(super) fn start_background_import(
        &mut self,
        mut plan: ImportPlan,
        mode: ImportMode,
        source_paths: Vec<PathBuf>,
        is_edit_loaded: bool,
        ctx: egui::Context,
    ) {
        let board_name = plan.board_name.clone();
        let (tx, rx) = mpsc::channel();
        self.pending_import = Some(rx);
        self.pending_import_name = Some(board_name);
        self.pending_import_paths = source_paths;

        std::thread::spawn(move || {
            let result = import_plan(&plan).map_err(|e| e.to_string()).map(|board| {
                // Sync any parse-time format resolutions (e.g. Excellon Auto-fit against Gerber
                // board size) and parse-time workarounds back into the plan for Edit Stackup & Formats.
                for sf in &mut plan.files {
                    if !sf.include || sf.format_override.is_some() {
                        continue;
                    }
                    if let Some((fmt, origin)) = board
                        .layers
                        .iter()
                        .find(|l| l.source_filename == sf.relative_path)
                        .and_then(|l| l.source_format)
                    {
                        sf.detected_format = Some(fmt);
                        if origin == FormatOrigin::AutoBBox {
                            let detail = format!(
                                "No format header in file — auto-matched coordinate scale ({}) against Gerber board size",
                                fmt.unambiguous_label(pcb_ir::FormatDialect::Excellon)
                            );
                            sf.detected_format_source = Some(FormatSource::AutoBBox);
                            sf.detected_format_detail = Some(detail.clone());
                            // Update any pending Auto-fit advisor note for this file
                            if let Some(note) = plan.advisor_notes.iter_mut().find(|n| {
                                n.file.as_deref() == Some(sf.relative_path.as_str())
                                    && n.title.contains("Auto-fit")
                            }) {
                                note.detail = detail;
                            }
                        }
                    }
                }
                // Surface parse-time workarounds (implicit M00 tools, undefined tool fallback,
                // IPC-356 fallback profile) in the Advisor without duplicating notes across re-edits.
                for w in &board.warnings {
                    let note = if w.category == WarningCategory::ImplicitDrillTools {
                        Some(ImportAdvisorNote {
                            level: AdvisorLevel::Attention,
                            title: "Comment-only drill tools (implicit M00 stepping)".into(),
                            file: Some(w.file.clone()),
                            detail: w.message.clone(),
                            affected_file_indices: Vec::new(),
                        })
                    } else if w.message.contains("using 0.50 mm fallback") {
                        Some(ImportAdvisorNote {
                            level: AdvisorLevel::Attention,
                            title: "Undefined drill tool diameter (0.50 mm fallback)".into(),
                            file: Some(w.file.clone()),
                            detail: w.message.clone(),
                            affected_file_indices: Vec::new(),
                        })
                    } else if w.message.contains("IPC-D-356 389 BOARD_EDGE") {
                        Some(ImportAdvisorNote {
                            level: AdvisorLevel::Info,
                            title: "Reconstructed board outline from IPC-D-356".into(),
                            file: Some(w.file.clone()),
                            detail: w.message.clone(),
                            affected_file_indices: Vec::new(),
                        })
                    } else {
                        None
                    };
                    if let Some(n) = note
                        && !plan
                            .advisor_notes
                            .iter()
                            .any(|existing| existing.title == n.title && existing.file == n.file)
                    {
                        plan.advisor_notes.push(n);
                    }
                }
                pcb_import::refresh_advisor_file_indices(&mut plan);
                // Build per-layer spatial R-trees in parallel via rayon off the UI thread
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
                    plan,
                    spatial_indices,
                    netlist_index,
                    mode,
                    is_edit_loaded,
                    diff_links,
                    preflight_report,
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

                // When editing the loaded board's stackup/formats, preserve per-layer display
                // settings (color, opacity, visibility, render_mask_film) for unchanged roles.
                if done.is_edit_loaded
                    && let Some(prev_board) = &self.board
                {
                    let prev_displays: HashMap<(&str, &str, LayerRole), LayerDisplay> = prev_board
                        .layers
                        .iter()
                        .zip(self.layer_displays.iter().copied())
                        .map(|(l, disp)| {
                            ((l.source_filename.as_str(), l.name.as_str(), l.role), disp)
                        })
                        .collect();
                    for layer in &mut done.board.layers {
                        if let Some(&saved) = prev_displays.get(&(
                            layer.source_filename.as_str(),
                            layer.name.as_str(),
                            layer.role,
                        )) {
                            layer.display = saved;
                        }
                    }
                }

                let board_label = done.board.name.clone();
                if done.mode == ImportMode::Diff
                    && !done.is_edit_loaded
                    && let Some(board_old) = &self.board
                {
                    if let Some(prev) = &mut self.diff_session {
                        prev.cancel_worker();
                    }
                    self.diff_board_gen = self.diff_board_gen.wrapping_add(1).max(1);
                    let mut session = DiffSessionState::new_with_options(
                        board_old,
                        Arc::new(done.board),
                        self.diff_board_gen,
                        done.spatial_indices,
                        imported_paths,
                        pcb_diff::AlignmentOffset::ZERO,
                        done.diff_links,
                        ctx.clone(),
                    );
                    session.style.palette = self.config.appearance.diff_palette.to_diff_palette();
                    session.style.unchanged_opacity = self
                        .config
                        .appearance
                        .diff_unchanged_opacity
                        .clamp(0.05, 0.85);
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
                    self.mark_project_dirty();
                    self.show_toast(format!(
                        "Diff started vs \"{board_label}\" ({linked_n} linked pairs)"
                    ));
                } else if done.is_edit_loaded
                    || done.mode == ImportMode::Replace
                    || self.board.is_none()
                {
                    if !done.is_edit_loaded && self.board.is_some() {
                        self.flush_autosave_sync();
                    }
                    if let Some(prev) = &mut self.diff_session {
                        prev.cancel_worker();
                    }
                    self.diff_session = None;
                    if self.render_mode == pcb_render::RenderMode::Diff {
                        self.render_mode = pcb_render::RenderMode::CamXRay;
                    }
                    let mut layer_displays: Vec<LayerDisplay> =
                        done.board.layers.iter().map(|l| l.display).collect();
                    if !done.is_edit_loaded {
                        Self::apply_default_load_preset(
                            &done.board,
                            &mut layer_displays,
                            self.config.appearance.default_load_preset,
                        );
                    }
                    let n = done.board.layers.len();
                    self.board = Some(Arc::new(done.board));
                    if !done.is_edit_loaded {
                        self.project_path = None;
                        self.project_dirty = false;
                        self.session.clear_autosave_state();
                        self.missing_project_files.clear();
                        self.layer_source_paths.clear();
                        self.excluded_files = done
                            .plan
                            .files
                            .iter()
                            .filter(|sf| !sf.include)
                            .map(|sf| sf.relative_path.clone())
                            .collect();
                    }
                    self.active_plan = Some(Arc::new(done.plan));
                    clear_viewport_overlay_caches();
                    self.board_gen = self.board_gen.wrapping_add(1);
                    self.layer_revs = vec![1; n];
                    self.layer_displays = layer_displays;
                    self.spatial_indices = Arc::new(done.spatial_indices);
                    self.netlist_index = done.netlist_index;
                    self.preflight_report = Some(done.preflight_report);
                    self.preflight_banner_dismissed_gen = None;
                    self.preflight_banner_elapsed_secs = 0.0;
                    self.preflight_selected_row = None;
                    self.selected_net = None;
                    self.expanded_layers = vec![false; n];
                    if !done.is_edit_loaded {
                        self.collapsed_layer_groups.clear();
                    }
                    self.solo_layer = None;
                    self.pre_solo_visibility.clear();
                    self.pre_realistic_visibility.clear();
                    self.sync_component_refdes_defaults();
                    self.clear_selection_and_tools();
                    if done.is_edit_loaded {
                        if !imported_paths.is_empty() {
                            self.last_import_paths = imported_paths;
                        }
                        self.mark_drc_stale();
                        self.mark_project_dirty();
                        self.show_toast("Applied stackup & format changes");
                    } else {
                        self.clear_drc_state();
                        self.needs_fit_on_next_frame = true;
                        if !imported_paths.is_empty() {
                            self.last_import_paths = imported_paths;
                            self.auto_load_board_waivers(None);
                            self.schedule_autosave_on_import(ctx.clone());
                        } else {
                            self.reset_drc_waivers();
                        }
                    }
                } else if let Some(board_arc) = &mut self.board {
                    // Incremental Append or OverwriteMatching: preserve camera, colors, and visibility.
                    let board = Arc::make_mut(board_arc);
                    let existing_len = board.layers.len();
                    let report = merge_board(board, done.board, done.mode);

                    // Merge incoming staged files into `active_plan` so Edit Stackup stays in sync
                    if let Some(plan_arc) = &mut self.active_plan {
                        let active = Arc::make_mut(plan_arc);
                        if done.plan.companion.art_param.is_some() {
                            active.companion.art_param = done.plan.companion.art_param;
                        }
                        if done.plan.companion.nc_param.is_some() {
                            active.companion.nc_param = done.plan.companion.nc_param;
                        }
                        active
                            .companion
                            .drill_tools
                            .extend(done.plan.companion.drill_tools);
                        active
                            .companion
                            .rout_tools
                            .extend(done.plan.companion.rout_tools);
                        for sf in done.plan.files {
                            if done.mode == ImportMode::OverwriteMatching
                                && let Some(existing) = active
                                    .files
                                    .iter_mut()
                                    .find(|e| e.relative_path == sf.relative_path)
                            {
                                *existing = sf;
                            } else {
                                active.files.push(sf);
                            }
                        }
                    } else {
                        self.active_plan = Some(Arc::new(done.plan));
                    }

                    // Reuse worker-built spatial indices aligned by incoming_destinations
                    let spatial_indices =
                        super::spatial_indices_mut(&mut self.spatial_indices, &board.layers);
                    for (dest_idx, si) in report
                        .incoming_destinations
                        .iter()
                        .copied()
                        .zip(done.spatial_indices)
                    {
                        if dest_idx < existing_len {
                            if let Some(slot) = spatial_indices.get_mut(dest_idx) {
                                *slot = si;
                            }
                            if let Some(rev) = self.layer_revs.get_mut(dest_idx) {
                                *rev = rev.wrapping_add(1);
                            }
                        } else if let Some(layer) = board.layers.get(dest_idx) {
                            spatial_indices.push(si);
                            self.layer_displays.push(layer.display);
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
                    self.preflight_report =
                        Some(pcb_drc::run_preflight(board, &self.spatial_indices));
                    self.preflight_banner_dismissed_gen = None;
                    self.preflight_banner_elapsed_secs = 0.0;
                    self.preflight_selected_row = None;
                    if !report.overwritten_indices.is_empty() {
                        self.clear_selection_and_tools();
                    }
                    self.selected_net = None;
                    self.solo_layer = None;
                    self.pre_solo_visibility.clear();
                    self.pre_realistic_visibility.clear();
                    self.sync_component_refdes_defaults();
                    for p in imported_paths {
                        if !self.last_import_paths.contains(&p) {
                            self.last_import_paths.push(p);
                        }
                    }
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

    pub(super) fn reload_board(&mut self, ctx: egui::Context) {
        if self.last_import_paths.is_empty() || self.pending_import.is_some() {
            return;
        }
        let paths = self.last_import_paths.clone();
        match stage_paths(&paths) {
            Ok(mut plan) => {
                // Carry forward user overrides & custom order from `active_plan` matched by relative_path
                if let Some(prev) = &self.active_plan {
                    let prev_by_path: HashMap<&str, (usize, &pcb_import::StagedFile)> = prev
                        .files
                        .iter()
                        .enumerate()
                        .map(|(i, f)| (f.relative_path.as_str(), (i, f)))
                        .collect();
                    for f in &mut plan.files {
                        if let Some(&(_, pf)) = prev_by_path.get(f.relative_path.as_str()) {
                            f.include = pf.include;
                            if pf.format_override.is_some() {
                                f.format_override = pf.format_override;
                            }
                            if pf.detection_source == DetectionSource::UserOverride {
                                f.role = pf.role;
                                f.polarity = pf.polarity;
                                f.ipc356_units_override = pf.ipc356_units_override;
                                f.detection_source = pf.detection_source;
                            }
                        }
                    }
                    plan.files.sort_by_key(|f| {
                        prev_by_path
                            .get(f.relative_path.as_str())
                            .map_or(usize::MAX, |&(idx, _)| idx)
                    });
                }
                self.start_background_import(plan, ImportMode::Replace, paths, false, ctx);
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

    pub(super) fn apply_layer_actions(
        &mut self,
        actions: Vec<LayerPanelAction>,
        ctx: &egui::Context,
    ) {
        for action in actions {
            match action {
                LayerPanelAction::SetActive(idx) => {
                    self.active_layer_idx = Some(idx);
                }
                LayerPanelAction::DisplayChanged => {
                    self.mark_project_dirty();
                }
                LayerPanelAction::RefdesConfigChanged => {
                    let _ = self.config.save();
                }
                LayerPanelAction::BoardProfileVisibilityToggled => {
                    self.config.show_board_profile = self.show_board_profile;
                    let _ = self.config.save();
                    self.mark_project_dirty();
                }
                LayerPanelAction::EditBoardProfile => {
                    self.enter_define_outline_mode();
                }
                LayerPanelAction::VisibilityToggled => {
                    self.solo_layer = None;
                    self.pre_solo_visibility.clear();
                    self.mark_project_dirty();
                }
                LayerPanelAction::ExitSolo => {
                    self.exit_solo_mode();
                }
                LayerPanelAction::Transform(idx) => {
                    self.open_layer_transform_dialog(idx);
                }
                LayerPanelAction::ToggleInvert(idx) => {
                    self.toggle_layer_inverted(idx);
                }
                LayerPanelAction::Reload(idx) => {
                    self.reload_single_layer(idx, ctx.clone());
                }
                LayerPanelAction::Unload(idx) => {
                    self.request_unload_layer(idx);
                }
                LayerPanelAction::Solo(idx) => {
                    self.active_layer_idx = Some(idx);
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
                    self.mark_project_dirty();
                }
                LayerPanelAction::SoloAdjacent(idx) => {
                    self.active_layer_idx = Some(idx);
                    if self.solo_layer.is_none() {
                        self.pre_solo_visibility =
                            self.layer_displays.iter().map(|d| d.visible).collect();
                    }
                    let layers_ref = self.board.as_deref().map(|b| b.layers.as_slice());
                    for (i, disp) in self.layer_displays.iter_mut().enumerate() {
                        let is_neighbor = i == idx || (idx > 0 && i == idx - 1) || i == idx + 1;
                        let is_drill = layers_ref
                            .and_then(|ls| ls.get(i))
                            .is_some_and(|l| matches!(l.role, LayerRole::Drill { .. }));
                        disp.visible = is_neighbor || is_drill;
                    }
                    self.solo_layer = Some(idx);
                    self.mark_project_dirty();
                }
                LayerPanelAction::Preset(preset) => {
                    self.solo_layer = None;
                    self.pre_solo_visibility.clear();
                    if let Some(board) = &self.board {
                        apply_layer_preset(board, &mut self.layer_displays, preset);
                    }
                    self.mark_project_dirty();
                }
            }
        }
    }
}
