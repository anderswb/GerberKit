//! Unified `File -> Import...` Dialog supporting multi-source selection, drag-and-drop,
//! and pre-import layer/format/diff review in a single window.

mod body;
mod format_popover;
mod header;
mod helpers;
mod side_pane;
mod table;
#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use pcb_import::{CoordinateFormat, DetectionSource, ImportMode, ImportPlan, Units, stage_paths};
use pcb_ir::{Board, FilePolarity, LayerRole};

pub use format_popover::FormatPopoverKind;
pub use table::role_short_label;

use crate::widgets::centered_tool_viewport_builder;
use format_popover::{FormatPopoverState, default_format_for_kind, file_matches_popover_kind};
use side_pane::{MiniPreviewCache, SidePaneTab};

use helpers::{auto_link_staged_files, choose_smart_mode};
pub(super) use helpers::{file_kind_label, secondary_label, source_badge};
/// Whether the unified dialog is importing new sources or editing the currently loaded board.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ImportDialogMode {
    #[default]
    ImportNew,
    EditLoadedBoard,
}

/// Result returned when the user commits the Import / Stackup Editor dialog.
#[derive(Debug, Clone)]
pub struct ImportDialogCommit {
    pub plan: ImportPlan,
    pub mode: ImportMode,
    pub sources: Vec<PathBuf>,
    pub is_edit_loaded: bool,
}

/// Preserved per-file user edits carried across additive re-staging.
#[derive(Debug, Clone)]
struct FileEditSnapshot {
    include: bool,
    role: LayerRole,
    polarity: FilePolarity,
    format_override: Option<CoordinateFormat>,
    ipc356_units_override: Option<Units>,
    detection_source: DetectionSource,
    compare_old_layer: Option<usize>,
}

#[derive(Debug, Default)]
pub struct ImportDialogState {
    pub open: bool,
    pub dialog_mode: ImportDialogMode,
    pub sources: Vec<PathBuf>,
    pub plan: Option<ImportPlan>,
    pub mode: ImportMode,
    mode_locked_by_user: bool,
    links_initialized: bool,
    error_banner: Option<String>,
    focused_file: Option<String>,
    format_popover: Option<FormatPopoverState>,
    side_pane_tab: SidePaneTab,
    preview_cache: MiniPreviewCache,
    highlighted_advisor_rows: HashSet<usize>,
    scroll_to_row: Option<usize>,
    confirmed_autofit: HashSet<String>,
    primary_outline_file: Option<String>,
    stackup_manually_reordered: bool,
    review_confirm_open: bool,
    info_copied: bool,
}

impl ImportDialogState {
    /// Open the unified Import dialog in its empty state so the user can add files, archives,
    /// or folders, or drop them onto the window.
    pub fn open_empty(&mut self, existing_board: Option<&Board>) {
        self.dialog_mode = ImportDialogMode::ImportNew;
        self.sources.clear();
        self.plan = None;
        self.error_banner = None;
        self.focused_file = None;
        self.format_popover = None;
        self.side_pane_tab = SidePaneTab::Preview;
        self.preview_cache.clear();
        self.highlighted_advisor_rows.clear();
        self.scroll_to_row = None;
        self.confirmed_autofit.clear();
        self.primary_outline_file = None;
        self.stackup_manually_reordered = false;
        self.review_confirm_open = false;
        self.info_copied = false;
        self.mode = ImportMode::Replace;
        self.mode_locked_by_user = false;
        self.links_initialized = existing_board.is_none();
        self.open = true;
    }

