//! Unified `File -> Import...` Dialog supporting multi-source selection, drag-and-drop,
//! and pre-import layer/format/diff review in a single window.

mod format_popover;
mod side_pane;
mod table;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use pcb_diff::{StagedLinkCandidate, suggest_staged_links};
use pcb_import::{
    AdvisorLevel, CoordinateFormat, DetectedFileKind, DetectionSource, FormatSource, ImportMode,
    ImportPlan, Units, refresh_advisor_file_indices, sort_plan_by_stackup, stage_paths,
};
use pcb_ir::{Board, FilePolarity, LayerRole};

pub use format_popover::FormatPopoverKind;
pub use table::role_short_label;

use crate::widgets::{centered_tool_viewport_builder, primary_button_sized, warning_amber};
use format_popover::{FormatPopoverState, default_format_for_kind, file_matches_popover_kind};
use side_pane::{MiniPreviewCache, SidePaneTab, show_side_pane};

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

            // ── Top Source-Selection Bar ──────────────────────────────────────────
            ui.horizontal_wrapped(|ui| {
                if ui
                    .button("+ Add Files / Archive...")
                    .on_hover_text(
                        "Pick one or more Gerber, Excellon/XNC, .gbrjob, IPC-D-356, or .zip files",
                    )
                    .clicked()
                    && let Some(files) = rfd::FileDialog::new()
                        .set_title("Add PCB Files or Archive")
                        .pick_files()
                {
                    pending_add_paths.extend(files);
                }
                if ui
                    .button("+ Add Folder...")
                    .on_hover_text(
                        "Pick a manufacturing folder (searches subfolders automatically)",
                    )
                    .clicked()
                    && let Some(folder) = rfd::FileDialog::new()
                        .set_title("Add Manufacturing Folder")
                        .pick_folder()
                {
                    pending_add_paths.push(folder);
                }
                if !is_edit_mode && !self.sources.is_empty() {
                    ui.separator();
                    if ui
                        .button("Clear")
                        .on_hover_text("Remove all staged sources")
                        .clicked()
                    {
                        pending_clear = true;
                    }
                }

                // Right-aligned bulk & per-file coordinate format buttons
                let gerber_count = self.plan.as_ref().map_or(0, |p| {
                    p.files
                        .iter()
                        .filter(|f| f.kind == DetectedFileKind::Gerber)
                        .count()
                });
                let drill_count = self.plan.as_ref().map_or(0, |p| {
                    p.files
                        .iter()
                        .filter(|f| {
                            matches!(f.kind, DetectedFileKind::NcDrill | DetectedFileKind::NcRout)
                        })
                        .count()
                });
                let any_gerber_ovr = self.plan.as_ref().is_some_and(|p| {
                    p.files
                        .iter()
                        .any(|f| f.kind == DetectedFileKind::Gerber && f.format_override.is_some())
                });
                let any_drill_ovr = self.plan.as_ref().is_some_and(|p| {
                    p.files.iter().any(|f| {
                        matches!(f.kind, DetectedFileKind::NcDrill | DetectedFileKind::NcRout)
                            && f.format_override.is_some()
                    })
                });
                let accent_col = warning_amber(ui.visuals().dark_mode);

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let advisor_count = self.plan.as_ref().map_or(0, |p| p.advisor_notes.len());
                    let has_attention = self.plan.as_ref().is_some_and(|p| {
                        p.advisor_notes
                            .iter()
                            .any(|n| n.level == AdvisorLevel::Attention)
                    });
                    let advisor_open = self.side_pane_tab == SidePaneTab::Advisor;
                    let advisor_text = if advisor_count > 0 {
                        format!("Advisor ({advisor_count})")
                    } else {
                        "Advisor".into()
                    };
                    let advisor_label = if has_attention && !advisor_open {
                        egui::RichText::new(advisor_text).color(accent_col)
                    } else {
                        egui::RichText::new(advisor_text)
                    };
                    if ui
                        .add_enabled(
                            self.plan.is_some(),
                            egui::Button::new(advisor_label).selected(advisor_open),
                        )
                        .on_hover_text(
                            "Show quirks, heuristics, and workarounds applied while importing these files",
                        )
                        .clicked()
                    {
                        self.side_pane_tab = if advisor_open {
                            SidePaneTab::Preview
                        } else {
                            SidePaneTab::Advisor
                        };
                        self.info_copied = false;
                    }

                    let info_open = self.side_pane_tab == SidePaneTab::LayerInfo;
                    if ui
                        .add_enabled(
                            self.plan.is_some(),
                            egui::Button::new("Layer Info").selected(info_open),
                        )
                        .on_hover_text(
                            "Inspect detected EDA tool, companion parameter files, and selected layer provenance",
                        )
                        .clicked()
                    {
                        self.side_pane_tab = if info_open {
                            SidePaneTab::Preview
                        } else {
                            SidePaneTab::LayerInfo
                        };
                        self.info_copied = false;
                    }

                    ui.separator();

                    let drill_open = self.side_pane_tab == SidePaneTab::Format
                        && self
                            .format_popover
                            .as_ref()
                            .is_some_and(|p| p.kind == FormatPopoverKind::Drill);
                    let drill_label = if any_drill_ovr {
                        egui::RichText::new("Drill Format*...").color(accent_col)
                    } else {
                        egui::RichText::new("Drill Format...")
                    };
                    if ui
                        .add_enabled(
                            drill_count > 0,
                            egui::Button::new(drill_label).selected(drill_open),
                        )
                        .on_hover_text("Configure Excellon / XNC drill & rout coordinate format")
                        .clicked()
                    {
                        if drill_open {
                            self.side_pane_tab = SidePaneTab::Preview;
                        } else {
                            let seed = self
                                .plan
                                .as_ref()
                                .and_then(|p| {
                                    p.files
                                        .iter()
                                        .find(|f| {
                                            matches!(
                                                f.kind,
                                                DetectedFileKind::NcDrill
                                                    | DetectedFileKind::NcRout
                                            )
                                        })
                                        .and_then(|f| f.effective_format())
                                })
                                .unwrap_or_else(|| {
                                    default_format_for_kind(FormatPopoverKind::Drill)
                                });
                            self.format_popover = Some(FormatPopoverState {
                                kind: FormatPopoverKind::Drill,
                                target_file: None,
                                draft: seed,
                            });
                            self.side_pane_tab = SidePaneTab::Format;
                        }
                    }

                    let gerber_open = self.side_pane_tab == SidePaneTab::Format
                        && self
                            .format_popover
                            .as_ref()
                            .is_some_and(|p| p.kind == FormatPopoverKind::Gerber);
                    let gerber_label = if any_gerber_ovr {
                        egui::RichText::new("Gerber Format*...").color(accent_col)
                    } else {
                        egui::RichText::new("Gerber Format...")
                    };
                    if ui
                        .add_enabled(
                            gerber_count > 0,
                            egui::Button::new(gerber_label).selected(gerber_open),
                        )
                        .on_hover_text("Configure Gerber coordinate format (%MO / %FS override)")
                        .clicked()
                    {
                        if gerber_open {
                            self.side_pane_tab = SidePaneTab::Preview;
                        } else {
                            let seed = self
                                .plan
                                .as_ref()
                                .and_then(|p| {
                                    p.files
                                        .iter()
                                        .find(|f| f.kind == DetectedFileKind::Gerber)
                                        .and_then(|f| f.effective_format())
                                })
                                .unwrap_or_else(|| {
                                    default_format_for_kind(FormatPopoverKind::Gerber)
                                });
                            self.format_popover = Some(FormatPopoverState {
                                kind: FormatPopoverKind::Gerber,
                                target_file: None,
                                draft: seed,
                            });
                            self.side_pane_tab = SidePaneTab::Format;
                        }
                    }
                });
            });

            // ── Source Chips Row ──────────────────────────────────────────────────
            if !self.sources.is_empty() {
                ui.add_space(2.0);
                ui.horizontal_wrapped(|ui| {
                    secondary_label(ui, "Sources:");
                    for (idx, src) in self.sources.iter().enumerate() {
                        let chip_label = source_chip_label(src);
                        let full_path = src.display().to_string();
                        egui::Frame::group(ui.style())
                            .inner_margin(egui::Margin::symmetric(6, 2))
                            .corner_radius(egui::CornerRadius::same(4))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 4.0;
                                    ui.label(&chip_label).on_hover_text(&full_path);
                                    if ui
                                        .add(egui::Button::new("×").frame(false))
                                        .on_hover_text(format!("Remove {chip_label}"))
                                        .clicked()
                                    {
                                        pending_remove_idx = Some(idx);
                                    }
                                });
                            });
                    }
                });
            }

            // ── Inline Error Banner ───────────────────────────────────────────────
            if let Some(err_msg) = self.error_banner.clone() {
                ui.add_space(4.0);
                let mut dismiss = false;
                egui::Frame::group(ui.style())
                    .fill(egui::Color32::from_rgba_unmultiplied(210, 50, 50, 32))
                    .stroke(egui::Stroke::new(1.0, egui::Color32::from_rgb(210, 80, 80)))
                    .inner_margin(egui::Margin::symmetric(8, 5))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let err_col = if ui.visuals().dark_mode {
                                egui::Color32::from_rgb(255, 115, 115)
                            } else {
                                egui::Color32::from_rgb(185, 28, 28)
                            };
                            ui.colored_label(err_col, &err_msg);
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui.small_button("×").clicked() {
                                        dismiss = true;
                                    }
                                },
                            );
                        });
                    });
                if dismiss {
                    self.error_banner = None;
                }
            }

            ui.separator();

            // ── Target Mode Selector (when a board is already loaded, ImportNew mode only)
            if !is_edit_mode && let Some(old_board) = existing_board {
                let prev_mode = self.mode;
                ui.horizontal_wrapped(|ui| {
                    ui.strong("Target:");
                    ui.radio_value(&mut self.mode, ImportMode::Replace, "Replace Board")
                        .on_hover_text("Discard the current board and load this package fresh");
                    ui.radio_value(&mut self.mode, ImportMode::Append, "Append Layers")
                        .on_hover_text(
                            "Add imported layers or netlist alongside existing ones (preserves camera & colors)",
                        );
                    ui.radio_value(
                        &mut self.mode,
                        ImportMode::OverwriteMatching,
                        "Overwrite Matching",
                    )
                    .on_hover_text(
                        "Replace existing layers with the same filename (preserving colors & visibility) and append new ones",
                    );
                    ui.radio_value(&mut self.mode, ImportMode::Diff, "Compare (Diff)")
                        .on_hover_text(
                            "Load as New revision and compare against the currently loaded Old board",
                        );
                });
                if self.mode != prev_mode {
                    self.mode_locked_by_user = true;
                }
                if let Some(plan) = &mut self.plan {
                    if self.mode == ImportMode::Diff && !self.links_initialized {
                        auto_link_staged_files(plan, old_board);
                        self.links_initialized = true;
                    }
                    if self.mode == ImportMode::Diff {
                        let linked_count = plan
                            .files
                            .iter()
                            .filter(|f| f.include && f.compare_old_layer.is_some())
                            .count();
                        let new_only_count = plan
                            .files
                            .iter()
                            .filter(|f| {
                                f.include
                                    && f.compare_old_layer.is_none()
                                    && matches!(
                                        f.kind,
                                        DetectedFileKind::Gerber
                                            | DetectedFileKind::NcDrill
                                            | DetectedFileKind::NcRout
                                            | DetectedFileKind::PickAndPlace
                                    )
                            })
                            .count();
                        let ref_old_count = old_board.layers.len().saturating_sub(linked_count);
                        ui.horizontal_wrapped(|ui| {
                            secondary_label(
                                ui,
                                format!(
                                    "Diff vs \"{}\": {linked_count} linked · {new_only_count} new only · {ref_old_count} unlinked old kept as reference",
                                    old_board.name
                                ),
                            );
                        });
                    }
                }
            } else {
                self.mode = ImportMode::Replace;
            }

            // ── Body: Empty Drop Zone OR Staged File Review Table ─────────────────
            let Some(plan) = &mut self.plan else {
                let drop_h = (ui.available_height() - 42.0).max(140.0);
                let border_color = if hovering_here {
                    ui.visuals().selection.stroke.color
                } else {
                    ui.visuals().widgets.noninteractive.bg_stroke.color
                };
                let fill_color = if hovering_here {
                    ui.visuals().selection.bg_fill.gamma_multiply(0.25)
                } else {
                    ui.visuals().extreme_bg_color.gamma_multiply(0.5)
                };
                egui::Frame::NONE
                    .fill(fill_color)
                    .stroke(egui::Stroke::new(if hovering_here { 2.0 } else { 1.0 }, border_color))
                    .corner_radius(egui::CornerRadius::same(8))
                    .show(ui, |ui| {
                        ui.set_min_size(egui::vec2(ui.available_width(), drop_h));
                        ui.vertical_centered(|ui| {
                            ui.add_space((drop_h * 0.5 - 32.0).max(16.0));
                            ui.label(
                                egui::RichText::new(if hovering_here {
                                    "Release to add files, folders, or archives"
                                } else {
                                    "Drop files, folders, or .zip archives here"
                                })
                                .size(16.0)
                                .strong(),
                            );
                            ui.add_space(6.0);
                            secondary_label(
                                ui,
                                "Gerber (RS-274X / X2) · Excellon / XNC drills & routs · .gbrjob · IPC-D-356 netlists",
                            );
                        });
                    });

                ui.add_space(6.0);
                ui.separator();
                ui.horizontal(|ui| {
                    secondary_label(ui, "0 files staged");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let commit_label = match self.mode {
                            ImportMode::Replace => "Import Board",
                            ImportMode::Append => "Append Layers",
                            ImportMode::OverwriteMatching => "Overwrite & Append",
                            ImportMode::Diff => "Start Diff",
                        };
                        ui.add_enabled(false, egui::Button::new(commit_label))
                            .on_disabled_hover_text("Add at least one file to import");
                        if ui.button("Cancel").clicked() {
                            cancelled = true;
                        }
                    });
                });
                return;
            };

            ui.add_space(3.0);
            ui.horizontal_wrapped(|ui| {
                ui.label("Board Name:");
                ui.add(egui::TextEdit::singleline(&mut plan.board_name).desired_width(240.0));
                ui.separator();
                let included = plan.files.iter().filter(|f| f.include).count();
                let count_copy = if is_edit_mode {
                    format!("{included} / {} files in board", plan.files.len())
                } else {
                    format!(
                        "{included} / {} files selected for import",
                        plan.files.len()
                    )
                };
                ui.label(count_copy);
                if let Some(specs) = &plan.specs
                    && let Some(cu) = specs.copper_layer_count
                {
                    ui.separator();
                    secondary_label(ui, format!("{cu}-layer stackup detected"));
                }
            });
            ui.add_space(2.0);

            // Compact detected EDA / companion summary strip
            if plan.provenance.detected_eda.is_some() || !plan.provenance.companion_files.is_empty()
            {
                ui.horizontal_wrapped(|ui| {
                    if let Some(eda) = &plan.provenance.detected_eda {
                        secondary_label(ui, "Detected:");
                        let eda_resp = ui.label(
                            egui::RichText::new(eda)
                                .strong()
                                .color(ui.visuals().strong_text_color()),
                        );
                        if let Some(ev) = &plan.provenance.eda_evidence {
                            eda_resp.on_hover_text(ev);
                        }
                    }
                    if !plan.provenance.companion_files.is_empty() {
                        if plan.provenance.detected_eda.is_some() {
                            secondary_label(ui, "·");
                        }
                        let names: Vec<&str> = plan
                            .provenance
                            .companion_files
                            .iter()
                            .map(|c| {
                                c.relative_path
                                    .rsplit('/')
                                    .next()
                                    .unwrap_or(&c.relative_path)
                            })
                            .collect();
                        secondary_label(ui, format!("Metadata: {}", names.join(", ")));
                    }
                });
            }

            // Multiple Board Outlines inline selector (CAM-07)
            let outline_paths: Vec<String> = plan
                .files
                .iter()
                .filter(|f| f.include && matches!(f.role, LayerRole::Outline { .. }))
                .map(|f| f.relative_path.clone())
                .collect();
            if outline_paths.len() > 1 {
                if self
                    .primary_outline_file
                    .as_deref()
                    .is_none_or(|p| !outline_paths.iter().any(|o| o == p))
                {
                    self.primary_outline_file = outline_paths.first().cloned();
                }
                let amber = warning_amber(ui.visuals().dark_mode);
                ui.add_space(3.0);
                egui::Frame::NONE
                    .fill(ui.visuals().faint_bg_color)
                    .stroke(egui::Stroke::new(1.0, amber))
                    .corner_radius(egui::CornerRadius::same(4))
                    .inner_margin(egui::Margin::symmetric(8, 4))
                    .show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.colored_label(
                                amber,
                                egui::RichText::new("Primary Outline:").strong(),
                            );
                            for path in &outline_paths {
                                let short = path.rsplit(['/', '\\']).next().unwrap_or(path);
                                let sel = self.primary_outline_file.as_deref() == Some(path.as_str());
                                if ui.radio(sel, short).clicked() {
                                    self.primary_outline_file = Some(path.clone());
                                }
                            }
                            if ui
                                .small_button("Reclassify others as Cutout")
                                .on_hover_text(
                                    "Keep only the selected primary outline and mark the other outline files as Cutout",
                                )
                                .clicked()
                                && let Some(primary) = self.primary_outline_file.as_deref()
                            {
                                for f in &mut plan.files {
                                    if f.include
                                        && matches!(f.role, LayerRole::Outline { .. })
                                        && f.relative_path != primary
                                    {
                                        f.role = LayerRole::Cutout;
                                        f.detection_source = DetectionSource::UserOverride;
                                    }
                                }
                                refresh_advisor_file_indices(plan);
                            }
                        });
                    });
            }

            ui.separator();

            // ── Horizontal 65% / 35% Split: Full-Height File Table + Right-Docked Side Pane (UX-10, Flow-1)
            let is_diff_mode =
                !is_edit_mode && self.mode == ImportMode::Diff && existing_board.is_some();
            let footer_reserve = if self.review_confirm_open { 72.0 } else { 38.0 };
            let split_h = (ui.available_height() - footer_reserve).max(160.0);
            let total_w = ui.available_width().max(520.0);
            let side_w = (total_w * 0.35).clamp(290.0, 440.0);
            let table_w = (total_w - side_w - 10.0).max(280.0);

            let mut table_actions = table::TableActions {
                open_popover_for: None,
                toggle_filename_info: None,
                reordered: false,
            };
            let mut side_actions = side_pane::SidePaneActions::default();

            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;

                // Left (~65%): Full-height partitioned file table
                ui.allocate_ui_with_layout(
                    egui::vec2(table_w, split_h),
                    egui::Layout::top_down(egui::Align::LEFT),
                    |ui| {
                        table_actions = table::show_review_table(
                            ui,
                            plan,
                            existing_board,
                            is_diff_mode,
                            self.side_pane_tab == SidePaneTab::LayerInfo,
                            self.focused_file.as_deref(),
                            &self.highlighted_advisor_rows,
                            &mut self.scroll_to_row,
                            &mut self.confirmed_autofit,
                        );
                    },
                );

                // Right (~35%): Contextual Side Pane (Preview / Advisor / Layer Info / Format)
                ui.allocate_ui_with_layout(
                    egui::vec2(side_w, split_h),
                    egui::Layout::top_down(egui::Align::LEFT),
                    |ui| {
                        egui::Frame::NONE
                            .fill(ui.visuals().faint_bg_color.gamma_multiply(0.6))
                            .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
                            .corner_radius(egui::CornerRadius::same(6))
                            .inner_margin(egui::Margin::symmetric(10, 8))
                            .show(ui, |ui| {
                                ui.set_min_size(egui::vec2(
                                    (side_w - 20.0).max(200.0),
                                    (split_h - 16.0).max(120.0),
                                ));
                                ui.set_max_size(egui::vec2(
                                    (side_w - 20.0).max(200.0),
                                    (split_h - 16.0).max(120.0),
                                ));
                                side_actions = show_side_pane(
                                    ui,
                                    plan,
                                    &mut self.side_pane_tab,
                                    &mut self.preview_cache,
                                    &mut self.focused_file,
                                    &mut self.format_popover,
                                    &mut self.info_copied,
                                );
                            });
                    },
                );
            });

            if table_actions.reordered {
                self.stackup_manually_reordered = true;
            }
            if let Some((kind, path, fmt)) = table_actions.open_popover_for {
                self.format_popover = Some(FormatPopoverState {
                    kind,
                    target_file: Some(path),
                    draft: fmt,
                });
                self.side_pane_tab = SidePaneTab::Format;
            }
            if let Some(path) = table_actions.toggle_filename_info {
                if self.focused_file.as_deref() == Some(path.as_str())
                    && self.side_pane_tab == SidePaneTab::LayerInfo
                {
                    self.focused_file = None;
                    self.side_pane_tab = SidePaneTab::Preview;
                } else {
                    self.focused_file = Some(path);
                    self.side_pane_tab = SidePaneTab::LayerInfo;
                    self.info_copied = false;
                }
            }
            if let Some(rows) = side_actions.highlight_advisor_rows {
                self.highlighted_advisor_rows = rows.into_iter().collect();
                self.scroll_to_row = side_actions.scroll_to_row;
            } else if side_actions.clear_advisor_highlight {
                self.highlighted_advisor_rows.clear();
            }

            // Subtle hover border cue when dragging additional files over the populated table
            if hovering_here {
                let rect = ui.max_rect().shrink(2.0);
                ui.painter().rect_stroke(
                    rect,
                    egui::CornerRadius::same(6),
                    egui::Stroke::new(2.0, ui.visuals().selection.stroke.color),
                    egui::StrokeKind::Inside,
                );
            }

            // Review-gate count: unconfirmed Auto-fit* drills + unresolved Attention advisor items (CAM-02, JR-07)
            let unconfirmed_autofit_count = plan
                .files
                .iter()
                .filter(|f| {
                    f.include
                        && matches!(
                            f.effective_format_source(),
                            Some(FormatSource::AutoBBox | FormatSource::PendingAutoBBox)
                        )
                        && !self.confirmed_autofit.contains(&f.relative_path)
                })
                .count();
            let attention_notes_count = plan
                .advisor_notes
                .iter()
                .filter(|n| n.level == AdvisorLevel::Attention)
                .count();
            let review_count = if is_edit_mode {
                0
            } else {
                unconfirmed_autofit_count.max(attention_notes_count)
            };

            if self.review_confirm_open && review_count > 0 {
                let amber = warning_amber(ui.visuals().dark_mode);
                ui.add_space(4.0);
                egui::Frame::NONE
                    .fill(ui.visuals().faint_bg_color)
                    .stroke(egui::Stroke::new(1.0, amber))
                    .corner_radius(egui::CornerRadius::same(4))
                    .inner_margin(egui::Margin::symmetric(8, 4))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.colored_label(
                                amber,
                                format!(
                                    "{review_count} item(s) flagged for review (check Advisor / Auto-fit preview)."
                                ),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if primary_button_sized(
                                        ui,
                                        "Proceed Anyway",
                                        egui::vec2(118.0, 22.0),
                                    )
                                    .clicked()
                                    {
                                        committed = Some(ImportDialogCommit {
                                            plan: plan.clone(),
                                            mode: self.mode,
                                            sources: self.sources.clone(),
                                            is_edit_loaded: is_edit_mode,
                                        });
                                    }
                                    if ui.small_button("Open Advisor").clicked() {
                                        self.side_pane_tab = SidePaneTab::Advisor;
                                        self.review_confirm_open = false;
                                    }
                                },
                            );
                        });
                    });
            }

            ui.separator();
            ui.horizontal(|ui| {
                if ui.button("Select All Geometry").clicked() {
                    for f in &mut plan.files {
                        if matches!(
                            f.kind,
                            DetectedFileKind::Gerber
                                | DetectedFileKind::NcDrill
                                | DetectedFileKind::NcRout
                                | DetectedFileKind::PickAndPlace
                        ) {
                            f.include = true;
                        }
                    }
                }
                if ui
                    .button("Select None")
                    .on_hover_text("Uncheck all files")
                    .clicked()
                {
                    for f in &mut plan.files {
                        f.include = false;
                    }
                }
                if ui
                    .button("Auto-Sort Stackup")
                    .on_hover_text("Restore canonical PCB stackup order")
                    .clicked()
                {
                    sort_plan_by_stackup(plan);
                    refresh_advisor_file_indices(plan);
                    self.stackup_manually_reordered = false;
                }
                secondary_label(
                    ui,
                    if self.stackup_manually_reordered {
                        "Manual order"
                    } else {
                        "Auto-sorted"
                    },
                );
                if is_diff_mode
                    && let Some(old_board) = existing_board
                    && ui
                        .button("Auto-Link Layers")
                        .on_hover_text(
                            "Re-match incoming files to Old board layers by role and filename",
                        )
                        .clicked()
                {
                    auto_link_staged_files(plan, old_board);
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let any_included = plan.files.iter().any(|f| f.include);
                    let base_commit_label = if is_edit_mode {
                        "Apply Changes"
                    } else {
                        match self.mode {
                            ImportMode::Replace => "Import Board",
                            ImportMode::Append => "Append Layers",
                            ImportMode::OverwriteMatching => "Overwrite & Append",
                            ImportMode::Diff => "Start Diff",
                        }
                    };
                    let commit_label = if any_included && review_count > 0 {
                        format!("{base_commit_label} ({review_count} to review)")
                    } else {
                        base_commit_label.to_owned()
                    };
                    let commit_clicked = if any_included {
                        primary_button_sized(ui, &commit_label, egui::vec2(110.0, 26.0)).clicked()
                    } else {
                        ui.add_enabled(false, egui::Button::new(&commit_label))
                            .on_disabled_hover_text("Add at least one file to import");
                        false
                    };
                    if (commit_clicked || (enter_pressed && any_included)) && committed.is_none() {
                        if review_count > 0 && !self.review_confirm_open {
                            self.review_confirm_open = true;
                        } else {
                            committed = Some(ImportDialogCommit {
                                plan: plan.clone(),
                                mode: self.mode,
                                sources: self.sources.clone(),
                                is_edit_loaded: is_edit_mode,
                            });
                        }
                    }
                    if ui.button("Cancel").clicked() {
                        cancelled = true;
                    }
                });
            });
        };

        let window_title = if is_edit_mode {
            "Edit Stackup & Formats"
        } else {
            "Import"
        };
        let builder = centered_tool_viewport_builder(
            ctx,
            window_title,
            [1220.0, 680.0],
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

/// Choose a sensible default [`ImportMode`] when a board is already loaded:
/// - Full board packages (folder, `.zip`, `.gbrjob`, ≥ 2 copper layers, or ≥ 4 geometry files)
///   default to [`ImportMode::Replace`].
/// - Small supplemental drops (1–3 loose files, single drill, or IPC-D-356 netlist) default to
///   [`ImportMode::OverwriteMatching`] if any filename matches an existing layer, otherwise
///   [`ImportMode::Append`].
fn choose_smart_mode(
    sources: &[PathBuf],
    plan: &ImportPlan,
    existing_board: Option<&Board>,
) -> ImportMode {
    let Some(board) = existing_board else {
        return ImportMode::Replace;
    };

    let has_folder_or_archive = sources.iter().any(|p| {
        p.is_dir()
            || p.extension()
                .and_then(|e| e.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
    });
    let has_gbrjob = plan
        .files
        .iter()
        .any(|f| f.kind == DetectedFileKind::GerberJob);
    let copper_count = plan
        .files
        .iter()
        .filter(|f| f.include && matches!(f.role, LayerRole::Copper { .. }))
        .count();
    let geom_count = plan
        .files
        .iter()
        .filter(|f| {
            f.include
                && matches!(
                    f.kind,
                    DetectedFileKind::Gerber
                        | DetectedFileKind::NcDrill
                        | DetectedFileKind::NcRout
                        | DetectedFileKind::PickAndPlace
                )
        })
        .count();

    if has_folder_or_archive || has_gbrjob || copper_count >= 2 || geom_count >= 4 {
        return ImportMode::Replace;
    }

    let any_match = plan.files.iter().filter(|f| f.include).any(|sf| {
        let base = sf
            .relative_path
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(&sf.relative_path);
        board.layers.iter().any(|l| {
            let lb = l
                .source_filename
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or(&l.source_filename);
            lb.eq_ignore_ascii_case(base)
        })
    });
    if any_match {
        ImportMode::OverwriteMatching
    } else {
        ImportMode::Append
    }
}

/// High-contrast secondary text color (replaces dim `ui.weak` for better legibility in both themes).
fn secondary_text_color(ui: &egui::Ui) -> egui::Color32 {
    if ui.visuals().dark_mode {
        egui::Color32::from_rgb(195, 200, 210)
    } else {
        egui::Color32::from_rgb(65, 70, 80)
    }
}

pub(super) fn secondary_label(ui: &mut egui::Ui, text: impl Into<String>) -> egui::Response {
    ui.label(egui::RichText::new(text.into()).color(secondary_text_color(ui)))
}

fn source_chip_label(path: &Path) -> String {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .map(str::to_string)
        .unwrap_or_else(|| path.display().to_string());
    if path.is_dir() {
        format!("{name}/")
    } else {
        name
    }
}

pub(super) fn file_kind_label(kind: DetectedFileKind) -> &'static str {
    match kind {
        DetectedFileKind::Gerber => "Gerber",
        DetectedFileKind::NcDrill => "NC Drill",
        DetectedFileKind::NcRout => "NC Rout",
        DetectedFileKind::PickAndPlace => "Pick & Place",
        DetectedFileKind::GerberJob => "Job (.gbrjob)",
        DetectedFileKind::NetlistIpc356 => "Netlist (IPC-356)",
        DetectedFileKind::CompanionParam => "Param",
        DetectedFileKind::Unknown => "Unknown",
    }
}

pub(super) fn source_badge(src: DetectionSource) -> &'static str {
    match src {
        DetectionSource::GbrJob => ".gbrjob",
        DetectionSource::GerberX2 => "X2",
        DetectionSource::XncAttribute => "XNC",
        DetectionSource::AllegroG04 => "Allegro G04",
        DetectionSource::AllegroNcParam => "nc_param",
        DetectionSource::Ipc356Header => "IPC-356",
        DetectionSource::AutoBBox => "Auto-bbox",
        DetectionSource::Filename => "Filename",
        DetectionSource::UserOverride => "Override",
    }
}

