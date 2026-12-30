//! Left sidebar `DRC` panel with collapsible violation categories and rule types.

use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use egui::{Color32, CornerRadius, Margin, RichText, Stroke};
use pcb_drc::{DrcCategory, DrcReport, DrcRuleId, DrcSeverity, DrcViolation};
use pcb_ir::Board;

use crate::app::{DrcRunProgress, GerberKitApp};
use crate::config::UnitsConfig;
use crate::icons::{Icon, tinted_icon_button};
use crate::widgets::{
    FONT_SIZE_BODY, FONT_SIZE_HEADER, FONT_SIZE_META, paint_scroll_bottom_fade, primary_button,
    secondary_text_color, tertiary_text_color, text_eyebrow, warning_amber,
};

/// Active filter and collapse state for the left `DRC` panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DrcFilterState {
    pub show_errors: bool,
    pub show_warnings: bool,
    pub show_info: bool,
    pub show_waived: bool,
    pub category: Option<DrcCategory>,
    pub collapsed_categories: HashSet<DrcCategory>,
    pub expanded_rules: HashSet<DrcRuleId>,
}

impl Default for DrcFilterState {
    fn default() -> Self {
        Self {
            show_errors: true,
            show_warnings: true,
            show_info: true,
            show_waived: true,
            category: None,
            collapsed_categories: HashSet::new(),
            expanded_rules: HashSet::new(),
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

/// UI actions emitted by the DRC panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DrcUiAction {
    RunDrc,
    CancelDrc,
    OpenRules,
    SelectViolation(usize),
    ToggleWaiver(usize),
    ShowLayers(usize),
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

fn drc_severity_dot_color(sev: DrcSeverity, dark: bool) -> Color32 {
    match (sev, dark) {
        (DrcSeverity::Error, true) => Color32::from_rgb(245, 105, 105),
        (DrcSeverity::Error, false) => Color32::from_rgb(210, 45, 45),
        (DrcSeverity::Warning, true) => Color32::from_rgb(245, 190, 75),
        (DrcSeverity::Warning, false) => Color32::from_rgb(190, 110, 15),
        (DrcSeverity::Info, true) => Color32::from_rgb(115, 185, 250),
        (DrcSeverity::Info, false) => Color32::from_rgb(37, 99, 235),
    }
}

/// Single calm segment inside the DRC severity filter bar: small painted status dot + neutral text,
/// with a soft neutral highlight when active and zero hover/active size jump.
fn drc_filter_segment(
    ui: &mut egui::Ui,
    active: bool,
    dot_color: Color32,
    label: &str,
    tooltip: &str,
) -> egui::Response {
    let dark = ui.visuals().dark_mode;
    let text_col = if active {
        ui.visuals().strong_text_color()
    } else {
        tertiary_text_color(dark)
    };
    let dot_col = if active {
        dot_color
    } else {
        dot_color.gamma_multiply(0.45)
    };
    let font_id = egui::FontId::proportional(FONT_SIZE_BODY);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font_id, text_col);
    let dot_r = 3.0;
    let pad_x = 6.0;
    let gap = 5.0;
    let w = pad_x + dot_r * 2.0 + gap + galley.size().x + pad_x;
    let h = 22.0_f32.max(galley.size().y + 4.0);
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, h), egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let (fill, stroke) = if active {
            if dark {
                let bg = if resp.hovered() {
                    Color32::from_rgba_unmultiplied(255, 255, 255, 34)
                } else {
                    Color32::from_rgba_unmultiplied(255, 255, 255, 22)
                };
                (bg, Stroke::NONE)
            } else {
                let bg = if resp.hovered() {
                    Color32::from_rgb(248, 250, 252)
                } else {
                    Color32::WHITE
                };
                (
                    bg,
                    Stroke::new(1.0, Color32::from_rgba_unmultiplied(0, 0, 0, 26)),
                )
            }
        } else if resp.hovered() {
            (ui.visuals().widgets.hovered.weak_bg_fill, Stroke::NONE)
        } else {
            (Color32::TRANSPARENT, Stroke::NONE)
        };
        if fill != Color32::TRANSPARENT || stroke != Stroke::NONE {
            ui.painter().rect(
                rect,
                CornerRadius::same(3),
                fill,
                stroke,
                egui::StrokeKind::Inside,
            );
        }
        let dot_center = egui::pos2(rect.left() + pad_x + dot_r, rect.center().y);
        ui.painter().circle_filled(dot_center, dot_r, dot_col);
        let text_pos = egui::pos2(
            rect.left() + pad_x + dot_r * 2.0 + gap,
            rect.center().y - galley.size().y * 0.5,
        );
        ui.painter().galley(text_pos, galley, text_col);
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(tooltip)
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

fn drc_category_title(cat: DrcCategory) -> &'static str {
    match cat {
        DrcCategory::Copper => "COPPER",
        DrcCategory::Drills => "DRILLS & RINGS",
        DrcCategory::SolderMask => "SOLDER MASK",
        DrcCategory::Silkscreen => "SILKSCREEN",
        DrcCategory::Board => "BOARD & EDGE",
    }
}

/// Whether `rule_id` enforces an upper bound (`max`) rather than a lower bound (`min`).
#[must_use]
pub(crate) const fn is_drc_max_rule(rule_id: DrcRuleId) -> bool {
    matches!(
        rule_id,
        DrcRuleId::Drc013MaxAspectRatio | DrcRuleId::Drc021MaxMaskExpansion
    )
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

/// Format a DRC measurement together with its explicit limit (`0.000 mm (min 0.075 mm)` or
/// `0.120 mm (max 0.075 mm)`), returning `None` when either value is absent.
#[must_use]
pub(crate) fn format_drc_measurement_with_limit(
    rule_id: DrcRuleId,
    measured: Option<i64>,
    required: Option<i64>,
    units: &UnitsConfig,
) -> Option<String> {
    let (Some(m), Some(r)) = (measured, required) else {
        return None;
    };
    let meas_s = format_drc_measurement(rule_id, Some(m), units);
    let req_s = format_drc_measurement(rule_id, Some(r), units);
    let limit_word = if is_drc_max_rule(rule_id) {
        "max"
    } else {
        "min"
    };
    Some(format!("{meas_s} ({limit_word} {req_s})"))
}

/// Format signed DRC margin (negative = violation, positive = passing headroom) in the active
/// display unit (or degrees for `DRC052`), returning `(with_unit, bare_number)`.
#[must_use]
pub(crate) fn format_drc_margin(
    rule_id: DrcRuleId,
    measured: i64,
    required: i64,
    units: &UnitsConfig,
) -> (String, String) {
    let margin = if is_drc_max_rule(rule_id) {
        required.saturating_sub(measured)
    } else {
        measured.saturating_sub(required)
    };
    let sign = if margin > 0 {
        "+"
    } else if margin < 0 {
        "-"
    } else {
        ""
    };
    let abs = margin.saturating_abs();
    if rule_id == DrcRuleId::Drc052AcidTrap {
        let bare = format!("{sign}{:.1}", abs as f64 / 1_000.0);
        (format!("{bare}°"), bare)
    } else {
        let with_unit = format!("{sign}{}", units.format_len(abs));
        let bare = format!("{sign}{}", units.format_val(abs));
        (with_unit, bare)
    }
}

/// Render the left-docked `DRC` sidebar panel with collapsible category and rule-type groups.
#[allow(clippy::too_many_arguments)]
pub(crate) fn show_drc_panel(
    ui: &mut egui::Ui,
    board: Option<&Board>,
    preset_name: &str,
    report: Option<&DrcReport>,
    running: Option<&DrcRunProgress>,
    stale: bool,
    profile_stale: bool,
    filter: &mut DrcFilterState,
    selected_idx: Option<usize>,
    waiver_entry_count: usize,
    waivers_dirty: bool,
    waivers_path: Option<&Path>,
    units: &UnitsConfig,
) -> Option<DrcUiAction> {
    let mut action = None;
    let dark = ui.visuals().dark_mode;
    let has_board = board.is_some();
    let sec_col = secondary_text_color(dark);

    // Top title row: "DRC" + compact Rules & Waivers controls
    ui.horizontal(|ui| {
        ui.strong("DRC");
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let waivers_lbl = if waivers_dirty {
                RichText::new("Waivers*")
                    .size(FONT_SIZE_BODY)
                    .color(warning_amber(dark))
            } else if waiver_entry_count > 0 {
                RichText::new(format!("Waivers ({waiver_entry_count})")).size(FONT_SIZE_BODY)
            } else {
                RichText::new("Waivers").size(FONT_SIZE_BODY)
            };
            ui.menu_button(waivers_lbl, |ui| {
                let load_tip = match waivers_path {
                    Some(p) => format!(
                        "Load DRC waivers TOML (active: {}, {} rule(s))",
                        p.display(),
                        waiver_entry_count
                    ),
                    None => "Load pcb-drc-waivers.toml from disk".to_owned(),
                };
                if ui
                    .add_enabled(has_board, egui::Button::new("Load Waivers…"))
                    .on_hover_text(load_tip)
                    .clicked()
                {
                    action = Some(DrcUiAction::LoadWaivers);
                    ui.close();
                }
                let can_save = has_board
                    && (waivers_dirty || waiver_entry_count > 0 || waivers_path.is_some());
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
                    .add_enabled(can_save, egui::Button::new(save_label))
                    .on_hover_text(save_tip)
                    .clicked()
                {
                    action = Some(DrcUiAction::SaveWaivers);
                    ui.close();
                }
            });

            if ui
                .add(egui::Button::new(
                    RichText::new("Rules…").size(FONT_SIZE_BODY),
                ))
                .on_hover_text("Configure DRC rules and presets")
                .clicked()
            {
                action = Some(DrcUiAction::OpenRules);
            }
        });
    });