    /// Re-open the dialog in `EditLoadedBoard` mode to edit stackup order, layer roles,
    /// polarity, or Gerber/Drill coordinate formats for the currently loaded board.
    pub fn open_edit_loaded_board(
        &mut self,
        plan: &ImportPlan,
        sources: &[PathBuf],
        focus_file: Option<&str>,
        open_format_popover: Option<FormatPopoverKind>,
    ) {
        self.dialog_mode = ImportDialogMode::EditLoadedBoard;
        self.sources = sources.to_vec();
        self.plan = Some(plan.clone());
        self.mode = ImportMode::Replace;
        self.mode_locked_by_user = true;
        self.links_initialized = false;
        self.error_banner = None;
        self.focused_file = focus_file.map(str::to_owned);
        self.side_pane_tab = if open_format_popover.is_some() {
            SidePaneTab::Format
        } else if focus_file.is_some() {
            SidePaneTab::LayerInfo
        } else {
            SidePaneTab::Preview
        };
        self.preview_cache.clear();
        self.highlighted_advisor_rows.clear();
        self.scroll_to_row = None;
        self.confirmed_autofit.clear();
        self.primary_outline_file = None;
        self.stackup_manually_reordered = false;
        self.review_confirm_open = false;
        self.info_copied = false;
        self.format_popover = open_format_popover.map(|kind| {
            let scoped_file = focus_file.and_then(|ff| {
                plan.files
                    .iter()
                    .find(|f| f.relative_path == ff && file_matches_popover_kind(f.kind, kind))
                    .map(|f| f.relative_path.clone())
            });
            let seed_fmt = scoped_file
                .as_deref()
                .and_then(|p| {
                    plan.files
                        .iter()
                        .find(|f| f.relative_path == p)
                        .and_then(|f| f.effective_format())
                })
                .or_else(|| {
                    plan.files
                        .iter()
                        .find(|f| file_matches_popover_kind(f.kind, kind))
                        .and_then(|f| f.effective_format())
                })
                .unwrap_or_else(|| default_format_for_kind(kind));
            FormatPopoverState {
                kind,
                target_file: scoped_file,
                draft: seed_fmt,
            }
        });
        self.open = true;
    }

    /// Open the unified Import dialog pre-configured for `Compare (Diff)` mode.
    pub fn open_for_diff(&mut self, existing_board: Option<&Board>) {
        self.open_empty(existing_board);
        if existing_board.is_some() {
            self.mode = ImportMode::Diff;
            self.mode_locked_by_user = true;
        }
    }

    /// Open the unified Import dialog pre-configured for `Append` mode (e.g. adding a netlist).
    pub fn open_for_append(&mut self, existing_board: Option<&Board>) {
        self.open_empty(existing_board);
        if existing_board.is_some() {
            self.mode = ImportMode::Append;
            self.mode_locked_by_user = true;
        }
    }

    /// Replace any staged sources with `paths`, stage them, and open the dialog.
    pub fn stage_fresh(
        &mut self,
        paths: &[PathBuf],
        existing_board: Option<&Board>,
        forced_mode: Option<ImportMode>,
    ) {
        self.dialog_mode = ImportDialogMode::ImportNew;
        self.sources.clear();
        for p in paths {
            if !self.sources.contains(p) {
                self.sources.push(p.clone());
            }
        }
        self.plan = None;
        self.error_banner = None;
        self.focused_file = None;
        self.format_popover = None;
        self.side_pane_tab = SidePaneTab::Preview;
        self.preview_cache.clear();
        self.highlighted_advisor_rows.clear();
        self.scroll_to_row = None;
        self.confirmed_autofit.clear();
        self.primary_outline_file = None;
        self.stackup_manually_reordered = false;
        self.review_confirm_open = false;
        self.info_copied = false;
        self.links_initialized = false;
        if let Some(m) = forced_mode {
            self.mode = if existing_board.is_some() {
                m
            } else {
                ImportMode::Replace
            };
            self.mode_locked_by_user = existing_board.is_some();
        } else {
            self.mode_locked_by_user = false;
        }
        self.open = true;
        self.restage(existing_board, None);
    }

    /// Append additional file/folder/archive paths to the currently staged sources and re-stage.
    pub fn add_paths(&mut self, paths: &[PathBuf], existing_board: Option<&Board>) {
        let prev_len = self.sources.len();
        for p in paths {
            if !self.sources.contains(p) {
                self.sources.push(p.clone());
            }
        }
        self.open = true;
        if self.sources.len() == prev_len && self.plan.is_some() {
            return;
        }
        self.restage(existing_board, Some(prev_len));
    }

    /// Close the dialog and discard all staged state.
    pub fn close(&mut self) {
        self.open = false;
        self.dialog_mode = ImportDialogMode::ImportNew;
        self.sources.clear();
        self.plan = None;
        self.error_banner = None;
        self.focused_file = None;
        self.format_popover = None;
        self.side_pane_tab = SidePaneTab::Preview;
        self.preview_cache.clear();
        self.highlighted_advisor_rows.clear();
        self.scroll_to_row = None;
        self.confirmed_autofit.clear();
        self.primary_outline_file = None;
        self.stackup_manually_reordered = false;
        self.review_confirm_open = false;
        self.info_copied = false;
        self.mode_locked_by_user = false;
        self.links_initialized = false;
    }

