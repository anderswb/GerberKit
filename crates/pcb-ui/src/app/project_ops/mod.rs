//! Native `.gkproj` save/load (§6.1), per-layer transforms (§6.2), invert/reload/unload (§6.3),
//! and two-object per-layer alignment (§6.4).
mod io;
mod layer_ops;
#[cfg(test)]
mod tests;
mod worker;

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Instant;

use pcb_diff::AlignmentOffset;
use pcb_geom::{LayerSpatialIndex, NetlistSpatialIndex};
use pcb_import::ImportPlan;
use pcb_ir::{Board, Layer, ParseWarning};

use crate::panels::TwoObjectAlignState;
use crate::project::{ChangedProjectFile, GkProject, MissingProjectFile};
use crate::session::PendingBoardAction;

use super::GerberKitApp;

pub(super) struct LoadedDiffSession {
    pub board_new: Board,
    pub spatial_indices_new: Vec<LayerSpatialIndex>,
    pub rev_b_paths: Vec<PathBuf>,
    pub alignment: AlignmentOffset,
    pub manual_overrides: HashMap<usize, Option<usize>>,
}

pub(super) struct CompletedProjectLoad {
    pub project_path: PathBuf,
    pub project: GkProject,
    pub board: Board,
    pub plan: ImportPlan,
    pub spatial_indices: Vec<LayerSpatialIndex>,
    pub netlist_index: Option<NetlistSpatialIndex>,
    pub preflight_report: pcb_drc::PreflightReport,
    pub resolved_paths: Vec<Option<PathBuf>>,
    pub base_snapshots: HashMap<pcb_ir::LayerId, Layer>,
    pub missing_files: Vec<MissingProjectFile>,
    pub changed_files: Vec<ChangedProjectFile>,
    pub loaded_diff: Option<LoadedDiffSession>,
}

struct ProjectSnapshot {
    project: GkProject,
    abs_source_roots: Vec<PathBuf>,
    abs_layer_paths: Vec<Option<PathBuf>>,
    cross_drive_count: usize,
}

pub(super) struct CompletedProjectSave {
    pub path: PathBuf,
    pub board_name: String,
    pub cross_drive_count: usize,
    pub board_gen: u64,
    pub edit_gen: u64,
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
            self.project_edit_gen = self.project_edit_gen.wrapping_add(1);
            if self.project_path.is_none() && self.config.sessions.autosave {
                self.session.autosave_dirty_since = Some(Instant::now());
            }
        }
    }

    /// Returns `true` when closing or replacing the active board requires a Save / Discard prompt.
    pub(super) fn needs_save_prompt(&self) -> bool {
        self.board.is_some() && self.project_path.is_some() && self.project_dirty
    }

    /// Route a board-replacing or app-closing action through the dirty-close guard.
    pub(super) fn request_board_action(&mut self, action: PendingBoardAction, ctx: &egui::Context) {
        if self.needs_save_prompt() {
            self.session.pending_unsaved_action = Some(action);
        } else {
            self.execute_board_action(action, ctx);
        }
    }

    /// Execute a board-replacing or app-closing action immediately (flushing dirty auto-save first).
    pub(super) fn execute_board_action(&mut self, action: PendingBoardAction, ctx: &egui::Context) {
        self.flush_autosave_sync();
        match action {
            PendingBoardAction::CloseApp => {
                self.session.allow_close_confirmed = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            PendingBoardAction::NewProject => self.new_project(),
            PendingBoardAction::CloseBoard => self.close_board_and_reset_session(),
            PendingBoardAction::OpenProjectDialog => self.open_project_dialog(ctx.clone()),
            PendingBoardAction::OpenProject(path) | PendingBoardAction::OpenRecent(path) => {
                self.open_project_from_path(path, ctx.clone());
            }
            PendingBoardAction::ImportFresh(paths) => self.stage_import_paths(&paths),
            PendingBoardAction::ApplyUpdate => self.apply_ready_update(ctx),
        }
    }

    /// Close the active board and clear project/auto-save session state.
    pub(super) fn close_board_and_reset_session(&mut self) {
        self.close_board();
        self.project_path = None;
        self.project_dirty = false;
        self.session.clear_autosave_state();
        self.missing_project_files.clear();
        self.excluded_files.clear();
    }

    /// Render the centered Unsaved Changes confirmation modal when a guarded action is pending (§3.4).
    pub(super) fn show_unsaved_changes_modal(&mut self, ctx: &egui::Context) {
        if self.session.pending_unsaved_action.is_none() {
            return;
        }
        let filename = self
            .project_path
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "project.gkproj".to_owned());

        let mut choice_save = false;
        let mut choice_discard = false;
        let mut choice_cancel = false;

        let modal = crate::widgets::app_modal(ctx, egui::Id::unique("unsaved_changes_modal")).show(
            ctx,
            |ui| {
                ui.set_min_width(360.0);
                ui.strong("Unsaved Changes");
                ui.add_space(6.0);
                ui.label(format!("Save changes to \"{filename}\" before continuing?"));
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    if crate::widgets::danger_outline_button(ui, "Discard").clicked() {
                        choice_discard = true;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if crate::widgets::primary_button(ui, "Save").clicked() {
                            choice_save = true;
                        }
                        if ui.button("Cancel").clicked() {
                            choice_cancel = true;
                        }
                    });
                });
            },
        );

        if choice_save {
            match self.save_project_sync() {
                Ok(()) => {
                    if let Some(action) = self.session.pending_unsaved_action.take() {
                        self.execute_board_action(action, ctx);
                    }
                }
                Err(err) => {
                    if matches!(
                        self.session.pending_unsaved_action.take(),
                        Some(PendingBoardAction::ApplyUpdate)
                    ) {
                        self.cancel_pending_apply_update();
                    }
                    self.show_toast(err);
                }
            }
        } else if choice_discard {
            if let Some(action) = self.session.pending_unsaved_action.take() {
                if matches!(action, PendingBoardAction::CloseApp) {
                    self.project_dirty = false;
                }
                self.execute_board_action(action, ctx);
            }
        } else if choice_cancel || modal.should_close() {
            let cancelled = self.session.pending_unsaved_action.take();
            if matches!(cancelled, Some(PendingBoardAction::ApplyUpdate)) {
                self.cancel_pending_apply_update();
            }
        }
    }

    /// Update the OS window title when board name, project path, or dirty flag changes (§3.4).
    pub(super) fn sync_window_title(&mut self, ctx: &egui::Context) {
        let title = if let Some(board) = &self.board {
            if let Some(proj_path) = &self.project_path {
                let name = proj_path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| board.name.clone());
                let dot = if self.project_dirty { " \u{2022}" } else { "" };
                format!("GerberKit — {name}{dot}")
            } else {
                format!("GerberKit — {}", board.name)
            }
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
        self.session.clear_autosave_state();
        self.missing_project_files.clear();
        self.layer_source_paths.clear();
        self.excluded_files.clear();
        self.base_layer_snapshots.clear();
        self.active_layer_idx = None;
        self.layer_transform_dialog.open = false;
        self.two_object_align = TwoObjectAlignState::default();
        self.pending_unload_layer = None;
        self.show_toast("Started new project");
    }
}
