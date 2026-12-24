//! Gerber & Drill Code Statistics Report window (§6.7, `#32`, `#33`).

use egui::{Color32, Margin, RichText};
use pcb_ir::{Board, FormatDialect, Layer, LayerParseStats};

use crate::config::UnitsConfig;
use crate::panels::inspector::aperture_summary;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CodeReportTab {
    #[default]
    Gerber,
    Drill,
}

#[derive(Debug, Clone, Default)]
pub struct CodeReportState {
    pub open: bool,
    pub tab: CodeReportTab,
    pub selected_gerber_idx: usize,
    pub selected_drill_idx: usize,
}

/// Render the resizable Gerber & Drill Code Statistics Report tool window (§6.7).
pub fn show_code_report_window(
    ctx: &egui::Context,
    state: &mut CodeReportState,
    board: Option<&Board>,
    units: &UnitsConfig,
) {
    if !state.open {
        return;
    }

    let mut open = state.open;
    let builder = crate::widgets::centered_tool_viewport_builder(
        ctx,
        "Gerber & Drill Code Statistics Report",
        [760.0, 540.0],
        Some([560.0, 380.0]),
        true,
    );

    ctx.show_viewport_immediate(
        egui::ViewportId::from_hash_of("gerberkit_code_report_viewport"),
        builder,
        |ui, _class| {
            if ui.ctx().input(|i| i.viewport().close_requested()) {
                open = false;
            }
            if !ui.ctx().egui_wants_keyboard_input()
                && ui.ctx().input(|i| i.key_pressed(egui::Key::Escape))
            {
                open = false;
            }

            egui::Panel::top("code_report_header")
                .frame(
                    egui::Frame::side_top_panel(ui.style()).inner_margin(Margin::symmetric(12, 8)),
                )
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.strong(RichText::new("Code Statistics").size(15.0));
                        ui.separator();
                        if ui
                            .add(
                                egui::Button::new("Gerber Layers")
                                    .selected(state.tab == CodeReportTab::Gerber),
                            )
                            .clicked()
                        {
                            state.tab = CodeReportTab::Gerber;
                        }
                        if ui
                            .add(
                                egui::Button::new("Drill & Rout Layers")
                                    .selected(state.tab == CodeReportTab::Drill),
                            )
                            .clicked()
                        {
                            state.tab = CodeReportTab::Drill;
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.button("Close").clicked() {
                                open = false;
                            }
                        });
                    });
                });

            egui::CentralPanel::default()
                .frame(
                    egui::Frame::central_panel(ui.style()).inner_margin(Margin::symmetric(12, 10)),
                )
                .show(ui, |ui| {
                    let Some(board) = board else {
                        ui.centered_and_justified(|ui| {
                            ui.label("No board loaded.");
                        });
                        return;
                    };

                    match state.tab {
                        CodeReportTab::Gerber => {
                            show_gerber_report_tab(ui, state, board, units);
                        }
                        CodeReportTab::Drill => {
                            show_drill_report_tab(ui, state, board, units);
                        }
                    }
                });
        },
    );

    state.open = open;
}

