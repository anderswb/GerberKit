//! Unified `File -> Import...` Dialog supporting multi-source selection, drag-and-drop,
//! and pre-import layer/format/diff review in a single window.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use pcb_diff::{StagedLinkCandidate, suggest_staged_links};
use pcb_import::{
    DetectedFileKind, DetectionSource, ExcellonFormat, ImportMode, ImportPlan, Units,
    ZeroSuppression, stage_paths,
};
use pcb_ir::{
    Board, CopperSide, DrawingKind, DrillLayerKind, FilePolarity, LayerRole, LayerSpan, Side,
};

use crate::widgets::{wheel_cycle_index, wheel_cycle_slice};

/// Preserved per-file user edits carried across additive re-staging.
#[derive(Debug, Clone)]
struct FileEditSnapshot {
    include: bool,
    role: LayerRole,
    polarity: FilePolarity,
    format: Option<ExcellonFormat>,
    ipc356_units_override: Option<Units>,
    detection_source: DetectionSource,
    compare_old_layer: Option<usize>,
}

#[derive(Debug, Default)]
pub struct ImportDialogState {
    pub open: bool,
    pub sources: Vec<PathBuf>,
    pub plan: Option<ImportPlan>,
    pub mode: ImportMode,
    mode_locked_by_user: bool,
    links_initialized: bool,
    error_banner: Option<String>,
}

impl ImportDialogState {
    /// Open the unified Import dialog in its empty state so the user can add files, archives,
    /// or folders, or drop them onto the window.
    pub fn open_empty(&mut self, existing_board: Option<&Board>) {
        self.sources.clear();
        self.plan = None;
        self.error_banner = None;
        self.mode = ImportMode::Replace;
        self.mode_locked_by_user = false;
        self.links_initialized = existing_board.is_none();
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
        self.sources.clear();
        for p in paths {
            if !self.sources.contains(p) {
                self.sources.push(p.clone());
            }
        }
        self.plan = None;
        self.error_banner = None;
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
        self.sources.clear();
        self.plan = None;
        self.error_banner = None;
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
                                format: f.format,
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
                        if prev.detection_source == DetectionSource::UserOverride {
                            f.role = prev.role;
                            f.polarity = prev.polarity;
                            f.format = prev.format;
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

    /// Show the unified Import dialog; returns `Some((plan, mode, sources))` when committed.
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        existing_board: Option<&Board>,
    ) -> Option<(ImportPlan, ImportMode, Vec<PathBuf>)> {
        if !self.open {
            return None;
        }
        let mut committed = None;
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
                if !self.sources.is_empty() {
                    ui.separator();
                    if ui
                        .button("Clear")
                        .on_hover_text("Remove all staged sources")
                        .clicked()
                    {
                        pending_clear = true;
                    }
                }
            });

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

