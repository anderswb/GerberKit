//! Background DRC worker orchestration and `GerberKitApp` DRC operations.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;

use pcb_drc::{
    DEFAULT_WAIVER_FILENAME, DrcError, DrcReport, DrcRuleDeck, DrcViolation, DrcWaiverEntry,
    DrcWaiverFile, ExtractionConfig, apply_waivers, builtin_presets, discover_presets,
    extract_physical_netlist, load_waiver_file, run_drc, save_waiver_file,
};
use pcb_ir::{BBoxNm, Board, LayerDisplay, PhysicalNetlist};
use pcb_render::RenderMode;

use crate::config::UserConfig;
use crate::panels::{ActiveSelection, DrcUiAction, LayerGroup};
use crate::project::GkProject;

use super::{GerberKitApp, LeftTab};

/// Live progress snapshot reported by the background DRC thread.
#[derive(Debug, Clone, Default)]
pub(crate) struct DrcRunProgress {
    pub(crate) stage: String,
    pub(crate) completed: usize,
    pub(crate) total: usize,
}

/// Outcome returned when a background DRC worker job finishes.
type DrcWorkerOutcome = Result<Box<(DrcReport, Option<PhysicalNetlist>)>, String>;

/// Messages sent from the background DRC worker to the UI thread.
pub(crate) enum DrcWorkerEvent {
    Progress(DrcRunProgress),
    Finished(DrcWorkerOutcome),
}

/// Active background DRC run handle stored on [`GerberKitApp`].
pub(crate) struct DrcRunState {
    rx: Receiver<DrcWorkerEvent>,
    cancel: Arc<AtomicBool>,
    pub(crate) progress: DrcRunProgress,
}

/// Resolve a preset ID to `(resolved_id, display_name, rule_deck)`.
///
/// Uses `discover_presets` when the user presets directory exists, otherwise falls back to
/// `builtin_presets()`. Unknown IDs fall back cleanly to `"default"`.
pub(super) fn resolve_drc_preset_tuple(preset_id: &str) -> (String, String, DrcRuleDeck) {
    let presets = match UserConfig::drc_presets_dir() {
        Some(dir) if dir.exists() => {
            let (discovered, _) = discover_presets(&dir);
            if discovered.is_empty() {
                builtin_presets()
            } else {
                discovered
            }
        }
        _ => builtin_presets(),
    };
    let chosen = presets
        .iter()
        .find(|p| p.meta.id.eq_ignore_ascii_case(preset_id))
        .or_else(|| presets.iter().find(|p| p.meta.id == "default"))
        .or_else(|| presets.first());
    match chosen {
        Some(p) => (p.meta.id.clone(), p.meta.name.clone(), p.deck.clone()),
        None => (
            "default".to_owned(),
            "Default (Standard Fab)".to_owned(),
            DrcRuleDeck::default(),
        ),
    }
}

