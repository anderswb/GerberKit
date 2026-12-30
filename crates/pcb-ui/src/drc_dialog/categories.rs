//! Category editor panes and reusable rule-row widgets for [`super::DrcRulesDialog`].
//!
//! Exposes all Milestone 3a and Milestone 3b geometric DRC rules formatted in the
//! user's active [`DisplayUnit`] (and degrees for `acid_trap_angle_deg`).

use egui::{CornerRadius, Margin, RichText, Ui};
use pcb_drc::{
    BoardRules, CopperDistanceRule, CopperRules, DistanceRule, DrcRuleDeck, DrcRunOptions,
    DrcSeverity, DrillRules, FlagRule, RatioRule, SilkscreenRules, SolderMaskRules,
};
use pcb_ir::coords::{INCH_NM, MIL_NM, MM_NM, nm_to_inch, nm_to_mil, nm_to_mm};

use crate::config::DisplayUnit;
use crate::widgets::secondary_text_color;

use super::DrcDialogCategory;

const SEVERITIES: [DrcSeverity; 3] = [DrcSeverity::Error, DrcSeverity::Warning, DrcSeverity::Info];

/// Convert exact nanometers (`i64`) into the active [`DisplayUnit`].
#[must_use]
pub(super) fn nm_to_unit_value(nm: i64, unit: DisplayUnit) -> f64 {
    match unit {
        DisplayUnit::Mm => nm_to_mm(nm),
        DisplayUnit::Mil => nm_to_mil(nm),
        DisplayUnit::Inch => nm_to_inch(nm),
    }
}

/// Convert a value in the active [`DisplayUnit`] back to rounded exact nanometers (`i64`).
#[must_use]
pub(super) fn unit_value_to_nm(value: f64, unit: DisplayUnit) -> i64 {
    let clamped = value.max(0.0);
    match unit {
        DisplayUnit::Mm => (clamped * (MM_NM as f64)).round() as i64,
        DisplayUnit::Mil => (clamped * (MIL_NM as f64)).round() as i64,
        DisplayUnit::Inch => (clamped * (INCH_NM as f64)).round() as i64,
    }
}

#[must_use]
const fn unit_step(unit: DisplayUnit) -> f64 {
    match unit {
        DisplayUnit::Mm => 0.005,
        DisplayUnit::Mil => 0.25,
        DisplayUnit::Inch => 0.0005,
    }
}

#[must_use]
const fn unit_decimals(unit: DisplayUnit) -> usize {
    match unit {
        DisplayUnit::Mm => 3,
        DisplayUnit::Mil => 2,
        DisplayUnit::Inch => 4,
    }
}

#[must_use]
const fn unit_suffix(unit: DisplayUnit) -> &'static str {
    match unit {
        DisplayUnit::Mm => " mm",
        DisplayUnit::Mil => " mil",
        DisplayUnit::Inch => " in",
    }
}

/// Render the active category's rule editor into `ui`.
pub(super) fn show_category_editor(
    ui: &mut Ui,
    category: DrcDialogCategory,
    deck: &mut DrcRuleDeck,
    unit: DisplayUnit,
) {
    ui.scope(|ui| {
        ui.visuals_mut().indent_has_left_vline = false;
        match category {
            DrcDialogCategory::Copper => show_copper_section(ui, &mut deck.copper, unit),
            DrcDialogCategory::Drills => show_drills_section(ui, &mut deck.drills, unit),
            DrcDialogCategory::SolderMask => {
                show_solder_mask_section(ui, &mut deck.solder_mask, unit);
            }
            DrcDialogCategory::Silkscreen => {
                show_silkscreen_section(ui, &mut deck.silkscreen, unit);
            }
            DrcDialogCategory::Board => show_board_section(ui, &mut deck.board, unit),
            DrcDialogCategory::Options => show_options_section(ui, &mut deck.options, unit),
        }
    });
}

fn section_heading(ui: &mut Ui, title: &str) {
    ui.heading(title);
    ui.separator();
    ui.add_space(4.0);
}

