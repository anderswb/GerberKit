//! Diagnostics `DRC` drawer tab header controls and violations table.

use std::path::Path;

use egui::{Color32, CornerRadius, Margin, RichText, Stroke};
use pcb_drc::{DrcCategory, DrcReport, DrcRuleId, DrcSeverity, DrcViolation};
use pcb_ir::Board;

use crate::app::DrcRunProgress;
use crate::config::UnitsConfig;
use crate::widgets::{
    paint_scroll_bottom_fade, primary_button, secondary_text_color, warning_amber,
};

/// Active filter toggles for the Diagnostics `DRC` tab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DrcFilterState {
    pub show_errors: bool,
    pub show_warnings: bool,
    pub show_info: bool,
    pub show_waived: bool,
    pub category: Option<DrcCategory>,
}

impl Default for DrcFilterState {
    fn default() -> Self {
        Self {
            show_errors: true,
            show_warnings: true,
            show_info: true,
            show_waived: true,
            category: None,
        }
    }
}

impl DrcFilterState {
    pub(crate) fn matches(&self, v: &DrcViolation) -> bool {
        let cat_ok = self.category.is_none_or(|c| v.category == c);
        if v.waived {
            return self.show_waived && cat_ok;
        }
        let sev_ok = match v.severity {
            DrcSeverity::Error => self.show_errors,
            DrcSeverity::Warning => self.show_warnings,
            DrcSeverity::Info => self.show_info,
        };
        sev_ok && cat_ok
    }
}

/// UI actions emitted by the DRC drawer header or body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DrcUiAction {
    RunDrc,
    CancelDrc,
    OpenRules,
    SelectViolation(usize),
    ToggleWaiver(usize),
    LoadWaivers,
    SaveWaivers,
}

fn drc_severity_colors(sev: DrcSeverity, dark: bool) -> (Color32, Color32, Color32) {
    match (sev, dark) {
        (DrcSeverity::Error, true) => (
            Color32::from_rgb(82, 26, 30),
            Color32::from_rgb(175, 58, 66),
            Color32::from_rgb(255, 150, 150),
        ),
        (DrcSeverity::Error, false) => (
            Color32::from_rgb(254, 226, 226),
            Color32::from_rgb(239, 68, 68),
            Color32::from_rgb(153, 27, 27),
        ),
        (DrcSeverity::Warning, true) => (
            Color32::from_rgb(78, 56, 18),
            Color32::from_rgb(180, 132, 36),
            Color32::from_rgb(255, 214, 110),
        ),
        (DrcSeverity::Warning, false) => (
            Color32::from_rgb(254, 243, 199),
            Color32::from_rgb(217, 119, 6),
            Color32::from_rgb(146, 64, 14),
        ),
        (DrcSeverity::Info, true) => (
            Color32::from_rgb(24, 52, 86),
            Color32::from_rgb(66, 126, 196),
            Color32::from_rgb(152, 210, 255),
        ),
        (DrcSeverity::Info, false) => (
            Color32::from_rgb(219, 234, 254),
            Color32::from_rgb(59, 130, 246),
            Color32::from_rgb(30, 64, 175),
        ),
    }
}

fn drc_severity_label(sev: DrcSeverity) -> &'static str {
    match sev {
        DrcSeverity::Error => "ERR",
        DrcSeverity::Warning => "WARN",
        DrcSeverity::Info => "INFO",
    }
}

fn drc_waived_colors(dark: bool) -> (Color32, Color32, Color32) {
    if dark {
        (
            Color32::from_rgb(42, 48, 58),
            Color32::from_rgb(96, 108, 126),
            Color32::from_rgb(195, 200, 210),
        )
    } else {
        (
            Color32::from_rgb(236, 239, 244),
            Color32::from_rgb(148, 163, 184),
            Color32::from_rgb(65, 70, 80),
        )
    }
}

/// Format a raw DRC rule measurement (`measured_nm` or `required_nm`) in the active display unit,
/// or in degrees for [`DrcRuleId::Drc052AcidTrap`] (stored in millidegrees).
#[must_use]
pub(crate) fn format_drc_measurement(
    rule_id: DrcRuleId,
    raw: Option<i64>,
    units: &UnitsConfig,
) -> String {
    match raw {
        Some(val) if rule_id == DrcRuleId::Drc052AcidTrap => {
            format!("{:.1}°", val as f64 / 1_000.0)
        }
        Some(val) => units.format_len(val),
        None => "—".to_owned(),
    }
}

