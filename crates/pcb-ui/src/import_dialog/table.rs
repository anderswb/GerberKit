//! Staged file review table, stackup reordering, and layer role presets for the Import dialog.

use std::collections::HashSet;

use pcb_import::{
    CoordinateFormat, DetectedFileKind, DetectionSource, FormatSource, ImportPlan, Units,
};
use pcb_ir::{
    Board, CopperSide, DrawingKind, DrillLayerKind, FilePolarity, FormatDialect, LayerRole,
    LayerSpan, Side,
};

use crate::widgets::{
    FONT_SIZE_BODY, paint_scroll_bottom_fade, secondary_text_color, warning_amber,
    wheel_cycle_index, wheel_cycle_slice,
};

use super::format_popover::{FormatPopoverKind, default_format_for_kind};
use super::helpers::compact_format_label;
use super::{file_kind_label, secondary_label, source_badge};

pub(super) struct TableActions {
    pub(super) open_popover_for: Option<(FormatPopoverKind, String, CoordinateFormat)>,
    pub(super) toggle_filename_info: Option<String>,
    pub(super) reordered: bool,
}

/// Returns `true` for physical fabrication stackup files (Gerber, NC Drill, NC Rout)
/// vs. companion / metadata / PnP / netlist files (`CAM-08`).
#[inline]
pub(super) fn is_fabrication_file(kind: DetectedFileKind) -> bool {
    matches!(
        kind,
        DetectedFileKind::Gerber
            | DetectedFileKind::NcDrill
            | DetectedFileKind::NcRout
            | DetectedFileKind::OdbLayer
            | DetectedFileKind::OdbDrill
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn show_review_table(
    ui: &mut egui::Ui,
    plan: &mut ImportPlan,
    existing_board: Option<&Board>,
    is_diff_mode: bool,
    info_panel_open: bool,
    focused_file: Option<&str>,
    highlighted_rows: &HashSet<usize>,
    scroll_to_row: &mut Option<usize>,
    confirmed_autofit: &mut HashSet<String>,
) -> TableActions {
    let mut link_claim: Option<(usize, usize)> = None;
    let mut pending_swap: Option<(usize, usize)> = None;
    let mut open_popover_for: Option<(FormatPopoverKind, String, CoordinateFormat)> = None;
    let mut toggle_filename_info: Option<String> = None;

    let fab_indices: Vec<usize> = plan
        .files
        .iter()
        .enumerate()
        .filter(|(_, f)| is_fabrication_file(f.kind))
        .map(|(i, _)| i)
        .collect();
    let companion_indices: Vec<usize> = plan
        .files
        .iter()
        .enumerate()
        .filter(|(_, f)| !is_fabrication_file(f.kind))
        .map(|(i, _)| i)
        .collect();

    let copper_count = plan
        .files
        .iter()
        .filter(|f| f.include && matches!(f.role, LayerRole::Copper { .. }))
        .count()
        .max(2);

    let dark = ui.visuals().dark_mode;
    let amber = warning_amber(dark);
    let panel_bg = ui.visuals().panel_fill;
    let table_w = ui.available_width().max(200.0);
    let table_h = ui.available_height().max(120.0);

    let scroll_out = egui::ScrollArea::both()
        .id_salt("import_review_table_scroll")
        .auto_shrink([false, false])
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
        .max_width(table_w)
        .max_height(table_h)
        .show(ui, |ui| {
            // ── Section 1: Fabrication Stackup ─────────────────────────────────
            ui.horizontal(|ui| {
                ui.strong(format!("Fabrication Stackup ({})", fab_indices.len()));
                secondary_label(
                    ui,
                    "— copper, mask, silkscreen, paste, outline, cutouts & drills",
                );
            });
            ui.add_space(3.0);

            let grid_clip = ui.clip_rect();
            egui::Grid::new("import_review_fab_grid")
                .striped(true)
                .spacing([6.0, 4.0])
                .show(ui, |ui| {
                    ui.strong("Order")
                        .on_hover_text("Stackup draw order (top to bottom). Use arrows to reorder.");
                    ui.strong("Use")
                        .on_hover_text("Include or exclude this file from the board import.");
                    ui.strong("File").on_hover_text(
                        "Source filename. Click any filename to inspect Layer Info.",
                    );
                    ui.strong("Type")
                        .on_hover_text("Detected CAM file format (Gerber, NC Drill, NC Rout).");
                    ui.strong("Layer Role").on_hover_text(
                        "Physical PCB layer role used for stackup, colors, and Realistic 2D.",
                    );
                    ui.strong("Span").on_hover_text(
                        "Drill layer span (e.g. L1–L8 Through-Hole, Blind, Buried, or Backdrill).",
                    );
                    if is_diff_mode {
                        ui.strong("Compare With (Old Layer)").on_hover_text(
                            "Existing board layer paired with this file for revision diff.",
                        );
                    }
                    ui.strong("Polarity").on_hover_text(
                        "File Polarity: Positive (features/openings drawn) vs. Negative (material cleared).",
                    );
                    ui.strong("Format").on_hover_text(
                        "Coordinate units, integer:decimal digits, and zero-suppression mode. Click to override.",
                    );
                    ui.strong("Format Source").on_hover_text(
                        "How the coordinate format was determined (Header, companion param, Auto-fit, or Override).",
                    );
                    ui.strong("Role Source").on_hover_text(
                        "How the Layer Role was classified (.gbrjob, Gerber X2, Allegro G04, or filename).",
                    );
                    ui.end_row();

                    for (pos_in_fab, &row_idx) in fab_indices.iter().enumerate() {
                        let file = &mut plan.files[row_idx];
                        let is_nc = matches!(
                            file.kind,
                            DetectedFileKind::NcDrill | DetectedFileKind::NcRout
                        );
                        let is_gerber = file.kind == DetectedFileKind::Gerber;
                        let is_selected_in_info =
                            info_panel_open && focused_file == Some(file.relative_path.as_str());
                        let is_advisor_hl = highlighted_rows.contains(&row_idx);

                        // Order up/down chevrons within fabrication stackup (revealed on row hover or focus)
                        let row_top = ui.cursor().top();
                        let row_h_id = ui.scope_id().with(("fab_row_h", row_idx));
                        let prev_row_h = ui.data(|d| d.get_temp::<f32>(row_h_id)).unwrap_or(22.0);
                        let row_hovered = ui.ctx().pointer_hover_pos().is_some_and(|p| {
                            grid_clip.contains(p)
                                && p.y >= row_top - 2.0
                                && p.y < row_top + prev_row_h + 2.0
                        });
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 2.0;
                            let can_up = pos_in_fab > 0;
                            let can_down = pos_in_fab + 1 < fab_indices.len();
                            if order_arrow_button(ui, true, can_up, row_hovered)
                                .on_hover_text("Move layer up in stackup")
                                .clicked()
                                && can_up
                            {
                                pending_swap = Some((row_idx, fab_indices[pos_in_fab - 1]));
                            }
                            if order_arrow_button(ui, false, can_down, row_hovered)
                                .on_hover_text("Move layer down in stackup")
                                .clicked()
                                && can_down
                            {
                                pending_swap = Some((row_idx, fab_indices[pos_in_fab + 1]));
                            }
                        });

                        ui.checkbox(&mut file.include, "");

                        let file_resp = ui.horizontal(|ui| {
                            if is_advisor_hl {
                                ui.colored_label(
                                    amber,
                                    egui::RichText::new("!").strong(),
                                )
                                .on_hover_text("Flagged by Import Advisor");
                            }
                            let mut file_text =
                                egui::RichText::new(&file.relative_path).size(FONT_SIZE_BODY);
                            if is_selected_in_info || is_advisor_hl {
                                file_text = file_text.strong();
                            }
                            if is_advisor_hl && !is_selected_in_info {
                                file_text = file_text.color(amber);
                            }
                            let file_tip = if is_selected_in_info {
                                "Click again to close Layer Info"
                            } else {
                                "Click to inspect Layer Info for this file"
                            };
                            if ui
                                .add(egui::Button::selectable(is_selected_in_info, file_text))
                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                .on_hover_text(file_tip)
                                .clicked()
                            {
                                toggle_filename_info = Some(file.relative_path.clone());
                            }
                        });
                        if *scroll_to_row == Some(row_idx) {
                            file_resp.response.scroll_to_me(Some(egui::Align::Center));
                            *scroll_to_row = None;
                        }

                        ui.label(file_kind_label(file.kind));

                        // Editable LayerRole dropdown
                        let prev_role = file.role;
                        let presets = role_presets(file.role);
                        let role_resp = egui::ComboBox::from_id_salt(("import_role", row_idx))
                            .selected_text(role_short_label(file.role))
                            .width(138.0)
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

                        // Drill Span column (CAM-05)
                        if let LayerRole::Drill { span, .. } = file.role {
                            let span_lbl =
                                crate::panels::format_drill_span_label(span, copper_count);
                            ui.label(span_lbl);
                        } else {
                            secondary_label(ui, "—");
                        }

                        // Compare With (Old Layer) dropdown when in Diff mode
                        if is_diff_mode {
                            if let Some(old_board) = existing_board {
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
                                        .width(200.0)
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

                        // Editable Polarity toggle with explicit File Polarity vs. Canvas Display tooltip (CAM-09)
                        let prev_pol = file.polarity;
                        let display_mode = if matches!(file.role, LayerRole::SolderMask { .. })
                            || file.polarity == FilePolarity::Negative
                        {
                            "Resist film (inverted)"
                        } else {
                            "Raw film"
                        };
                        let pol_tip = match file.polarity {
                            FilePolarity::Positive => format!(
                                "File Polarity: Positive (openings/features drawn)\nCanvas Display: {display_mode}\nClick to toggle."
                            ),
                            FilePolarity::Negative => format!(
                                "File Polarity: Negative (material cleared)\nCanvas Display: {display_mode}\nClick to toggle."
                            ),
                        };
                        if polarity_toggle_button(ui, file.polarity, &pol_tip).clicked() {
                            file.polarity = match file.polarity {
                                FilePolarity::Positive => FilePolarity::Negative,
                                FilePolarity::Negative => FilePolarity::Positive,
                            };
                        }
                        if file.polarity != prev_pol {
                            file.detection_source = DetectionSource::UserOverride;
                        }

                        // Compact clickable Format cell (CAM-01); full zero-suppression prose in tooltip & side pane
                        let kind = if is_gerber {
                            FormatPopoverKind::Gerber
                        } else {
                            FormatPopoverKind::Drill
                        };
                        let dialect = if is_nc {
                            FormatDialect::Excellon
                        } else {
                            FormatDialect::Gerber
                        };
                        let eff = file
                            .effective_format()
                            .unwrap_or_else(|| default_format_for_kind(kind));
                        let is_ovr = file.format_override.is_some();
                        let compact = compact_format_label(eff);
                        let text = if is_ovr {
                            egui::RichText::new(format!("{compact}*"))
                                .size(FONT_SIZE_BODY)
                                .strong()
                        } else {
                            egui::RichText::new(compact).size(FONT_SIZE_BODY)
                        };
                        let full_label = eff.unambiguous_label(dialect);
                        let tip = if is_ovr {
                            let det = file
                                .detected_format
                                .map(|f| f.unambiguous_label(dialect))
                                .unwrap_or_else(|| "Auto".into());
                            format!(
                                "{full_label} (Override; detected: {det})\n{}\nClick to edit format in side pane.",
                                eff.verbose_zero_mode(dialect)
                            )
                        } else {
                            format!(
                                "{full_label}\n{}\nClick to override coordinate format in side pane.",
                                eff.verbose_zero_mode(dialect)
                            )
                        };
                        if ui
                            .add(
                                egui::Label::new(text)
                                    .wrap_mode(egui::TextWrapMode::Extend)
                                    .sense(egui::Sense::click()),
                            )
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .on_hover_text(tip)
                            .clicked()
                        {
                            open_popover_for = Some((kind, file.relative_path.clone(), eff));
                        }

                        // Format Source column with Auto-fit* amber highlight + Confirm toggle (CAM-02)
                        if let Some(src) = file.effective_format_source() {
                            let is_autofit = matches!(
                                src,
                                FormatSource::AutoBBox | FormatSource::PendingAutoBBox
                            );
                            let tip = file
                                .effective_format_detail()
                                .unwrap_or_else(|| src.label().to_owned());
                            if is_autofit {
                                let confirmed = confirmed_autofit.contains(&file.relative_path);
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 4.0;
                                    if confirmed {
                                        ui.label("Auto-fit (OK)").on_hover_text(tip);
                                    } else {
                                        ui.colored_label(
                                            amber,
                                            egui::RichText::new(format!("! {}", src.short_badge()))
                                                .strong(),
                                        )
                                        .on_hover_text(tip);
                                    }
                                    let mut chk = confirmed;
                                    if ui
                                        .checkbox(&mut chk, "Confirm")
                                        .on_hover_text(
                                            "Confirm that the auto-matched drill coordinates align in the Preview pane",
                                        )
                                        .changed()
                                    {
                                        if chk {
                                            confirmed_autofit.insert(file.relative_path.clone());
                                        } else {
                                            confirmed_autofit.remove(&file.relative_path);
                                        }
                                    }
                                });
                            } else {
                                ui.label(src.short_badge()).on_hover_text(tip);
                            }
                        } else {
                            secondary_label(ui, "—");
                        }

                        let role_src_resp = ui.label(source_badge(file.detection_source));
                        if let Some(detail) = &file.role_detail {
                            role_src_resp.on_hover_text(detail);
                        }
                        let actual_row_h = (ui.min_rect().bottom() - row_top).max(18.0);
                        ui.data_mut(|d| d.insert_temp(row_h_id, actual_row_h));
                        ui.end_row();
                    }
                });

            // ── Section 2: Companion Files (CAM-08: NO stackup arrows, NO Polarity buttons) ──
            if !companion_indices.is_empty() {
                ui.add_space(10.0);
                ui.separator();
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.strong(format!("Companion Files ({})", companion_indices.len()));
                    secondary_label(
                        ui,
                        "— Pick & Place, IPC-D-356 netlists, .gbrjob, tool tables & metadata",
                    );
                });
                ui.add_space(3.0);

                egui::Grid::new("import_review_companion_grid")
                    .striped(true)
                    .spacing([8.0, 4.0])
                    .show(ui, |ui| {
                        ui.strong("Use")
                            .on_hover_text("Include or exclude this companion file.");
                        ui.strong("File")
                            .on_hover_text("Click filename to inspect companion details.");
                        ui.strong("Type")
                            .on_hover_text("Detected companion file type.");
                        ui.strong("Role / Info")
                            .on_hover_text("Detected layer role or companion summary.");
                        ui.strong("Format / Units")
                            .on_hover_text("Units or metadata format (click IPC-D-356 to toggle IN/MM).");
                        ui.strong("Source")
                            .on_hover_text("Detection source for this companion file.");
                        ui.end_row();

                        for &row_idx in &companion_indices {
                            let file = &mut plan.files[row_idx];
                            let is_ipc = file.kind == DetectedFileKind::NetlistIpc356;
                            let is_pnp = file.kind == DetectedFileKind::PickAndPlace;
                            let is_selected_in_info = info_panel_open
                                && focused_file == Some(file.relative_path.as_str());
                            let is_advisor_hl = highlighted_rows.contains(&row_idx);

                            ui.add_enabled(
                                is_pnp || is_ipc,
                                egui::Checkbox::without_text(&mut file.include),
                            );

                            let file_resp = ui.horizontal(|ui| {
                                if is_advisor_hl {
                                    ui.colored_label(amber, egui::RichText::new("!").strong())
                                        .on_hover_text("Flagged by Import Advisor");
                                }
                                let mut file_text =
                                    egui::RichText::new(&file.relative_path).size(FONT_SIZE_BODY);
                                if is_selected_in_info || is_advisor_hl {
                                    file_text = file_text.strong();
                                }
                                if is_advisor_hl && !is_selected_in_info {
                                    file_text = file_text.color(amber);
                                }
                                if ui
                                    .add(egui::Button::selectable(is_selected_in_info, file_text))
                                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                                    .on_hover_text("Click to inspect details in Layer Info")
                                    .clicked()
                                {
                                    toggle_filename_info = Some(file.relative_path.clone());
                                }
                            });
                            if *scroll_to_row == Some(row_idx) {
                                file_resp.response.scroll_to_me(Some(egui::Align::Center));
                                *scroll_to_row = None;
                            }

                            ui.label(file_kind_label(file.kind));

                            if is_pnp {
                                let prev_role = file.role;
                                let presets = role_presets(file.role);
                                egui::ComboBox::from_id_salt(("import_pnp_role", row_idx))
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
                                secondary_label(ui, "Metadata");
                            }

                            if is_ipc {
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
                                        .size(FONT_SIZE_BODY)
                                        .strong()
                                } else {
                                    egui::RichText::new(label).size(FONT_SIZE_BODY)
                                };
                                if ui
                                    .add(
                                        egui::Label::new(text)
                                            .wrap_mode(egui::TextWrapMode::Extend)
                                            .sense(egui::Sense::click()),
                                    )
                                    .on_hover_cursor(egui::CursorIcon::PointingHand)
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

                            let role_src_resp = ui.label(source_badge(file.detection_source));
                            if let Some(detail) = &file.role_detail {
                                role_src_resp.on_hover_text(detail);
                            }
                            ui.end_row();
                        }
                    });
            }
        });
    paint_scroll_bottom_fade(ui, &scroll_out, panel_bg);

    let mut reordered = false;
    if let Some((a, b)) = pending_swap
        && a < plan.files.len()
        && b < plan.files.len()
    {
        plan.files.swap(a, b);
        pcb_import::refresh_advisor_file_indices(plan);
        reordered = true;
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
        reordered,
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

/// Lightweight polarity toggle: borderless text by default (`Positive`), subtle tint & border
/// on hover or when `Negative`. Keeps fixed `min_size` so table columns stay aligned without a
/// wall of stacked bordered buttons, with zero hover expansion.
fn polarity_toggle_button(
    ui: &mut egui::Ui,
    polarity: FilePolarity,
    tooltip: &str,
) -> egui::Response {
    let dark = ui.visuals().dark_mode;
    let is_negative = polarity == FilePolarity::Negative;
    let label = match polarity {
        FilePolarity::Positive => "Positive",
        FilePolarity::Negative => "Negative",
    };

    let (base_fill, hover_fill, active_fill, base_stroke, hover_stroke, txt_col) = if is_negative {
        let fill = if dark {
            egui::Color32::from_rgba_unmultiplied(255, 255, 255, 16)
        } else {
            egui::Color32::from_rgba_unmultiplied(0, 0, 0, 12)
        };
        let h_fill = if dark {
            egui::Color32::from_rgba_unmultiplied(255, 255, 255, 28)
        } else {
            egui::Color32::from_rgba_unmultiplied(0, 0, 0, 22)
        };
        let a_fill = if dark {
            egui::Color32::from_rgba_unmultiplied(255, 255, 255, 38)
        } else {
            egui::Color32::from_rgba_unmultiplied(0, 0, 0, 32)
        };
        let stroke = if dark {
            egui::Stroke::new(
                1.0,
                egui::Color32::from_rgba_unmultiplied(255, 255, 255, 48),
            )
        } else {
            egui::Stroke::new(1.0, egui::Color32::from_rgba_unmultiplied(0, 0, 0, 48))
        };
        let h_stroke = if dark {
            egui::Stroke::new(
                1.0,
                egui::Color32::from_rgba_unmultiplied(255, 255, 255, 84),
            )
        } else {
            egui::Stroke::new(1.0, egui::Color32::from_rgba_unmultiplied(0, 0, 0, 84))
        };
        (
            fill,
            h_fill,
            a_fill,
            stroke,
            h_stroke,
            ui.visuals().strong_text_color(),
        )
    } else {
        let h_fill = if dark {
            egui::Color32::from_rgba_unmultiplied(255, 255, 255, 14)
        } else {
            egui::Color32::from_rgba_unmultiplied(0, 0, 0, 10)
        };
        let a_fill = if dark {
            egui::Color32::from_rgba_unmultiplied(255, 255, 255, 24)
        } else {
            egui::Color32::from_rgba_unmultiplied(0, 0, 0, 18)
        };
        let h_stroke = ui.visuals().widgets.noninteractive.bg_stroke;
        (
            egui::Color32::TRANSPARENT,
            h_fill,
            a_fill,
            egui::Stroke::NONE,
            h_stroke,
            secondary_text_color(dark),
        )
    };

    ui.scope(|ui| {
        let hover_txt = ui.visuals().text_color();
        let active_txt = ui.visuals().strong_text_color();
        let w = &mut ui.style_mut().visuals.widgets;
        w.inactive.weak_bg_fill = base_fill;
        w.inactive.bg_fill = base_fill;
        w.inactive.bg_stroke = base_stroke;
        w.inactive.fg_stroke = egui::Stroke::new(1.0, txt_col);
        w.hovered.weak_bg_fill = hover_fill;
        w.hovered.bg_fill = hover_fill;
        w.hovered.bg_stroke = hover_stroke;
        w.hovered.fg_stroke = egui::Stroke::new(1.0, hover_txt);
        w.hovered.expansion = 0.0;
        w.active.weak_bg_fill = active_fill;
        w.active.bg_fill = active_fill;
        w.active.bg_stroke = hover_stroke;
        w.active.fg_stroke = egui::Stroke::new(1.0, active_txt);
        w.active.expansion = 0.0;

        let mut rt = egui::RichText::new(label).size(FONT_SIZE_BODY);
        if is_negative {
            rt = rt.strong();
        }
        ui.add(
            egui::Button::new(rt)
                .min_size(egui::vec2(66.0, 20.0))
                .corner_radius(egui::CornerRadius::same(4)),
        )
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(tooltip)
    })
    .inner
}

/// Compact vector up/down chevron button (avoids Unicode arrows missing from egui's default font).
/// Always reserves its fixed `18×18` footprint so rows never jitter; paints chevrons only when
/// the row is hovered or the button itself is hovered/focused/pressed.
fn order_arrow_button(
    ui: &mut egui::Ui,
    up: bool,
    enabled: bool,
    row_hovered: bool,
) -> egui::Response {
    ui.add_enabled_ui(enabled, |ui| {
        let size = egui::vec2(18.0, 18.0);
        let (rect, mut resp) = ui.allocate_exact_size(size, egui::Sense::click());
        if enabled {
            resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
        }
        let show_visuals =
            row_hovered || resp.hovered() || resp.has_focus() || resp.is_pointer_button_down_on();
        if ui.is_rect_visible(rect) && show_visuals {
            let visuals = ui.style().interact(&resp);
            if resp.hovered() || resp.has_focus() || resp.is_pointer_button_down_on() {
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