const DEFAULT_MIN_TRACE_WIDTH_NM: i64 = 125_000;
const DEFAULT_MIN_COPPER_SLIVER_NM: i64 = 80_000;
const DEFAULT_ACID_TRAP_ANGLE_DEG: f64 = 60.0;
const DEFAULT_MIN_MASK_BRIDGE_NM: i64 = 80_000;
const DEFAULT_MIN_SILK_LINE_WIDTH_NM: i64 = 120_000;

fn show_copper_section(ui: &mut Ui, rules: &mut CopperRules, unit: DisplayUnit) {
    section_heading(ui, "Copper Clearances & Geometry");

    copper_distance_rule_row(
        ui,
        "cu_min_clearance",
        "Minimum Copper Clearance",
        "Minimum gap between different nets or isolated copper islands",
        &mut rules.min_clearance,
        unit,
    );
    copper_distance_rule_row(
        ui,
        "cu_to_board_edge",
        "Copper to Board Edge",
        "Clearance from copper features to the outer board outline",
        &mut rules.to_board_edge,
        unit,
    );
    copper_distance_rule_row(
        ui,
        "cu_to_cutout",
        "Copper to Internal Cutout",
        "Clearance from copper features to milled interior cutouts",
        &mut rules.to_cutout,
        unit,
    );
    opt_copper_distance_rule_row(
        ui,
        "cu_min_trace_width",
        "Minimum Trace Width",
        "Minimum copper conductor width (supports separate Outer and Inner thresholds)",
        &mut rules.min_trace_width,
        DrcSeverity::Error,
        DEFAULT_MIN_TRACE_WIDTH_NM,
        unit,
    );
    opt_distance_rule_row(
        ui,
        "cu_min_sliver",
        "Minimum Copper Sliver",
        "Minimum surviving copper island or pour web width",
        &mut rules.min_copper_sliver,
        DrcSeverity::Warning,
        DEFAULT_MIN_COPPER_SLIVER_NM,
        unit,
    );
    acid_trap_angle_rule_row(
        ui,
        "cu_acid_trap_angle",
        "Acid Trap Angle",
        "Flag acute concave copper junctions narrower than this angle",
        &mut rules.acid_trap_angle_deg,
    );
}

fn show_drills_section(ui: &mut Ui, rules: &mut DrillRules, unit: DisplayUnit) {
    section_heading(ui, "Drills & Annular Rings");

    copper_distance_rule_row(
        ui,
        "drl_min_pth_ring",
        "Minimum PTH Annular Ring",
        "Minimum radial copper ring surrounding plated through-holes",
        &mut rules.min_pth_annular_ring,
        unit,
    );
    copper_distance_rule_row(
        ui,
        "drl_min_via_ring",
        "Minimum Via Annular Ring",
        "Minimum radial copper ring surrounding plated vias",
        &mut rules.min_via_annular_ring,
        unit,
    );
    distance_rule_row(
        ui,
        "drl_min_hole_size",
        "Minimum Hole Size",
        "Smallest manufacturable finished drill diameter",
        &mut rules.min_hole_size,
        unit,
    );
    ratio_rule_row(
        ui,
        "drl_max_aspect_ratio",
        "Maximum Drill Aspect Ratio",
        "Maximum ratio of board thickness to smallest plated hole diameter",
        &mut rules.max_aspect_ratio,
    );
    copper_distance_rule_row(
        ui,
        "drl_pth_to_copper",
        "PTH to Copper Clearance",
        "Minimum edge gap from plated holes to unrelated copper",
        &mut rules.pth_to_copper,
        unit,
    );
    distance_rule_row(
        ui,
        "drl_npth_to_copper",
        "NPTH to Copper Clearance",
        "Minimum edge gap from non-plated mounting holes to copper",
        &mut rules.npth_to_copper,
        unit,
    );
    distance_rule_row(
        ui,
        "drl_to_drill",
        "Drill to Drill Spacing",
        "Minimum edge-to-edge web between adjacent drill holes",
        &mut rules.drill_to_drill,
        unit,
    );
    distance_rule_row(
        ui,
        "drl_to_board_edge",
        "Drill to Board Edge",
        "Minimum distance from any drill hole edge to the board outline",
        &mut rules.drill_to_board_edge,
        unit,
    );
    distance_rule_row(
        ui,
        "drl_backdrill_to_copper",
        "Backdrill to Copper Clearance",
        "Minimum clearance from backdrill voids to nearby copper",
        &mut rules.backdrill_to_copper,
        unit,
    );
}

