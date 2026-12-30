//! Docked inline Drill Units & Format fix side card (`Flow-2`).

use egui::{CornerRadius, Margin, RichText};
use pcb_ir::{CoordUnits, CoordinateFormat, FormatDialect, ZeroSuppression};

use crate::icons::{Icon, tinted_icon_button};
use crate::widgets::{primary_button_sized, secondary_text_color};

/// State for the docked inline Drill Units & Format fix card (`Flow-2`).
#[derive(Debug, Clone)]
pub(crate) struct InlineDrillFixState {
    pub(crate) layer_idx: usize,
    pub(crate) file_name: String,
    pub(crate) draft: CoordinateFormat,
}

/// Outcome returned by [`show_inline_drill_format_card`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InlineDrillFixOutcome {
    None,
    ApplyAndRecheck(CoordinateFormat),
    Close,
}

/// Format a live sample coordinate string (`Raw: X012345 -> Parsed: 12.345 mm`) for a given format.
pub fn format_live_sample_coord(fmt: CoordinateFormat, _dialect: FormatDialect) -> String {
    let raw = "012345";
    let int_d = fmt.integer_digits as usize;
    let dec_d = fmt.decimal_digits as usize;
    let total = int_d + dec_d;
    let padded: String = match fmt.zero_suppression {
        ZeroSuppression::Leading => {
            if raw.len() >= total {
                raw[raw.len() - total..].to_owned()
            } else {
                format!("{:0>width$}", raw, width = total)
            }
        }
        ZeroSuppression::Trailing => {
            if raw.len() >= total {
                raw[..total].to_owned()
            } else {
                format!("{:0<width$}", raw, width = total)
            }
        }
        ZeroSuppression::None => {
            if raw.len() >= total {
                raw[raw.len() - total..].to_owned()
            } else {
                format!("{:0>width$}", raw, width = total)
            }
        }
    };
    let val_int: f64 = padded.parse().unwrap_or(0.0);
    let scaled = val_int / 10_f64.powi(dec_d as i32);
    let unit_str = match fmt.units {
        CoordUnits::Millimeters => "mm",
        CoordUnits::Inches => "in",
    };
    format!(
        "Raw: X{raw} -> Parsed: {scaled:.prec$} {unit_str}",
        prec = dec_d.min(5)
    )
}

/// Docked inline Drill Units & Format fix side card (`Flow-2`).
pub(crate) fn show_inline_drill_format_card(
    ui: &mut egui::Ui,
    state: &mut InlineDrillFixState,
    reloading: bool,
) -> InlineDrillFixOutcome {
    let mut outcome = InlineDrillFixOutcome::None;
    let dark = ui.visuals().dark_mode;
    let sec_col = secondary_text_color(dark);

    ui.horizontal(|ui| {
        ui.strong("Fix Drill Units & Format");
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if tinted_icon_button(ui, Icon::X, 13.0, ui.visuals().text_color(), false)
                .on_hover_text("Close")
                .clicked()
            {
                outcome = InlineDrillFixOutcome::Close;
            }
        });
    });
    ui.label(
        RichText::new(&state.file_name)
            .monospace()
            .size(crate::widgets::FONT_SIZE_BODY)
            .color(sec_col),
    );
    ui.separator();

    ui.label(
        RichText::new(
            "Adjust the drill coordinate format below and click Apply & Re-Check to re-parse \
             only this drill layer in place.",
        )
        .size(crate::widgets::FONT_SIZE_BODY)
        .color(sec_col),
    );
    ui.add_space(6.0);

    egui::Grid::new("inline_drill_fix_grid")
        .num_columns(2)
        .spacing([10.0, 6.0])
        .show(ui, |ui| {
            ui.label("Units:");
            ui.horizontal(|ui| {
                ui.selectable_value(&mut state.draft.units, CoordUnits::Millimeters, "MM");
                ui.selectable_value(&mut state.draft.units, CoordUnits::Inches, "IN");
            });
            ui.end_row();

            ui.label("Int : Dec:");
            ui.horizontal(|ui| {
                ui.add(
                    egui::DragValue::new(&mut state.draft.integer_digits)
                        .range(1..=6)
                        .speed(0.1),
                );
                ui.label(":");
                ui.add(
                    egui::DragValue::new(&mut state.draft.decimal_digits)
                        .range(1..=6)
                        .speed(0.1),
                );
            });
            ui.end_row();

            ui.label("Zero Mode:");
            ui.vertical(|ui| {
                ui.radio_value(
                    &mut state.draft.zero_suppression,
                    ZeroSuppression::Leading,
                    "Omit leading 0s (TZ)",
                );
                ui.radio_value(
                    &mut state.draft.zero_suppression,
                    ZeroSuppression::Trailing,
                    "Keep leading 0s (LZ)",
                );
                ui.radio_value(
                    &mut state.draft.zero_suppression,
                    ZeroSuppression::None,
                    "Fixed width (None)",
                );
            });
            ui.end_row();
        });

    ui.add_space(6.0);
    ui.horizontal_wrapped(|ui| {
        ui.colored_label(sec_col, "Presets:");
        for &(label, u, i, d, zs) in &[
            (
                "3:3 MM",
                CoordUnits::Millimeters,
                3,
                3,
                ZeroSuppression::Leading,
            ),
            (
                "3:2 MM",
                CoordUnits::Millimeters,
                3,
                2,
                ZeroSuppression::Leading,
            ),
            ("2:4 IN", CoordUnits::Inches, 2, 4, ZeroSuppression::Leading),
        ] {
            if ui.small_button(label).clicked() {
                state.draft = CoordinateFormat {
                    units: u,
                    integer_digits: i,
                    decimal_digits: d,
                    zero_suppression: zs,
                };
            }
        }
    });

    ui.add_space(8.0);
    let preview_unit = match state.draft.units {
        CoordUnits::Millimeters => "MM",
        CoordUnits::Inches => "IN",
    };
    let preview_mode = match state.draft.zero_suppression {
        ZeroSuppression::Leading => "Omit leading 0s (TZ)",
        ZeroSuppression::Trailing => "Keep leading 0s (LZ)",
        ZeroSuppression::None => "Fixed width (None)",
    };
    let preview_header = format!(
        "{preview_unit} {}:{} · {preview_mode}",
        state.draft.integer_digits, state.draft.decimal_digits
    );
    egui::Frame::NONE
        .fill(ui.visuals().faint_bg_color)
        .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::symmetric(8, 6))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(
                RichText::new(preview_header)
                    .monospace()
                    .strong()
                    .size(crate::widgets::FONT_SIZE_BODY),
            );
            ui.label(
                RichText::new(format_live_sample_coord(
                    state.draft,
                    FormatDialect::Excellon,
                ))
                .monospace()
                .size(crate::widgets::FONT_SIZE_META)
                .color(sec_col),
            );
        });

    ui.add_space(10.0);
    ui.horizontal(|ui| {
        if ui
            .add_enabled(!reloading, egui::Button::new("Cancel"))
            .clicked()
        {
            outcome = InlineDrillFixOutcome::Close;
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add_enabled_ui(!reloading, |ui| {
                if primary_button_sized(
                    ui,
                    if reloading {
                        "Re-parsing..."
                    } else {
                        "Apply & Re-Check"
                    },
                    egui::vec2(126.0, 26.0),
                )
                .clicked()
                {
                    outcome = InlineDrillFixOutcome::ApplyAndRecheck(state.draft);
                }
            });
        });
    });

    outcome
}
