//! Staged file review table, stackup reordering, and layer role presets for the Import dialog.

use pcb_import::{CoordinateFormat, DetectedFileKind, DetectionSource, ImportPlan, Units};
use pcb_ir::{
    Board, CopperSide, DrawingKind, DrillLayerKind, FilePolarity, LayerRole, LayerSpan, Side,
};

use crate::widgets::{wheel_cycle_index, wheel_cycle_slice};

use super::format_popover::{FormatPopoverKind, default_format_for_kind};
use super::{file_kind_label, secondary_label, source_badge};

pub(super) struct TableActions {
    pub(super) open_popover_for: Option<(FormatPopoverKind, String, CoordinateFormat)>,
    pub(super) toggle_filename_info: Option<String>,
}

pub(super) fn show_review_table(
    ui: &mut egui::Ui,
    plan: &mut ImportPlan,
    existing_board: Option<&Board>,
    is_diff_mode: bool,
    info_panel_open: bool,
    focused_file: Option<&str>,
) -> TableActions {
    let mut link_claim: Option<(usize, usize)> = None;
    let mut pending_swap: Option<(usize, usize)> = None;
    let mut open_popover_for: Option<(FormatPopoverKind, String, CoordinateFormat)> = None;
    let mut toggle_filename_info: Option<String> = None;
    let total_rows = plan.files.len();

    let table_w = ui.available_width().max(200.0);
    let table_h = (ui.available_height() - 38.0).max(120.0);

    egui::ScrollArea::both()
        .auto_shrink([false, false])
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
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
                    ui.strong("Format Source");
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
                        let is_selected_in_info =
                            info_panel_open && focused_file == Some(file.relative_path.as_str());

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
                            secondary_label(ui, "—");
                        }

                        ui.add_enabled(
                            is_geom || is_ipc,
                            egui::Checkbox::without_text(&mut file.include),
                        );
                        let file_text = if is_selected_in_info {
                            egui::RichText::new(&file.relative_path)
                                .monospace()
                                .strong()
                        } else {
                            egui::RichText::new(&file.relative_path).monospace()
                        };
                        let file_tip = if is_selected_in_info {
                            "Click again to deselect and close Layer Info"
                        } else {
                            "Click to open Layer Info for this file"
                        };
                        if ui
                            .add(egui::Button::selectable(is_selected_in_info, file_text))
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .on_hover_text(file_tip)
                            .clicked()
                        {
                            toggle_filename_info = Some(file.relative_path.clone());
                        }
                        ui.label(file_kind_label(file.kind));

                        // Editable LayerRole dropdown
                        if is_geom {
                            let prev_role = file.role;
                            let presets = role_presets(file.role);
                            let role_resp = egui::ComboBox::from_id_salt(("import_role", row_idx))
                                .selected_text(role_short_label(file.role))
                                .width(155.0)
                                .show_ui(ui, |ui| {
                                    for (label, candidate) in &presets {
                                        ui.selectable_value(&mut file.role, *candidate, label);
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
                            secondary_label(ui, label);
                        } else {
                            secondary_label(ui, "—");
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
                                let link_resp =
                                    egui::ComboBox::from_id_salt(("import_diff_link", row_idx))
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
                                let cur_slot = file.compare_old_layer.map_or(0, |oi| oi + 1);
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
                                secondary_label(ui, "—");
                            }
                        }

                        // Editable Polarity toggle (uniform width)
                        if is_geom {
                            let prev_pol = file.polarity;
                            let label = match file.polarity {
                                FilePolarity::Positive => "Positive",
                                FilePolarity::Negative => "Negative",
                            };
                            if ui
                                .add(egui::Button::new(label).min_size(egui::vec2(66.0, 20.0)))
                                .clicked()
                            {
                                file.polarity = match file.polarity {
                                    FilePolarity::Positive => FilePolarity::Negative,
                                    FilePolarity::Negative => FilePolarity::Positive,
                                };
                            }
                            if file.polarity != prev_pol {
                                file.detection_source = DetectionSource::UserOverride;
                            }
                        } else {
                            secondary_label(ui, "—");
                        }

                        // Read-only clickable Format cell (plain text, no color tint)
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
                            let text = if is_ovr {
                                egui::RichText::new(format!("{}*", eff.short_label()))
                                    .monospace()
                                    .strong()
                            } else {
                                egui::RichText::new(eff.short_label()).monospace()
                            };
                            let tip = if is_ovr {
                                let det = file
                                    .detected_format
                                    .map(|f| f.short_label())
                                    .unwrap_or_else(|| "Auto".into());
                                format!("Override (detected: {det}) — click to edit format")
                            } else {
                                "Click to override coordinate format for this file".into()
                            };
                            if ui
                                .add(egui::Label::new(text).sense(egui::Sense::click()))
                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                .on_hover_text(tip)
                                .clicked()
                            {
                                open_popover_for = Some((kind, file.relative_path.clone(), eff));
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
                                .or_else(|| file.ipc356_header.as_ref().and_then(|h| h.units))
                                .unwrap_or(Units::Inches);
                            let u_str = match cur_units {
                                Units::Millimeters => "MM",
                                Units::Inches => "IN",
                            };
                            let label = format!("{rev_label} · {u_str}");
                            let text = if file.ipc356_units_override.is_some() {
                                egui::RichText::new(format!("{label}*"))
                                    .monospace()
                                    .strong()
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
                            secondary_label(ui, "—");
                        }

                        // Separate Format Source column (display + tooltip only)
                        if let Some(src) = file.effective_format_source() {
                            let tip = file
                                .effective_format_detail()
                                .unwrap_or_else(|| src.label().to_owned());
                            ui.label(src.short_badge()).on_hover_text(tip);
                        } else if is_ipc {
                            let (label, tip) = if file.ipc356_units_override.is_some() {
                                ("Override", "User units override")
                            } else {
                                ("IPC-356", "IPC-D-356 header")
                            };
                            ui.label(label).on_hover_text(tip);
                        } else {
                            secondary_label(ui, "—");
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

    if let Some((winner_row, claimed_old)) = link_claim {
        for (idx, file) in plan.files.iter_mut().enumerate() {
            if idx != winner_row && file.compare_old_layer == Some(claimed_old) {
                file.compare_old_layer = None;
            }
        }
    }

    TableActions {
        open_popover_for,
        toggle_filename_info,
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
        LayerRole::Cutout => "Board Cutout".into(),
        LayerRole::KeepOut => "Keep-Out".into(),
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
                ui.visuals().text_color().gamma_multiply(0.55)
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
