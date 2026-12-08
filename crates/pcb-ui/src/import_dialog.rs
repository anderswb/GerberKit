//! Unified `File -> Import...` Dialog supporting multi-source selection, drag-and-drop,
//! and pre-import layer/format/diff review in a single window.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use pcb_diff::{StagedLinkCandidate, suggest_staged_links};
use pcb_import::{
    CoordinateFormat, DetectedFileKind, DetectionSource, FormatSource, ImportMode, ImportPlan,
    Units, ZeroSuppression, sort_plan_by_stackup, stage_paths,
};
use pcb_ir::{
    Board, CopperSide, DrawingKind, DrillLayerKind, FilePolarity, LayerRole, LayerSpan, Side,
};

use crate::widgets::{wheel_cycle_index, wheel_cycle_slice};

/// Whether the unified dialog is importing new sources or editing the currently loaded board.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ImportDialogMode {
    #[default]
    ImportNew,
    EditLoadedBoard,
}

/// Which bulk/per-file coordinate format popover is open inside the dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormatPopoverKind {
    Gerber,
    Drill,
}

#[derive(Debug, Clone)]
struct FormatPopoverState {
    kind: FormatPopoverKind,
    /// `None` = all files of `kind`; `Some(path)` = single file matched by `relative_path`.
    target_file: Option<String>,
    draft: CoordinateFormat,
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
    info_panel_open: bool,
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
        self.info_panel_open = false;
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
        self.info_panel_open = false;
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
        self.info_panel_open = false;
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
        self.info_panel_open = false;
        self.info_copied = false;
        self.mode_locked_by_user = false;
        self.links_initialized = false;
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
                let accent_col = if ui.visuals().dark_mode {
                    egui::Color32::from_rgb(255, 195, 80)
                } else {
                    egui::Color32::from_rgb(180, 95, 0)
                };

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add_enabled(
                            self.plan.is_some(),
                            egui::Button::selectable(self.info_panel_open, "Detection Info"),
                        )
                        .on_hover_text(
                            "Inspect detected EDA tool, companion parameter files, and per-file format origins",
                        )
                        .clicked()
                    {
                        self.info_panel_open = !self.info_panel_open;
                        self.info_copied = false;
                        if self.info_panel_open {
                            self.format_popover = None;
                        }
                    }