fn auto_link_staged_files(plan: &mut ImportPlan, old_board: &Board) {
    let geom_indices: Vec<usize> = plan
        .files
        .iter()
        .enumerate()
        .filter(|(_, f)| {
            matches!(
                f.kind,
                DetectedFileKind::Gerber
                    | DetectedFileKind::NcDrill
                    | DetectedFileKind::NcRout
                    | DetectedFileKind::PickAndPlace
            )
        })
        .map(|(i, _)| i)
        .collect();

    for f in &mut plan.files {
        f.compare_old_layer = None;
    }

    let candidates: Vec<StagedLinkCandidate<'_>> = geom_indices
        .iter()
        .map(|&i| StagedLinkCandidate {
            filename: &plan.files[i].relative_path,
            role: plan.files[i].role,
        })
        .collect();

    let links = suggest_staged_links(&candidates, old_board);
    for (idx, old_idx) in geom_indices.into_iter().zip(links) {
        plan.files[idx].compare_old_layer = old_idx;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pcb_import::StagedFile;
    use pcb_ir::{CopperSide, Layer, LayerId};

    fn dummy_board_with_files(filenames: &[&str]) -> Board {
        let mut board = Board::new("Existing");
        for (idx, name) in filenames.iter().enumerate() {
            board.layers.push(Layer::new(
                LayerId(idx as u32),
                (*name).into(),
                (*name).into(),
                LayerRole::Unknown,
            ));
        }
        board
    }

    fn dummy_staged(path: &str, kind: DetectedFileKind, role: LayerRole) -> StagedFile {
        StagedFile {
            relative_path: path.into(),
            bytes: Vec::new(),
            kind,
            role,
            polarity: FilePolarity::Positive,
            detected_format: None,
            detected_format_source: None,
            detected_format_detail: None,
            format_override: None,
            detection_source: DetectionSource::Filename,
            role_detail: None,
            include: true,
            compare_old_layer: None,
            ipc356_header: None,
            ipc356_units_override: None,
        }
    }

    fn dummy_plan(files: Vec<StagedFile>) -> ImportPlan {
        ImportPlan {
            board_name: "Test".into(),
            files,
            specs: None,
            companion: Default::default(),
            provenance: Default::default(),
            advisor_notes: Vec::new(),
            warnings: Vec::new(),
        }
    }

    #[test]
    fn smart_mode_replace_when_no_existing_board() {
        let plan = dummy_plan(vec![dummy_staged(
            "board.ipc",
            DetectedFileKind::NetlistIpc356,
            LayerRole::Unknown,
        )]);
        assert_eq!(
            choose_smart_mode(&[PathBuf::from("board.ipc")], &plan, None),
            ImportMode::Replace
        );
    }

    #[test]
    fn smart_mode_zip_archive_defaults_to_replace() {
        let board = dummy_board_with_files(&["top.gtl"]);
        let plan = dummy_plan(vec![dummy_staged(
            "top.gtl",
            DetectedFileKind::Gerber,
            LayerRole::Copper {
                index: 1,
                side: CopperSide::Top,
                kind: None,
            },
        )]);
        assert_eq!(
            choose_smart_mode(&[PathBuf::from("rev2.zip")], &plan, Some(&board)),
            ImportMode::Replace
        );
    }

    #[test]
    fn smart_mode_single_netlist_defaults_to_append() {
        let board = dummy_board_with_files(&["top.gtl", "bot.gbl"]);
        let plan = dummy_plan(vec![dummy_staged(
            "board.ipc",
            DetectedFileKind::NetlistIpc356,
            LayerRole::Unknown,
        )]);
        assert_eq!(
            choose_smart_mode(&[PathBuf::from("board.ipc")], &plan, Some(&board)),
            ImportMode::Append
        );
    }

    #[test]
    fn smart_mode_matching_single_layer_defaults_to_overwrite() {
        let board = dummy_board_with_files(&["top.gtl", "bot.gbl"]);
        let plan = dummy_plan(vec![dummy_staged(
            "top.gtl",
            DetectedFileKind::Gerber,
            LayerRole::Copper {
                index: 1,
                side: CopperSide::Top,
                kind: None,
            },
        )]);
        assert_eq!(
            choose_smart_mode(&[PathBuf::from("top.gtl")], &plan, Some(&board)),
            ImportMode::OverwriteMatching
        );
    }

    #[test]
    fn smart_mode_multi_copper_loose_files_defaults_to_replace() {
        let board = dummy_board_with_files(&["old_top.gtl"]);
        let plan = dummy_plan(vec![
            dummy_staged(
                "new_top.gtl",
                DetectedFileKind::Gerber,
                LayerRole::Copper {
                    index: 1,
                    side: CopperSide::Top,
                    kind: None,
                },
            ),
            dummy_staged(
                "new_bot.gbl",
                DetectedFileKind::Gerber,
                LayerRole::Copper {
                    index: 2,
                    side: CopperSide::Bottom,
                    kind: None,
                },
            ),
        ]);
        assert_eq!(
            choose_smart_mode(
                &[PathBuf::from("new_top.gtl"), PathBuf::from("new_bot.gbl")],
                &plan,
                Some(&board)
            ),
            ImportMode::Replace
        );
    }
}