fn show_solder_mask_section(ui: &mut Ui, rules: &mut SolderMaskRules, unit: DisplayUnit) {
    section_heading(ui, "Solder Mask");

    distance_rule_row(
        ui,
        "mask_min_expansion",
        "Minimum Mask Expansion",
        "Minimum solder mask opening clearance around exposed copper pads",
        &mut rules.min_mask_expansion,
        unit,
    );
    distance_rule_row(
        ui,
        "mask_max_expansion",
        "Maximum Mask Expansion",
        "Optional upper limit on solder mask opening expansion beyond pads",
        &mut rules.max_mask_expansion,
        unit,
    );
    flag_rule_row(
        ui,
        "mask_exposed_non_pad",
        "Exposed Non-Pad Copper",
        "Flag traces or copper pours exposed through solder mask openings",
        &mut rules.exposed_non_pad_copper,
    );
    opt_distance_rule_row(
        ui,
        "mask_min_bridge",
        "Minimum Mask Bridge",
        "Minimum solder mask dam width between adjacent mask openings",
        &mut rules.min_mask_bridge,
        DrcSeverity::Warning,
        DEFAULT_MIN_MASK_BRIDGE_NM,
        unit,
    );

    rule_card(ui, |ui| {
        let secondary = secondary_text_color(ui.visuals().dark_mode);
        ui.checkbox(&mut rules.ignore_tented_vias, "Ignore tented vias");
        ui.indent("mask_ignore_tented_desc", |ui| {
            ui.label(
                RichText::new("Skip mask expansion warnings on vias covered by solder mask")
                    .small()
                    .color(secondary),
            );
        });
    });
}

fn show_silkscreen_section(ui: &mut Ui, rules: &mut SilkscreenRules, unit: DisplayUnit) {
    section_heading(ui, "Silkscreen");

    distance_rule_row(
        ui,
        "silk_to_pad",
        "Silkscreen to Exposed Pad",
        "Clearance between legend ink and exposed solder mask pad openings",
        &mut rules.to_pad,
        unit,
    );
    distance_rule_row(
        ui,
        "silk_to_drill",
        "Silkscreen to Drill Hole",
        "Clearance between legend ink and drilled holes or cutouts",
        &mut rules.to_drill,
        unit,
    );
    distance_rule_row(
        ui,
        "silk_to_board_edge",
        "Silkscreen to Board Edge",
        "Clearance between legend ink and the outer board outline",
        &mut rules.to_board_edge,
        unit,
    );
    opt_distance_rule_row(
        ui,
        "silk_min_line_width",
        "Minimum Silkscreen Line Width",
        "Minimum stroke or feature width for legend ink",
        &mut rules.min_line_width,
        DrcSeverity::Warning,
        DEFAULT_MIN_SILK_LINE_WIDTH_NM,
        unit,
    );
}

fn show_board_section(ui: &mut Ui, rules: &mut BoardRules, unit: DisplayUnit) {
    section_heading(ui, "Board & Edge");

    distance_rule_row(
        ui,
        "board_min_slot_width",
        "Minimum Slot Width",
        "Minimum width of plated or non-plated routed slots",
        &mut rules.min_slot_width,
        unit,
    );
    distance_rule_row(
        ui,
        "board_copper_to_vscore",
        "Copper to V-Score Line",
        "Clearance from copper features to V-score depanelization lines",
        &mut rules.copper_to_vscore,
        unit,
    );
}

