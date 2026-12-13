//! Toggleable Layer Info and Import Advisor drawers inside the Import dialog.

use pcb_import::{AdvisorLevel, ImportPlan};

use super::table::role_short_label;
use super::{file_kind_label, secondary_label, source_badge};

pub(super) fn show_layer_info_drawer(
    ui: &mut egui::Ui,
    plan: &ImportPlan,
    focused_file: &mut Option<String>,
    info_panel_open: &mut bool,
    info_copied: &mut bool,
    drawer_fill: egui::Color32,
    drawer_stroke: egui::Stroke,
) {
    let mut close_info = false;
    ui.add_space(4.0);
    egui::Frame::NONE
        .fill(drawer_fill)
        .stroke(drawer_stroke)
        .corner_radius(egui::CornerRadius::same(6))
        .inner_margin(egui::Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.strong("Layer Info");
                ui.with_layout(
                    egui::Layout::right_to_left(egui::Align::Center),
                    |ui| {
                        if ui
                            .add(egui::Button::new("×").frame(false))
                            .on_hover_text("Close Layer Info")
                            .clicked()
                        {
                            close_info = true;
                        }
                        let copy_label = if *info_copied {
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
                            *info_copied = true;
                        }
                    },
                );
            });
            ui.add_space(4.0);
            egui::ScrollArea::vertical()
                .id_salt("import_layer_info_scroll")
                .max_height(155.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    let inspected = focused_file
                        .as_deref()
                        .and_then(|ff| plan.files.iter().find(|f| f.relative_path == ff));
                    if let Some(sf) = inspected {
                        egui::Grid::new("import_layer_info_kv_grid")
                            .num_columns(2)
                            .spacing([12.0, 4.0])
                            .show(ui, |ui| {
                                secondary_label(ui, "Selected Layer:");
                                ui.horizontal_wrapped(|ui| {
                                    ui.monospace(
                                        egui::RichText::new(&sf.relative_path).strong(),
                                    );
                                    secondary_label(
                                        ui,
                                        format!("({})", file_kind_label(sf.kind)),
                                    );
                                });
                                ui.end_row();

                                secondary_label(ui, "Role & Polarity:");
                                ui.horizontal_wrapped(|ui| {
                                    ui.label(format!(
                                        "{} · {:?}",
                                        role_short_label(sf.role),
                                        sf.polarity
                                    ));
                                    secondary_label(ui, "—");
                                    if let Some(detail) = &sf.role_detail {
                                        ui.label(detail);
                                    } else {
                                        ui.label(source_badge(sf.detection_source));
                                    }
                                });
                                ui.end_row();

                                if let Some(fmt) = sf.effective_format() {
                                    secondary_label(ui, "Coordinate Format:");
                                    ui.horizontal_wrapped(|ui| {
                                        ui.monospace(fmt.short_label());
                                        if let Some(src) = sf.effective_format_source() {
                                            secondary_label(
                                                ui,
                                                format!("[{}]", src.short_badge()),
                                            );
                                        }
                                        if let Some(detail) = sf.effective_format_detail() {
                                            secondary_label(ui, "—");
                                            ui.label(detail);
                                        }
                                    });
                                    ui.end_row();
                                }
                            });
                    } else {
                        secondary_label(
                            ui,
                            "Click any filename in the table below to inspect its layer details.",
                        );
                    }

                    ui.add_space(4.0);
                    egui::CollapsingHeader::new("Package & Companion Metadata")
                        .id_salt("layer_info_pkg_meta")
                        .default_open(inspected.is_none())
                        .show(ui, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.strong("Detected EDA:");
                                if let Some(eda) = &plan.provenance.detected_eda {
                                    ui.label(
                                        egui::RichText::new(eda)
                                            .strong()
                                            .color(ui.visuals().strong_text_color()),
                                    );
                                    if let Some(ev) = &plan.provenance.eda_evidence {
                                        secondary_label(ui, format!("({ev})"));
                                    }
                                } else {
                                    secondary_label(ui, "Not identified from headers");
                                }
                            });
                            if !plan.provenance.companion_files.is_empty() {
                                for cf in &plan.provenance.companion_files {
                                    ui.horizontal_wrapped(|ui| {
                                        ui.monospace(&cf.relative_path);
                                        secondary_label(
                                            ui,
                                            format!("[{}]", cf.kind_label),
                                        );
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
                                secondary_label(
                                    ui,
                                    "No companion parameter files (.gbrjob, art_param.txt, nc_param.txt, etc.) found.",
                                );
                            }
                        });
                });
        });
    if close_info {
        *info_panel_open = false;
        *focused_file = None;
    }
}

pub(super) fn show_advisor_drawer(
    ui: &mut egui::Ui,
    plan: &ImportPlan,
    advisor_panel_open: &mut bool,
    advisor_copied: &mut bool,
    drawer_fill: egui::Color32,
    drawer_stroke: egui::Stroke,
) {
    let mut close_advisor = false;
    let check_col = if ui.visuals().dark_mode {
        egui::Color32::from_rgb(255, 195, 80)
    } else {
        egui::Color32::from_rgb(175, 90, 0)
    };
    ui.add_space(4.0);
    egui::Frame::NONE
        .fill(drawer_fill)
        .stroke(drawer_stroke)
        .corner_radius(egui::CornerRadius::same(6))
        .inner_margin(egui::Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.strong(format!("Import Advisor ({})", plan.advisor_notes.len()));
                secondary_label(ui, "— quirks, heuristics, and workarounds applied");
                ui.with_layout(
                    egui::Layout::right_to_left(egui::Align::Center),
                    |ui| {
                        if ui
                            .add(egui::Button::new("×").frame(false))
                            .on_hover_text("Close Import Advisor")
                            .clicked()
                        {
                            close_advisor = true;
                        }
                        let copy_label = if *advisor_copied {
                            "Copied!"
                        } else {
                            "Copy Debug Report"
                        };
                        if ui
                            .small_button(copy_label)
                            .on_hover_text(
                                "Copy full package detection and advisor report to clipboard",
                            )
                            .clicked()
                        {
                            ui.ctx().copy_text(plan.format_debug_report());
                            *advisor_copied = true;
                        }
                    },
                );
            });
            ui.add_space(4.0);
            egui::ScrollArea::vertical()
                .id_salt("import_advisor_scroll")
                .max_height(155.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    if plan.advisor_notes.is_empty() {
                        ui.label(
                            "No import quirks or workarounds needed — all files had explicit metadata and coordinate formats.",
                        );
                    } else {
                        for note in &plan.advisor_notes {
                            ui.horizontal_wrapped(|ui| {
                                match note.level {
                                    AdvisorLevel::Attention => {
                                        ui.label(
                                            egui::RichText::new("[Check]")
                                                .strong()
                                                .color(check_col),
                                        );
                                    }
                                    AdvisorLevel::Info => {
                                        secondary_label(ui, "[Info]");
                                    }
                                }
                                ui.strong(&note.title);
                                if let Some(file) = &note.file {
                                    ui.monospace(file);
                                }
                            });
                            ui.indent(
                                egui::IdSalt::new((
                                    "advisor_note",
                                    &note.title,
                                    &note.file,
                                )),
                                |ui| {
                                    secondary_label(ui, &note.detail);
                                },
                            );
                            ui.add_space(3.0);
                        }
                    }
                });
        });
    if close_advisor {
        *advisor_panel_open = false;
    }
}