fn show_gerber_report_tab(
    ui: &mut egui::Ui,
    state: &mut CodeReportState,
    board: &Board,
    units: &UnitsConfig,
) {
    let gerber_layers: Vec<(usize, &Layer)> = board
        .layers
        .iter()
        .enumerate()
        .filter(|(_, l)| matches!(l.parse_stats, Some(LayerParseStats::Gerber(_))))
        .collect();

    if gerber_layers.is_empty() {
        ui.label("No Gerber code statistics available for this board.");
        return;
    }

    if state.selected_gerber_idx >= gerber_layers.len() {
        state.selected_gerber_idx = 0;
    }

    ui.horizontal(|ui| {
        ui.label("Layer:");
        egui::ComboBox::from_id_salt("code_report_gerber_layer")
            .selected_text(&gerber_layers[state.selected_gerber_idx].1.name)
            .width(320.0)
            .show_ui(ui, |ui| {
                for (i, (_, layer)) in gerber_layers.iter().enumerate() {
                    ui.selectable_value(&mut state.selected_gerber_idx, i, &layer.name);
                }
            });
    });
    ui.add_space(6.0);

    let (_, layer) = gerber_layers[state.selected_gerber_idx];
    let Some(LayerParseStats::Gerber(stats)) = &layer.parse_stats else {
        return;
    };

    let secondary = secondary_text_color(ui);
    egui::ScrollArea::vertical()
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
        .show(ui, |ui| {
            // Summary card
            ui.strong("Summary & Metadata");
            egui::Grid::new("gerber_summary_grid")
                .num_columns(2)
                .min_col_width(160.0)
                .spacing([12.0, 4.0])
                .show(ui, |ui| {
                    ui.label(RichText::new("Source File").color(secondary));
                    ui.monospace(&layer.source_filename);
                    ui.end_row();

                    if let Some((fmt, _)) = layer.source_format {
                        ui.label(RichText::new("Coordinate Format").color(secondary));
                        ui.monospace(fmt.unambiguous_label(FormatDialect::Gerber));
                        ui.end_row();
                    }

                    ui.label(RichText::new("D-Codes").color(secondary));
                    ui.monospace(format!(
                        "D01 (Draws): {}   D02 (Moves): {}   D03 (Flashes): {}",
                        stats.d01_count, stats.d02_count, stats.d03_count
                    ));
                    ui.end_row();

                    ui.label(RichText::new("Diagnostics").color(secondary));
                    ui.monospace(format!(
                        "Unknown codes: {}   Warnings: {}   Errors: {}",
                        stats.unknown_codes, stats.warning_count, stats.error_count
                    ));
                    ui.end_row();

                    ui.label(RichText::new("RS-274D Fallback").color(secondary));
                    ui.label(if stats.is_rs274d {
                        "Yes (dummy hairline apertures)"
                    } else {
                        "No"
                    });
                    ui.end_row();

                    if let Some(meta) = &layer.legacy_meta {
                        if let Some(in_name) = &meta.image_name {
                            ui.label(RichText::new("Image Name (%IN)").color(secondary));
                            ui.monospace(in_name);
                            ui.end_row();
                        }
                        if let Some(pf) = &meta.plotter_film {
                            ui.label(RichText::new("Plotter Film (%PF)").color(secondary));
                            ui.monospace(pf);
                            ui.end_row();
                        }
                    }
                });

            ui.add_space(10.0);
            ui.columns(2, |cols| {
                cols[0].strong("G-Code Frequency");
                egui::Grid::new("gerber_g_codes_grid")
                    .striped(true)
                    .num_columns(2)
                    .min_col_width(80.0)
                    .show(&mut cols[0], |ui| {
                        ui.strong("Code");
                        ui.strong("Count");
                        ui.end_row();
                        for (code, count) in &stats.g_codes {
                            ui.monospace(format!("G{code:02}"));
                            ui.monospace(count.to_string());
                            ui.end_row();
                        }
                    });

                cols[1].strong("M-Code Frequency");
                egui::Grid::new("gerber_m_codes_grid")
                    .striped(true)
                    .num_columns(2)
                    .min_col_width(80.0)
                    .show(&mut cols[1], |ui| {
                        ui.strong("Code");
                        ui.strong("Count");
                        ui.end_row();
                        for (code, count) in &stats.m_codes {
                            ui.monospace(format!("M{code:02}"));
                            ui.monospace(count.to_string());
                            ui.end_row();
                        }
                    });
            });

            ui.add_space(10.0);
            ui.strong("Per-Aperture Usage");
            egui::Grid::new("gerber_aperture_usage_grid")
                .striped(true)
                .num_columns(5)
                .spacing([14.0, 4.0])
                .show(ui, |ui| {
                    ui.strong("D-Code");
                    ui.strong("Shape");
                    ui.strong("Flashes (D03)");
                    ui.strong("Draws (D01)");
                    ui.strong("Total");
                    ui.end_row();

                    let mut total_flashes = 0u64;
                    let mut total_draws = 0u64;
                    for ap in &layer.apertures {
                        let (flashes, draws, _moves) = stats
                            .aperture_usage
                            .get(&ap.id.0)
                            .copied()
                            .unwrap_or((0, 0, 0));
                        total_flashes += flashes;
                        total_draws += draws;
                        ui.monospace(format!("D{}", ap.d_code));
                        ui.label(aperture_summary(&ap.shape, units));
                        ui.monospace(flashes.to_string());
                        ui.monospace(draws.to_string());
                        ui.monospace((flashes + draws).to_string());
                        ui.end_row();
                    }
                    ui.strong("Total");
                    ui.label("");
                    ui.strong(total_flashes.to_string());
                    ui.strong(total_draws.to_string());
                    ui.strong((total_flashes + total_draws).to_string());
                    ui.end_row();
                });
        });
}