            // ── Target Mode Selector (when a board is already loaded) ─────────────
            if let Some(old_board) = existing_board {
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

            ui.separator();

            let is_diff_mode = self.mode == ImportMode::Diff && existing_board.is_some();
            let mut apply_fmt_to_all: Option<ExcellonFormat> = None;
            let mut link_claim: Option<(usize, usize)> = None;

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
                            ui.strong("Use");
                            ui.strong("File");
                            ui.strong("Type");
                            ui.strong("Layer Role");
                            if is_diff_mode {
                                ui.strong("Compare With (Old Layer)");
                            }
                            ui.strong("Polarity");
                            ui.strong("NC Format (Units / Int:Dec / Zero)");
                            ui.strong("Source");
                            ui.end_row();

                            for (row_idx, file) in plan.files.iter_mut().enumerate() {
                                let is_nc = matches!(
                                    file.kind,
                                    DetectedFileKind::NcDrill | DetectedFileKind::NcRout
                                );
                                let is_ipc = file.kind == DetectedFileKind::NetlistIpc356;
                                let is_geom = is_nc
                                    || matches!(
                                        file.kind,
                                        DetectedFileKind::Gerber | DetectedFileKind::PickAndPlace
                                    );

                                ui.add_enabled(
                                    is_geom || is_ipc,
                                    egui::Checkbox::without_text(&mut file.include),
                                );
                                ui.monospace(&file.relative_path);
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

                                // Editable Excellon / NC format controls
                                if is_nc {
                                    let fmt = file.format.get_or_insert(ExcellonFormat {
                                        units: Units::Millimeters,
                                        integer_digits: 3,
                                        decimal_digits: 3,
                                        zero_suppression: ZeroSuppression::Leading,
                                    });
                                    let before = *fmt;
                                    ui.horizontal(|ui| {
                                        if ui
                                            .small_button(match fmt.units {
                                                Units::Millimeters => "MM",
                                                Units::Inches => "IN",
                                            })
                                            .clicked()
                                        {
                                            fmt.units = match fmt.units {
                                                Units::Millimeters => Units::Inches,
                                                Units::Inches => Units::Millimeters,
                                            };
                                        }
                                        ui.add(
                                            egui::DragValue::new(&mut fmt.integer_digits)
                                                .range(1..=6)
                                                .speed(0.1),
                                        );
                                        ui.label(":");
                                        ui.add(
                                            egui::DragValue::new(&mut fmt.decimal_digits)
                                                .range(1..=6)
                                                .speed(0.1),
                                        );
                                        if ui
                                            .small_button(match fmt.zero_suppression {
                                                ZeroSuppression::None => "None",
                                                ZeroSuppression::Leading => "LZ",
                                                ZeroSuppression::Trailing => "TZ",
                                            })
                                            .clicked()
                                        {
                                            fmt.zero_suppression = match fmt.zero_suppression {
                                                ZeroSuppression::None => ZeroSuppression::Leading,
                                                ZeroSuppression::Leading => {
                                                    ZeroSuppression::Trailing
                                                }
                                                ZeroSuppression::Trailing => ZeroSuppression::None,
                                            };
                                        }
                                        if ui
                                            .small_button("All")
                                            .on_hover_text(
                                                "Apply this format to all NC Drill/Rout files",
                                            )
                                            .clicked()
                                        {
                                            apply_fmt_to_all = Some(*fmt);
                                        }
                                    });
                                    if *fmt != before {
                                        file.detection_source = DetectionSource::UserOverride;
                                    }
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
                                    ui.horizontal(|ui| {
                                        ui.weak(rev_label);
                                        if ui
                                            .small_button(match cur_units {
                                                Units::Millimeters => "MM",
                                                Units::Inches => "IN",
                                            })
                                            .on_hover_text(
                                                "Click to override IPC-D-356 coordinate units",
                                            )
                                            .clicked()
                                        {
                                            file.ipc356_units_override = Some(match cur_units {
                                                Units::Millimeters => Units::Inches,
                                                Units::Inches => Units::Millimeters,
                                            });
                                            file.detection_source = DetectionSource::UserOverride;
                                        }
                                    });
                                } else {
                                    ui.weak("—");
                                }

                                ui.label(source_badge(file.detection_source));
                                ui.end_row();
                            }
                        });
                });

            if let Some((winner_row, claimed_old)) = link_claim {
                for (idx, file) in plan.files.iter_mut().enumerate() {
                    if idx != winner_row && file.compare_old_layer == Some(claimed_old) {
                        file.compare_old_layer = None;
                    }
                }
            }

            if let Some(fmt) = apply_fmt_to_all {
                for file in &mut plan.files {
                    if matches!(
                        file.kind,
                        DetectedFileKind::NcDrill | DetectedFileKind::NcRout
                    ) {
                        file.format = Some(fmt);
                        file.detection_source = DetectionSource::UserOverride;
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
                    let commit_label = match self.mode {
                        ImportMode::Replace => "Import Board",
                        ImportMode::Append => "Append Layers",
                        ImportMode::OverwriteMatching => "Overwrite & Append",
                        ImportMode::Diff => "Start Diff",
                    };
                    if (ui
                        .add_enabled(any_included, egui::Button::new(commit_label))
                        .clicked()
                        || (enter_pressed && any_included))
                        && committed.is_none()
                    {
                        committed = Some((plan.clone(), self.mode, self.sources.clone()));
                    }
                    if ui.button("Cancel").clicked() {
                        cancelled = true;
                    }
                });
            });
        };

        let mut builder = egui::ViewportBuilder::default()
            .with_title("Import")
            .with_inner_size([1040.0, 580.0])
            .with_min_inner_size([560.0, 320.0])
            .with_drag_and_drop(true);
        if let Some(outer) = ctx.input(|i| i.viewport().outer_rect) {
            let pos = egui::pos2(outer.center().x - 520.0, outer.center().y - 290.0);
            builder = builder.with_position(pos);
        }

        ctx.show_viewport_immediate(
            egui::ViewportId::from_hash_of("import_manufacturing_package_viewport"),
            builder,
            |ui, class| {
                if class == egui::ViewportClass::Immediate {
                    if ui.ctx().input(|i| i.viewport().close_requested()) {
                        keep_open = false;
                    }
                    egui::CentralPanel::default().show(ui, &mut render_contents);
                } else {
                    egui::Window::new("Import")
                        .collapsible(false)
                        .resizable([true, true])
                        .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
                        .min_width(560.0)
                        .min_height(320.0)
                        .default_width(1040.0)
                        .default_height(580.0)
                        .open(&mut keep_open)
                        .show(ui.ctx(), &mut render_contents);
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
            format: None,
            detection_source: DetectionSource::Filename,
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
