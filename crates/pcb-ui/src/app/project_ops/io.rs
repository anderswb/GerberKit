//! Project file open/save, snapshot building, and autosave lifecycle.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, TryRecvError};

use pcb_ir::{
    CoordinateFormat, LayerDisplay, ParseWarning, PointNm, WarningCategory, WarningSeverity,
};
use pcb_render::RealisticStyle;

use crate::config::{UserConfig, is_path_inside_dir};
use crate::diff_mode::DiffSessionState;
use crate::project::{
    GkProject, ProjectDiffConfig, ProjectDiffLayerLink, ProjectDrcConfig, ProjectRealisticStyle,
    ProjectSourceEntry, store_path_for_project,
};
use crate::session::{
    AUTOSAVE_DEBOUNCE, CompletedAutosave, autosave_path_for_sources, delete_autosave_file,
};
use crate::viewport::clear_viewport_overlay_caches;

use super::GerberKitApp;

use super::worker::{hash_file_cached, is_zip_path, load_project_worker};
use super::*;

impl GerberKitApp {
    /// `File → Open Project…` (`Ctrl+Shift+O`).
    pub(in crate::app) fn open_project_dialog(&mut self, ctx: egui::Context) {
        let picked = rfd::FileDialog::new()
            .set_title("Open GerberKit Project")
            .add_filter("GerberKit Project", &["gkproj"])
            .pick_file();
        if let Some(path) = picked {
            self.open_project_from_path(path, ctx);
        }
    }