                    let drill_open = self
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
                            egui::Button::selectable(drill_open, drill_label),
                        )
                        .on_hover_text("Configure Excellon / XNC drill & rout coordinate format")
                        .clicked()
                    {
                        if drill_open {
                            self.format_popover = None;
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
                            self.info_panel_open = false;
                        }
                    }

                    let gerber_open = self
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
                            egui::Button::selectable(gerber_open, gerber_label),
                        )
                        .on_hover_text("Configure Gerber coordinate format (%MO / %FS override)")
                        .clicked()
                    {
                        if gerber_open {
                            self.format_popover = None;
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
                            self.info_panel_open = false;
                        }
                    }
                });
            });

            // ── Anchored Format Popover Card (when Gerber Format... or Drill Format... is open)
            if let (Some(plan), Some(pop)) = (&mut self.plan, &mut self.format_popover) {
                let mut close_popover = false;
                let mut apply_override: Option<Option<CoordinateFormat>> = None;
                let kind = pop.kind;
                let matching_files: Vec<(String, Option<CoordinateFormat>)> = plan
                    .files
                    .iter()
                    .filter(|f| file_matches_popover_kind(f.kind, kind))
                    .map(|f| (f.relative_path.clone(), f.effective_format()))
                    .collect();

                ui.add_space(4.0);
                egui::Frame::NONE
                    .fill(ui.visuals().faint_bg_color)
                    .stroke(ui.visuals().selection.stroke)
                    .corner_radius(egui::CornerRadius::same(5))
                    .inner_margin(egui::Margin::symmetric(10, 8))
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.strong(match kind {
                                FormatPopoverKind::Gerber => "Gerber Coordinate Format",
                                FormatPopoverKind::Drill => "Drill / Rout Coordinate Format",
                            });
                            ui.separator();
                            ui.label("Scope:");
                            let all_label = match kind {
                                FormatPopoverKind::Gerber => {
                                    format!("All Gerbers ({})", matching_files.len())
                                }
                                FormatPopoverKind::Drill => {
                                    format!("All Drills & Routs ({})", matching_files.len())
                                }
                            };
                            let selected_scope_label = pop
                                .target_file
                                .as_deref()
                                .map(|p| p.rsplit(['/', '\\']).next().unwrap_or(p).to_owned())
                                .unwrap_or_else(|| all_label.clone());
                            let prev_scope = pop.target_file.clone();
                            egui::ComboBox::from_id_salt("format_popover_scope")
                                .selected_text(selected_scope_label)
                                .width(220.0)
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(&mut pop.target_file, None, &all_label);
                                    for (path, _) in &matching_files {
                                        let short = path.rsplit(['/', '\\']).next().unwrap_or(path);
                                        ui.selectable_value(
                                            &mut pop.target_file,
                                            Some(path.clone()),
                                            short,
                                        );
                                    }
                                });
                            if pop.target_file != prev_scope
                                && let Some(target_path) = &pop.target_file
                                && let Some((_, Some(fmt))) =
                                    matching_files.iter().find(|(p, _)| p == target_path)
                            {
                                pop.draft = *fmt;
                            }

                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui.small_button("×").clicked() {
                                        close_popover = true;
                                    }
                                },
                            );
                        });

                        ui.add_space(4.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.label("Units:");
                            ui.selectable_value(&mut pop.draft.units, Units::Millimeters, "MM");
                            ui.selectable_value(&mut pop.draft.units, Units::Inches, "IN");
                            ui.separator();
                            ui.label("Int : Dec");
                            ui.add(
                                egui::DragValue::new(&mut pop.draft.integer_digits)
                                    .range(1..=6)
                                    .speed(0.1),
                            );
                            ui.label(":");
                            ui.add(
                                egui::DragValue::new(&mut pop.draft.decimal_digits)
                                    .range(1..=6)
                                    .speed(0.1),
                            );
                            ui.separator();
                            ui.label("Zero Suppression:");
                            ui.selectable_value(
                                &mut pop.draft.zero_suppression,
                                ZeroSuppression::Leading,
                                "LZ",
                            );
                            ui.selectable_value(
                                &mut pop.draft.zero_suppression,
                                ZeroSuppression::Trailing,
                                "TZ",
                            );
                            ui.selectable_value(
                                &mut pop.draft.zero_suppression,
                                ZeroSuppression::None,
                                "None",
                            );
                        });

                        ui.add_space(4.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.weak("Presets:");
                            let presets: &[(&str, Units, u8, u8, ZeroSuppression)] = match kind {
                                FormatPopoverKind::Gerber => &[
                                    ("4:6 MM", Units::Millimeters, 4, 6, ZeroSuppression::Leading),
                                    ("3:4 MM", Units::Millimeters, 3, 4, ZeroSuppression::Leading),
                                    ("2:4 IN", Units::Inches, 2, 4, ZeroSuppression::Leading),
                                ],
                                FormatPopoverKind::Drill => &[
                                    ("3:3 MM", Units::Millimeters, 3, 3, ZeroSuppression::Leading),
                                    ("3:2 MM", Units::Millimeters, 3, 2, ZeroSuppression::Leading),
                                    ("2:4 IN", Units::Inches, 2, 4, ZeroSuppression::Leading),
                                ],
                            };
                            for &(label, u, i, d, zs) in presets {
                                if ui.small_button(label).clicked() {
                                    pop.draft = CoordinateFormat {
                                        units: u,
                                        integer_digits: i,
                                        decimal_digits: d,
                                        zero_suppression: zs,
                                    };
                                }
                            }

                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui.button("Apply").clicked() {
                                        apply_override = Some(Some(pop.draft));
                                        close_popover = true;
                                    }
                                    if ui
                                        .button("Reset to Auto")
                                        .on_hover_text(
                                            "Clear user format override and restore detected format",
                                        )
                                        .clicked()
                                    {
                                        apply_override = Some(None);
                                        close_popover = true;
                                    }
                                },
                            );
                        });
                    });

                if let Some(new_ovr) = apply_override {
                    let target_file = pop.target_file.clone();
                    for f in &mut plan.files {
                        if !file_matches_popover_kind(f.kind, kind) {
                            continue;
                        }
                        if target_file
                            .as_deref()
                            .is_none_or(|tp| tp == f.relative_path.as_str())
                        {
                            f.format_override = new_ovr;
                        }
                    }
                }
                if close_popover {
                    self.format_popover = None;
                }
            }

            // ── Toggleable Detection Info Panel (Package / Companion / Selected File)
            if self.info_panel_open
                && let Some(plan) = &self.plan
            {
                let mut close_info = false;
                ui.add_space(4.0);
                egui::Frame::NONE
                    .fill(ui.visuals().faint_bg_color)
                    .stroke(ui.visuals().selection.stroke)
                    .corner_radius(egui::CornerRadius::same(5))
                    .inner_margin(egui::Margin::symmetric(10, 8))
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.strong("Detection & Format Provenance");
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui.small_button("×").clicked() {
                                        close_info = true;
                                    }
                                    let copy_label = if self.info_copied {
                                        "Copied!"
                                    } else {
                                        "Copy Debug Report"
                                    };
                                    if ui
                                        .small_button(copy_label)
                                        .on_hover_text(
                                            "Copy full package and per-file detection report to clipboard",
                                        )
                                        .clicked()
                                    {
                                        ui.ctx().copy_text(plan.format_debug_report());
                                        self.info_copied = true;
                                    }
                                },
                            );
                        });
                        ui.add_space(4.0);
                        egui::ScrollArea::vertical()
                            .id_salt("import_detection_info_scroll")
                            .max_height(190.0)
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                // Package & EDA summary
                                ui.horizontal_wrapped(|ui| {
                                    ui.strong("Detected EDA:");
                                    if let Some(eda) = &plan.provenance.detected_eda {
                                        ui.label(
                                            egui::RichText::new(eda)
                                                .strong()
                                                .color(ui.visuals().strong_text_color()),
                                        );
                                        if let Some(ev) = &plan.provenance.eda_evidence {
                                            ui.weak(format!("({ev})"));
                                        }
                                    } else {
                                        ui.weak("Not identified from headers");
                                    }
                                });

                                // Companion & metadata files
                                if !plan.provenance.companion_files.is_empty() {
                                    ui.add_space(4.0);
                                    ui.strong("Companion & Metadata Files Read:");
                                    for cf in &plan.provenance.companion_files {
                                        ui.horizontal_wrapped(|ui| {
                                            ui.monospace(&cf.relative_path);
                                            ui.weak(format!("[{}]", cf.kind_label));
                                            if !cf.settings.is_empty() {
                                                let summary = cf
                                                    .settings
                                                    .iter()
                                                    .map(|(k, v)| format!("{k}: {v}"))
                                                    .collect::<Vec<_>>()
                                                    .join(" · ");
                                                ui.label(summary);
                                            }
                                        });
                                    }
                                } else {
                                    ui.add_space(2.0);
                                    ui.weak(
                                        "No companion parameter files (.gbrjob, art_param.txt, nc_param.txt, etc.) found in this package.",
                                    );
                                }

                                // Selected / focused file breakdown
                                ui.add_space(6.0);
                                ui.separator();
                                ui.add_space(2.0);
                                let inspected = self.focused_file.as_deref().and_then(|ff| {
                                    plan.files.iter().find(|f| f.relative_path == ff)
                                });
                                if let Some(sf) = inspected {
                                    ui.horizontal_wrapped(|ui| {
                                        ui.strong("Selected File:");
                                        ui.monospace(&sf.relative_path);
                                        ui.weak(format!("({})", file_kind_label(sf.kind)));
                                    });
                                    ui.horizontal_wrapped(|ui| {
                                        ui.weak("Role & Polarity:");
                                        ui.label(format!(
                                            "{} · {:?}",
                                            role_short_label(sf.role),
                                            sf.polarity
                                        ));
                                        ui.weak("—");
                                        if let Some(detail) = &sf.role_detail {
                                            ui.label(detail);
                                        } else {
                                            ui.label(source_badge(sf.detection_source));
                                        }
                                    });
                                    if let Some(fmt) = sf.effective_format() {
                                        ui.horizontal_wrapped(|ui| {
                                            ui.weak("Coordinate Format:");
                                            ui.monospace(fmt.short_label());
                                            if let Some(src) = sf.effective_format_source() {
                                                ui.label(
                                                    egui::RichText::new(format!(
                                                        "[{}]",
                                                        src.short_badge()
                                                    ))
                                                    .small()
                                                    .color(format_source_color(
                                                        src,
                                                        ui.visuals().dark_mode,
                                                    )),
                                                );
                                            }
                                            if let Some(detail) = sf.effective_format_detail() {
                                                ui.weak("—");
                                                ui.label(detail);
                                            }
                                        });
                                    }
                                } else {
                                    ui.weak(
                                        "Tip: Click any filename in the table below to inspect its exact role and format provenance.",
                                    );
                                }
                            });
                    });
                if close_info {
                    self.info_panel_open = false;
                }
            }

            // ── Source Chips Row ──────────────────────────────────────────────────
            if !self.sources.is_empty() {
                ui.add_space(2.0);
                ui.horizontal_wrapped(|ui| {
                    ui.weak("Sources:");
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
                                        .small_button("×")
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
                            ui.colored_label(egui::Color32::from_rgb(235, 110, 110), &err_msg);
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
                            ui.weak(format!(
                                "Diff vs \"{}\": {linked_count} linked · {new_only_count} new only · {ref_old_count} unlinked old kept as reference",
                                old_board.name
                            ));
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
                            ui.weak(
                                "Gerber (RS-274X / X2) · Excellon / XNC drills & routs · .gbrjob · IPC-D-356 netlists",
                            );
                        });
                    });

                ui.add_space(6.0);
                ui.separator();
                ui.horizontal(|ui| {
                    ui.weak("0 files staged");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let commit_label = match self.mode {
                            ImportMode::Replace => "Import Board",
                            ImportMode::Append => "Append Layers",
                            ImportMode::OverwriteMatching => "Overwrite & Append",
                            ImportMode::Diff => "Start Diff",
                        };
                        ui.add_enabled(false, egui::Button::new(commit_label));
                        if ui.button("Cancel").clicked() {
                            cancelled = true;
                        }
                    });
                });
                return;
            };

            ui.horizontal_wrapped(|ui| {
                ui.label("Board Name:");
                ui.add(egui::TextEdit::singleline(&mut plan.board_name).desired_width(240.0));
                ui.separator();
                let included = plan.files.iter().filter(|f| f.include).count();
                ui.label(format!(
                    "{included} / {} files selected for import",
                    plan.files.len()
                ));
                if let Some(specs) = &plan.specs
                    && let Some(cu) = specs.copper_layer_count
                {
                    ui.separator();
                    ui.weak(format!("{cu}-layer stackup detected"));
                }
            });

            // Compact detected EDA / companion summary strip
            if plan.provenance.detected_eda.is_some() || !plan.provenance.companion_files.is_empty()
            {
                ui.horizontal_wrapped(|ui| {
                    if let Some(eda) = &plan.provenance.detected_eda {
                        ui.weak("Detected:");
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
                            ui.weak("·");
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
                        ui.weak(format!("Metadata: {}", names.join(", ")));
                    }
                    if !self.info_panel_open
                        && ui
                            .small_button("Details...")
                            .on_hover_text("Show full Detection Info panel")
                            .clicked()
                    {
                        self.info_panel_open = true;
                        self.format_popover = None;
                    }
                });
            }

            ui.separator();

            let is_diff_mode =
                !is_edit_mode && self.mode == ImportMode::Diff && existing_board.is_some();
            let mut link_claim: Option<(usize, usize)> = None;
            let mut pending_swap: Option<(usize, usize)> = None;
            let mut open_popover_for: Option<(FormatPopoverKind, String, CoordinateFormat)> = None;
            let total_rows = plan.files.len();

            let table_w = ui.available_width().max(200.0);
            let table_h = (ui.available_height() - 38.0).max(120.0);

            egui::ScrollArea::both()
                .auto_shrink([false, false])
                .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible)
                .max_width(table_w)
                .max_height(table_h)
                .show(ui, |ui| {
                    egui::Grid::new("import_review_grid")
                        .striped(true)
                        .spacing([10.0, 4.0])
                        .show(ui, |ui| {
                            ui.strong("Order");
                            ui.strong("Use");
                            ui.strong("File");
                            ui.strong("Type");
                            ui.strong("Layer Role");
                            if is_diff_mode {
                                ui.strong("Compare With (Old Layer)");
                            }
                            ui.strong("Polarity");
                            ui.strong("Format");
                            ui.strong("Role Source");
                            ui.end_row();

                            for (row_idx, file) in plan.files.iter_mut().enumerate() {
                                let is_nc = matches!(
                                    file.kind,
                                    DetectedFileKind::NcDrill | DetectedFileKind::NcRout
                                );
                                let is_gerber = file.kind == DetectedFileKind::Gerber;
                                let is_ipc = file.kind == DetectedFileKind::NetlistIpc356;
                                let is_geom = is_nc
                                    || matches!(
                                        file.kind,
                                        DetectedFileKind::Gerber | DetectedFileKind::PickAndPlace
                                    );
                                let is_focused = self.focused_file.as_deref()
                                    == Some(file.relative_path.as_str());

                                // Order up/down chevrons for geometry rows
                                if is_geom {
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 2.0;
                                        if order_arrow_button(ui, true, row_idx > 0)
                                            .on_hover_text("Move layer up in stackup")
                                            .clicked()
                                        {
                                            pending_swap = Some((row_idx, row_idx - 1));
                                        }
                                        if order_arrow_button(ui, false, row_idx + 1 < total_rows)
                                            .on_hover_text("Move layer down in stackup")
                                            .clicked()
                                        {
                                            pending_swap = Some((row_idx, row_idx + 1));
                                        }
                                    });
                                } else {
                                    ui.weak("—");
                                }

                                ui.add_enabled(
                                    is_geom || is_ipc,
                                    egui::Checkbox::without_text(&mut file.include),
                                );
                                let file_text = if is_focused {
                                    egui::RichText::new(&file.relative_path)
                                        .monospace()
                                        .strong()
                                        .color(ui.visuals().selection.stroke.color)
                                } else {
                                    egui::RichText::new(&file.relative_path).monospace()
                                };
                                if ui
                                    .add(egui::Label::new(file_text).sense(egui::Sense::click()))
                                    .on_hover_text("Click to inspect detection details for this file")
                                    .clicked()
                                {
                                    self.focused_file = Some(file.relative_path.clone());
                                }
                                ui.label(file_kind_label(file.kind));

                                // Editable LayerRole dropdown
                                if is_geom {
                                    let prev_role = file.role;
                                    let presets = role_presets(file.role);
                                    let role_resp =
                                        egui::ComboBox::from_id_salt(("import_role", row_idx))
                                            .selected_text(role_short_label(file.role))
                                            .width(155.0)
                                            .show_ui(ui, |ui| {
                                                for (label, candidate) in &presets {
                                                    ui.selectable_value(
                                                        &mut file.role,
                                                        *candidate,
                                                        label,
                                                    );
                                                }
                                            });
                                    let preset_roles: Vec<LayerRole> =
                                        presets.iter().map(|(_, r)| *r).collect();
                                    wheel_cycle_slice(
                                        ui,
                                        &role_resp.response,
                                        &mut file.role,
                                        &preset_roles,
                                    );
                                    if file.role != prev_role {
                                        file.detection_source = DetectionSource::UserOverride;
                                    }
                                } else if is_ipc {
                                    let label = file
                                        .ipc356_header
                                        .as_ref()
                                        .and_then(|h| h.writer.as_deref())
                                        .unwrap_or("Logical Netlist");
                                    ui.weak(label);
                                } else {
                                    ui.weak("—");
                                }

                                // Compare With (Old Layer) dropdown when in Diff mode
                                if is_diff_mode {
                                    if is_geom && let Some(old_board) = existing_board {
                                        let selected_text = match file.compare_old_layer {
                                            Some(oi) => old_board
                                                .layers
                                                .get(oi)
                                                .map(old_layer_dropdown_label)
                                                .unwrap_or_else(|| "(New Only)".into()),
                                            None => "(New Only)".into(),
                                        };
                                        let prev_link = file.compare_old_layer;
                                        let link_resp = egui::ComboBox::from_id_salt((
                                            "import_diff_link",
                                            row_idx,
                                        ))
                                        .selected_text(selected_text)
                                        .width(210.0)
                                        .show_ui(ui, |ui| {
                                            ui.selectable_value(
                                                &mut file.compare_old_layer,
                                                None,
                                                "(New Only / Unlinked)",
                                            );
                                            for (oi, ol) in old_board.layers.iter().enumerate() {
                                                ui.selectable_value(
                                                    &mut file.compare_old_layer,
                                                    Some(oi),
                                                    old_layer_dropdown_label(ol),
                                                );
                                            }
                                        });
                                        let cur_slot =
                                            file.compare_old_layer.map_or(0, |oi| oi + 1);
                                        if let Some(next_slot) = wheel_cycle_index(
                                            ui,
                                            &link_resp.response,
                                            cur_slot,
                                            old_board.layers.len() + 1,
                                        ) {
                                            file.compare_old_layer = if next_slot == 0 {
                                                None
                                            } else {
                                                Some(next_slot - 1)
                                            };
                                        }
                                        if file.compare_old_layer != prev_link
                                            && let Some(claimed_old) = file.compare_old_layer
                                        {
                                            link_claim = Some((row_idx, claimed_old));
                                        }
                                    } else {
                                        ui.weak("—");
                                    }
                                }

                                // Editable Polarity toggle
                                if is_geom {
                                    let prev_pol = file.polarity;
                                    let label = match file.polarity {
                                        FilePolarity::Positive => "Positive",
                                        FilePolarity::Negative => "Negative",
                                    };
                                    if ui.small_button(label).clicked() {
                                        file.polarity = match file.polarity {
                                            FilePolarity::Positive => FilePolarity::Negative,
                                            FilePolarity::Negative => FilePolarity::Positive,
                                        };
                                    }
                                    if file.polarity != prev_pol {
                                        file.detection_source = DetectionSource::UserOverride;
                                    }
                                } else {
                                    ui.weak("—");
                                }

                                // Read-only clickable Format cell + compact origin badge
                                if is_gerber || is_nc {
                                    let kind = if is_gerber {
                                        FormatPopoverKind::Gerber
                                    } else {
                                        FormatPopoverKind::Drill
                                    };
                                    let eff = file
                                        .effective_format()
                                        .unwrap_or_else(|| default_format_for_kind(kind));
                                    let is_ovr = file.format_override.is_some();
                                    let eff_src = file.effective_format_source();
                                    let dark = ui.visuals().dark_mode;
                                    let accent = if dark {
                                        egui::Color32::from_rgb(255, 195, 80)
                                    } else {
                                        egui::Color32::from_rgb(180, 95, 0)
                                    };
                                    let text = if is_ovr {
                                        egui::RichText::new(format!("{}*", eff.short_label()))
                                            .monospace()
                                            .strong()
                                            .color(accent)
                                    } else {
                                        egui::RichText::new(eff.short_label()).monospace()
                                    };
                                    let tip = match file.effective_format_detail() {
                                        Some(detail) => format!(
                                            "{detail}\nClick to override coordinate format for this file"
                                        ),
                                        None => {
                                            "Click to override coordinate format for this file"
                                                .into()
                                        }
                                    };
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 5.0;
                                        let fmt_clicked = ui
                                            .add(egui::Label::new(text).sense(egui::Sense::click()))
                                            .on_hover_text(&tip)
                                            .clicked();
                                        let badge_clicked = if let Some(src) = eff_src {
                                            ui.add(
                                                egui::Label::new(
                                                    egui::RichText::new(src.short_badge())
                                                        .small()
                                                        .color(format_source_color(src, dark)),
                                                )
                                                .sense(egui::Sense::click()),
                                            )
                                            .on_hover_text(&tip)
                                            .clicked()
                                        } else {
                                            false
                                        };
                                        if fmt_clicked || badge_clicked {
                                            open_popover_for =
                                                Some((kind, file.relative_path.clone(), eff));
                                        }
                                    });
                                } else if is_ipc {
                                    let rev_label = file
                                        .ipc356_header
                                        .as_ref()
                                        .and_then(|h| h.declared_revision.or(h.inferred_revision))
                                        .map(|r| match r {
                                            pcb_ir::NetlistSourceKind::IpcD356 => "356",
                                            pcb_ir::NetlistSourceKind::IpcD356A => "356A",
                                            pcb_ir::NetlistSourceKind::IpcD356B => "356B",
                                            _ => "IPC",
                                        })
                                        .unwrap_or("356");
                                    let cur_units = file
                                        .ipc356_units_override
                                        .or_else(|| {
                                            file.ipc356_header.as_ref().and_then(|h| h.units)
                                        })
                                        .unwrap_or(Units::Inches);
                                    let u_str = match cur_units {
                                        Units::Millimeters => "MM",
                                        Units::Inches => "IN",
                                    };
                                    let label = format!("{rev_label} · {u_str}");
                                    let text = if file.ipc356_units_override.is_some() {
                                        let accent = if ui.visuals().dark_mode {
                                            egui::Color32::from_rgb(255, 195, 80)
                                        } else {
                                            egui::Color32::from_rgb(180, 95, 0)
                                        };
                                        egui::RichText::new(format!("{label}*"))
                                            .monospace()
                                            .strong()
                                            .color(accent)
                                    } else {
                                        egui::RichText::new(label).monospace()
                                    };
                                    if ui
                                        .add(egui::Label::new(text).sense(egui::Sense::click()))
                                        .on_hover_text(
                                            "Click to toggle IPC-D-356 coordinate units (IN / MM)",
                                        )
                                        .clicked()
                                    {
                                        file.ipc356_units_override = Some(match cur_units {
                                            Units::Millimeters => Units::Inches,
                                            Units::Inches => Units::Millimeters,
                                        });
                                        file.detection_source = DetectionSource::UserOverride;
                                    }
                                } else {
                                    ui.weak("—");
                                }

                                let role_src_resp = ui.label(source_badge(file.detection_source));
                                if let Some(detail) = &file.role_detail {
                                    role_src_resp.on_hover_text(detail);
                                }
                                ui.end_row();
                            }
                        });
                });

            if let Some((a, b)) = pending_swap
                && a < plan.files.len()
                && b < plan.files.len()
            {
                plan.files.swap(a, b);
            }

            if let Some((kind, path, fmt)) = open_popover_for {
                self.format_popover = Some(FormatPopoverState {
                    kind,
                    target_file: Some(path),
                    draft: fmt,
                });
                self.info_panel_open = false;
            }

            if let Some((winner_row, claimed_old)) = link_claim {
                for (idx, file) in plan.files.iter_mut().enumerate() {
                    if idx != winner_row && file.compare_old_layer == Some(claimed_old) {
                        file.compare_old_layer = None;
                    }
                }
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
                    .button("Auto-Sort Stackup")
                    .on_hover_text("Restore canonical PCB stackup order")
                    .clicked()
                {
                    sort_plan_by_stackup(plan);
                }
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
                    let commit_label = if is_edit_mode {
                        "Apply Changes"
                    } else {
                        match self.mode {
                            ImportMode::Replace => "Import Board",
                            ImportMode::Append => "Append Layers",
                            ImportMode::OverwriteMatching => "Overwrite & Append",
                            ImportMode::Diff => "Start Diff",
                        }
                    };
                    if (ui
                        .add_enabled(any_included, egui::Button::new(commit_label))
                        .clicked()
                        || (enter_pressed && any_included))
                        && committed.is_none()
                    {
                        committed = Some(ImportDialogCommit {
                            plan: plan.clone(),
                            mode: self.mode,
                            sources: self.sources.clone(),
                            is_edit_loaded: is_edit_mode,
                        });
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
        let mut builder = egui::ViewportBuilder::default()
            .with_title(window_title)
            .with_inner_size([1040.0, 580.0])
            .with_min_inner_size([560.0, 320.0])
            .with_drag_and_drop(true);
        let center = ctx
            .input(|i| i.viewport().outer_rect)
            .unwrap_or_else(|| ctx.content_rect())
            .center();
        builder = builder.with_position(egui::pos2(
            (center.x - 520.0).max(16.0),
            (center.y - 290.0).max(16.0),
        ));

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

fn file_kind_label(kind: DetectedFileKind) -> &'static str {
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

fn format_source_color(src: FormatSource, dark_mode: bool) -> egui::Color32 {
    match src {
        FormatSource::FileHeader => {
            if dark_mode {
                egui::Color32::from_rgb(145, 200, 155)
            } else {
                egui::Color32::from_rgb(35, 115, 55)
            }
        }
        FormatSource::AllegroArtParam | FormatSource::AllegroNcParam => {
            if dark_mode {
                egui::Color32::from_rgb(125, 185, 245)
            } else {
                egui::Color32::from_rgb(25, 95, 175)
            }
        }
        FormatSource::AutoBBox => {
            if dark_mode {
                egui::Color32::from_rgb(185, 165, 245)
            } else {
                egui::Color32::from_rgb(100, 65, 175)
            }
        }
        FormatSource::PendingAutoBBox | FormatSource::DefaultFallback => {
            if dark_mode {
                egui::Color32::from_rgb(215, 175, 110)
            } else {
                egui::Color32::from_rgb(150, 95, 20)
            }
        }
        FormatSource::UserOverride => {
            if dark_mode {
                egui::Color32::from_rgb(255, 195, 80)
            } else {
                egui::Color32::from_rgb(180, 95, 0)
            }
        }
    }
}

fn source_badge(src: DetectionSource) -> &'static str {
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

pub fn role_short_label(role: LayerRole) -> String {
    match role {
        LayerRole::Copper { index, side, .. } => match side {
            CopperSide::Top => format!("L{index} Copper Top"),
            CopperSide::Inner => format!("L{index} Copper Inner"),
            CopperSide::Bottom => {
                if index == 99 {
                    "Copper Bottom".into()
                } else {
                    format!("L{index} Copper Bottom")
                }
            }
        },
        LayerRole::SolderMask { side, .. } => match side {
            Side::Top => "Solder Mask Top".into(),
            Side::Bottom => "Solder Mask Bot".into(),
        },
        LayerRole::Silkscreen { side, .. } => match side {
            Side::Top => "Silkscreen Top".into(),
            Side::Bottom => "Silkscreen Bot".into(),
        },
        LayerRole::Paste { side } => match side {
            Side::Top => "Paste Top".into(),
            Side::Bottom => "Paste Bot".into(),
        },
        LayerRole::Component { side, .. } => match side {
            Side::Top => "Component Top".into(),
            Side::Bottom => "Component Bot".into(),
        },
        LayerRole::Outline { .. } => "Board Outline".into(),
        LayerRole::VScore { .. } => "V-Score".into(),
        LayerRole::Drill {
            plated,
            mixed_plating,
            span,
            kind,
        } => {
            let p = if mixed_plating {
                "Mixed PTH/NPTH"
            } else if plated {
                "PTH"
            } else {
                "NPTH"
            };
            let k = match kind {
                DrillLayerKind::Drill => "Drill",
                DrillLayerKind::Rout => "Rout",
                DrillLayerKind::Mixed => "Drill/Rout",
            };
            let s = match span {
                LayerSpan::ThroughHole => String::new(),
                LayerSpan::Blind { from, to } => format!(" {from}-{to} Blind"),
                LayerSpan::Buried { from, to } => format!(" {from}-{to} Buried"),
                LayerSpan::Backdrill { from, to } => format!(" {from}-{to} Backdrill"),
            };
            format!("{p} {k}{s}")
        }
        LayerRole::Drawing(kind) => format!("Drawing ({kind:?})"),
        LayerRole::Unknown => "Unknown".into(),
    }
}

fn role_presets(current: LayerRole) -> Vec<(String, LayerRole)> {
    let mut list = vec![
        (
            "L1 Copper Top".into(),
            LayerRole::Copper {
                index: 1,
                side: CopperSide::Top,
                kind: None,
            },
        ),
        (
            "L2 Copper Inner".into(),
            LayerRole::Copper {
                index: 2,
                side: CopperSide::Inner,
                kind: None,
            },
        ),
        (
            "L3 Copper Inner".into(),
            LayerRole::Copper {
                index: 3,
                side: CopperSide::Inner,
                kind: None,
            },
        ),
        (
            "Copper Bottom".into(),
            LayerRole::Copper {
                index: 2,
                side: CopperSide::Bottom,
                kind: None,
            },
        ),
        (
            "Solder Mask Top".into(),
            LayerRole::SolderMask {
                side: Side::Top,
                index: 1,
            },
        ),
        (
            "Solder Mask Bot".into(),
            LayerRole::SolderMask {
                side: Side::Bottom,
                index: 1,
            },
        ),
        (
            "Silkscreen Top".into(),
            LayerRole::Silkscreen {
                side: Side::Top,
                index: 1,
            },
        ),
        (
            "Silkscreen Bot".into(),
            LayerRole::Silkscreen {
                side: Side::Bottom,
                index: 1,
            },
        ),
        ("Paste Top".into(), LayerRole::Paste { side: Side::Top }),
        ("Paste Bot".into(), LayerRole::Paste { side: Side::Bottom }),
        (
            "Board Outline".into(),
            LayerRole::Outline { edge_plated: false },
        ),
        (
            "PTH Drill".into(),
            LayerRole::Drill {
                plated: true,
                mixed_plating: false,
                span: LayerSpan::ThroughHole,
                kind: DrillLayerKind::Drill,
            },
        ),
        (
            "NPTH Drill".into(),
            LayerRole::Drill {
                plated: false,
                mixed_plating: false,
                span: LayerSpan::ThroughHole,
                kind: DrillLayerKind::Drill,
            },
        ),
        (
            "Mixed PTH/NPTH Drill".into(),
            LayerRole::Drill {
                plated: true,
                mixed_plating: true,
                span: LayerSpan::ThroughHole,
                kind: DrillLayerKind::Drill,
            },
        ),
        (
            "PTH Rout".into(),
            LayerRole::Drill {
                plated: true,
                mixed_plating: false,
                span: LayerSpan::ThroughHole,
                kind: DrillLayerKind::Rout,
            },
        ),
        (
            "NPTH Rout".into(),
            LayerRole::Drill {
                plated: false,
                mixed_plating: false,
                span: LayerSpan::ThroughHole,
                kind: DrillLayerKind::Rout,
            },
        ),
        (
            "Mixed PTH/NPTH Rout".into(),
            LayerRole::Drill {
                plated: true,
                mixed_plating: true,
                span: LayerSpan::ThroughHole,
                kind: DrillLayerKind::Rout,
            },
        ),
        (
            "Component Top".into(),
            LayerRole::Component {
                side: Side::Top,
                layer_index: 1,
            },
        ),
        (
            "Component Bot".into(),
            LayerRole::Component {
                side: Side::Bottom,
                layer_index: 2,
            },
        ),
        (
            "Drawing (Mechanical)".into(),
            LayerRole::Drawing(DrawingKind::Mechanical),
        ),
        (
            "Drawing (Assembly)".into(),
            LayerRole::Drawing(DrawingKind::Assembly),
        ),
        (
            "Drawing (Fabrication)".into(),
            LayerRole::Drawing(DrawingKind::Fabrication),
        ),
        (
            "Drawing (DrillMap)".into(),
            LayerRole::Drawing(DrawingKind::DrillMap),
        ),
        ("Unknown".into(), LayerRole::Unknown),
    ];

    if !list.iter().any(|(_, r)| *r == current) {
        list.insert(0, (role_short_label(current), current));
    }
    list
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

fn old_layer_dropdown_label(layer: &pcb_ir::Layer) -> String {
    let base = layer
        .source_filename
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(&layer.name);
    format!("{} — {}", role_short_label(layer.role), base)
}

/// Compact vector up/down chevron button (avoids Unicode arrows missing from egui's default font).
fn order_arrow_button(ui: &mut egui::Ui, up: bool, enabled: bool) -> egui::Response {
    ui.add_enabled_ui(enabled, |ui| {
        let size = egui::vec2(18.0, 18.0);
        let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::click());
        if ui.is_rect_visible(rect) {
            let visuals = ui.style().interact(&resp);
            if resp.hovered() || resp.is_pointer_button_down_on() {
                ui.painter().rect(
                    rect,
                    egui::CornerRadius::same(3),
                    visuals.weak_bg_fill,
                    visuals.bg_stroke,
                    egui::StrokeKind::Inside,
                );
            }
            let col = if enabled {
                visuals.fg_stroke.color
            } else {
                ui.visuals().weak_text_color().gamma_multiply(0.45)
            };
            let c = rect.center();
            let dx = 3.5;
            let dy = 2.0;
            let (p0, p1, p2) = if up {
                (
                    egui::pos2(c.x - dx, c.y + dy),
                    egui::pos2(c.x, c.y - dy),
                    egui::pos2(c.x + dx, c.y + dy),
                )
            } else {
                (
                    egui::pos2(c.x - dx, c.y - dy),
                    egui::pos2(c.x, c.y + dy),
                    egui::pos2(c.x + dx, c.y - dy),
                )
            };
            let stroke = egui::Stroke::new(1.4, col);
            ui.painter().line_segment([p0, p1], stroke);
            ui.painter().line_segment([p1, p2], stroke);
        }
        resp
    })
    .inner
}

fn file_matches_popover_kind(kind: DetectedFileKind, pop_kind: FormatPopoverKind) -> bool {
    match pop_kind {
        FormatPopoverKind::Gerber => kind == DetectedFileKind::Gerber,
        FormatPopoverKind::Drill => {
            matches!(kind, DetectedFileKind::NcDrill | DetectedFileKind::NcRout)
        }
    }
}

fn default_format_for_kind(kind: FormatPopoverKind) -> CoordinateFormat {
    match kind {
        FormatPopoverKind::Gerber => CoordinateFormat {
            units: Units::Millimeters,
            integer_digits: 4,
            decimal_digits: 6,
            zero_suppression: ZeroSuppression::Leading,
        },
        FormatPopoverKind::Drill => CoordinateFormat {
            units: Units::Millimeters,
            integer_digits: 3,
            decimal_digits: 3,
            zero_suppression: ZeroSuppression::Leading,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pcb_import::StagedFile;
    use pcb_ir::{Layer, LayerId};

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