fn show_options_section(ui: &mut Ui, options: &mut DrcRunOptions, unit: DisplayUnit) {
    section_heading(ui, "Engine Options");
    let secondary = secondary_text_color(ui.visuals().dark_mode);

    rule_card(ui, |ui| {
        ui.checkbox(&mut options.same_net_filtering, "Same-net filtering");
        ui.indent("opt_same_net_desc", |ui| {
            ui.label(
                RichText::new(
                    "Ignore copper clearance violations between features belonging to the same net",
                )
                .small()
                .color(secondary),
            );
        });
        ui.add_space(6.0);
        ui.checkbox(
            &mut options.check_outside_profile,
            "Check features outside board outline",
        );
        ui.indent("opt_outside_profile_desc", |ui| {
            ui.label(
                RichText::new(
                    "Include copper, silkscreen, and drill features outside the board outline (off by default to ignore fabrication coupons/borders)",
                )
                .small()
                .color(secondary),
            );
        });
    });

    rule_card(ui, |ui| {
        egui::Grid::new("drc_options_grid")
            .num_columns(2)
            .min_col_width(190.0)
            .spacing([16.0, 10.0])
            .show(ui, |ui| {
                ui.vertical(|ui| {
                    ui.label("Via max drill diameter");
                    ui.label(
                        RichText::new("Plated holes at or below this diameter count as vias")
                            .small()
                            .color(secondary),
                    );
                });
                unit_drag_value(ui, &mut options.via_max_drill_nm, unit);
                ui.end_row();

                ui.vertical(|ui| {
                    ui.label("Max violations per rule");
                    ui.label(
                        RichText::new(
                            "Stop recording additional findings for a rule past this cap",
                        )
                        .small()
                        .color(secondary),
                    );
                });
                ui.add(
                    egui::DragValue::new(&mut options.max_violations_per_rule)
                        .speed(10.0)
                        .range(1..=50_000),
                );
                ui.end_row();

                ui.vertical(|ui| {
                    ui.label("Arc chord tolerance");
                    ui.label(
                        RichText::new("Maximum curve linearization error during geometry checks")
                            .small()
                            .color(secondary),
                    );
                });
                ui.add(
                    egui::DragValue::new(&mut options.arc_tolerance_nm)
                        .speed(10.0)
                        .range(10..=100_000)
                        .suffix(" nm"),
                );
                ui.end_row();
            });
    });
}

fn rule_card(ui: &mut Ui, add_contents: impl FnOnce(&mut Ui)) {
    egui::Frame::NONE
        .fill(ui.visuals().faint_bg_color)
        .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            add_contents(ui);
        });
    ui.add_space(6.0);
}

fn severity_color(severity: DrcSeverity, dark: bool) -> egui::Color32 {
    match (severity, dark) {
        (DrcSeverity::Error, true) => egui::Color32::from_rgb(248, 113, 113),
        (DrcSeverity::Error, false) => egui::Color32::from_rgb(185, 28, 28),
        (DrcSeverity::Warning, _) => crate::widgets::warning_amber(dark),
        (DrcSeverity::Info, true) => egui::Color32::from_rgb(130, 195, 255),
        (DrcSeverity::Info, false) => egui::Color32::from_rgb(29, 78, 216),
    }
}

fn severity_combo(
    ui: &mut Ui,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    severity: &mut DrcSeverity,
) {
    let dark = ui.visuals().dark_mode;
    let enabled = ui.is_enabled();
    let label_for = |sev: DrcSeverity| {
        let mut rt = RichText::new(sev.label());
        if enabled {
            rt = rt.color(severity_color(sev, dark));
        }
        rt
    };
    egui::ComboBox::from_id_salt(id_salt)
        .selected_text(label_for(*severity))
        .width(82.0)
        .show_ui(ui, |ui| {
            for option in SEVERITIES {
                ui.selectable_value(severity, option, label_for(option));
            }
        });
}

/// Edit a nanometer value in the active [`DisplayUnit`], writing back only on user change
/// so untouched values never drift due to float rounding.
fn unit_drag_value(ui: &mut Ui, value_nm: &mut i64, unit: DisplayUnit) -> bool {
    let mut display_val = nm_to_unit_value(*value_nm, unit);
    let resp = ui.add(
        egui::DragValue::new(&mut display_val)
            .speed(unit_step(unit))
            .range(0.0..=10_000.0)
            .fixed_decimals(unit_decimals(unit))
            .suffix(unit_suffix(unit)),
    );
    if resp.changed() {
        *value_nm = unit_value_to_nm(display_val.max(0.0), unit);
        true
    } else {
        false
    }
}