    /// Headless UI capture helper: select the first staged geometry file and open Layer Info.
    pub fn capture_open_layer_info(&mut self) {
        if let Some(plan) = &self.plan {
            let first = plan
                .files
                .iter()
                .find(|f| f.include)
                .or_else(|| plan.files.first())
                .map(|f| f.relative_path.clone());
            self.focused_file = first;
            self.side_pane_tab = SidePaneTab::LayerInfo;
        }
    }

    /// Headless UI capture helper: select the first staged copper layer and open Layer Info.
    pub fn capture_focus_copper_row(&mut self) {
        if let Some(plan) = &self.plan
            && let Some((idx, file)) = plan
                .files
                .iter()
                .enumerate()
                .find(|(_, f)| f.include && matches!(f.role, LayerRole::Copper { .. }))
        {
            self.focused_file = Some(file.relative_path.clone());
            self.scroll_to_row = Some(idx);
            self.format_popover = None;
            self.side_pane_tab = SidePaneTab::LayerInfo;
        }
    }

    /// Headless UI capture helper: select the first staged drill/rout file and open Layer Info.
    pub fn capture_focus_drill_row(&mut self) {
        if let Some(plan) = &self.plan
            && let Some((idx, file)) = plan.files.iter().enumerate().find(|(_, f)| {
                f.include
                    && matches!(
                        f.kind,
                        pcb_import::DetectedFileKind::NcDrill
                            | pcb_import::DetectedFileKind::NcRout
                    )
            })
        {
            self.focused_file = Some(file.relative_path.clone());
            self.scroll_to_row = Some(idx);
            self.format_popover = None;
            self.side_pane_tab = SidePaneTab::LayerInfo;
        }
    }

    /// Headless UI capture helper: open the Import Advisor panel.
    pub fn capture_open_advisor(&mut self) {
        if self.plan.is_some() {
            self.side_pane_tab = SidePaneTab::Advisor;
        }
    }

    /// Headless UI capture helper: open the Gerber or Drill coordinate format editor.
    pub fn capture_open_format_popover(&mut self, kind: FormatPopoverKind) {
        if let Some(plan) = &self.plan {
            let seed = plan
                .files
                .iter()
                .find(|f| file_matches_popover_kind(f.kind, kind))
                .and_then(|f| f.effective_format())
                .unwrap_or_else(|| default_format_for_kind(kind));
            self.format_popover = Some(FormatPopoverState {
                kind,
                target_file: None,
                draft: seed,
            });
            self.side_pane_tab = SidePaneTab::Format;
            self.focused_file = None;
        }
    }