/// Discover an existing `pcb-drc-waivers.toml` file for the active board/project:
/// 1. Explicit `recorded_waivers` path from `.gkproj` (resolved relative to `project_path`),
/// 2. Sibling `pcb-drc-waivers.toml` next to `project_path` (when a user `.gkproj` is active),
/// 3. Sibling `pcb-drc-waivers.toml` inside an imported directory or next to an imported `.zip`/CAM file.
#[must_use]
pub(crate) fn discover_board_waiver_path(
    project_path: Option<&Path>,
    recorded_waivers: Option<&str>,
    import_paths: &[PathBuf],
) -> Option<PathBuf> {
    if let Some(raw) = recorded_waivers.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(proj) = project_path
            && let Some(resolved) = GkProject::resolve_layer_path(proj, raw)
        {
            return Some(resolved);
        }
        let direct = PathBuf::from(raw);
        if direct.is_file() {
            return Some(direct);
        }
    }

    if let Some(proj) = project_path
        && let Some(dir) = proj.parent()
    {
        let candidate = dir.join(DEFAULT_WAIVER_FILENAME);
        if candidate.is_file() {
            return Some(candidate);
        }
    }

    for src in import_paths {
        if src.is_dir() {
            let candidate = src.join(DEFAULT_WAIVER_FILENAME);
            if candidate.is_file() {
                return Some(candidate);
            }
        } else if let Some(parent) = src.parent() {
            let candidate = parent.join(DEFAULT_WAIVER_FILENAME);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    None
}

/// Suggest the default target path for saving `pcb-drc-waivers.toml` alongside `.gkproj` or the board folder.
#[must_use]
pub(crate) fn default_waiver_save_path(
    project_path: Option<&Path>,
    current_waivers_path: Option<&Path>,
    import_paths: &[PathBuf],
) -> Option<PathBuf> {
    if let Some(existing) = current_waivers_path {
        return Some(existing.to_path_buf());
    }
    if let Some(proj) = project_path
        && let Some(dir) = proj.parent()
    {
        return Some(dir.join(DEFAULT_WAIVER_FILENAME));
    }
    for src in import_paths {
        if src.is_dir() {
            return Some(src.join(DEFAULT_WAIVER_FILENAME));
        }
        if let Some(parent) = src.parent()
            && !parent.as_os_str().is_empty()
        {
            return Some(parent.join(DEFAULT_WAIVER_FILENAME));
        }
    }
    None
}

/// Collect distinct valid layer indices (`< board.layers.len()`) referenced by a [`DrcViolation`]
/// (`v.layer_idx` plus `v.affected_features`) in deterministic ascending order.
#[must_use]
pub(crate) fn applicable_layers_for_violation(board: &Board, v: &DrcViolation) -> Vec<usize> {
    let layer_count = board.layers.len();
    let mut layers = Vec::with_capacity(1 + v.affected_features.len());
    if let Some(li) = v.layer_idx
        && li < layer_count
    {
        layers.push(li);
    }
    for &(li, _) in &v.affected_features {
        if li < layer_count {
            layers.push(li);
        }
    }
    layers.sort_unstable();
    layers.dedup();
    layers
}

/// Isolate per-layer display visibility to only the valid indices in `applicable`, clearing any
/// active single-layer solo state (`solo_layer` and `pre_solo_visibility`).
///
/// Returns `true` if at least one valid layer index in `0..layer_displays.len()` matched; returns
/// `false` without mutating visibility or solo state when no valid indices apply.
pub(crate) fn isolate_layer_visibility(
    layer_displays: &mut [LayerDisplay],
    solo_layer: &mut Option<usize>,
    pre_solo_visibility: &mut Vec<bool>,
    applicable: &[usize],
) -> bool {
    let has_valid = applicable.iter().any(|&idx| idx < layer_displays.len());
    if !has_valid {
        return false;
    }
    for (idx, disp) in layer_displays.iter_mut().enumerate() {
        disp.visible = applicable.contains(&idx);
    }
    *solo_layer = None;
    pre_solo_visibility.clear();
    true
}

/// Toggle waiver state for `report.violations[violation_idx]` inside `waivers` and re-apply
/// `apply_waivers(report, waivers)`. Returns `Some(now_waived)` if `violation_idx` was valid.
pub(crate) fn toggle_violation_waiver_in_file(
    waivers: &mut DrcWaiverFile,
    report: &mut DrcReport,
    violation_idx: usize,
) -> Option<bool> {
    let target = report.violations.get(violation_idx)?.clone();
    if target.waived {
        waivers.waivers.retain(|entry| !entry.matches(&target));
    } else if !waivers.waivers.iter().any(|entry| entry.matches(&target)) {
        waivers.waivers.push(DrcWaiverEntry::from_violation(
            &target,
            "Waived in GerberKit",
        ));
    }
    apply_waivers(report, waivers);
    report.violations.get(violation_idx).map(|v| v.waived)
}

impl GerberKitApp {
    /// Resolve `preset_id` to `(display_name, rule_deck)` using user + built-in presets.
    pub(super) fn resolve_drc_preset(&self, preset_id: &str) -> (String, DrcRuleDeck) {
        let (_id, name, deck) = resolve_drc_preset_tuple(preset_id);
        (name, deck)
    }

    /// Open the DRC Rules & Presets tool window for the currently active preset and deck.
    pub(super) fn open_drc_dialog(&mut self) {
        let presets_dir = UserConfig::drc_presets_dir();
        self.drc_dialog
            .open(presets_dir.as_deref(), &self.drc_preset_id, &self.drc_deck);
    }

    /// Launch a non-blocking geometric DRC run on a background thread.
    pub(super) fn start_drc_run(&mut self) {
        let Some(board) = self.board.clone() else {
            self.show_toast("Load a board before running DRC");
            return;
        };

        // Cancel any in-flight run first so only the latest job updates the report.
        self.cancel_drc_run();

        let existing_netlist = self.physical_nets.netlist.clone();
        let deck = self.drc_deck.clone();
        let preset_name = self.drc_preset_name.clone();
        let touch_tol_nm =
            (self.config.netlist.touch_tolerance_um.max(0.0) * 1000.0).round() as i64;

        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_worker = Arc::clone(&cancel);
        let (tx, rx) = mpsc::channel();

        let initial_stage = if deck.options.same_net_filtering && existing_netlist.is_none() {
            "Extracting physical nets…"
        } else {
            "Preparing DRC geometry…"
        };
        self.drc_run = Some(DrcRunState {
            rx,
            cancel,
            progress: DrcRunProgress {
                stage: initial_stage.to_owned(),
                completed: 0,
                total: 0,
            },
        });

        thread::spawn(move || {
            let mut newly_extracted: Option<PhysicalNetlist> = None;

            if deck.options.same_net_filtering && existing_netlist.is_none() {
                let _ = tx.send(DrcWorkerEvent::Progress(DrcRunProgress {
                    stage: "Extracting physical nets…".to_owned(),
                    completed: 0,
                    total: 1,
                }));
                let cfg = ExtractionConfig {
                    touch_tolerance_nm: touch_tol_nm,
                    ..ExtractionConfig::default()
                };
                let tx_ext = tx.clone();
                match extract_physical_netlist(&board, cfg, &cancel_worker, |prog| {
                    let _ = tx_ext.send(DrcWorkerEvent::Progress(DrcRunProgress {
                        stage: format!("Extracting physical nets ({})", prog.stage),
                        completed: prog.completed,
                        total: prog.total,
                    }));
                }) {
                    Ok(nl) => newly_extracted = Some(nl),
                    Err(pcb_drc::ExtractionError::Cancelled) => {
                        let _ = tx.send(DrcWorkerEvent::Finished(Err("cancelled".to_owned())));
                        return;
                    }
                    Err(err) => {
                        let _ = tx.send(DrcWorkerEvent::Finished(Err(format!(
                            "Physical net extraction failed: {err}"
                        ))));
                        return;
                    }
                }
            }

            let netlist_ref = existing_netlist.as_deref().or(newly_extracted.as_ref());

            let tx_drc = tx.clone();
            let result = run_drc(&board, netlist_ref, &deck, &cancel_worker, |prog| {
                let _ = tx_drc.send(DrcWorkerEvent::Progress(DrcRunProgress {
                    stage: prog.current_stage,
                    completed: prog.completed_checks,
                    total: prog.total_checks,
                }));
            });

            match result {
                Ok(mut report) => {
                    report.preset_name = preset_name;
                    let _ = tx.send(DrcWorkerEvent::Finished(Ok(Box::new((
                        report,
                        newly_extracted,
                    )))));
                }
                Err(DrcError::Cancelled) => {
                    let _ = tx.send(DrcWorkerEvent::Finished(Err("cancelled".to_owned())));
                }
                Err(err) => {
                    let _ = tx.send(DrcWorkerEvent::Finished(Err(format!("DRC failed: {err}"))));
                }
            }
        });
    }

    /// Cancel an active background DRC run, if any.
    pub(super) fn cancel_drc_run(&mut self) {
        if let Some(run) = self.drc_run.take() {
            run.cancel.store(true, Ordering::Relaxed);
        }
    }

    /// Non-blockingly poll the background DRC worker channel each frame.
    pub(super) fn poll_drc_worker(&mut self, ctx: &egui::Context) {
        let mut finished: Option<DrcWorkerOutcome> = None;
        let mut disconnected = false;

        if let Some(run) = &mut self.drc_run {
            loop {
                match run.rx.try_recv() {
                    Ok(DrcWorkerEvent::Progress(p)) => {
                        run.progress = p;
                    }
                    Ok(DrcWorkerEvent::Finished(res)) => {
                        finished = Some(res);
                        break;
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }
            if finished.is_none() && !disconnected {
                ctx.request_repaint_after(std::time::Duration::from_millis(50));
            }
        }

        if let Some(res) = finished {
            self.drc_run = None;
            match res {
                Ok(boxed) => {
                    let (mut report, newly_extracted) = *boxed;
                    if let Some(nl) = newly_extracted
                        && self.physical_nets.netlist.is_none()
                    {
                        self.physical_nets.netlist = Some(Arc::new(nl));
                        self.physical_nets.netlist_gen =
                            self.physical_nets.netlist_gen.wrapping_add(1);
                    }
                    if !self.drc_waivers.is_empty() {
                        apply_waivers(&mut report, &self.drc_waivers);
                    }
                    let viol_len = report.violations.len();
                    let err_n = report.error_count;
                    let warn_n = report.warning_count;
                    let waived_n = report.waived_count;
                    self.drc_report = Some(report);
                    self.drc_stale = false;
                    self.drc_profile_stale = false;
                    if let ActiveSelection::DrcViolation(i) = self.active_selection
                        && i >= viol_len
                    {
                        self.active_selection = ActiveSelection::None;
                    }
                    self.left_tab = LeftTab::Drc;
                    self.left_drawer_open = true;
                    let waived_suffix = if waived_n > 0 {
                        format!(" ({waived_n} waived)")
                    } else {
                        String::new()
                    };
                    let toast = if err_n == 0 && warn_n == 0 {
                        format!("DRC passed: 0 errors, 0 warnings{waived_suffix}")
                    } else {
                        format!(
                            "DRC complete: {err_n} error(s), {warn_n} warning(s){waived_suffix}"
                        )
                    };
                    self.show_toast(toast);
                }
                Err(msg) if msg == "cancelled" => {
                    self.show_toast("DRC cancelled");
                }
                Err(msg) => {
                    self.show_toast(msg);
                }
            }
        } else if disconnected {
            self.drc_run = None;
            self.show_toast("DRC worker stopped unexpectedly");
        }
    }

    /// Mark an existing DRC report as stale after a board/layer mutation.
    pub(super) fn mark_drc_stale(&mut self) {
        if self.drc_report.is_some() {
            self.drc_stale = true;
        }
    }

    /// Cancel any running DRC job and clear all DRC report/selection state.
    pub(super) fn clear_drc_state(&mut self) {
        self.cancel_drc_run();
        self.drc_report = None;
        self.drc_stale = false;
        self.drc_profile_stale = false;
        if matches!(self.active_selection, ActiveSelection::DrcViolation(_)) {
            self.active_selection = ActiveSelection::None;
        }
    }

    /// Clear loaded DRC waivers when closing a board or starting a fresh project.
    pub(super) fn reset_drc_waivers(&mut self) {
        self.drc_waivers = DrcWaiverFile::new();
        self.drc_waivers_path = None;
        self.drc_waivers_dirty = false;
    }

    /// Auto-discover and load `pcb-drc-waivers.toml` alongside `.gkproj` or the board directory.
    pub(super) fn auto_load_board_waivers(&mut self, recorded_waivers: Option<&str>) {
        self.reset_drc_waivers();
        let Some(path) = discover_board_waiver_path(
            self.project_path
                .as_deref()
                .or(self.session.autosave_path.as_deref()),
            recorded_waivers,
            &self.last_import_paths,
        ) else {
            return;
        };

        match load_waiver_file(&path) {
            Ok(waivers) => {
                if let Some(report) = &mut self.drc_report {
                    apply_waivers(report, &waivers);
                }
                self.drc_waivers = waivers;
                self.drc_waivers_path = Some(path);
                self.drc_waivers_dirty = false;
            }
            Err(err) => {
                self.startup_warnings.push(pcb_ir::ParseWarning {
                    file: path.display().to_string(),
                    line: None,
                    severity: pcb_ir::WarningSeverity::Warning,
                    category: pcb_ir::WarningCategory::Config,
                    message: format!("Failed to load DRC waivers '{}': {err}", path.display()),
                    location_nm: None,
                });
            }
        }
    }

    /// Toggle waive/unwaive for `violation_idx`, syncing `self.drc_waivers` and active counts.
    pub(super) fn toggle_drc_violation_waiver(&mut self, violation_idx: usize) {
        let Some(report) = &mut self.drc_report else {
            return;
        };
        if let Some(now_waived) =
            toggle_violation_waiver_in_file(&mut self.drc_waivers, report, violation_idx)
        {
            self.drc_waivers_dirty = true;
            let msg = if now_waived {
                "Finding waived (click 'Save Waivers' to persist to pcb-drc-waivers.toml)"
            } else {
                "Waiver removed (click 'Save Waivers' to update pcb-drc-waivers.toml)"
            };
            self.show_toast(msg);
        }
    }

    /// Open a file picker to load a `pcb-drc-waivers.toml` file and immediately apply it.
    pub(super) fn load_drc_waivers_dialog(&mut self) {
        let mut dialog = rfd::FileDialog::new()
            .set_title("Load DRC Waivers")
            .add_filter("DRC Waivers TOML", &["toml"]);
        if let Some(suggested) = default_waiver_save_path(
            self.project_path.as_deref(),
            self.drc_waivers_path.as_deref(),
            &self.last_import_paths,
        ) && let Some(parent) = suggested.parent()
            && parent.is_dir()
        {
            dialog = dialog.set_directory(parent);
        }
        let Some(picked) = dialog.pick_file() else {
            return;
        };
        match load_waiver_file(&picked) {
            Ok(waivers) => {
                let entry_count = waivers.waivers.len();
                let mut matched_n = 0;
                if let Some(report) = &mut self.drc_report {
                    matched_n = apply_waivers(report, &waivers);
                }
                self.drc_waivers = waivers;
                self.drc_waivers_path = Some(picked.clone());
                self.drc_waivers_dirty = false;
                self.mark_project_dirty();
                let fname = picked
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(DEFAULT_WAIVER_FILENAME);
                if self.drc_report.is_some() {
                    self.show_toast(format!(
                        "Loaded {entry_count} waiver rule(s) from {fname} ({matched_n} matched)"
                    ));
                } else {
                    self.show_toast(format!("Loaded {entry_count} waiver rule(s) from {fname}"));
                }
            }
            Err(err) => {
                self.show_toast(format!("Failed to load waivers: {err}"));
            }
        }
    }

    /// Save active `self.drc_waivers` to `self.drc_waivers_path` (or prompt for a destination).
    pub(super) fn save_drc_waivers_dialog(&mut self) {
        let target = if let Some(existing) = self.drc_waivers_path.clone() {
            Some(existing)
        } else {
            let mut dialog = rfd::FileDialog::new()
                .set_title("Save DRC Waivers")
                .set_file_name(DEFAULT_WAIVER_FILENAME)
                .add_filter("DRC Waivers TOML", &["toml"]);
            if let Some(suggested) = default_waiver_save_path(
                self.project_path.as_deref(),
                None,
                &self.last_import_paths,
            ) && let Some(parent) = suggested.parent()
                && parent.is_dir()
            {
                dialog = dialog.set_directory(parent);
            }
            dialog.save_file().map(|mut p| {
                if p.extension().is_none() {
                    p.set_extension("toml");
                }
                p
            })
        };

        let Some(dest) = target else {
            return;
        };

        match save_waiver_file(&dest, &self.drc_waivers) {
            Ok(()) => {
                let changed_path = self.drc_waivers_path.as_deref() != Some(dest.as_path());
                self.drc_waivers_path = Some(dest.clone());
                self.drc_waivers_dirty = false;
                if changed_path {
                    self.mark_project_dirty();
                }
                let fname = dest
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(DEFAULT_WAIVER_FILENAME);
                self.show_toast(format!(
                    "Saved {} waiver(s) to {fname}",
                    self.drc_waivers.waivers.len()
                ));
            }
            Err(err) => {
                self.show_toast(format!("Failed to save waivers: {err}"));
            }
        }
    }

    /// Select a DRC violation, open Inspector, and zoom/pan smoothly to its location or witness segment.
    pub(super) fn jump_to_drc_violation(&mut self, idx: usize) {
        let Some(violation) = self
            .drc_report
            .as_ref()
            .and_then(|r| r.violations.get(idx))
            .cloned()
        else {
            return;
        };

        self.overlap_stack.clear();
        self.multi_selection.clear();
        self.active_selection = ActiveSelection::DrcViolation(idx);
        self.inspector_open = true;

        if let Some((a, b)) = violation.witness_segment_nm {
            let bbox = BBoxNm::from_point(a).expand_point(b);
            let w_px = (self.last_viewport_rect.width() * self.last_ppp).max(1.0) as f64;
            let h_px = (self.last_viewport_rect.height() * self.last_ppp).max(1.0) as f64;
            // Ensure a sensible minimum zoom frame around very short witness segments.
            let span = (bbox.width().max(bbox.height()) as i64).max(400_000);
            let pad = (span / 2).max(200_000);
            let cx = bbox.center().x;
            let cy = bbox.center().y;
            let padded = BBoxNm::from_point(pcb_ir::PointNm::new(cx - pad, cy - pad))
                .expand_point(pcb_ir::PointNm::new(cx + pad, cy + pad));
            self.camera.fit_bbox(padded, w_px, h_px, 0.25);
        } else {
            self.jump_camera_to(violation.location_nm);
        }
    }

    /// Collect distinct valid layer indices (`< board.layers.len()`) for a [`DrcViolation`].
    #[inline]
    #[must_use]
    pub(crate) fn applicable_layers_for_violation(board: &Board, v: &DrcViolation) -> Vec<usize> {
        applicable_layers_for_violation(board, v)
    }

    /// Isolate board layer visibility to only the applicable layers for `drc_report.violations[idx]`,
    /// clearing any active solo state and marking the project dirty.
    pub(super) fn show_layers_for_drc_violation(&mut self, idx: usize) {
        let (applicable, names) = {
            let (Some(board), Some(report)) = (self.board.as_deref(), self.drc_report.as_ref())
            else {
                return;
            };
            let Some(violation) = report.violations.get(idx) else {
                return;
            };
            let indices = applicable_layers_for_violation(board, violation);
            let layer_names: Vec<String> = indices
                .iter()
                .filter_map(|&li| board.layers.get(li).map(|l| l.name.clone()))
                .collect();
            (indices, layer_names)
        };

        if !applicable.iter().any(|&li| li < self.layer_displays.len()) {
            return;
        }

        self.exit_diff_mode();
        if self.render_mode == RenderMode::Realistic2D {
            self.set_render_mode(RenderMode::CamXRay);
        }
        if !isolate_layer_visibility(
            &mut self.layer_displays,
            &mut self.solo_layer,
            &mut self.pre_solo_visibility,
            &applicable,
        ) {
            return;
        }

        if let Some(board) = self.board.as_deref() {
            for &li in &applicable {
                if let Some(layer) = board.layers.get(li) {
                    self.collapsed_layer_groups
                        .remove(&LayerGroup::from_role(layer.role));
                }
            }
        }
        if !self
            .active_layer_idx
            .is_some_and(|active| applicable.contains(&active))
        {
            self.active_layer_idx = applicable.first().copied();
        }

        self.mark_project_dirty();
        let toast = if names.len() == 1 {
            format!("Showing layer: {}", names[0])
        } else {
            format!("Showing {} layers: {}", names.len(), names.join(", "))
        };
        self.show_toast(toast);
    }

    /// Dispatch a [`DrcUiAction`] emitted by the left `DRC` panel.
    pub(super) fn handle_drc_panel_action(&mut self, action: DrcUiAction) {
        match action {
            DrcUiAction::RunDrc => self.start_drc_run(),
            DrcUiAction::CancelDrc => self.cancel_drc_run(),
            DrcUiAction::OpenRules => self.open_drc_dialog(),
            DrcUiAction::SelectViolation(idx) => self.jump_to_drc_violation(idx),
            DrcUiAction::ToggleWaiver(idx) => self.toggle_drc_violation_waiver(idx),
            DrcUiAction::ShowLayers(idx) => self.show_layers_for_drc_violation(idx),
            DrcUiAction::LoadWaivers => self.load_drc_waivers_dialog(),
            DrcUiAction::SaveWaivers => self.save_drc_waivers_dialog(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pcb_drc::{DrcCategory, DrcRuleId, DrcSeverity, DrcViolation, violation_fingerprint};
    use pcb_ir::{CopperSide, DrillLayerKind, Layer, LayerId, LayerRole, LayerSpan, PointNm, Side};

    fn unique_test_dir(tag: &str) -> PathBuf {
        let mut dir = std::env::temp_dir();
        let pid = std::process::id();
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        dir.push(format!("gerberkit_ui_waivers_{tag}_{pid}_{nanos}"));
        std::fs::create_dir_all(&dir).expect("create temp test dir");
        dir
    }

    fn make_synthetic_report() -> DrcReport {
        let mut v0 = DrcViolation {
            rule_id: DrcRuleId::Drc050MinTraceWidth,
            category: DrcCategory::Copper,
            severity: DrcSeverity::Error,
            title: "Minimum trace width on F.Cu".into(),
            detail: "Copper trace width below minimum".into(),
            measured_nm: Some(90_000),
            required_nm: Some(125_000),
            layer_idx: Some(0),
            location_nm: PointNm::new(5_000_000, 8_000_000),
            witness_segment_nm: None,
            affected_features: vec![(0, 0)],
            layer_name: Some("F.Cu".into()),
            net_a: Some("RF_FEED".into()),
            net_b: None,
            fingerprint: String::new(),
            waived: false,
            waiver_reason: None,
        };
        v0.fingerprint = violation_fingerprint(&v0);

        let mut v1 = DrcViolation {
            rule_id: DrcRuleId::Drc052AcidTrap,
            category: DrcCategory::Copper,
            severity: DrcSeverity::Warning,
            title: "Acid trap (42.5°) on F.Cu".into(),
            detail: "Acute concave copper junction".into(),
            measured_nm: Some(42_500),
            required_nm: Some(60_000),
            layer_idx: Some(0),
            location_nm: PointNm::new(12_000_000, 4_000_000),
            witness_segment_nm: None,
            affected_features: vec![(0, 1)],
            layer_name: Some("F.Cu".into()),
            net_a: Some("GND".into()),
            net_b: None,
            fingerprint: String::new(),
            waived: false,
            waiver_reason: None,
        };
        v1.fingerprint = violation_fingerprint(&v1);

        let mut report = DrcReport {
            preset_name: "Default".into(),
            violations: vec![v0, v1],
            checks_run: 5,
            capped_rules: Vec::new(),
            error_count: 0,
            warning_count: 0,
            info_count: 0,
            waived_count: 0,
            elapsed_ms: 4,
            excluded_outside_profile: false,
            excluded_outside_profile_count: 0,
        };
        report.recompute_counts();
        report
    }

    #[test]
    fn waiver_discovery_toggle_and_toml_roundtrip_auto_apply() {
        let dir = unique_test_dir("roundtrip");
        let cam_zip = dir.join("RevA_cam.zip");
        std::fs::write(&cam_zip, b"synthetic").expect("write dummy zip");
        let waiver_path = dir.join(DEFAULT_WAIVER_FILENAME);

        // No waiver file yet -> discovery returns None, default save points next to cam_zip.
        assert_eq!(
            discover_board_waiver_path(None, None, std::slice::from_ref(&cam_zip)),
            None
        );
        assert_eq!(
            default_waiver_save_path(None, None, std::slice::from_ref(&cam_zip)),
            Some(waiver_path.clone())
        );

        // Toggle waiver ON for finding #0 (DRC050), save to `pcb-drc-waivers.toml`,
        // then discover, reload, and auto-apply to a fresh report.
        let mut report = make_synthetic_report();
        assert_eq!(report.error_count, 1);
        assert_eq!(report.warning_count, 1);
        assert_eq!(report.waived_count, 0);

        let mut waivers = DrcWaiverFile::new();
        assert_eq!(
            toggle_violation_waiver_in_file(&mut waivers, &mut report, 0),
            Some(true)
        );
        assert_eq!(report.error_count, 0);
        assert_eq!(report.warning_count, 1);
        assert_eq!(report.waived_count, 1);
        assert_eq!(waivers.waivers.len(), 1);

        save_waiver_file(&waiver_path, &waivers).expect("save waivers toml");
        let discovered = discover_board_waiver_path(None, None, std::slice::from_ref(&cam_zip))
            .expect("discover sibling pcb-drc-waivers.toml");
        assert_eq!(discovered, waiver_path);

        let loaded = load_waiver_file(&discovered).expect("load waivers toml");
        assert_eq!(loaded, waivers);

        let mut fresh_report = make_synthetic_report();
        let waived_n = apply_waivers(&mut fresh_report, &loaded);
        assert_eq!(waived_n, 1);
        assert_eq!(fresh_report.error_count, 0);
        assert_eq!(fresh_report.warning_count, 1);
        assert!(fresh_report.violations[0].waived);
        assert!(!fresh_report.violations[1].waived);

        // Unwaiving removes the matching entry and restores active error count.
        let mut unwaived_file = loaded;
        assert_eq!(
            toggle_violation_waiver_in_file(&mut unwaived_file, &mut fresh_report, 0),
            Some(false)
        );
        assert!(unwaived_file.is_empty());
        assert_eq!(fresh_report.error_count, 1);
        assert_eq!(fresh_report.waived_count, 0);

        let _ = std::fs::remove_dir_all(&dir);
    }

    fn make_four_layer_test_board() -> Board {
        let mut board = Board::new("show_layers_test");
        board.layers = vec![
            Layer::new(
                LayerId(0),
                "F.Cu".into(),
                "F_Cu.gtl".into(),
                LayerRole::Copper {
                    index: 1,
                    side: CopperSide::Top,
                    kind: None,
                },
            ),
            Layer::new(
                LayerId(1),
                "B.Cu".into(),
                "B_Cu.gbl".into(),
                LayerRole::Copper {
                    index: 2,
                    side: CopperSide::Bottom,
                    kind: None,
                },
            ),
            Layer::new(
                LayerId(2),
                "F.Mask".into(),
                "F_Mask.gts".into(),
                LayerRole::SolderMask {
                    side: Side::Top,
                    index: 0,
                },
            ),
            Layer::new(
                LayerId(3),
                "PTH.drl".into(),
                "PTH.drl".into(),
                LayerRole::Drill {
                    plated: true,
                    mixed_plating: false,
                    span: LayerSpan::ThroughHole,
                    kind: DrillLayerKind::Drill,
                },
            ),
        ];
        board
    }

    #[test]
    fn applicable_layers_collects_deduplicates_sorts_and_filters_bounds() {
        let board = make_four_layer_test_board();
        let base = make_synthetic_report().violations[0].clone();

        // Single layer with duplicate affected_features on the same layer -> deduplicated
        let mut single_cu = base.clone();
        single_cu.layer_idx = Some(0);
        single_cu.affected_features = vec![(0, 2), (0, 9)];
        assert_eq!(applicable_layers_for_violation(&board, &single_cu), vec![0]);

        // Drill + copper (layer_idx = 3 drill, affected_features on drill + top/bottom copper) -> sorted
        let mut drill_plus_cu = base.clone();
        drill_plus_cu.rule_id = DrcRuleId::Drc010PthAnnularRing;
        drill_plus_cu.category = DrcCategory::Drills;
        drill_plus_cu.layer_idx = Some(3);
        drill_plus_cu.affected_features = vec![(3, 5), (1, 12), (0, 4), (3, 5)];
        assert_eq!(
            applicable_layers_for_violation(&board, &drill_plus_cu),
            vec![0, 1, 3]
        );

        // Solder mask + copper (layer_idx = 2 mask, affected_features on copper + mask)
        let mut mask_plus_cu = base.clone();
        mask_plus_cu.rule_id = DrcRuleId::Drc020MinMaskExpansion;
        mask_plus_cu.category = DrcCategory::SolderMask;
        mask_plus_cu.layer_idx = Some(2);
        mask_plus_cu.affected_features = vec![(0, 7), (2, 3)];
        assert_eq!(
            applicable_layers_for_violation(&board, &mask_plus_cu),
            vec![0, 2]
        );

        // Out-of-bounds indices in both layer_idx and affected_features are ignored
        let mut oob = base.clone();
        oob.layer_idx = Some(99);
        oob.affected_features = vec![(4, 0), (1, 8), (42, 3)];
        assert_eq!(applicable_layers_for_violation(&board, &oob), vec![1]);

        // Empty case (no layer_idx and no valid affected_features)
        let mut empty = base;
        empty.layer_idx = None;
        empty.affected_features.clear();
        assert!(applicable_layers_for_violation(&board, &empty).is_empty());
    }

    #[test]
    fn show_layers_isolates_visibility_and_clears_solo_state() {
        let mut app =
            GerberKitApp::new_headless(&egui::Context::default(), None, UserConfig::default());
        let board = make_four_layer_test_board();
        app.layer_displays = board.layers.iter().map(|l| l.display).collect();
        app.board = Some(Arc::new(board));

        // Simulate an active single-layer Solo on B.Cu (layer 1) with collapsed Drill group
        app.pre_solo_visibility = vec![true, true, true, true];
        for (i, d) in app.layer_displays.iter_mut().enumerate() {
            d.visible = i == 1;
        }
        app.solo_layer = Some(1);
        app.active_layer_idx = Some(1);
        app.collapsed_layer_groups.insert(LayerGroup::DrillsProfile);
        app.project_dirty = false;

        let mut report = make_synthetic_report();
        // Finding #0: PTH drill (3) + Top Copper (0)
        report.violations[0].layer_idx = Some(3);
        report.violations[0].affected_features = vec![(3, 1), (0, 2)];
        // Finding #1: Board-level finding with no applicable layers
        report.violations[1].layer_idx = None;
        report.violations[1].affected_features.clear();
        app.drc_report = Some(report);

        app.handle_drc_panel_action(DrcUiAction::ShowLayers(0));

        let vis: Vec<bool> = app.layer_displays.iter().map(|d| d.visible).collect();
        assert_eq!(vis, vec![true, false, false, true]);
        assert_eq!(app.solo_layer, None);
        assert!(app.pre_solo_visibility.is_empty());
        assert_eq!(app.active_layer_idx, Some(0));
        assert!(
            !app.collapsed_layer_groups
                .contains(&LayerGroup::DrillsProfile)
        );
        assert!(app.project_dirty);

        // Empty-applicable finding is a no-op and preserves current visibility & solo state
        app.solo_layer = Some(0);
        app.pre_solo_visibility = vec![true, false, false, true];
        app.project_dirty = false;
        app.handle_drc_panel_action(DrcUiAction::ShowLayers(1));
        let vis_after: Vec<bool> = app.layer_displays.iter().map(|d| d.visible).collect();
        assert_eq!(vis_after, vec![true, false, false, true]);
        assert_eq!(app.solo_layer, Some(0));
        assert_eq!(app.pre_solo_visibility, vec![true, false, false, true]);
        assert!(!app.project_dirty);
    }
}