fn distance_rule_row(
    ui: &mut Ui,
    id_salt: &str,
    title: &str,
    description: &str,
    rule: &mut DistanceRule,
    unit: DisplayUnit,
) {
    let secondary = secondary_text_color(ui.visuals().dark_mode);
    rule_card(ui, |ui| {
        ui.horizontal(|ui| {
            ui.checkbox(&mut rule.enabled, RichText::new(title).strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_enabled_ui(rule.enabled, |ui| {
                    unit_drag_value(ui, &mut rule.value_nm, unit);
                    severity_combo(ui, (id_salt, "sev"), &mut rule.severity);
                });
            });
        });
        ui.indent((id_salt, "desc"), |ui| {
            ui.label(RichText::new(description).small().color(secondary));
        });
    });
}

fn copper_distance_rule_row(
    ui: &mut Ui,
    id_salt: &str,
    title: &str,
    description: &str,
    rule: &mut CopperDistanceRule,
    unit: DisplayUnit,
) {
    let secondary = secondary_text_color(ui.visuals().dark_mode);
    rule_card(ui, |ui| {
        ui.horizontal(|ui| {
            ui.checkbox(&mut rule.enabled, RichText::new(title).strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_enabled_ui(rule.enabled, |ui| {
                    if rule.inner_value_nm.is_none() {
                        unit_drag_value(ui, &mut rule.value_nm, unit);
                    }
                    severity_combo(ui, (id_salt, "sev"), &mut rule.severity);
                });
            });
        });

        ui.indent((id_salt, "details"), |ui| {
            ui.label(RichText::new(description).small().color(secondary));
            ui.add_space(3.0);
            ui.add_enabled_ui(rule.enabled, |ui| {
                let mut separate_inner = rule.inner_value_nm.is_some();
                if ui
                    .checkbox(&mut separate_inner, "Separate Inner Copper threshold")
                    .changed()
                {
                    if separate_inner {
                        rule.inner_value_nm = Some(rule.value_nm);
                    } else {
                        rule.inner_value_nm = None;
                    }
                }
                if let Some(ref mut inner_nm) = rule.inner_value_nm {
                    ui.horizontal(|ui| {
                        ui.label("Outer:");
                        unit_drag_value(ui, &mut rule.value_nm, unit);
                        ui.add_space(12.0);
                        ui.label("Inner:");
                        unit_drag_value(ui, inner_nm, unit);
                    });
                }
            });
        });
    });
}

fn ratio_rule_row(
    ui: &mut Ui,
    id_salt: &str,
    title: &str,
    description: &str,
    rule: &mut RatioRule,
) {
    let secondary = secondary_text_color(ui.visuals().dark_mode);
    rule_card(ui, |ui| {
        ui.horizontal(|ui| {
            ui.checkbox(&mut rule.enabled, RichText::new(title).strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_enabled_ui(rule.enabled, |ui| {
                    ui.add(
                        egui::DragValue::new(&mut rule.max_ratio)
                            .speed(0.5)
                            .range(1.0..=100.0)
                            .fixed_decimals(1)
                            .suffix(":1"),
                    );
                    severity_combo(ui, (id_salt, "sev"), &mut rule.severity);
                });
            });
        });
        ui.indent((id_salt, "desc"), |ui| {
            ui.label(RichText::new(description).small().color(secondary));
        });
    });
}

fn flag_rule_row(ui: &mut Ui, id_salt: &str, title: &str, description: &str, rule: &mut FlagRule) {
    let secondary = secondary_text_color(ui.visuals().dark_mode);
    rule_card(ui, |ui| {
        ui.horizontal(|ui| {
            ui.checkbox(&mut rule.enabled, RichText::new(title).strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_enabled_ui(rule.enabled, |ui| {
                    severity_combo(ui, (id_salt, "sev"), &mut rule.severity);
                });
            });
        });
        ui.indent((id_salt, "desc"), |ui| {
            ui.label(RichText::new(description).small().color(secondary));
        });
    });
}