/// Format `(measured - required)` signed delta in the active display unit (or degrees for `DRC052`).
#[must_use]
pub(crate) fn format_drc_delta(
    rule_id: DrcRuleId,
    measured: Option<i64>,
    required: Option<i64>,
    units: &UnitsConfig,
) -> String {
    let (Some(m), Some(r)) = (measured, required) else {
        return "—".to_owned();
    };
    let diff = m.saturating_sub(r);
    let sign = if diff > 0 {
        "+"
    } else if diff < 0 {
        "-"
    } else {
        ""
    };
    if rule_id == DrcRuleId::Drc052AcidTrap {
        format!("{sign}{:.1}°", diff.saturating_abs() as f64 / 1_000.0)
    } else {
        format!("{sign}{}", units.format_len(diff.saturating_abs()))
    }
}

/// Render header controls inside the Diagnostics drawer bar when the `DRC` tab is active.
#[allow(clippy::too_many_arguments)]
pub(crate) fn show_drc_header_controls(
    ui: &mut egui::Ui,
    preset_name: &str,
    has_board: bool,
    report: Option<&DrcReport>,
    running: Option<&DrcRunProgress>,
    filter: &mut DrcFilterState,
    waiver_entry_count: usize,
    waivers_dirty: bool,
    waivers_path: Option<&Path>,
) -> Option<DrcUiAction> {
    let mut action = None;
    let dark = ui.visuals().dark_mode;

    // Active preset badge
    egui::Frame::NONE
        .fill(ui.visuals().widgets.inactive.weak_bg_fill)
        .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::symmetric(6, 2))
        .show(ui, |ui| {
            ui.label(
                RichText::new(format!("Preset: {preset_name}"))
                    .size(11.0)
                    .color(secondary_text_color(dark)),
            );
        });

    if let Some(prog) = running {
        if ui.small_button("Cancel").clicked() {
            action = Some(DrcUiAction::CancelDrc);
        }
        let frac = if prog.total > 0 {
            (prog.completed as f32 / prog.total as f32).clamp(0.0, 1.0)
        } else {
            0.0
        };
        ui.add(
            egui::ProgressBar::new(frac)
                .desired_width(110.0)
                .text(format!("{}/{}", prog.completed, prog.total.max(1))),
        );
        ui.label(
            RichText::new(&prog.stage)
                .size(11.0)
                .color(secondary_text_color(dark)),
        );
    } else if ui
        .add_enabled(has_board, egui::Button::new("Run DRC").small())
        .on_hover_text("Run geometric DRC (Ctrl+Shift+D)")
        .clicked()
    {
        action = Some(DrcUiAction::RunDrc);
    }

    if ui
        .small_button("Rules…")
        .on_hover_text("Configure DRC rules and presets")
        .clicked()
    {
        action = Some(DrcUiAction::OpenRules);
    }

    ui.separator();
    let load_tip = match waivers_path {
        Some(p) => format!(
            "Load DRC waivers TOML (active: {}, {} rule(s))",
            p.display(),
            waiver_entry_count
        ),
        None => "Load pcb-drc-waivers.toml from disk".to_owned(),
    };
    if ui
        .add_enabled(has_board, egui::Button::new("Load Waivers…").small())
        .on_hover_text(load_tip)
        .clicked()
    {
        action = Some(DrcUiAction::LoadWaivers);
    }

    let can_save_waivers =
        has_board && (waivers_dirty || waiver_entry_count > 0 || waivers_path.is_some());
    let save_label = if waivers_dirty {
        RichText::new("Save Waivers*").color(warning_amber(dark))
    } else {
        RichText::new("Save Waivers")
    };
    let save_tip = match waivers_path {
        Some(p) => format!("Save {waiver_entry_count} waiver(s) to {}", p.display()),
        None => format!(
            "Save {waiver_entry_count} waiver(s) to {}",
            pcb_drc::DEFAULT_WAIVER_FILENAME
        ),
    };
    if ui
        .add_enabled(can_save_waivers, egui::Button::new(save_label).small())
        .on_hover_text(save_tip)
        .clicked()
    {
        action = Some(DrcUiAction::SaveWaivers);
    }

    if let Some(rep) = report {
        ui.separator();
        let err_resp = ui.add(egui::Button::selectable(
            filter.show_errors,
            RichText::new(format!("Errors ({})", rep.error_count)).size(11.0),
        ));
        if err_resp.clicked() {
            filter.show_errors = !filter.show_errors;
        }
        let warn_resp = ui.add(egui::Button::selectable(
            filter.show_warnings,
            RichText::new(format!("Warnings ({})", rep.warning_count)).size(11.0),
        ));
        if warn_resp.clicked() {
            filter.show_warnings = !filter.show_warnings;
        }
        let info_resp = ui.add(egui::Button::selectable(
            filter.show_info,
            RichText::new(format!("Info ({})", rep.info_count)).size(11.0),
        ));
        if info_resp.clicked() {
            filter.show_info = !filter.show_info;
        }
        if rep.waived_count > 0 || waiver_entry_count > 0 {
            let waived_resp = ui.add(egui::Button::selectable(
                filter.show_waived,
                RichText::new(format!("Waived ({})", rep.waived_count)).size(11.0),
            ));
            if waived_resp.clicked() {
                filter.show_waived = !filter.show_waived;
            }
        }

        let cat_label = filter.category.map_or("All", DrcCategory::label);
        egui::ComboBox::from_id_salt("drc_category_filter")
            .selected_text(cat_label)
            .width(108.0)
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut filter.category, None, "All");
                for cat in DrcCategory::ALL {
                    ui.selectable_value(&mut filter.category, Some(cat), cat.label());
                }
            });

        if !rep.capped_rules.is_empty() {
            let tip = rep
                .capped_rules
                .iter()
                .map(|r| format!("{} ({})", r.code(), r.label()))
                .collect::<Vec<_>>()
                .join("\n");
            ui.colored_label(warning_amber(dark), RichText::new("capped").size(11.0))
                .on_hover_text(format!("Results capped per rule:\n{tip}"));
        }
    }

    action
}