    // Preset & Run DRC bar
    ui.add_space(4.0);
    if let Some(prog) = running {
        let frac = if prog.total > 0 {
            (prog.completed as f32 / prog.total as f32).clamp(0.0, 1.0)
        } else {
            0.0
        };
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("Cancel").clicked() {
                    action = Some(DrcUiAction::CancelDrc);
                }
                ui.add(
                    egui::ProgressBar::new(frac)
                        .desired_width(ui.available_width().max(40.0))
                        .text(format!("{}/{}", prog.completed, prog.total.max(1))),
                );
            });
        });
        ui.add(
            egui::Label::new(
                RichText::new(&prog.stage)
                    .size(FONT_SIZE_META)
                    .color(sec_col),
            )
            .truncate(),
        );
    } else {
        ui.horizontal(|ui| {
            if ui
                .add_enabled_ui(has_board, |ui| primary_button(ui, "Run DRC"))
                .inner
                .on_hover_text("Run geometric DRC (Ctrl+Shift+D)")
                .clicked()
            {
                action = Some(DrcUiAction::RunDrc);
            }
            ui.add_space(4.0);
            ui.add(
                egui::Label::new(
                    RichText::new(preset_name)
                        .size(FONT_SIZE_BODY)
                        .color(sec_col),
                )
                .truncate(),
            )
            .on_hover_text(format!("Active DRC preset: {preset_name}"));
        });
    }
    ui.separator();

    // Empty state (no report yet)
    let Some(rep) = report else {
        if running.is_none() {
            ui.add_space(16.0);
            ui.label(
                RichText::new(
                    "Run DRC to check clearances, annular rings, solder mask, and silkscreen against your active preset.",
                )
                .size(FONT_SIZE_HEADER)
                .color(sec_col),
            );
        }
        return action;
    };

    // Stale banner when board or outline changed after last DRC run
    if stale || profile_stale {
        let (fill, stroke, text) = drc_severity_colors(DrcSeverity::Warning, dark);
        let msg = if profile_stale {
            "Outline changed"
        } else {
            "Board changed"
        };
        egui::Frame::NONE
            .fill(fill)
            .stroke(Stroke::new(1.0, stroke))
            .corner_radius(CornerRadius::same(4))
            .inner_margin(Margin::symmetric(7, 4))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(msg).size(FONT_SIZE_BODY).color(text));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add_enabled(
                                has_board && running.is_none(),
                                egui::Button::new("Re-run").small(),
                            )
                            .clicked()
                        {
                            action = Some(DrcUiAction::RunDrc);
                        }
                    });
                });
            });
        ui.add_space(4.0);
    }

    if rep.excluded_outside_profile {
        let note = if rep.excluded_outside_profile_count > 0 {
            format!(
                "Inside board outline ({} outside excluded)",
                rep.excluded_outside_profile_count
            )
        } else {
            "Filtered to inside board outline".to_owned()
        };
        ui.label(RichText::new(note).size(FONT_SIZE_META).color(sec_col));
        ui.add_space(2.0);
    }

    // Zero violations pass state
    if rep.violations.is_empty() {
        let ok_col = if dark {
            Color32::from_rgb(120, 225, 145)
        } else {
            Color32::from_rgb(22, 125, 55)
        };
        ui.add_space(18.0);
        ui.vertical_centered(|ui| {
            ui.label(
                RichText::new("No DRC violations found")
                    .strong()
                    .color(ok_col),
            );
            ui.add_space(4.0);
            ui.label(
                RichText::new(format!(
                    "{} check(s) in {} ms",
                    rep.checks_run, rep.elapsed_ms
                ))
                .size(FONT_SIZE_BODY)
                .color(sec_col),
            );
        });
        return action;
    }

    // Calm segmented severity filter bar (painted colored dots + neutral highlight, zero size jump)
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(6.0, 4.0);
        let seg_bar_fill = if dark {
            Color32::from_rgba_unmultiplied(255, 255, 255, 8)
        } else {
            Color32::from_rgba_unmultiplied(0, 0, 0, 6)
        };
        egui::Frame::NONE
            .fill(seg_bar_fill)
            .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
            .corner_radius(CornerRadius::same(5))
            .inner_margin(Margin::same(2))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    if drc_filter_segment(
                        ui,
                        filter.show_errors,
                        drc_severity_dot_color(DrcSeverity::Error, dark),
                        &format!("Err {}", rep.error_count),
                        "Toggle Error violations",
                    )
                    .clicked()
                    {
                        filter.show_errors = !filter.show_errors;
                    }
                    if drc_filter_segment(
                        ui,
                        filter.show_warnings,
                        drc_severity_dot_color(DrcSeverity::Warning, dark),
                        &format!("Warn {}", rep.warning_count),
                        "Toggle Warning violations",
                    )
                    .clicked()
                    {
                        filter.show_warnings = !filter.show_warnings;
                    }
                    if drc_filter_segment(
                        ui,
                        filter.show_info,
                        drc_severity_dot_color(DrcSeverity::Info, dark),
                        &format!("Info {}", rep.info_count),
                        "Toggle Info violations",
                    )
                    .clicked()
                    {
                        filter.show_info = !filter.show_info;
                    }
                });
            });

        if rep.waived_count > 0 || waiver_entry_count > 0 {
            egui::Frame::NONE
                .fill(seg_bar_fill)
                .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
                .corner_radius(CornerRadius::same(5))
                .inner_margin(Margin::same(2))
                .show(ui, |ui| {
                    if drc_filter_segment(
                        ui,
                        filter.show_waived,
                        drc_waived_colors(dark).1,
                        &format!("Waived {}", rep.waived_count),
                        "Toggle waived findings",
                    )
                    .clicked()
                    {
                        filter.show_waived = !filter.show_waived;
                    }
                });
        }
    });

    // All active violations waived banner
    if rep.error_count == 0 && rep.warning_count == 0 && rep.info_count == 0 && rep.waived_count > 0
    {
        let ok_col = if dark {
            Color32::from_rgb(120, 225, 145)
        } else {
            Color32::from_rgb(22, 125, 55)
        };
        ui.add_space(4.0);
        ui.label(
            RichText::new(format!(
                "All active checks passed ({} waived)",
                rep.waived_count
            ))
            .size(FONT_SIZE_BODY)
            .strong()
            .color(ok_col),
        );
    }

    // Group filtered violations by Category -> RuleId, preserving original index
    type RuleViolationMap<'a> = BTreeMap<DrcRuleId, Vec<(usize, &'a DrcViolation)>>;
    let mut grouped: Vec<(DrcCategory, RuleViolationMap<'_>)> = Vec::new();
    let mut total_visible = 0usize;
    let mut all_present_cats: Vec<DrcCategory> = Vec::new();
    let mut all_present_rules: Vec<DrcRuleId> = Vec::new();

    for cat in DrcCategory::ALL {
        let mut by_rule: RuleViolationMap<'_> = BTreeMap::new();
        for (orig_idx, v) in rep.violations.iter().enumerate() {
            if v.category == cat && filter.matches(v) {
                by_rule.entry(v.rule_id).or_default().push((orig_idx, v));
                total_visible += 1;
            }
        }
        if !by_rule.is_empty() {
            all_present_cats.push(cat);
            all_present_rules.extend(by_rule.keys().copied());
            grouped.push((cat, by_rule));
        }
    }

    // Secondary utility bar: visible count + Expand/Collapse all
    ui.add_space(2.0);
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(format!(
                "{total_visible} finding{} in {} type{}",
                if total_visible == 1 { "" } else { "s" },
                all_present_rules.len(),
                if all_present_rules.len() == 1 {
                    ""
                } else {
                    "s"
                },
            ))
            .size(FONT_SIZE_META)
            .color(sec_col),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let any_expanded = all_present_cats
                .iter()
                .any(|c| !filter.collapsed_categories.contains(c))
                && all_present_rules
                    .iter()
                    .any(|r| filter.expanded_rules.contains(r));
            let toggle_txt = if any_expanded {
                "Collapse all"
            } else {
                "Expand all"
            };
            if ui
                .add(egui::Button::new(RichText::new(toggle_txt).size(FONT_SIZE_META)).frame(false))
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .clicked()
            {
                if any_expanded {
                    filter.expanded_rules.clear();
                } else {
                    filter.collapsed_categories.clear();
                    for r in &all_present_rules {
                        filter.expanded_rules.insert(*r);
                    }
                }
            }
        });
    });
    ui.separator();

    if grouped.is_empty() {
        ui.add_space(16.0);
        ui.vertical_centered(|ui| {
            ui.label(
                RichText::new("No violations match the active filters.")
                    .size(FONT_SIZE_BODY)
                    .color(sec_col),
            );
        });
        return action;
    }

    let panel_bg = ui.visuals().panel_fill;
    let header_col = ui.visuals().text_color().gamma_multiply(0.84);
    let scroll_out = egui::ScrollArea::vertical()
        .id_salt(egui::IdSalt::new("drc_left_panel_scroll"))
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
        .show(ui, |ui| {
            for (cat_idx, (cat, by_rule)) in grouped.into_iter().enumerate() {
                if cat_idx > 0 {
                    ui.add_space(6.0);
                }
                let cat_count: usize = by_rule.values().map(Vec::len).sum();
                let cat_collapsed = filter.collapsed_categories.contains(&cat);

                // Category collapsible header (matches Layers panel group header style)
                ui.horizontal(|ui| {
                    let chev = if cat_collapsed {
                        Icon::ChevronRight
                    } else {
                        Icon::ChevronDown
                    };
                    let mut toggle = tinted_icon_button(ui, chev, 12.0, header_col, false)
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .on_hover_text(if cat_collapsed {
                            "Expand category"
                        } else {
                            "Collapse category"
                        })
                        .clicked();
                    let title_resp = ui
                        .add(
                            egui::Label::new(text_eyebrow(drc_category_title(cat), header_col))
                                .sense(egui::Sense::click()),
                        )
                        .on_hover_cursor(egui::CursorIcon::PointingHand);
                    if title_resp.clicked() {
                        toggle = true;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            RichText::new(format!("({cat_count})"))
                                .size(FONT_SIZE_META)
                                .color(sec_col),
                        );
                    });
                    if toggle {
                        if cat_collapsed {
                            filter.collapsed_categories.remove(&cat);
                        } else {
                            filter.collapsed_categories.insert(cat);
                        }
                    }
                });

                if cat_collapsed {
                    continue;
                }

                // Rule-type collapsible sub-groups
                for (rule_id, items) in by_rule {
                    let rule_expanded = filter.expanded_rules.contains(&rule_id);
                    let is_capped = rep.capped_rules.contains(&rule_id);

                    // Highest active severity in this rule group (or waived gray if all waived)
                    let group_dot_col = items
                        .iter()
                        .filter(|(_, v)| !v.waived)
                        .map(|(_, v)| v.severity)
                        .min()
                        .map_or_else(
                            || drc_waived_colors(dark).1,
                            |sev| drc_severity_dot_color(sev, dark),
                        );

                    let row_w = ui.available_width();
                    let (hdr_rect, hdr_resp) =
                        ui.allocate_exact_size(egui::vec2(row_w, 22.0), egui::Sense::click());
                    if ui.is_rect_visible(hdr_rect) {
                        if hdr_resp.hovered() {
                            ui.painter().rect_filled(
                                hdr_rect,
                                CornerRadius::same(3),
                                ui.visuals().widgets.hovered.weak_bg_fill,
                            );
                        }
                        let mut child = ui.new_child(
                            egui::UiBuilder::new()
                                .max_rect(hdr_rect)
                                .layout(egui::Layout::left_to_right(egui::Align::Center)),
                        );
                        child.add_space(10.0);
                        let r_chev = if rule_expanded {
                            Icon::ChevronDown
                        } else {
                            Icon::ChevronRight
                        };
                        let chev_rect = egui::Rect::from_center_size(
                            egui::pos2(child.cursor().left() + 6.0, hdr_rect.center().y),
                            egui::vec2(11.0, 11.0),
                        );
                        r_chev
                            .image(child.ctx(), 11.0, sec_col)
                            .paint_at(&child, chev_rect);
                        child.add_space(14.0);

                        // Painted severity dot (avoids missing Unicode circle glyph)
                        let dot_center =
                            egui::pos2(child.cursor().left() + 4.0, hdr_rect.center().y);
                        child
                            .painter()
                            .circle_filled(dot_center, 3.5, group_dot_col);
                        child.add_space(10.0);

                        // Left-aligned rule label + right-aligned count (quiet muted `500+` when capped)
                        let count_str = if is_capped {
                            format!("{}+", items.len())
                        } else {
                            format!("{}", items.len())
                        };
                        let right_reserve = if is_capped { 44.0 } else { 36.0 };
                        let label_w = (child.available_width() - right_reserve).max(40.0);
                        child.allocate_ui_with_layout(
                            egui::vec2(label_w, 18.0),
                            egui::Layout::left_to_right(egui::Align::Center),
                            |ui| {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(rule_id.label())
                                            .size(FONT_SIZE_BODY)
                                            .strong()
                                            .color(ui.visuals().strong_text_color()),
                                    )
                                    .truncate(),
                                );
                            },
                        );
                        child.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.add_space(4.0);
                            if is_capped {
                                ui.label(
                                    RichText::new(count_str)
                                        .size(FONT_SIZE_META)
                                        .color(tertiary_text_color(dark)),
                                );
                            } else {
                                ui.label(
                                    RichText::new(count_str)
                                        .size(FONT_SIZE_META)
                                        .strong()
                                        .color(sec_col),
                                );
                            }
                        });
                    }
                    let hdr_tip = if is_capped {
                        format!(
                            "{} · {}\nCapped at {} findings for this rule",
                            rule_id.code(),
                            rule_id.label(),
                            items.len()
                        )
                    } else {
                        format!("{} · {}", rule_id.code(), rule_id.label())
                    };
                    if hdr_resp
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .on_hover_text(hdr_tip)
                        .clicked()
                    {
                        if rule_expanded {
                            filter.expanded_rules.remove(&rule_id);
                        } else {
                            filter.expanded_rules.insert(rule_id);
                        }
                    }

                    if !rule_expanded {
                        continue;
                    }

                    // Individual violations inside this rule type
                    for (orig_idx, v) in items {
                        let is_selected = selected_idx == Some(orig_idx);
                        let (waived_fill, waived_stroke, waived_text) = drc_waived_colors(dark);
                        let layer_name = v
                            .layer_idx
                            .and_then(|li| board.and_then(|b| b.layers.get(li)))
                            .map(|l| l.name.as_str())
                            .or(v.layer_name.as_deref())
                            .unwrap_or("Board");
                        let meas_limit = format_drc_measurement_with_limit(
                            v.rule_id,
                            v.measured_nm,
                            v.required_nm,
                            units,
                        );
                        let loc_s = units.format_xy(v.location_nm);

                        let indent = 22.0;
                        let item_w = (ui.available_width() - indent).max(120.0);
                        let (full_rect, _) = ui.allocate_exact_size(
                            egui::vec2(ui.available_width(), 38.0),
                            egui::Sense::hover(),
                        );
                        let item_rect = egui::Rect::from_min_size(
                            egui::pos2(full_rect.left() + indent, full_rect.top()),
                            egui::vec2(item_w, full_rect.height()),
                        );

                        // Single vertically-centered right-side slot for Waive / Waived toggle
                        let slot_w = 52.0;
                        let slot_h = 18.0;
                        let slot_rect = egui::Rect::from_min_size(
                            egui::pos2(
                                item_rect.right() - slot_w - 6.0,
                                item_rect.center().y - slot_h * 0.5,
                            ),
                            egui::vec2(slot_w, slot_h),
                        );

                        let row_resp = ui.interact(
                            item_rect,
                            ui.scope_id().with(("drc_left_row", orig_idx)),
                            egui::Sense::click(),
                        );
                        let row_hovered = row_resp.hovered() || ui.rect_contains_pointer(item_rect);
                        let show_slot = v.waived || is_selected || row_hovered;
                        let mut toggle_waive = false;

                        if ui.is_rect_visible(item_rect) {
                            if is_selected {
                                ui.painter().rect_filled(
                                    item_rect,
                                    CornerRadius::same(4),
                                    ui.visuals().selection.bg_fill.gamma_multiply(0.42),
                                );
                                let bar = egui::Rect::from_min_size(
                                    egui::pos2(item_rect.left() + 1.0, item_rect.top() + 4.0),
                                    egui::vec2(2.5, item_rect.height() - 8.0),
                                );
                                ui.painter().rect_filled(
                                    bar,
                                    CornerRadius::same(2),
                                    ui.visuals().selection.stroke.color,
                                );
                            } else if row_hovered {
                                ui.painter().rect_filled(
                                    item_rect,
                                    CornerRadius::same(4),
                                    ui.visuals().widgets.hovered.weak_bg_fill,
                                );
                            }

                            let primary_col = if v.waived {
                                sec_col
                            } else {
                                ui.visuals().strong_text_color()
                            };
                            let secondary_col = if v.waived {
                                sec_col.gamma_multiply(0.82)
                            } else {
                                sec_col
                            };
                            let text_w = if show_slot {
                                (item_rect.width() - slot_w - 18.0).max(40.0)
                            } else {
                                (item_rect.width() - 14.0).max(40.0)
                            };

                            // Line 1: Layer name (proportional Tier 2)
                            let line1_rect = egui::Rect::from_min_size(
                                egui::pos2(item_rect.left() + 7.0, item_rect.top() + 3.0),
                                egui::vec2(text_w, 16.0),
                            );
                            let mut line1 = ui.new_child(
                                egui::UiBuilder::new()
                                    .max_rect(line1_rect)
                                    .layout(egui::Layout::left_to_right(egui::Align::Center)),
                            );
                            line1.add(
                                egui::Label::new(
                                    RichText::new(layer_name)
                                        .size(FONT_SIZE_BODY)
                                        .color(primary_col),
                                )
                                .truncate(),
                            );

                            // Line 2: Explicit measurement with limit, or clean location when absent
                            let line2_rect = egui::Rect::from_min_size(
                                egui::pos2(item_rect.left() + 7.0, item_rect.top() + 20.0),
                                egui::vec2(text_w, 15.0),
                            );
                            let mut line2 = ui.new_child(
                                egui::UiBuilder::new()
                                    .max_rect(line2_rect)
                                    .layout(egui::Layout::left_to_right(egui::Align::Center)),
                            );
                            let metric_str = meas_limit.as_deref().unwrap_or(&loc_s);
                            line2.add(
                                egui::Label::new(
                                    RichText::new(metric_str)
                                        .size(FONT_SIZE_META)
                                        .color(secondary_col),
                                )
                                .truncate(),
                            );

                            // Single Waive / Waived toggle slot
                            if show_slot {
                                let mut slot_ui = ui.new_child(
                                    egui::UiBuilder::new().max_rect(slot_rect).layout(
                                        egui::Layout::centered_and_justified(
                                            egui::Direction::LeftToRight,
                                        ),
                                    ),
                                );
                                let clicked = if v.waived {
                                    let tip = match &v.waiver_reason {
                                        Some(reason) if !reason.trim().is_empty() => {
                                            format!("Waived ({reason}) — click to unwaive")
                                        }
                                        _ => "Click to unwaive".to_owned(),
                                    };
                                    let hover_fill = if dark {
                                        Color32::from_rgb(56, 64, 78)
                                    } else {
                                        Color32::from_rgb(220, 226, 235)
                                    };
                                    let hover_border_col =
                                        ui.visuals().strong_text_color().gamma_multiply(0.45);
                                    slot_ui
                                        .scope(|ui| {
                                            let w = &mut ui.style_mut().visuals.widgets;
                                            w.inactive.weak_bg_fill = waived_fill;
                                            w.inactive.bg_fill = waived_fill;
                                            w.inactive.bg_stroke = Stroke::new(1.0, waived_stroke);
                                            w.hovered.weak_bg_fill = hover_fill;
                                            w.hovered.bg_fill = hover_fill;
                                            w.hovered.bg_stroke =
                                                Stroke::new(1.0, hover_border_col);
                                            w.hovered.expansion = 0.0;
                                            w.active.weak_bg_fill = hover_fill;
                                            w.active.bg_fill = hover_fill;
                                            w.active.expansion = 0.0;
                                            ui.add(
                                                egui::Button::new(
                                                    RichText::new("Waived")
                                                        .size(FONT_SIZE_META)
                                                        .color(waived_text),
                                                )
                                                .corner_radius(CornerRadius::same(4))
                                                .min_size(egui::vec2(slot_w, slot_h)),
                                            )
                                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                                            .on_hover_text(tip)
                                            .clicked()
                                        })
                                        .inner
                                } else {
                                    let hover_fill = if dark {
                                        Color32::from_rgba_unmultiplied(255, 255, 255, 20)
                                    } else {
                                        Color32::from_rgba_unmultiplied(0, 0, 0, 14)
                                    };
                                    let base_stroke = ui.visuals().widgets.noninteractive.bg_stroke;
                                    slot_ui
                                        .scope(|ui| {
                                            let w = &mut ui.style_mut().visuals.widgets;
                                            w.inactive.weak_bg_fill = Color32::TRANSPARENT;
                                            w.inactive.bg_fill = Color32::TRANSPARENT;
                                            w.inactive.bg_stroke = base_stroke;
                                            w.hovered.weak_bg_fill = hover_fill;
                                            w.hovered.bg_fill = hover_fill;
                                            w.hovered.bg_stroke =
                                                Stroke::new(1.0, sec_col.gamma_multiply(0.75));
                                            w.hovered.expansion = 0.0;
                                            w.active.weak_bg_fill = hover_fill;
                                            w.active.bg_fill = hover_fill;
                                            w.active.expansion = 0.0;
                                            ui.add(
                                                egui::Button::new(
                                                    RichText::new("Waive")
                                                        .size(FONT_SIZE_META)
                                                        .color(sec_col),
                                                )
                                                .corner_radius(CornerRadius::same(4))
                                                .min_size(egui::vec2(slot_w, slot_h)),
                                            )
                                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                                            .on_hover_text("Waive this DRC finding")
                                            .clicked()
                                        })
                                        .inner
                                };
                                if clicked {
                                    toggle_waive = true;
                                }
                            }
                        }

                        row_resp.context_menu(|ui| {
                            if ui.button("Inspect & Jump to Finding").clicked() {
                                action = Some(DrcUiAction::SelectViolation(orig_idx));
                                ui.close();
                            }
                            let applicable = board
                                .map(|b| GerberKitApp::applicable_layers_for_violation(b, v))
                                .unwrap_or_default();
                            let show_layers_tip = if let Some(b) = board
                                && !applicable.is_empty()
                            {
                                let names: Vec<&str> = applicable
                                    .iter()
                                    .filter_map(|&li| b.layers.get(li).map(|l| l.name.as_str()))
                                    .collect();
                                format!("Show only {}", names.join(", "))
                            } else {
                                "No specific board layers are associated with this finding"
                                    .to_owned()
                            };
                            if ui
                                .add_enabled(
                                    !applicable.is_empty(),
                                    egui::Button::new("Show Layers"),
                                )
                                .on_hover_text(&show_layers_tip)
                                .on_disabled_hover_text(&show_layers_tip)
                                .clicked()
                            {
                                action = Some(DrcUiAction::ShowLayers(orig_idx));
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

                        let mut hover_tip = format!(
                            "{} · {}\nLayer: {}",
                            v.rule_id.code(),
                            v.rule_id.label(),
                            layer_name,
                        );
                        if let Some(ref ml) = meas_limit {
                            hover_tip.push_str(&format!("\nMeasured: {ml}"));
                        }
                        hover_tip.push_str(&format!("\nLocation: {loc_s}"));
                        if toggle_waive {
                            action = Some(DrcUiAction::ToggleWaiver(orig_idx));
                        } else if row_resp
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .on_hover_text(hover_tip)
                            .clicked()
                        {
                            action = Some(DrcUiAction::SelectViolation(orig_idx));
                        }
                    }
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
    fn formats_3b_measurements_limits_and_margins_in_active_unit_and_degrees() {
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
            format_drc_measurement_with_limit(
                DrcRuleId::Drc050MinTraceWidth,
                Some(90_000),
                Some(125_000),
                &units
            ),
            Some("0.090 mm (min 0.125 mm)".to_owned())
        );
        assert_eq!(
            format_drc_measurement_with_limit(
                DrcRuleId::Drc021MaxMaskExpansion,
                Some(120_000),
                Some(75_000),
                &units
            ),
            Some("0.120 mm (max 0.075 mm)".to_owned())
        );
        assert_eq!(
            format_drc_measurement_with_limit(DrcRuleId::Drc013MaxAspectRatio, None, None, &units),
            None
        );
        assert_eq!(
            format_drc_margin(DrcRuleId::Drc050MinTraceWidth, 90_000, 125_000, &units),
            ("-0.035 mm".to_owned(), "-0.035".to_owned())
        );
        assert_eq!(
            format_drc_margin(DrcRuleId::Drc021MaxMaskExpansion, 120_000, 75_000, &units),
            ("-0.045 mm".to_owned(), "-0.045".to_owned())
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
            format_drc_measurement_with_limit(
                DrcRuleId::Drc052AcidTrap,
                Some(42_500),
                Some(60_000),
                &units
            ),
            Some("42.5° (min 60.0°)".to_owned())
        );
        assert_eq!(
            format_drc_margin(DrcRuleId::Drc052AcidTrap, 42_500, 60_000, &units),
            ("-17.5°".to_owned(), "-17.5".to_owned())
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

    #[test]
    fn filter_state_defaults_with_categories_open_and_rules_collapsed() {
        let filter = DrcFilterState::default();
        assert!(filter.collapsed_categories.is_empty());
        assert!(filter.expanded_rules.is_empty());
    }
}