#[allow(clippy::too_many_arguments)]
fn opt_distance_rule_row(
    ui: &mut Ui,
    id_salt: &str,
    title: &str,
    description: &str,
    opt_rule: &mut Option<DistanceRule>,
    default_severity: DrcSeverity,
    default_value_nm: i64,
    unit: DisplayUnit,
) {
    if let Some(rule) = opt_rule.as_mut() {
        distance_rule_row(ui, id_salt, title, description, rule, unit);
        return;
    }

    // Render inactive state without mutating `None` unless the user checks the box,
    // so built-in presets with `None` stay unmodified on open.
    let secondary = secondary_text_color(ui.visuals().dark_mode);
    let mut enabled = false;
    let mut preview_nm = default_value_nm;
    let mut preview_sev = default_severity;
    rule_card(ui, |ui| {
        ui.horizontal(|ui| {
            if ui
                .checkbox(&mut enabled, RichText::new(title).strong())
                .changed()
                && enabled
            {
                *opt_rule = Some(DistanceRule {
                    enabled: true,
                    severity: default_severity,
                    value_nm: default_value_nm,
                });
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_enabled_ui(false, |ui| {
                    unit_drag_value(ui, &mut preview_nm, unit);
                    severity_combo(ui, (id_salt, "sev"), &mut preview_sev);
                });
            });
        });
        ui.indent((id_salt, "desc"), |ui| {
            ui.label(RichText::new(description).small().color(secondary));
        });
    });
}

#[allow(clippy::too_many_arguments)]
fn opt_copper_distance_rule_row(
    ui: &mut Ui,
    id_salt: &str,
    title: &str,
    description: &str,
    opt_rule: &mut Option<CopperDistanceRule>,
    default_severity: DrcSeverity,
    default_value_nm: i64,
    unit: DisplayUnit,
) {
    if let Some(rule) = opt_rule.as_mut() {
        copper_distance_rule_row(ui, id_salt, title, description, rule, unit);
        return;
    }

    let secondary = secondary_text_color(ui.visuals().dark_mode);
    let mut enabled = false;
    let mut preview_nm = default_value_nm;
    let mut preview_sev = default_severity;
    let mut separate_inner = false;
    rule_card(ui, |ui| {
        ui.horizontal(|ui| {
            if ui
                .checkbox(&mut enabled, RichText::new(title).strong())
                .changed()
                && enabled
            {
                *opt_rule = Some(CopperDistanceRule {
                    enabled: true,
                    severity: default_severity,
                    value_nm: default_value_nm,
                    inner_value_nm: None,
                });
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_enabled_ui(false, |ui| {
                    unit_drag_value(ui, &mut preview_nm, unit);
                    severity_combo(ui, (id_salt, "sev"), &mut preview_sev);
                });
            });
        });
        ui.indent((id_salt, "details"), |ui| {
            ui.label(RichText::new(description).small().color(secondary));
            ui.add_space(3.0);
            ui.add_enabled_ui(false, |ui| {
                ui.checkbox(&mut separate_inner, "Separate Inner Copper threshold");
            });
        });
    });
}

fn acid_trap_angle_rule_row(
    ui: &mut Ui,
    id_salt: &str,
    title: &str,
    description: &str,
    angle_deg: &mut Option<f64>,
) {
    let secondary = secondary_text_color(ui.visuals().dark_mode);
    rule_card(ui, |ui| {
        let mut enabled = angle_deg.is_some();
        ui.horizontal(|ui| {
            if ui
                .checkbox(&mut enabled, RichText::new(title).strong())
                .changed()
            {
                if enabled {
                    *angle_deg = Some(DEFAULT_ACID_TRAP_ANGLE_DEG);
                } else {
                    *angle_deg = None;
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_enabled_ui(enabled, |ui| {
                    if let Some(deg) = angle_deg.as_mut() {
                        ui.add(
                            egui::DragValue::new(deg)
                                .speed(1.0)
                                .range(5.0..=175.0)
                                .fixed_decimals(1)
                                .suffix("°"),
                        );
                    } else {
                        let mut preview_deg = DEFAULT_ACID_TRAP_ANGLE_DEG;
                        ui.add(
                            egui::DragValue::new(&mut preview_deg)
                                .speed(1.0)
                                .range(5.0..=175.0)
                                .fixed_decimals(1)
                                .suffix("°"),
                        );
                    }
                    let warn_col = if enabled {
                        severity_color(DrcSeverity::Warning, ui.visuals().dark_mode)
                    } else {
                        secondary
                    };
                    ui.label(
                        RichText::new(DrcSeverity::Warning.label())
                            .size(crate::widgets::FONT_SIZE_BODY)
                            .color(warn_col),
                    );
                });
            });
        });
        ui.indent((id_salt, "desc"), |ui| {
            ui.label(RichText::new(description).small().color(secondary));
        });
    });
}
