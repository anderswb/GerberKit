//! Interactive `File -> Import...` Review Dialog staging discovered files prior to commit.

use pcb_diff::{StagedLinkCandidate, suggest_staged_links};
use pcb_import::{
    DetectedFileKind, DetectionSource, ExcellonFormat, ImportMode, ImportPlan, Units,
    ZeroSuppression,
};
use pcb_ir::{
    Board, CopperSide, DrawingKind, DrillLayerKind, FilePolarity, LayerRole, LayerSpan, Side,
};

use crate::widgets::{wheel_cycle_index, wheel_cycle_slice};

#[derive(Debug, Default)]
pub struct ImportDialogState {
    pub open: bool,
    pub plan: Option<ImportPlan>,
    pub mode: ImportMode,
    links_initialized: bool,
}

impl ImportDialogState {
    pub fn stage(&mut self, mut plan: ImportPlan, existing_board: Option<&Board>) {
        self.mode = match existing_board {
            None => ImportMode::Replace,
            Some(board) => {
                let any_match = plan.files.iter().filter(|f| f.include).any(|sf| {
                    let base = sf
                        .relative_path
                        .rsplit('/')
                        .next()
                        .unwrap_or(&sf.relative_path);
                    board.layers.iter().any(|l| {
                        let lb = l
                            .source_filename
                            .rsplit('/')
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
        };
        self.links_initialized = false;
        if let Some(board) = existing_board {
            auto_link_staged_files(&mut plan, board);
            self.links_initialized = true;
        }
        self.plan = Some(plan);
        self.open = true;
    }

    /// Stage a package or individual files directly into `ImportMode::Diff` against `existing_board`.
    pub fn stage_for_diff(&mut self, mut plan: ImportPlan, existing_board: &Board) {
        auto_link_staged_files(&mut plan, existing_board);
        self.mode = ImportMode::Diff;
        self.links_initialized = true;
        self.plan = Some(plan);
        self.open = true;
    }

    /// Show modal review dialog; returns `Some((plan, mode))` when the user commits.
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        existing_board: Option<&Board>,
    ) -> Option<(ImportPlan, ImportMode)> {
        if !self.open {
            return None;
        }
        let mut committed = None;
        let mut keep_open = self.open;
        let mut cancelled = false;

        let mut render_contents = |ui: &mut egui::Ui| {
            let Some(plan) = &mut self.plan else {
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

            if let Some(old_board) = existing_board {
                ui.horizontal_wrapped(|ui| {
                        ui.strong("Import Mode:");
                        ui.radio_value(&mut self.mode, ImportMode::Diff, "Compare (Diff)")
                            .on_hover_text(
                                "Load as New revision and compare against the currently loaded Old board",
                            );
                        ui.radio_value(&mut self.mode, ImportMode::Append, "Append Layers")
                            .on_hover_text(
                                "Add imported layers alongside existing ones (great for adding missing files)",
                            );
                        ui.radio_value(
                            &mut self.mode,
                            ImportMode::OverwriteMatching,
                            "Overwrite Matching",
                        )
                        .on_hover_text(
                            "Replace existing layers with the same filename/name (preserving colors & visibility) and append new ones",
                        );
                        ui.radio_value(&mut self.mode, ImportMode::Replace, "Replace Board")
                            .on_hover_text("Discard the current board and load this package fresh");
                    });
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
            } else {
                self.mode = ImportMode::Replace;
            }

            ui.separator();

            let is_diff_mode = self.mode == ImportMode::Diff && existing_board.is_some();
            let mut apply_fmt_to_all: Option<ExcellonFormat> = None;
            let mut link_claim: Option<(usize, usize)> = None;

            let table_w = ui.available_width().max(200.0);
            let table_h = (ui.available_height() - 38.0).max(120.0);

            egui::ScrollArea::both()
                .auto_shrink([false, false])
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

            ui.separator();
            ui.horizontal(|ui| {
                let any_included = plan.files.iter().any(|f| f.include);
                let commit_label = match self.mode {
                    ImportMode::Replace => "Import Board",
                    ImportMode::Append => "Append Layers",
                    ImportMode::OverwriteMatching => "Overwrite & Append",
                    ImportMode::Diff => "Start Diff",
                };
                if ui
                    .add_enabled(any_included, egui::Button::new(commit_label))
                    .clicked()
                {
                    committed = Some((plan.clone(), self.mode));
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
                if ui.button("Cancel").clicked() {
                    cancelled = true;
                }
            });
        };

        ctx.show_viewport_immediate(
            egui::ViewportId::from_hash_of("import_manufacturing_package_viewport"),
            egui::ViewportBuilder::default()
                .with_title("Import Manufacturing Package")
                .with_inner_size([1040.0, 560.0])
                .with_min_inner_size([520.0, 260.0]),
            |ui, class| {
                if class == egui::ViewportClass::Immediate {
                    if ui.ctx().input(|i| i.viewport().close_requested()) {
                        keep_open = false;
                    }
                    egui::CentralPanel::default().show(ui, &mut render_contents);
                } else {
                    egui::Window::new("Import Manufacturing Package")
                        .collapsible(false)
                        .resizable([true, true])
                        .min_width(520.0)
                        .min_height(260.0)
                        .default_width(1040.0)
                        .default_height(560.0)
                        .open(&mut keep_open)
                        .show(ui.ctx(), &mut render_contents);
                }
            },
        );

        self.open = keep_open && !cancelled && committed.is_none();
        if committed.is_some() || !self.open {
            self.plan = None;
        }
        committed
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