fn show_drill_report_tab(
    ui: &mut egui::Ui,
    state: &mut CodeReportState,
    board: &Board,
    units: &UnitsConfig,
) {
    let drill_layers: Vec<(usize, &Layer)> = board
        .layers
        .iter()
        .enumerate()
        .filter(|(_, l)| matches!(l.parse_stats, Some(LayerParseStats::Drill(_))))
        .collect();

    if drill_layers.is_empty() {
        ui.label("No Excellon / NC Drill code statistics available for this board.");
        return;
    }

    if state.selected_drill_idx >= drill_layers.len() {
        state.selected_drill_idx = 0;
    }

    ui.horizontal(|ui| {
        ui.label("Layer:");
        egui::ComboBox::from_id_salt("code_report_drill_layer")
            .selected_text(&drill_layers[state.selected_drill_idx].1.name)
            .width(320.0)
            .show_ui(ui, |ui| {
                for (i, (_, layer)) in drill_layers.iter().enumerate() {
                    ui.selectable_value(&mut state.selected_drill_idx, i, &layer.name);
                }
            });
    });
    ui.add_space(6.0);

    let (_, layer) = drill_layers[state.selected_drill_idx];
    let Some(LayerParseStats::Drill(stats)) = &layer.parse_stats else {
        return;
    };

    let secondary = secondary_text_color(ui);
    egui::ScrollArea::vertical()
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
        .show(ui, |ui| {
            ui.strong("Summary");
            egui::Grid::new("drill_summary_grid")
                .num_columns(2)
                .min_col_width(160.0)
                .spacing([12.0, 4.0])
                .show(ui, |ui| {
                    ui.label(RichText::new("Source File").color(secondary));
                    ui.monospace(&layer.source_filename);
                    ui.end_row();

                    let fmt_str = layer
                        .source_format
                        .map(|(f, _)| f.unambiguous_label(FormatDialect::Excellon))
                        .unwrap_or_else(|| stats.detected_format_string.clone());
                    ui.label(RichText::new("Detected Format").color(secondary));
                    ui.monospace(fmt_str);
                    ui.end_row();

                    ui.label(RichText::new("Repeat (R) Count").color(secondary));
                    ui.monospace(stats.repeat_count.to_string());
                    ui.end_row();

                    ui.label(RichText::new("Diagnostics").color(secondary));
                    ui.monospace(format!(
                        "Warnings: {}   Errors: {}",
                        stats.warning_count, stats.error_count
                    ));
                    ui.end_row();
                });

            ui.add_space(10.0);
            ui.columns(2, |cols| {
                cols[0].strong("G-Code Frequency");
                egui::Grid::new("drill_g_codes_grid")
                    .striped(true)
                    .num_columns(2)
                    .min_col_width(80.0)
                    .show(&mut cols[0], |ui| {
                        ui.strong("Code");
                        ui.strong("Count");
                        ui.end_row();
                        for (code, count) in &stats.g_codes {
                            ui.monospace(format!("G{code:02}"));
                            ui.monospace(count.to_string());
                            ui.end_row();
                        }
                    });

                cols[1].strong("M-Code Frequency");
                egui::Grid::new("drill_m_codes_grid")
                    .striped(true)
                    .num_columns(2)
                    .min_col_width(80.0)
                    .show(&mut cols[1], |ui| {
                        ui.strong("Code");
                        ui.strong("Count");
                        ui.end_row();
                        for (code, count) in &stats.m_codes {
                            ui.monospace(format!("M{code:02}"));
                            ui.monospace(count.to_string());
                            ui.end_row();
                        }
                    });
            });

            ui.add_space(10.0);
            ui.strong("Per-Tool (T-Number) Usage");
            egui::Grid::new("drill_tool_usage_grid")
                .striped(true)
                .num_columns(7)
                .spacing([12.0, 4.0])
                .show(ui, |ui| {
                    ui.strong("Tool");
                    ui.strong("Diameter");
                    ui.strong("Hits");
                    ui.strong("Slots");
                    ui.strong("Routed");
                    ui.strong("Slot Length");
                    ui.strong("Source");
                    ui.end_row();

                    for (t_num, ts) in &stats.tool_usage {
                        let source = if ts.synthesized_default {
                            "Synthesized Default"
                        } else if ts.from_external_table {
                            "External / Companion"
                        } else {
                            "Header"
                        };
                        ui.monospace(format!("T{t_num:02}"));
                        ui.monospace(units.format_len(ts.diameter_nm));
                        ui.monospace(ts.hit_count.to_string());
                        ui.monospace(ts.slot_count.to_string());
                        ui.monospace(ts.route_count.to_string());
                        ui.monospace(units.format_len(ts.total_slot_length_nm));
                        ui.label(source);
                        ui.end_row();
                    }
                });

            if !stats.comments.is_empty() || !stats.machine_notes.is_empty() {
                ui.add_space(10.0);
                ui.strong("Comment & Machine Note Log");
                let frame_fill = if ui.visuals().dark_mode {
                    ui.visuals().extreme_bg_color
                } else {
                    Color32::from_rgb(242, 244, 247)
                };
                egui::Frame::NONE
                    .fill(frame_fill)
                    .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
                    .inner_margin(Margin::symmetric(8, 6))
                    .show(ui, |ui| {
                        egui::ScrollArea::vertical()
                            .id_salt("drill_comments_scroll")
                            .max_height(150.0)
                            .scroll_bar_visibility(
                                egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded,
                            )
                            .show(ui, |ui| {
                                for c in &stats.comments {
                                    ui.monospace(c);
                                }
                                for n in &stats.machine_notes {
                                    ui.monospace(n);
                                }
                            });
                    });
            }
        });
}

fn secondary_text_color(ui: &egui::Ui) -> Color32 {
    if ui.visuals().dark_mode {
        Color32::from_rgb(195, 200, 210)
    } else {
        Color32::from_rgb(65, 70, 80)
    }
}