/// Render the Diagnostics `DRC` drawer body (empty, running, zero-violation, or violation table).
#[allow(clippy::too_many_arguments)]
pub(crate) fn show_drc_drawer_tab(
    ui: &mut egui::Ui,
    board: Option<&Board>,
    report: Option<&DrcReport>,
    running: Option<&DrcRunProgress>,
    stale: bool,
    profile_stale: bool,
    filter: &DrcFilterState,
    selected_idx: Option<usize>,
    units: &UnitsConfig,
) -> Option<DrcUiAction> {
    let mut action = None;
    let dark = ui.visuals().dark_mode;
    let has_board = board.is_some();

    let Some(rep) = report else {
        if let Some(prog) = running {
            ui.vertical_centered(|ui| {
                ui.add_space(28.0);
                ui.label(RichText::new(&prog.stage).strong());
                ui.add_space(8.0);
                let frac = if prog.total > 0 {
                    (prog.completed as f32 / prog.total as f32).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                ui.add(
                    egui::ProgressBar::new(frac)
                        .desired_width(320.0)
                        .show_percentage(),
                );
                ui.add_space(8.0);
                if ui.button("Cancel").clicked() {
                    action = Some(DrcUiAction::CancelDrc);
                }
            });
            return action;
        }

        // Empty state
        ui.vertical_centered(|ui| {
            ui.add_space(26.0);
            ui.label(
                RichText::new(
                    "Run DRC to check clearances, annular rings, mask, and silkscreen against your active preset.",
                )
                .color(secondary_text_color(dark)),
            );
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                let total_w = 240.0;
                let pad = ((ui.available_width() - total_w) * 0.5).max(0.0);
                ui.add_space(pad);
                if ui
                    .add_enabled_ui(has_board, |ui| primary_button(ui, "Run DRC"))
                    .inner
                    .clicked()
                {
                    action = Some(DrcUiAction::RunDrc);
                }
                ui.add_space(8.0);
                if ui.button("Configure Rules…").clicked() {
                    action = Some(DrcUiAction::OpenRules);
                }
            });
        });
        return action;
    };

    // Stale banner when board or outline changed after last DRC run
    if stale || profile_stale {
        let (fill, stroke, text) = drc_severity_colors(DrcSeverity::Warning, dark);
        let msg = if profile_stale {
            "Outline changed —"
        } else {
            "Board changed since last DRC run —"
        };
        let btn_label = if profile_stale {
            "Re-run DRC"
        } else {
            "Re-run"
        };
        egui::Frame::NONE
            .fill(fill)
            .stroke(Stroke::new(1.0, stroke))
            .corner_radius(CornerRadius::same(4))
            .inner_margin(Margin::symmetric(8, 3))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(msg).size(11.5).color(text));
                    if ui
                        .add_enabled(
                            has_board && running.is_none(),
                            egui::Button::new(btn_label).small(),
                        )
                        .clicked()
                    {
                        action = Some(DrcUiAction::RunDrc);
                    }
                });
            });
        ui.add_space(4.0);
    }

    if rep.excluded_outside_profile {
        let note = if rep.excluded_outside_profile_count > 0 {
            format!(
                "Filtered to inside board outline ({} outside-outline feature(s) excluded)",
                rep.excluded_outside_profile_count
            )
        } else {
            "Filtered to inside board outline".to_owned()
        };
        ui.label(
            RichText::new(note)
                .size(11.0)
                .color(secondary_text_color(dark)),
        );
        ui.add_space(2.0);
    }

    // Zero violations pass state
    if rep.violations.is_empty() {
        let ok_col = if dark {
            Color32::from_rgb(120, 225, 145)
        } else {
            Color32::from_rgb(22, 125, 55)
        };
        ui.vertical_centered(|ui| {
            ui.add_space(28.0);
            ui.label(
                RichText::new("No DRC violations found")
                    .strong()
                    .color(ok_col),
            );
            ui.add_space(4.0);
            ui.label(
                RichText::new(format!(
                    "{} check(s) completed in {} ms — preset \"{}\"",
                    rep.checks_run, rep.elapsed_ms, rep.preset_name
                ))
                .size(11.5)
                .color(secondary_text_color(dark)),
            );
        });
        return action;
    }

    // All active violations waived banner
    if rep.error_count == 0 && rep.warning_count == 0 && rep.info_count == 0 && rep.waived_count > 0
    {
        let ok_col = if dark {
            Color32::from_rgb(120, 225, 145)
        } else {
            Color32::from_rgb(22, 125, 55)
        };
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(format!(
                    "All active DRC checks passed ({} waived)",
                    rep.waived_count
                ))
                .size(11.5)
                .strong()
                .color(ok_col),
            );
        });
        ui.add_space(4.0);
    }

    // Filter rows while preserving original index into `rep.violations`
    let filtered: Vec<(usize, &DrcViolation)> = rep
        .violations
        .iter()
        .enumerate()
        .filter(|(_, v)| filter.matches(v))
        .collect();

    if filtered.is_empty() {
        ui.vertical_centered(|ui| {
            ui.add_space(24.0);
            ui.label(
                RichText::new("No violations match the active filters.")
                    .color(secondary_text_color(dark)),
            );
        });
        return action;
    }

    // Column widths
    const W_SEV: f32 = 60.0;
    const W_RULE: f32 = 190.0;
    const W_LAYER: f32 = 130.0;
    const W_MEAS: f32 = 88.0;
    const W_REQ: f32 = 88.0;
    const W_DELTA: f32 = 88.0;
    const W_LOC: f32 = 165.0;

    // Header row
    ui.horizontal(|ui| {
        let hcol = secondary_text_color(dark);
        ui.add_sized(
            [W_SEV, 18.0],
            egui::Label::new(RichText::new("Severity").size(11.0).strong().color(hcol)),
        );
        ui.add_sized(
            [W_RULE, 18.0],
            egui::Label::new(RichText::new("Rule").size(11.0).strong().color(hcol)),
        );
        ui.add_sized(
            [W_LAYER, 18.0],
            egui::Label::new(RichText::new("Layer").size(11.0).strong().color(hcol)),
        );
        ui.add_sized(
            [W_MEAS, 18.0],
            egui::Label::new(RichText::new("Measured").size(11.0).strong().color(hcol)),
        );
        ui.add_sized(
            [W_REQ, 18.0],
            egui::Label::new(RichText::new("Required").size(11.0).strong().color(hcol)),
        );
        ui.add_sized(
            [W_DELTA, 18.0],
            egui::Label::new(RichText::new("Delta").size(11.0).strong().color(hcol)),
        );
        ui.add_sized(
            [W_LOC, 18.0],
            egui::Label::new(RichText::new("Location").size(11.0).strong().color(hcol)),
        );
        ui.label(RichText::new("Waiver").size(11.0).strong().color(hcol));
    });
    ui.separator();

    let panel_bg = ui.visuals().panel_fill;
    let secondary_col = secondary_text_color(dark);
    let scroll_out = egui::ScrollArea::vertical()
        .id_salt(egui::IdSalt::new("drc_violations_scroll"))
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
        .show(ui, |ui| {
            for (orig_idx, v) in filtered {
                let is_selected = selected_idx == Some(orig_idx);
                let (pill_fill, pill_stroke, pill_text) = if v.waived {
                    drc_waived_colors(dark)
                } else {
                    drc_severity_colors(v.severity, dark)
                };
                let pill_label = if v.waived {
                    "WAIVED"
                } else {
                    drc_severity_label(v.severity)
                };
                let row_text_col = if v.waived {
                    secondary_col
                } else {
                    ui.visuals().strong_text_color()
                };
                let layer_name = v
                    .layer_idx
                    .and_then(|li| board.and_then(|b| b.layers.get(li)))
                    .map(|l| l.name.as_str())
                    .or(v.layer_name.as_deref())
                    .unwrap_or("Board");
                let meas_s = format_drc_measurement(v.rule_id, v.measured_nm, units);
                let req_s = format_drc_measurement(v.rule_id, v.required_nm, units);
                let delta_s = format_drc_delta(v.rule_id, v.measured_nm, v.required_nm, units);
                let loc_s = units.format_xy(v.location_nm);

                let row_w = ui.available_width();
                let (row_rect, _) =
                    ui.allocate_exact_size(egui::vec2(row_w, 22.0), egui::Sense::hover());
                let click_w = (row_w - 76.0).max(80.0);
                let click_rect =
                    egui::Rect::from_min_size(row_rect.min, egui::vec2(click_w, row_rect.height()));
                let resp = ui.interact(
                    click_rect,
                    ui.scope_id().with(("drc_row_click", orig_idx)),
                    egui::Sense::click(),
                );
                let mut toggle_waive = false;

                if ui.is_rect_visible(row_rect) {
                    if is_selected {
                        ui.painter().rect_filled(
                            row_rect,
                            CornerRadius::same(3),
                            ui.visuals().selection.bg_fill.gamma_multiply(0.45),
                        );
                    } else if resp.hovered() {
                        ui.painter().rect_filled(
                            row_rect,
                            CornerRadius::same(3),
                            ui.visuals().widgets.hovered.weak_bg_fill,
                        );
                    }

                    let mut child = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(row_rect)
                            .layout(egui::Layout::left_to_right(egui::Align::Center)),
                    );
                    child.add_sized([W_SEV, 18.0], |ui: &mut egui::Ui| {
                        let r = egui::Frame::NONE
                            .fill(pill_fill)
                            .stroke(Stroke::new(1.0, pill_stroke))
                            .corner_radius(CornerRadius::same(3))
                            .inner_margin(Margin::symmetric(5, 1))
                            .show(ui, |ui| {
                                ui.label(
                                    RichText::new(pill_label)
                                        .size(10.0)
                                        .strong()
                                        .color(pill_text),
                                );
                            })
                            .response;
                        if let Some(reason) = &v.waiver_reason {
                            r.on_hover_text(format!("Waived: {reason}"))
                        } else {
                            r
                        }
                    });
                    child.add_sized(
                        [W_RULE, 18.0],
                        egui::Label::new(
                            RichText::new(format!("{} {}", v.rule_id.code(), v.rule_id.label()))
                                .size(11.5)
                                .color(row_text_col),
                        )
                        .truncate(),
                    );
                    child.add_sized(
                        [W_LAYER, 18.0],
                        egui::Label::new(RichText::new(layer_name).size(11.5).color(row_text_col))
                            .truncate(),
                    );
                    child.add_sized(
                        [W_MEAS, 18.0],
                        egui::Label::new(
                            RichText::new(meas_s)
                                .monospace()
                                .size(11.0)
                                .color(row_text_col),
                        ),
                    );
                    child.add_sized(
                        [W_REQ, 18.0],
                        egui::Label::new(
                            RichText::new(req_s)
                                .monospace()
                                .size(11.0)
                                .color(row_text_col),
                        ),
                    );
                    child.add_sized(
                        [W_DELTA, 18.0],
                        egui::Label::new(
                            RichText::new(delta_s)
                                .monospace()
                                .size(11.0)
                                .color(pill_text),
                        ),
                    );
                    child.add_sized(
                        [W_LOC, 18.0],
                        egui::Label::new(
                            RichText::new(loc_s)
                                .monospace()
                                .size(11.0)
                                .color(row_text_col),
                        )
                        .truncate(),
                    );
                    let btn_label = if v.waived { "Unwaive" } else { "Waive" };
                    let btn_tip = match (&v.waiver_reason, v.waived) {
                        (Some(reason), true) => format!("Waived ({reason}) — click to unwaive"),
                        (None, true) => "Click to remove waiver".to_owned(),
                        (_, false) => "Waive this DRC finding".to_owned(),
                    };
                    if child
                        .add(
                            egui::Button::new(RichText::new(btn_label).size(10.5))
                                .min_size(egui::vec2(62.0, 18.0)),
                        )
                        .on_hover_text(btn_tip)
                        .clicked()
                    {
                        toggle_waive = true;
                    }
                }

                resp.context_menu(|ui| {
                    if ui.button("Inspect & Jump to Finding").clicked() {
                        action = Some(DrcUiAction::SelectViolation(orig_idx));
                        ui.close();
                    }
                    let menu_lbl = if v.waived {
                        "Remove Waiver"
                    } else {
                        "Waive Finding"
                    };
                    if ui.button(menu_lbl).clicked() {
                        action = Some(DrcUiAction::ToggleWaiver(orig_idx));
                        ui.close();
                    }
                });

                if toggle_waive {
                    action = Some(DrcUiAction::ToggleWaiver(orig_idx));
                } else if resp
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .clicked()
                {
                    action = Some(DrcUiAction::SelectViolation(orig_idx));
                }
            }
        });
    paint_scroll_bottom_fade(ui, &scroll_out, panel_bg);

    action
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::DisplayUnit;
    use pcb_ir::PointNm;

    #[test]
    fn formats_3b_measurements_and_deltas_in_active_unit_and_degrees() {
        let mut units = UnitsConfig {
            primary: DisplayUnit::Mm,
            ..UnitsConfig::default()
        };

        // DRC050–051, DRC053–054 use active DisplayUnit
        assert_eq!(
            format_drc_measurement(DrcRuleId::Drc050MinTraceWidth, Some(90_000), &units),
            "0.090 mm"
        );
        assert_eq!(
            format_drc_delta(
                DrcRuleId::Drc050MinTraceWidth,
                Some(90_000),
                Some(125_000),
                &units
            ),
            "-0.035 mm"
        );

        units.primary = DisplayUnit::Mil;
        assert_eq!(
            format_drc_measurement(DrcRuleId::Drc053MinMaskBridge, Some(76_200), &units),
            "3.00 mil"
        );

        // DRC052 Acid Trap stores millidegrees and always formats in degrees regardless of DisplayUnit
        assert_eq!(
            format_drc_measurement(DrcRuleId::Drc052AcidTrap, Some(42_500), &units),
            "42.5°"
        );
        assert_eq!(
            format_drc_measurement(DrcRuleId::Drc052AcidTrap, Some(60_000), &units),
            "60.0°"
        );
        assert_eq!(
            format_drc_delta(
                DrcRuleId::Drc052AcidTrap,
                Some(42_500),
                Some(60_000),
                &units
            ),
            "-17.5°"
        );
    }

    #[test]
    fn filter_state_separates_waived_from_active_severity_toggles() {
        let mut v = DrcViolation {
            rule_id: DrcRuleId::Drc051CopperSliver,
            category: DrcCategory::Copper,
            severity: DrcSeverity::Error,
            title: "Copper sliver".into(),
            detail: String::new(),
            measured_nm: Some(50_000),
            required_nm: Some(80_000),
            layer_idx: Some(0),
            location_nm: PointNm::ZERO,
            witness_segment_nm: None,
            affected_features: Vec::new(),
            layer_name: Some("F.Cu".into()),
            net_a: None,
            net_b: None,
            fingerprint: String::from("0123456789abcdef"),
            waived: true,
            waiver_reason: Some("Approved".into()),
        };

        let mut filter = DrcFilterState {
            show_errors: false,
            ..DrcFilterState::default()
        };
        // Even with Errors hidden, waived items follow `show_waived` + `category`.
        assert!(filter.matches(&v));

        filter.show_waived = false;
        assert!(!filter.matches(&v));

        v.waived = false;
        assert!(!filter.matches(&v));
        filter.show_errors = true;
        assert!(filter.matches(&v));
    }
}
