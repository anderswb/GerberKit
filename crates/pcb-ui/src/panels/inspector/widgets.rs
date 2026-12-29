use egui::{CornerRadius, Margin, RichText};
use pcb_ir::{LayerSpan, PointNm, ResolvedLayer};

use super::InspectorAction;
use crate::config::UnitsConfig;
use crate::widgets::{FONT_SIZE_BODY, FONT_SIZE_META};

pub(crate) fn inspector_card(ui: &mut egui::Ui, add_contents: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::NONE
        .fill(ui.visuals().faint_bg_color)
        .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
        .corner_radius(CornerRadius::same(5))
        .inner_margin(Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            add_contents(ui);
        });
}

pub(crate) fn section_eyebrow(ui: &mut egui::Ui, title: &str) {
    ui.add_space(10.0);
    ui.label(RichText::new(title).size(FONT_SIZE_META).strong());
    ui.add_space(3.0);
}

pub(crate) fn kv_grid(ui: &mut egui::Ui, id: &str, add_rows: impl FnOnce(&mut egui::Ui)) {
    egui::Grid::new(id)
        .num_columns(2)
        .min_col_width(78.0)
        .spacing([10.0, 5.0])
        .show(ui, add_rows);
}

pub(crate) fn kv_text_row(
    ui: &mut egui::Ui,
    key: &str,
    value: &str,
    action: &mut Option<InspectorAction>,
) {
    kv_value_row(ui, key, value, value, &[], action);
}

pub(crate) fn kv_dim_row(
    ui: &mut egui::Ui,
    key: &str,
    nm: i64,
    units: &UnitsConfig,
    action: &mut Option<InspectorAction>,
) {
    let with_unit = units.format_len(nm);
    let bare = units.format_val(nm);
    kv_value_row(
        ui,
        key,
        &with_unit,
        &with_unit,
        &[("Copy number only", bare)],
        action,
    );
}

pub(crate) fn kv_point_row(
    ui: &mut egui::Ui,
    key: &str,
    pt: PointNm,
    units: &UnitsConfig,
    action: &mut Option<InspectorAction>,
) {
    let x_s = units.format_val(pt.x);
    let y_s = units.format_val(pt.y);
    let suffix = units.suffix();
    let display = format!("{x_s}, {y_s} {suffix}");
    let bare = format!("{x_s}, {y_s}");
    let x_unit = format!("{x_s} {suffix}");
    let y_unit = format!("{y_s} {suffix}");
    kv_value_row(
        ui,
        key,
        &display,
        &display,
        &[
            ("Copy without unit", bare),
            ("Copy X", x_unit),
            ("Copy X number only", x_s),
            ("Copy Y", y_unit),
            ("Copy Y number only", y_s),
        ],
        action,
    );
}

pub(super) fn kv_value_row(
    ui: &mut egui::Ui,
    key: &str,
    display: &str,
    primary_copy: &str,
    alt_copies: &[(&str, String)],
    action: &mut Option<InspectorAction>,
) {
    ui.label(key);
    right_click_copy_label(ui, display, primary_copy, alt_copies, action);
    ui.end_row();
}

/// Plain readable value label with right-click context menu for copying with/without unit.
pub(super) fn right_click_copy_label(
    ui: &mut egui::Ui,
    display: &str,
    primary_copy: &str,
    alt_copies: &[(&str, String)],
    action: &mut Option<InspectorAction>,
) {
    let resp = ui.add(
        egui::Label::new(display)
            .truncate()
            .sense(egui::Sense::click()),
    );
    resp.context_menu(|ui| {
        if ui.button(format!("Copy \"{primary_copy}\"")).clicked() {
            *action = Some(InspectorAction::CopyValue {
                text: primary_copy.to_owned(),
                label: primary_copy.to_owned(),
            });
            ui.close();
        }
        for (menu_label, val) in alt_copies {
            if ui.button(format!("{menu_label} ({val})")).clicked() {
                *action = Some(InspectorAction::CopyValue {
                    text: val.clone(),
                    label: val.clone(),
                });
                ui.close();
            }
        }
    });
}

pub(crate) fn badge_pill(ui: &mut egui::Ui, text: &str) {
    egui::Frame::NONE
        .fill(ui.visuals().widgets.inactive.weak_bg_fill)
        .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::symmetric(6, 1))
        .show(ui, |ui| {
            ui.label(RichText::new(text).size(FONT_SIZE_BODY).strong());
        });
}

pub(super) fn format_layer_span(span: LayerSpan) -> String {
    match span {
        LayerSpan::ThroughHole => "Thru-Hole".into(),
        LayerSpan::Blind { from, to } => format!("Blind L{from}–L{to}"),
        LayerSpan::Buried { from, to } => format!("Buried L{from}–L{to}"),
        LayerSpan::Backdrill { from, to } => format!("Backdrill L{from}–L{to}"),
    }
}

pub(super) fn format_resolved_layer(rl: ResolvedLayer) -> String {
    match rl {
        ResolvedLayer::Top => "Top".into(),
        ResolvedLayer::Bottom => "Bottom".into(),
        ResolvedLayer::Inner(n) => format!("Inner L{n}"),
        ResolvedLayer::Both => "Both Sides".into(),
        ResolvedLayer::Span { from, to } => format!("L{from}–L{to}"),
        ResolvedLayer::Unknown => "Unknown".into(),
    }
}

/// Insert spaces into PascalCase enum debug names (e.g. `"ViaPad"` -> `"Via Pad"`).
pub(super) fn humanize_enum_debug(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 4);
    let mut prev_lower = false;
    for ch in raw.chars() {
        if ch.is_uppercase() && prev_lower {
            out.push(' ');
        }
        out.push(ch);
        prev_lower = ch.is_lowercase();
    }
    out
}