    /// Load a `.gkproj` TOML project file on a background thread (§6.1).
    pub(in crate::app) fn open_project_from_path(
        &mut self,
        project_path: PathBuf,
        ctx: egui::Context,
    ) {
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

    pub(in crate::app) fn poll_pending_project_load(&mut self, ctx: &egui::Context) {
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
                self.show_board_profile = done.project.show_board_profile;
                self.profile_override_none = done
                    .project
                    .board_profile
                    .as_ref()
                    .is_some_and(|bp| bp.override_none);
                self.input_mode = crate::app::InputMode::Normal;
                self.outline_tool.reset_transient();
                if let Some(unit) = done.project.display_unit {
                    self.config.units.primary = unit;
                }
                if let Some(style) = done.project.realistic_style {
                    self.realistic_style = style.into();
                }
                let recorded_waivers = done
                    .project
                    .drc
                    .as_ref()
                    .and_then(|d| d.waivers_path.clone());
                if let Some(drc_cfg) = done.project.drc {
                    let (id, name, preset_deck) =
                        crate::app::drc_ops::resolve_drc_preset_tuple(&drc_cfg.preset_id);
                    self.drc_preset_id = id;
                    self.drc_preset_name = name;
                    if let Some(custom) = drc_cfg.custom_deck {
                        self.drc_deck = custom;
                        self.drc_deck_custom = true;
                    } else {
                        self.drc_deck = preset_deck;
                        self.drc_deck_custom = false;
                    }
                } else {
                    let (id, name, preset_deck) = crate::app::drc_ops::resolve_drc_preset_tuple(
                        &self.config.drc.default_preset_id,
                    );
                    self.drc_preset_id = id;
                    self.drc_preset_name = name;
                    self.drc_deck = preset_deck;
                    self.drc_deck_custom = false;
                }
                self.clear_drc_state();

                let n = done.board.layers.len();
                let layer_displays: Vec<LayerDisplay> =
                    done.board.layers.iter().map(|l| l.display).collect();
                let is_autosave = UserConfig::sessions_dir()
                    .as_deref()
                    .is_some_and(|dir| is_path_inside_dir(&done.project_path, dir));
                let label = if is_autosave {
                    done.board.name.clone()
                } else {
                    done.project_path
                        .file_name()
                        .map(|f| f.to_string_lossy().into_owned())
                        .unwrap_or_else(|| done.board.name.clone())
                };
                let recent_path = done.project_path.clone();

                self.board = Some(Arc::new(done.board));
                self.active_plan = Some(Arc::new(done.plan));
                clear_viewport_overlay_caches();
                self.board_gen = self.board_gen.wrapping_add(1);
                self.layer_revs = vec![1; n];
                self.layer_displays = layer_displays;
                self.layer_source_paths = done.resolved_paths;
                self.excluded_files = done.project.excluded_files.clone();
                self.spatial_indices = Arc::new(done.spatial_indices);
                self.netlist_index = done.netlist_index;
                self.preflight_report = Some(done.preflight_report);
                self.preflight_banner_dismissed_gen = None;
                self.preflight_banner_elapsed_secs = 0.0;
                self.preflight_selected_row = None;
                if !done.project.source_roots.is_empty() {
                    let mut roots = Vec::new();
                    for sr in &done.project.source_roots {
                        if let Some(p) =
                            GkProject::resolve_source_path(&done.project_path, &sr.path)
                        {
                            roots.push(p);
                        }
                    }
                    self.last_import_paths = roots;
                } else {
                    let mut unique = Vec::new();
                    for p in self.layer_source_paths.iter().flatten() {
                        if !unique.contains(p) {
                            unique.push(p.clone());
                        }
                    }
                    self.last_import_paths = unique;
                }
                self.selected_net = None;
                self.expanded_layers = vec![false; n];
                self.collapsed_layer_groups.clear();
                self.solo_layer = None;
                self.pre_solo_visibility.clear();
                self.pre_realistic_visibility.clear();
                self.base_layer_snapshots.clear();
                self.active_layer_idx = if n > 0 { Some(0) } else { None };
                self.session.cancel_pending_autosave();
                if is_autosave {
                    self.project_path = None;
                    self.session.autosave_path = Some(done.project_path);
                } else {
                    self.project_path = Some(done.project_path);
                    self.session.autosave_path = None;
                }
                self.session.autosave_dirty_since = None;
                self.project_dirty = false;
                self.missing_project_files = done.missing_files;
                self.sync_component_refdes_defaults();
                self.auto_load_board_waivers(recorded_waivers.as_deref());

                if let (Some(mut diff_loaded), Some(board_old)) = (done.loaded_diff, &self.board) {
                    let default_opacity = self
                        .config
                        .appearance
                        .default_layer_opacity
                        .clamp(0.05, 1.0);
                    for layer in &mut diff_loaded.board_new.layers {
                        layer.display.color_rgb =
                            self.config.layer_colors.color_for_role(layer.role);
                        layer.display.opacity = default_opacity;
                    }
                    self.diff_board_gen = self.diff_board_gen.wrapping_add(1).max(1);
                    let mut session = DiffSessionState::new_with_options(
                        board_old,
                        Arc::new(diff_loaded.board_new),
                        self.diff_board_gen,
                        diff_loaded.spatial_indices_new,
                        diff_loaded.rev_b_paths,
                        diff_loaded.alignment,
                        diff_loaded.manual_overrides,
                        ctx.clone(),
                    );
                    session.style.palette = self.config.appearance.diff_palette.to_diff_palette();
                    session.style.unchanged_opacity = self
                        .config
                        .appearance
                        .diff_unchanged_opacity
                        .clamp(0.05, 0.85);
                    self.diff_session = Some(session);
                    self.render_mode = pcb_render::RenderMode::Diff;
                }

                self.clear_selection_and_tools();
                self.needs_fit_on_next_frame = true;

                self.config
                    .record_recent_session(label, recent_path, is_autosave);
                let missing_n = self.missing_project_files.len();
                let changed_n = done.changed_files.len();
                if missing_n > 0 || changed_n > 0 {
                    self.diagnostics_open = true;
                    self.diagnostics_tab = crate::panels::DiagnosticsTab::ParseWarnings;
                    let kind = if is_autosave { "session" } else { "project" };
                    let msg = match (changed_n, missing_n) {
                        (c, m) if c > 0 && m > 0 => {
                            format!("Project opened: {c} changed, {m} missing source file(s)")
                        }
                        (1, 0) => format!(
                            "1 source file changed since {kind} was saved — overrides applied"
                        ),
                        (c, 0) => format!(
                            "{c} source files changed since {kind} was saved — overrides applied"
                        ),
                        (0, m) => format!("Project opened with {m} missing file(s)"),
                        _ => "Project opened".to_owned(),
                    };
                    self.show_toast(msg);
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
    pub(in crate::app) fn save_project(&mut self, ctx: egui::Context) {
        if let Some(path) = self.project_path.clone() {
            self.write_project_to_path(&path, ctx);
        } else {
            self.save_project_as(ctx);
        }
    }

    /// `File → Save Project As…` (`Ctrl+Shift+S`).
    pub(in crate::app) fn save_project_as(&mut self, ctx: egui::Context) {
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
            self.write_project_to_path(&path, ctx);
        }
    }

    pub(in crate::app) fn poll_pending_project_save(&mut self) {
        let Some(rx) = &self.pending_project_save else {
            return;
        };
        let res = match rx.try_recv() {
            Ok(r) => r,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => {
                self.pending_project_save = None;
                return;
            }
        };
        self.pending_project_save = None;

        match res {
            Ok(done) => {
                if self.board.is_none() || done.board_gen != self.board_gen {
                    self.show_toast(format!("Saved previous project to {}", done.path.display()));
                    return;
                }
                self.project_path = Some(done.path.clone());
                if done.edit_gen == self.project_edit_gen {
                    self.project_dirty = false;
                }
                let label = done
                    .path
                    .file_name()
                    .map(|f| f.to_string_lossy().into_owned())
                    .unwrap_or(done.board_name);
                if let Some(old_auto) = self.session.autosave_path.take() {
                    self.session.cancel_pending_autosave();
                    self.session.autosave_dirty_since = None;
                    self.config.replace_recent_session(
                        Some(&old_auto),
                        label,
                        done.path.clone(),
                        false,
                    );
                    delete_autosave_file(&old_auto);
                } else {
                    self.config
                        .record_recent_session(label, done.path.clone(), false);
                }
                if done.cross_drive_count == 1 {
                    self.show_toast(
                        "Saved project (1 source on another drive stored as absolute path)",
                    );
                } else if done.cross_drive_count > 1 {
                    self.show_toast(format!(
                        "Saved project ({} sources on another drive stored as absolute path)",
                        done.cross_drive_count
                    ));
                } else {
                    self.show_toast(format!("Saved project to {}", done.path.display()));
                }
            }
            Err(err) => {
                self.show_toast(err);
            }
        }
    }

    fn resolve_layer_origin(&self, layer_idx: usize) -> (Option<PathBuf>, Option<String>) {
        let Some(board) = &self.board else {
            return (None, None);
        };
        let Some(layer) = board.layers.get(layer_idx) else {
            return (None, None);
        };

        if let Some(Some(p)) = self.layer_source_paths.get(layer_idx) {
            if is_zip_path(p) && p.is_file() {
                return (Some(p.clone()), Some(layer.source_filename.clone()));
            }
            if p.is_file() {
                return (Some(p.clone()), None);
            }
        }
        if let Some(loose) = self.resolve_layer_source_path(layer_idx) {
            return (Some(loose), None);
        }
        let zips: Vec<&PathBuf> = self
            .last_import_paths
            .iter()
            .filter(|p| is_zip_path(p) && p.is_file())
            .collect();
        if zips.len() == 1 {
            return (Some(zips[0].clone()), Some(layer.source_filename.clone()));
        }
        (None, None)
    }

    /// Build a [`ProjectSnapshot`] along with resolved source roots, layer origins, and cross-drive count.
    fn build_project_snapshot(
        &self,
        path: &Path,
        use_relative_paths: bool,
    ) -> Option<ProjectSnapshot> {
        let board = self.board.as_ref()?;
        let base_dir = path.parent().unwrap_or_else(|| Path::new("."));
        let origins: Vec<(Option<PathBuf>, Option<String>)> = (0..board.layers.len())
            .map(|i| self.resolve_layer_origin(i))
            .collect();
        let abs_layer_paths: Vec<Option<PathBuf>> =
            origins.iter().map(|(p, _)| p.clone()).collect();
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

        let mut proj = GkProject::from_session(
            path,
            board,
            &self.layer_displays,
            &abs_layer_paths,
            &format_overrides,
            self.render_mode,
            self.project_origin_mode,
            self.user_datum_nm,
            None,
        );
        proj.show_board_profile = self.show_board_profile;
        proj.board_profile = if self.profile_override_none {
            Some(pcb_ir::SavedBoardProfile::from_profile(None))
        } else {
            board
                .profile
                .as_ref()
                .filter(|p| p.is_user_override())
                .map(|prof| pcb_ir::SavedBoardProfile::from_profile(Some(prof)))
        };

        let mut cross_drive_keys: HashSet<PathBuf> = HashSet::new();
        for (i, (abs_opt, archive_member)) in origins.iter().enumerate() {
            if let Some(entry) = proj.layers.get_mut(i) {
                entry.archive_member = archive_member.clone();
                if let Some(abs) = abs_opt {
                    let (stored, fell_back) =
                        store_path_for_project(base_dir, abs, use_relative_paths);
                    entry.path = stored;
                    if fell_back {
                        cross_drive_keys.insert(abs.clone());
                    }
                }
            }
        }

        let mut abs_source_roots: Vec<PathBuf> = Vec::new();
        for root in &self.last_import_paths {
            if !abs_source_roots.contains(root) {
                abs_source_roots.push(root.clone());
            }
        }
        if abs_source_roots.is_empty() {
            for abs in abs_layer_paths.iter().flatten() {
                if !abs_source_roots.contains(abs) {
                    abs_source_roots.push(abs.clone());
                }
            }
        }
        proj.source_roots = abs_source_roots
            .iter()
            .map(|abs| {
                let (stored, fell_back) = store_path_for_project(base_dir, abs, use_relative_paths);
                if fell_back {
                    cross_drive_keys.insert(abs.clone());
                }
                ProjectSourceEntry {
                    path: stored,
                    size: None,
                    sha256: None,
                }
            })
            .collect();

        let mut excluded = self.excluded_files.clone();
        if let Some(plan) = &self.active_plan {
            for sf in &plan.files {
                if !sf.include && !excluded.contains(&sf.relative_path) {
                    excluded.push(sf.relative_path.clone());
                }
            }
        }
        proj.excluded_files = excluded;
        proj.display_unit = Some(self.config.units.primary);
        proj.realistic_style = if self.realistic_style != RealisticStyle::default() {
            Some(ProjectRealisticStyle::from(self.realistic_style))
        } else {
            None
        };
        let waivers_path = self.drc_waivers_path.as_ref().map(|wp| {
            let (stored, fell_back) = store_path_for_project(base_dir, wp, use_relative_paths);
            if fell_back {
                cross_drive_keys.insert(wp.clone());
            }
            stored
        });
        proj.drc = Some(ProjectDrcConfig {
            preset_id: self.drc_preset_id.clone(),
            custom_deck: if self.drc_deck_custom {
                Some(self.drc_deck.clone())
            } else {
                None
            },
            waivers_path,
        });

        proj.diff = self.diff_session.as_ref().and_then(|session| {
            if session.source_paths_new.is_empty() {
                return None;
            }
            let rev_a_sources: Vec<String> = abs_source_roots
                .iter()
                .map(|abs| {
                    let (stored, fell_back) =
                        store_path_for_project(base_dir, abs, use_relative_paths);
                    if fell_back {
                        cross_drive_keys.insert(abs.clone());
                    }
                    stored
                })
                .collect();
            let rev_b_sources: Vec<String> = session
                .source_paths_new
                .iter()
                .map(|abs| {
                    let (stored, fell_back) =
                        store_path_for_project(base_dir, abs, use_relative_paths);
                    if fell_back {
                        cross_drive_keys.insert(abs.clone());
                    }
                    stored
                })
                .collect();
            let mut manual_links: Vec<ProjectDiffLayerLink> = session
                .manual_overrides
                .iter()
                .map(|(&rev_b, &rev_a)| ProjectDiffLayerLink { rev_b, rev_a })
                .collect();
            manual_links.sort_by_key(|l| l.rev_b);
            Some(ProjectDiffConfig {
                rev_a_sources,
                rev_b_sources,
                dx_nm: session.alignment.dx_nm,
                dy_nm: session.alignment.dy_nm,
                manual_links,
            })
        });

        Some(ProjectSnapshot {
            project: proj,
            abs_source_roots,
            abs_layer_paths,
            cross_drive_count: cross_drive_keys.len(),
        })
    }

    fn populate_project_hashes(
        proj: &mut GkProject,
        abs_source_roots: &[PathBuf],
        abs_layer_paths: &[Option<PathBuf>],
    ) {
        let mut hash_cache: HashMap<PathBuf, (u64, String)> = HashMap::new();
        for (sr, abs) in proj.source_roots.iter_mut().zip(abs_source_roots) {
            if abs.is_file()
                && let Some((sz, hex)) = hash_file_cached(&mut hash_cache, abs)
            {
                sr.size = Some(sz);
                sr.sha256 = Some(hex);
            }
        }
        for (entry, abs_opt) in proj.layers.iter_mut().zip(abs_layer_paths) {
            if let Some(abs) = abs_opt
                && abs.is_file()
                && let Some((sz, hex)) = hash_file_cached(&mut hash_cache, abs)
            {
                entry.source_size = Some(sz);
                entry.source_sha256 = Some(hex);
            }
        }
    }

    /// Synchronously save the active user `.gkproj` (used before closing/switching boards).
    pub(super) fn save_project_sync(&mut self) -> Result<(), String> {
        let path = self
            .project_path
            .clone()
            .ok_or_else(|| "No project file path set".to_owned())?;
        let Some(board_name) = self.board.as_ref().map(|b| b.name.clone()) else {
            return Err("No active board to save".to_owned());
        };
        let Some(mut snap) = self.build_project_snapshot(&path, true) else {
            return Err("Failed to build project snapshot".to_owned());
        };
        Self::populate_project_hashes(
            &mut snap.project,
            &snap.abs_source_roots,
            &snap.abs_layer_paths,
        );
        snap.project.save_to_file(&path)?;

        self.project_dirty = false;
        let label = path
            .file_name()
            .map(|f| f.to_string_lossy().into_owned())
            .unwrap_or(board_name);
        if let Some(old_auto) = self.session.autosave_path.take() {
            self.session.cancel_pending_autosave();
            self.session.autosave_dirty_since = None;
            self.config
                .replace_recent_session(Some(&old_auto), label, path.clone(), false);
            delete_autosave_file(&old_auto);
        } else {
            self.config
                .record_recent_session(label, path.clone(), false);
        }
        if snap.cross_drive_count == 1 {
            self.show_toast("Saved project (1 source on another drive stored as absolute path)");
        } else if snap.cross_drive_count > 1 {
            self.show_toast(format!(
                "Saved project ({} sources on another drive stored as absolute path)",
                snap.cross_drive_count
            ));
        }
        Ok(())
    }

    /// Schedule an immediate background auto-save after a fresh board import completes (§3.3).
    pub(in crate::app) fn schedule_autosave_on_import(&mut self, ctx: egui::Context) {
        if !self.config.sessions.autosave
            || self.project_path.is_some()
            || self.last_import_paths.is_empty()
        {
            self.session.clear_autosave_state();
            return;
        }
        let Some(sessions_dir) = UserConfig::sessions_dir() else {
            return;
        };
        let Some(out_path) = autosave_path_for_sources(&sessions_dir, &self.last_import_paths)
        else {
            return;
        };
        self.session.autosave_path = Some(out_path.clone());
        self.session.autosave_dirty_since = None;
        self.spawn_autosave_write(out_path, ctx);
    }

    /// Poll in-flight auto-saves and trigger debounced writes after `AUTOSAVE_DEBOUNCE` (§3.3).
    pub(in crate::app) fn tick_autosave(&mut self, ctx: &egui::Context) {
        if let Some(rx) = &self.session.pending_autosave {
            match rx.try_recv() {
                Ok(res) => {
                    self.session.pending_autosave = None;
                    if let Ok(done) = res
                        && self.board.is_some()
                        && self.project_path.is_none()
                        && done.board_gen == self.board_gen
                        && done.autosave_gen == self.session.autosave_gen
                    {
                        self.config
                            .record_recent_session(done.board_name, done.path, true);
                    }
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => {
                    self.session.pending_autosave = None;
                }
            }
        }

        if self.board.is_none() || self.project_path.is_some() || !self.config.sessions.autosave {
            return;
        }
        let Some(since) = self.session.autosave_dirty_since else {
            return;
        };
        if self.session.pending_autosave.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(250));
            return;
        }
        let elapsed = since.elapsed();
        if elapsed >= AUTOSAVE_DEBOUNCE {
            let out_path = self.session.autosave_path.clone().or_else(|| {
                let dir = UserConfig::sessions_dir()?;
                autosave_path_for_sources(&dir, &self.last_import_paths)
            });
            self.session.autosave_dirty_since = None;
            if let Some(path) = out_path {
                self.session.autosave_path = Some(path.clone());
                self.spawn_autosave_write(path, ctx.clone());
            }
        } else {
            ctx.request_repaint_after(AUTOSAVE_DEBOUNCE - elapsed);
        }
    }

    /// Synchronously flush a pending debounced auto-save before closing or switching boards (§3.3).
    pub(in crate::app) fn flush_autosave_sync(&mut self) {
        if self.board.is_none()
            || self.project_path.is_some()
            || !self.config.sessions.autosave
            || self.session.autosave_dirty_since.is_none()
        {
            return;
        }
        let out_path = self.session.autosave_path.clone().or_else(|| {
            let dir = UserConfig::sessions_dir()?;
            autosave_path_for_sources(&dir, &self.last_import_paths)
        });
        let Some(path) = out_path else {
            self.session.autosave_dirty_since = None;
            return;
        };
        if let Some(parent) = path.parent()
            && std::fs::create_dir_all(parent).is_err()
        {
            return;
        }
        let Some(board_name) = self.board.as_ref().map(|b| b.name.clone()) else {
            return;
        };
        if let Some(mut snap) = self.build_project_snapshot(&path, false) {
            Self::populate_project_hashes(
                &mut snap.project,
                &snap.abs_source_roots,
                &snap.abs_layer_paths,
            );
            if snap.project.save_to_file(&path).is_ok() {
                self.session.autosave_path = Some(path.clone());
                self.session.autosave_dirty_since = None;
                self.config.record_recent_session(board_name, path, true);
            }
        }
    }

    fn spawn_autosave_write(&mut self, out_path: PathBuf, ctx: egui::Context) {
        let Some(board_name) = self.board.as_ref().map(|b| b.name.clone()) else {
            return;
        };
        let Some(mut snap) = self.build_project_snapshot(&out_path, false) else {
            return;
        };
        self.session.cancel_pending_autosave();
        let autosave_gen = self.session.autosave_gen;
        let cancel = Arc::clone(&self.session.autosave_cancel);
        let board_gen = self.board_gen;
        let (tx, rx) = mpsc::channel();
        self.session.pending_autosave = Some(rx);

        std::thread::spawn(move || {
            if cancel.load(Ordering::Acquire) {
                return;
            }
            if let Some(parent) = out_path.parent()
                && let Err(e) = std::fs::create_dir_all(parent)
            {
                let _ = tx.send(Err(format!("Failed to create sessions dir: {e}")));
                ctx.request_repaint();
                return;
            }
            Self::populate_project_hashes(
                &mut snap.project,
                &snap.abs_source_roots,
                &snap.abs_layer_paths,
            );
            if cancel.load(Ordering::Acquire) {
                return;
            }
            let res = snap
                .project
                .save_to_file(&out_path)
                .map(|()| CompletedAutosave {
                    path: out_path,
                    board_name,
                    board_gen,
                    autosave_gen,
                });
            let _ = tx.send(res);
            ctx.request_repaint();
        });
    }

    fn write_project_to_path(&mut self, path: &Path, ctx: egui::Context) {
        if self.pending_project_save.is_some() {
            self.show_toast("Project save already in progress");
            return;
        }
        let Some(board_name) = self.board.as_ref().map(|b| b.name.clone()) else {
            return;
        };
        let Some(mut snap) = self.build_project_snapshot(path, true) else {
            return;
        };

        let out_path = path.to_path_buf();
        let board_gen = self.board_gen;
        let edit_gen = self.project_edit_gen;
        let (tx, rx) = mpsc::channel();
        self.pending_project_save = Some(rx);

        std::thread::spawn(move || {
            Self::populate_project_hashes(
                &mut snap.project,
                &snap.abs_source_roots,
                &snap.abs_layer_paths,
            );
            let res = snap
                .project
                .save_to_file(&out_path)
                .map(|()| CompletedProjectSave {
                    path: out_path,
                    board_name,
                    cross_drive_count: snap.cross_drive_count,
                    board_gen,
                    edit_gen,
                });
            let _ = tx.send(res);
            ctx.request_repaint();
        });
    }
}