    fn restage(&mut self, existing_board: Option<&Board>, rollback_len: Option<usize>) {
        if self.sources.is_empty() {
            self.plan = None;
            self.error_banner = None;
            self.links_initialized = false;
            return;
        }

        let prev_edits: HashMap<String, FileEditSnapshot> = self
            .plan
            .as_ref()
            .map(|p| {
                p.files
                    .iter()
                    .map(|f| {
                        (
                            f.relative_path.clone(),
                            FileEditSnapshot {
                                include: f.include,
                                role: f.role,
                                polarity: f.polarity,
                                format_override: f.format_override,
                                ipc356_units_override: f.ipc356_units_override,
                                detection_source: f.detection_source,
                                compare_old_layer: f.compare_old_layer,
                            },
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();

        match stage_paths(&self.sources) {
            Ok(mut plan) => {
                // Re-apply prior per-file edits for files that were already staged
                for f in &mut plan.files {
                    if let Some(prev) = prev_edits.get(&f.relative_path) {
                        f.include = prev.include;
                        if prev.format_override.is_some() {
                            f.format_override = prev.format_override;
                        }
                        if prev.detection_source == DetectionSource::UserOverride {
                            f.role = prev.role;
                            f.polarity = prev.polarity;
                            f.ipc356_units_override = prev.ipc356_units_override;
                            f.detection_source = prev.detection_source;
                        }
                        f.compare_old_layer = prev.compare_old_layer;
                    }
                }

                if !self.mode_locked_by_user {
                    self.mode = choose_smart_mode(&self.sources, &plan, existing_board);
                } else if existing_board.is_none() {
                    self.mode = ImportMode::Replace;
                }

                if let Some(board) = existing_board {
                    auto_link_staged_files(&mut plan, board);
                    self.links_initialized = true;
                } else {
                    self.links_initialized = false;
                }

                self.plan = Some(plan);
                self.error_banner = None;
            }
            Err(err) => {
                // If we already had a valid staged plan and adding new sources failed,
                // keep the existing valid plan and roll back the newly added bad paths.
                if let Some(prev_len) = rollback_len
                    && self.plan.is_some()
                {
                    self.sources.truncate(prev_len);
                }
                self.error_banner = Some(format!("Could not stage files: {err}"));
            }
        }
    }

    /// Show the unified Import / Stackup & Formats dialog; returns `Some(commit)` when applied.
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        existing_board: Option<&Board>,
    ) -> Option<ImportDialogCommit> {
        if !self.open {
            return None;
        }
        let is_edit_mode = self.dialog_mode == ImportDialogMode::EditLoadedBoard;
        let mut committed: Option<ImportDialogCommit> = None;
        let mut keep_open = self.open;
        let mut cancelled = false;
        let mut pending_add_paths: Vec<PathBuf> = Vec::new();
        let mut pending_remove_idx: Option<usize> = None;
        let mut pending_clear = false;

        let mut render_contents = |ui: &mut egui::Ui| {
            // Handle drag-and-drop directly onto the Import dialog window
            let (dropped_here, hovering_here) = ui.ctx().input(|i| {
                let dropped: Vec<PathBuf> = i
                    .raw
                    .dropped_files
                    .iter()
                    .map(|f| f.path().to_path_buf())
                    .collect();
                (dropped, !i.raw.hovered_files.is_empty())
            });
            if !dropped_here.is_empty() {
                pending_add_paths.extend(dropped_here);
            }

            // Keyboard shortcuts inside the Import dialog (when no text box has focus)
            let wants_kb = ui.ctx().egui_wants_keyboard_input();
            if !wants_kb && ui.ctx().input(|i| i.key_pressed(egui::Key::Escape)) {
                cancelled = true;
            }
            let enter_pressed = !wants_kb && ui.ctx().input(|i| i.key_pressed(egui::Key::Enter));

            self.show_header_and_banners(
                ui,
                existing_board,
                is_edit_mode,
                &mut pending_add_paths,
                &mut pending_remove_idx,
                &mut pending_clear,
            );
            self.show_body_and_footer(
                ui,
                existing_board,
                is_edit_mode,
                hovering_here,
                enter_pressed,
                &mut committed,
                &mut cancelled,
            );
        };

        let window_title = if is_edit_mode {
            "Edit Stackup & Formats"
        } else {
            "Import"
        };
        if ctx.embed_viewports() {
            let mut win_open = true;
            let avail = ctx.content_rect().size();
            let win_w = (avail.x - 32.0).clamp(760.0, 1280.0);
            let win_h = (avail.y - 48.0).clamp(420.0, 680.0);
            egui::Window::new(window_title)
                .id(egui::Id::unique("gerberkit_import_embedded_window"))
                .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
                .fixed_size([win_w, win_h])
                .collapsible(false)
                .resizable(false)
                .open(&mut win_open)
                .show(ctx, |ui| {
                    render_contents(ui);
                });
            if !win_open {
                keep_open = false;
            }
        } else {
            let builder = centered_tool_viewport_builder(
                ctx,
                window_title,
                [1280.0, 680.0],
                Some([760.0, 420.0]),
                true,
            )
            .with_drag_and_drop(true);

            ctx.show_viewport_immediate(
                egui::ViewportId::from_hash_of("import_manufacturing_package_viewport"),
                builder,
                |ui, class| {
                    if ui.ctx().input(|i| i.viewport().close_requested()) {
                        keep_open = false;
                    }
                    if class == egui::ViewportClass::Immediate {
                        egui::CentralPanel::default().show(ui, &mut render_contents);
                    } else {
                        render_contents(ui);
                    }
                },
            );
        }

        // Apply deferred source mutations after the viewport closure releases `self` borrows
        if pending_clear {
            self.sources.clear();
            self.plan = None;
            self.error_banner = None;
            self.links_initialized = false;
            if !self.mode_locked_by_user {
                self.mode = ImportMode::Replace;
            }
        } else if let Some(idx) = pending_remove_idx {
            if idx < self.sources.len() {
                self.sources.remove(idx);
                self.restage(existing_board, None);
            }
        } else if !pending_add_paths.is_empty() {
            self.add_paths(&pending_add_paths, existing_board);
        }

        if committed.is_some() || !keep_open || cancelled {
            self.close();
        }
        committed
    }
}
