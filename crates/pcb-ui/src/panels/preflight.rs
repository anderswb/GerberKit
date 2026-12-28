//! CAM Intake Pre-Flight Audit UI: left sidebar panel, dismissible viewport banner,
//! status-bar pill, and expandable checklist.

use std::collections::{BTreeMap, HashSet};

use egui::{Color32, CornerRadius, Margin, RichText, Stroke};
use pcb_drc::{
    PreflightFinding, PreflightQuickAction, PreflightReport, PreflightRuleId, PreflightSeverity,
};
use pcb_ir::{Board, PhysicalNetId, PointNm};

use crate::config::UnitsConfig;
use crate::icons::{Icon, tinted_icon_button};
use crate::widgets::{
    paint_scroll_bottom_fade, primary_button, secondary_text_color, warning_amber,
};

/// Logical category grouping for `PF001`–`PF024` rules in the left Pre-Flight panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PreflightCategory {
    Outline,
    Registration,
    Stackup,
    DrillsAndApertures,
    Netlist,
}

impl PreflightCategory {
    pub const ALL: [Self; 5] = [
        Self::Outline,
        Self::Registration,
        Self::Stackup,
        Self::DrillsAndApertures,
        Self::Netlist,
    ];

    pub const fn from_rule(rule: PreflightRuleId) -> Self {
        match rule {
            PreflightRuleId::PF001MissingOutline
            | PreflightRuleId::PF002UnclosedOutline
            | PreflightRuleId::PF006NegativeCopperWithoutProfile
            | PreflightRuleId::PF024GuessedOutline => Self::Outline,
            PreflightRuleId::PF003DrillRegistrationMismatch
            | PreflightRuleId::PF004LayerExtentsOutsideProfile
            | PreflightRuleId::PF005SameCoordinatesMismatch => Self::Registration,
            PreflightRuleId::PF007MissingSolderMask
            | PreflightRuleId::PF008MissingDrillsOnMultilayer
            | PreflightRuleId::PF009TruncatedFile
            | PreflightRuleId::PF013DuplicateLayerRole
            | PreflightRuleId::PF014EmptyPhysicalLayer
            | PreflightRuleId::PF018UnclassifiedLayer
            | PreflightRuleId::PF019LegacyNegativeImagePolarity => Self::Stackup,
            PreflightRuleId::PF010ZeroSizePhysicalAperture
            | PreflightRuleId::PF011SelfIntersectingCutIn
            | PreflightRuleId::PF012PaintedPadsDetected
            | PreflightRuleId::PF015ImplicitDrillTools
            | PreflightRuleId::PF016ZeroDiameterDrillTool
            | PreflightRuleId::PF017InferredExcellonFormat => Self::DrillsAndApertures,
            PreflightRuleId::PF020MisalignedNetlist
            | PreflightRuleId::PF021NetlistOpen
            | PreflightRuleId::PF022NetlistShort
            | PreflightRuleId::PF023UnmatchedNetlistPad => Self::Netlist,
        }
    }

    pub const fn title(self) -> &'static str {
        match self {
            Self::Outline => "OUTLINE & PROFILE",
            Self::Registration => "REGISTRATION & EXTENTS",
            Self::Stackup => "STACKUP & LAYERS",
            Self::DrillsAndApertures => "DRILLS & APERTURES",
            Self::Netlist => "NETLIST",
        }
    }
}

/// Active filter and collapse state for the left `Pre-Flight` panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreflightFilterState {
    pub show_errors: bool,
    pub show_warnings: bool,
    pub show_info: bool,
    pub collapsed_categories: HashSet<PreflightCategory>,
    pub expanded_rules: HashSet<PreflightRuleId>,
}

impl Default for PreflightFilterState {
    fn default() -> Self {
        Self {
            show_errors: true,
            show_warnings: true,
            show_info: true,
            collapsed_categories: HashSet::new(),
            expanded_rules: HashSet::new(),
        }
    }
}

impl PreflightFilterState {
    pub(crate) fn matches(&self, finding: &PreflightFinding) -> bool {
        match finding.severity {
            PreflightSeverity::Error => self.show_errors,
            PreflightSeverity::Warning => self.show_warnings,
            PreflightSeverity::Info => self.show_info,
        }
    }
}

/// UI action emitted by the Pre-Flight panel or viewport banner.
#[derive(Debug, Clone)]
pub(crate) enum PreflightUiAction {
    RunAudit,
    SelectFinding(usize),
    Jump {
        location_nm: PointNm,
        affected_features: Vec<(usize, usize)>,
        layer_idx: Option<usize>,
        physical_nets: Vec<PhysicalNetId>,
    },
    OpenExcellonFormatOverride {
        layer_idx: usize,
    },
    FocusLayer {
        layer_idx: usize,
    },
    SoloLayer {
        layer_idx: usize,
    },
    OpenDefineOutline,
    ConfirmGuessedOutline,
    OpenDrawerOnPreFlight,
    DismissBanner,
}

fn severity_color(severity: PreflightSeverity, dark: bool) -> Color32 {
    match (severity, dark) {
        (PreflightSeverity::Error, true) => Color32::from_rgb(255, 115, 115),
        (PreflightSeverity::Error, false) => Color32::from_rgb(185, 28, 28),
        (PreflightSeverity::Warning, _) => warning_amber(dark),
        (PreflightSeverity::Info, true) => Color32::from_rgb(130, 198, 255),
        (PreflightSeverity::Info, false) => Color32::from_rgb(29, 78, 216),
    }
}

fn severity_pill_colors(severity: PreflightSeverity, dark: bool) -> (Color32, Color32, Color32) {
    match (severity, dark) {
        (PreflightSeverity::Error, true) => (
            Color32::from_rgb(82, 26, 30),
            Color32::from_rgb(175, 58, 66),
            Color32::from_rgb(255, 150, 150),
        ),
        (PreflightSeverity::Error, false) => (
            Color32::from_rgb(254, 226, 226),
            Color32::from_rgb(239, 68, 68),
            Color32::from_rgb(153, 27, 27),
        ),
        (PreflightSeverity::Warning, true) => (
            Color32::from_rgb(78, 56, 18),
            Color32::from_rgb(180, 132, 36),
            Color32::from_rgb(255, 214, 110),
        ),
        (PreflightSeverity::Warning, false) => (
            Color32::from_rgb(254, 243, 199),
            Color32::from_rgb(217, 119, 6),
            Color32::from_rgb(146, 64, 14),
        ),
        (PreflightSeverity::Info, true) => (
            Color32::from_rgb(24, 52, 86),
            Color32::from_rgb(66, 126, 196),
            Color32::from_rgb(152, 210, 255),
        ),
        (PreflightSeverity::Info, false) => (
            Color32::from_rgb(219, 234, 254),
            Color32::from_rgb(59, 130, 246),
            Color32::from_rgb(30, 64, 175),
        ),
    }
}

fn severity_dot_color(severity: PreflightSeverity, dark: bool) -> Color32 {
    match (severity, dark) {
        (PreflightSeverity::Error, true) => Color32::from_rgb(245, 105, 105),
        (PreflightSeverity::Error, false) => Color32::from_rgb(210, 45, 45),
        (PreflightSeverity::Warning, true) => Color32::from_rgb(245, 190, 75),
        (PreflightSeverity::Warning, false) => Color32::from_rgb(190, 110, 15),
        (PreflightSeverity::Info, true) => Color32::from_rgb(115, 185, 250),
        (PreflightSeverity::Info, false) => Color32::from_rgb(37, 99, 235),
    }
}

fn severity_pill_label(severity: PreflightSeverity) -> &'static str {
    match severity {
        PreflightSeverity::Error => "ERR",
        PreflightSeverity::Warning => "WARN",
        PreflightSeverity::Info => "INFO",
    }
}

/// Strip a redundant trailing ` (<file>)` or ` (<basename>)` from a finding title when
/// the filename is already displayed separately.
fn clean_finding_title(finding: &PreflightFinding) -> &str {
    let title = finding.title.as_str();
    let Some(file) = finding.file.as_deref() else {
        return title;
    };
    let basename = file.rsplit(['/', '\\']).next().unwrap_or(file);
    for candidate in [file, basename] {
        let suffix = format!(" ({candidate})");
        if let Some(stripped) = title.strip_suffix(&suffix) {
            return stripped;
        }
    }
    title
}

fn short_filename(file: &str) -> &str {
    file.rsplit(['/', '\\']).next().unwrap_or(file)
}

/// Resolve the compact inline button `(label, tooltip, action)` for a finding row.
fn inline_quick_action(
    finding: &PreflightFinding,
    solo_layer: Option<usize>,
) -> Option<(&'static str, &'static str, PreflightUiAction)> {
    if let Some(qa) = &finding.quick_action {
        return match qa {
            PreflightQuickAction::OpenExcellonFormatOverride { layer_idx } => Some((
                "Fix…",
                "Open docked Drill Format editor to adjust units/digits and re-check in place",
                PreflightUiAction::OpenExcellonFormatOverride {
                    layer_idx: *layer_idx,
                },
            )),
            PreflightQuickAction::FocusLayer { layer_idx } => Some((
                "Focus",
                "Open Layers panel and focus this layer",
                PreflightUiAction::FocusLayer {
                    layer_idx: *layer_idx,
                },
            )),
            PreflightQuickAction::OpenDefineOutline => Some((
                if finding.rule_id == PreflightRuleId::PF024GuessedOutline {
                    "Edit…"
                } else {
                    "Outline…"
                },
                "Open the interactive Define Board Outline tool",
                PreflightUiAction::OpenDefineOutline,
            )),
            PreflightQuickAction::ConfirmGuessedOutline => Some((
                "Confirm",
                "Accept the guessed board outline as confirmed",
                PreflightUiAction::ConfirmGuessedOutline,
            )),
        };
    }
    finding.layer_idx.map(|layer_idx| {
        let is_solo = solo_layer == Some(layer_idx);
        (
            if is_solo { "Unsolo" } else { "Solo" },
            "Toggle solo visibility for this finding's layer",
            PreflightUiAction::SoloLayer { layer_idx },
        )
    })
}

/// Slim dismissible banner shown at the top of the workspace when Pre-Flight has errors or warnings.
/// Returns `(action, is_hovered)` so the caller can pause the 6-second auto-collapse timer while hovered.
pub(crate) fn show_preflight_banner(
    ui: &mut egui::Ui,
    report: &PreflightReport,
) -> (Option<PreflightUiAction>, bool) {
    let mut action = None;
    let dark = ui.visuals().dark_mode;
    let (errors, warnings, _infos) = report.counts();
    let has_errors = errors > 0;

    let (bg, border, accent) = match (has_errors, dark) {
        (true, true) => (
            Color32::from_rgb(72, 24, 28),
            Color32::from_rgb(185, 60, 68),
            Color32::from_rgb(255, 130, 130),
        ),
        (true, false) => (
            Color32::from_rgb(254, 226, 226),
            Color32::from_rgb(220, 38, 38),
            Color32::from_rgb(153, 27, 27),
        ),
        (false, true) => (
            Color32::from_rgb(72, 52, 18),
            Color32::from_rgb(190, 140, 40),
            Color32::from_rgb(255, 210, 100),
        ),
        (false, false) => (
            Color32::from_rgb(254, 243, 199),
            Color32::from_rgb(217, 119, 6),
            Color32::from_rgb(146, 64, 14),
        ),
    };

    let mut counts = Vec::new();
    if errors > 0 {
        counts.push(if errors == 1 {
            "1 Error".to_owned()
        } else {
            format!("{errors} Errors")
        });
    }
    if warnings > 0 {
        counts.push(if warnings == 1 {
            "1 Warning".to_owned()
        } else {
            format!("{warnings} Warnings")
        });
    }
    let highlights: Vec<&str> = report
        .findings
        .iter()
        .filter(|f| f.severity != PreflightSeverity::Info)
        .take(2)
        .map(|f| f.title.as_str())
        .collect();

    let frame_resp = egui::Frame::NONE
        .fill(bg)
        .stroke(Stroke::new(1.0, border))
        .corner_radius(3.0)
        .inner_margin(Margin::symmetric(8, 4))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.colored_label(
                    accent,
                    RichText::new(format!("Pre-Flight: {}", counts.join(", "))).strong(),
                );
                if !highlights.is_empty() {
                    ui.colored_label(
                        ui.visuals().strong_text_color(),
                        format!("— {}", highlights.join(" · ")),
                    );
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if tinted_icon_button(
                        ui,
                        Icon::X,
                        12.0,
                        ui.visuals().strong_text_color(),
                        false,
                    )
                    .on_hover_text("Dismiss banner for this board load")
                    .clicked()
                    {
                        action = Some(PreflightUiAction::DismissBanner);
                    }
                    if ui
                        .small_button("Review")
                        .on_hover_text("Open Pre-Flight Audit panel")
                        .clicked()
                    {
                        action = Some(PreflightUiAction::OpenDrawerOnPreFlight);
                    }
                });
            });
        });

    let hovered = ui.rect_contains_pointer(frame_resp.response.rect);
    (action, hovered)
}

/// Compact clickable status-bar pill (`Pre-Flight: OK`, `Pre-Flight: OK · 1I`, or `Pre-Flight: 1E 2W`).
pub(crate) fn show_preflight_status_pill(
    ui: &mut egui::Ui,
    report: &PreflightReport,
    active: bool,
    netlist_progress: Option<&str>,
) -> egui::Response {
    let dark = ui.visuals().dark_mode;
    let (errors, warnings, infos) = report.counts();
    let (mut label, color) = if errors == 0 && warnings == 0 {
        if infos > 0 {
            (
                format!("Pre-Flight: OK · {infos}I"),
                severity_color(PreflightSeverity::Info, dark),
            )
        } else {
            (
                "Pre-Flight: OK".to_owned(),
                if dark {
                    Color32::from_rgb(100, 220, 140)
                } else {
                    Color32::from_rgb(21, 128, 61)
                },
            )
        }
    } else {
        let mut parts = Vec::new();
        if errors > 0 {
            parts.push(format!("{errors}E"));
        }
        if warnings > 0 {
            parts.push(format!("{warnings}W"));
        }
        if infos > 0 {
            parts.push(format!("{infos}I"));
        }
        let col = if errors > 0 {
            severity_color(PreflightSeverity::Error, dark)
        } else {
            severity_color(PreflightSeverity::Warning, dark)
        };
        (format!("Pre-Flight: {}", parts.join(" ")), col)
    };

    if let Some(progress) = netlist_progress {
        label = format!("{label} · {progress}");
    }

    let text_color = if active {
        ui.visuals().selection.stroke.color
    } else {
        color
    };

    ui.add(egui::Button::selectable(
        active,
        RichText::new(label).color(text_color).size(11.5).strong(),
    ))
    .on_hover_text("Toggle Pre-Flight Audit panel")
}

/// Compact expandable pass/fail checklist of all `PF001`–`PF024` checks (`CAM-03`).
fn show_preflight_checks_checklist(
    ui: &mut egui::Ui,
    report: &PreflightReport,
    board: Option<&Board>,
) {
    let dark = ui.visuals().dark_mode;
    let pass_col = if dark {
        Color32::from_rgb(120, 225, 145)
    } else {
        Color32::from_rgb(22, 125, 55)
    };
    let skipped_col = secondary_text_color(dark);
    let panel_bg = ui.visuals().faint_bg_color;

    let single_file = board.is_some_and(|b| b.layers.len() <= 1);
    let has_netlist = board.is_some_and(|b| b.netlist.is_some());
    let has_drills = board.is_some_and(|b| {
        b.layers
            .iter()
            .any(|l| matches!(l.role, pcb_ir::LayerRole::Drill { .. }))
    });
    let has_profile = board.is_some_and(|b| b.profile.is_some());

    egui::Frame::NONE
        .fill(panel_bg)
        .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::symmetric(6, 5))
        .show(ui, |ui| {
            let scroll_out = egui::ScrollArea::vertical()
                .id_salt(egui::IdSalt::new("preflight_checklist_scroll"))
                .max_height(150.0)
                .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
                .show(ui, |ui| {
                    egui::Grid::new("preflight_checklist_grid")
                        .num_columns(3)
                        .spacing([6.0, 2.5])
                        .striped(true)
                        .show(ui, |ui| {
                            for rule in PreflightRuleId::ALL {
                                let matching: Vec<&PreflightFinding> = report
                                    .findings
                                    .iter()
                                    .filter(|f| f.rule_id == rule)
                                    .collect();
                                let is_skipped = matching.is_empty()
                                    && match rule {
                                        PreflightRuleId::PF020MisalignedNetlist => !has_netlist,
                                        PreflightRuleId::PF001MissingOutline
                                        | PreflightRuleId::PF007MissingSolderMask
                                        | PreflightRuleId::PF008MissingDrillsOnMultilayer
                                        | PreflightRuleId::PF018UnclassifiedLayer => single_file,
                                        PreflightRuleId::PF003DrillRegistrationMismatch
                                        | PreflightRuleId::PF015ImplicitDrillTools
                                        | PreflightRuleId::PF016ZeroDiameterDrillTool
                                        | PreflightRuleId::PF017InferredExcellonFormat => {
                                            !has_drills
                                        }
                                        PreflightRuleId::PF004LayerExtentsOutsideProfile => {
                                            !has_profile
                                        }
                                        _ => false,
                                    };
                                let (status_text, status_col) = if let Some(worst) =
                                    matching.iter().map(|f| f.severity).min()
                                {
                                    (
                                        format!(
                                            "{} ({})",
                                            severity_pill_label(worst),
                                            matching.len()
                                        ),
                                        severity_color(worst, dark),
                                    )
                                } else if is_skipped {
                                    ("SKIP".to_owned(), skipped_col)
                                } else {
                                    ("PASS".to_owned(), pass_col)
                                };
                                ui.label(
                                    RichText::new(rule.code())
                                        .monospace()
                                        .size(10.5)
                                        .color(skipped_col),
                                );
                                ui.colored_label(
                                    status_col,
                                    RichText::new(status_text).strong().size(10.0),
                                );
                                ui.add(
                                    egui::Label::new(RichText::new(rule.check_name()).size(10.5))
                                        .truncate(),
                                )
                                .on_hover_text(format!(
                                    "{} · {}",
                                    rule.code(),
                                    rule.check_name()
                                ));
                                ui.end_row();
                            }
                        });
                });
            paint_scroll_bottom_fade(ui, &scroll_out, panel_bg);
        });
}

/// Render the left-docked `Pre-Flight` sidebar panel with collapsible category and rule-type groups.
#[allow(clippy::too_many_arguments)]
pub(crate) fn show_preflight_panel(
    ui: &mut egui::Ui,
    board: Option<&Board>,
    report: Option<&PreflightReport>,
    running: bool,
    filter: &mut PreflightFilterState,
    selected_idx: Option<usize>,
    solo_layer: Option<usize>,
    show_checklist: &mut bool,
    units: &UnitsConfig,
) -> Option<PreflightUiAction> {
    let mut action = None;
    let dark = ui.visuals().dark_mode;
    let has_board = board.is_some();
    let sec_col = secondary_text_color(dark);

    // Top title row: "Pre-Flight" + right-aligned compact checklist toggle
    ui.horizontal(|ui| {
        ui.strong("Pre-Flight");
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let chk_label = if *show_checklist {
                "Checklist [-]"
            } else {
                "Checklist [+]"
            };
            if ui
                .add_enabled(
                    report.is_some(),
                    egui::Button::selectable(*show_checklist, RichText::new(chk_label).size(11.0)),
                )
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text(format!(
                    "Toggle pass/fail checklist for all {} Pre-Flight checks",
                    PreflightRuleId::ALL.len(),
                ))
                .clicked()
            {
                *show_checklist = !*show_checklist;
            }
        });
    });

    // Action bar: Run Audit button (or running indicator)
    ui.add_space(4.0);
    if running {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(
                RichText::new("Running Pre-Flight audit…")
                    .size(11.5)
                    .color(sec_col),
            );
        });
    } else {
        ui.horizontal(|ui| {
            if ui
                .add_enabled_ui(has_board, |ui| primary_button(ui, "Run Audit"))
                .inner
                .on_hover_text("Run CAM Intake Pre-Flight Audit")
                .clicked()
            {
                action = Some(PreflightUiAction::RunAudit);
            }
            if let Some(rep) = report {
                ui.add_space(4.0);
                ui.add(
                    egui::Label::new(
                        RichText::new(format!("{} checks", rep.checks_run))
                            .size(11.0)
                            .color(sec_col),
                    )
                    .truncate(),
                );
            }
        });
    }
    ui.separator();

    // Empty state (no report yet)
    let Some(rep) = report else {
        if !running {
            ui.add_space(16.0);
            ui.label(
                RichText::new(
                    "Run Audit to check board outline, drill registration, stackup completeness, and netlist alignment.",
                )
                .size(12.0)
                .color(sec_col),
            );
        }
        return action;
    };

    // Expandable PF001–PF024 checklist
    if *show_checklist {
        show_preflight_checks_checklist(ui, rep, board);
        ui.add_space(4.0);
    }

    // Zero findings pass state
    if rep.findings.is_empty() {
        let ok_col = if dark {
            Color32::from_rgb(120, 225, 145)
        } else {
            Color32::from_rgb(22, 125, 55)
        };
        ui.add_space(18.0);
        ui.vertical_centered(|ui| {
            ui.label(
                RichText::new("All Pre-Flight checks passed")
                    .strong()
                    .color(ok_col),
            );
            ui.add_space(4.0);
            ui.label(
                RichText::new(format!("{} checks run", rep.checks_run))
                    .size(11.5)
                    .color(sec_col),
            );
        });
        return action;
    }

    // Severity filter chips (semantic pill styling in both Dark & Light themes)
    let (err_count, warn_count, info_count) = rep.counts();
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(4.0, 4.0);
        let draw_filter_chip = |ui: &mut egui::Ui,
                                active: bool,
                                label: String,
                                colors: (Color32, Color32, Color32),
                                tip: &str|
         -> bool {
            let (fill, stroke, txt_col) = if active {
                (colors.0, Stroke::new(1.0, colors.1), colors.2)
            } else {
                (
                    Color32::TRANSPARENT,
                    ui.visuals().widgets.noninteractive.bg_stroke,
                    sec_col,
                )
            };
            ui.add(
                egui::Button::new(RichText::new(label).size(11.0).color(txt_col))
                    .fill(fill)
                    .stroke(stroke)
                    .corner_radius(CornerRadius::same(4)),
            )
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(tip)
            .clicked()
        };

        if draw_filter_chip(
            ui,
            filter.show_errors,
            format!("Err {err_count}"),
            severity_pill_colors(PreflightSeverity::Error, dark),
            "Toggle Error findings",
        ) {
            filter.show_errors = !filter.show_errors;
        }
        if draw_filter_chip(
            ui,
            filter.show_warnings,
            format!("Warn {warn_count}"),
            severity_pill_colors(PreflightSeverity::Warning, dark),
            "Toggle Warning findings",
        ) {
            filter.show_warnings = !filter.show_warnings;
        }
        if draw_filter_chip(
            ui,
            filter.show_info,
            format!("Info {info_count}"),
            severity_pill_colors(PreflightSeverity::Info, dark),
            "Toggle Info findings",
        ) {
            filter.show_info = !filter.show_info;
        }
    });

    // Group filtered findings by Category -> RuleId, preserving original index
    type RuleFindingMap<'a> = BTreeMap<PreflightRuleId, Vec<(usize, &'a PreflightFinding)>>;
    let mut grouped: Vec<(PreflightCategory, RuleFindingMap<'_>)> = Vec::new();
    let mut total_visible = 0usize;
    let mut all_present_cats: Vec<PreflightCategory> = Vec::new();
    let mut all_present_rules: Vec<PreflightRuleId> = Vec::new();

    for cat in PreflightCategory::ALL {
        let mut by_rule: RuleFindingMap<'_> = BTreeMap::new();
        for (orig_idx, f) in rep.findings.iter().enumerate() {
            if PreflightCategory::from_rule(f.rule_id) == cat && filter.matches(f) {
                by_rule.entry(f.rule_id).or_default().push((orig_idx, f));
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
            .size(10.5)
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
                .add(egui::Button::new(RichText::new(toggle_txt).size(10.5)).frame(false))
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
                RichText::new("No findings match the active filters.")
                    .size(11.5)
                    .color(sec_col),
            );
        });
        return action;
    }

    let panel_bg = ui.visuals().panel_fill;
    let header_col = ui.visuals().text_color().gamma_multiply(0.84);
    let scroll_out = egui::ScrollArea::vertical()
        .id_salt(egui::IdSalt::new("preflight_left_panel_scroll"))
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
        .show(ui, |ui| {
            for (cat_idx, (cat, by_rule)) in grouped.into_iter().enumerate() {
                if cat_idx > 0 {
                    ui.add_space(6.0);
                }
                let cat_count: usize = by_rule.values().map(Vec::len).sum();
                let cat_collapsed = filter.collapsed_categories.contains(&cat);
                if show_category_header(ui, cat, cat_count, cat_collapsed, header_col, sec_col) {
                    if cat_collapsed {
                        filter.collapsed_categories.remove(&cat);
                    } else {
                        filter.collapsed_categories.insert(cat);
                    }
                }
                if cat_collapsed {
                    continue;
                }

                for (rule_id, items) in by_rule {
                    let rule_expanded = filter.expanded_rules.contains(&rule_id);
                    let group_dot_col = items
                        .iter()
                        .map(|(_, f)| f.severity)
                        .min()
                        .map_or(sec_col, |sev| severity_dot_color(sev, dark));
                    if show_rule_group_header(
                        ui,
                        rule_id,
                        items.len(),
                        rule_expanded,
                        group_dot_col,
                        sec_col,
                    ) {
                        if rule_expanded {
                            filter.expanded_rules.remove(&rule_id);
                        } else {
                            filter.expanded_rules.insert(rule_id);
                        }
                    }
                    if !rule_expanded {
                        continue;
                    }

                    for (orig_idx, finding) in items {
                        if let Some(act) = show_finding_row(
                            ui,
                            orig_idx,
                            finding,
                            selected_idx == Some(orig_idx),
                            board,
                            solo_layer,
                            units,
                            dark,
                            sec_col,
                        ) {
                            action = Some(act);
                        }
                    }
                }
            }
        });
    paint_scroll_bottom_fade(ui, &scroll_out, panel_bg);

    action
}

fn show_category_header(
    ui: &mut egui::Ui,
    cat: PreflightCategory,
    count: usize,
    collapsed: bool,
    header_col: Color32,
    sec_col: Color32,
) -> bool {
    let mut toggle = false;
    ui.horizontal(|ui| {
        let chev = if collapsed {
            Icon::ChevronRight
        } else {
            Icon::ChevronDown
        };
        toggle |= tinted_icon_button(ui, chev, 12.0, header_col, false)
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(if collapsed {
                "Expand category"
            } else {
                "Collapse category"
            })
            .clicked();
        let title_resp = ui
            .add(
                egui::Label::new(
                    RichText::new(cat.title())
                        .size(11.0)
                        .strong()
                        .color(header_col),
                )
                .sense(egui::Sense::click()),
            )
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        toggle |= title_resp.clicked();
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(
                RichText::new(format!("({count})"))
                    .size(10.5)
                    .color(sec_col),
            );
        });
    });
    toggle
}

fn show_rule_group_header(
    ui: &mut egui::Ui,
    rule_id: PreflightRuleId,
    count: usize,
    expanded: bool,
    dot_col: Color32,
    sec_col: Color32,
) -> bool {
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
        let chev = if expanded {
            Icon::ChevronDown
        } else {
            Icon::ChevronRight
        };
        let chev_rect = egui::Rect::from_center_size(
            egui::pos2(child.cursor().left() + 6.0, hdr_rect.center().y),
            egui::vec2(11.0, 11.0),
        );
        chev.image(11.0, sec_col).paint_at(&child, chev_rect);
        child.add_space(14.0);

        let dot_center = egui::pos2(child.cursor().left() + 4.0, hdr_rect.center().y);
        child.painter().circle_filled(dot_center, 3.5, dot_col);
        child.add_space(10.0);

        let label_w = (child.available_width() - 36.0).max(40.0);
        child.allocate_ui_with_layout(
            egui::vec2(label_w, 18.0),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.add(
                    egui::Label::new(
                        RichText::new(rule_id.check_name())
                            .size(11.5)
                            .strong()
                            .color(ui.visuals().strong_text_color()),
                    )
                    .truncate(),
                );
            },
        );
        child.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add_space(4.0);
            ui.label(
                RichText::new(format!("{count}"))
                    .size(10.5)
                    .strong()
                    .color(sec_col),
            );
        });
    }
    hdr_resp
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(format!("{} · {}", rule_id.code(), rule_id.check_name()))
        .clicked()
}

#[allow(clippy::too_many_arguments)]
fn show_finding_row(
    ui: &mut egui::Ui,
    orig_idx: usize,
    f: &PreflightFinding,
    is_selected: bool,
    board: Option<&Board>,
    solo_layer: Option<usize>,
    units: &UnitsConfig,
    dark: bool,
    sec_col: Color32,
) -> Option<PreflightUiAction> {
    let mut action = None;
    let has_board = board.is_some();
    let title = clean_finding_title(f);
    let meta_str = f
        .file
        .as_deref()
        .map(|p| short_filename(p).to_owned())
        .or_else(|| {
            f.layer_idx
                .and_then(|li| board.and_then(|b| b.layers.get(li)))
                .map(|l| l.name.clone())
        })
        .or_else(|| f.location_nm.map(|loc| units.format_xy(loc)))
        .unwrap_or_else(|| f.rule_id.code().to_owned());
    let quick = if has_board {
        inline_quick_action(f, solo_layer)
    } else {
        None
    };

    let indent = 22.0;
    let item_w = (ui.available_width() - indent).max(120.0);
    let (full_rect, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 36.0), egui::Sense::hover());
    let item_rect = egui::Rect::from_min_size(
        egui::pos2(full_rect.left() + indent, full_rect.top()),
        egui::vec2(item_w, full_rect.height()),
    );
    let btn_w = 54.0;
    let btn_h = 16.0;
    let btn_rect = egui::Rect::from_min_size(
        egui::pos2(
            item_rect.right() - btn_w - 4.0,
            item_rect.bottom() - btn_h - 2.0,
        ),
        egui::vec2(btn_w, btn_h),
    );
    let row_resp = ui.interact(
        item_rect,
        ui.scope_id().with(("pf_left_row", orig_idx)),
        egui::Sense::click(),
    );
    let mut quick_clicked: Option<PreflightUiAction> = None;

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
        } else if row_resp.hovered() {
            ui.painter().rect_filled(
                item_rect,
                CornerRadius::same(4),
                ui.visuals().widgets.hovered.weak_bg_fill,
            );
        }

        // Line 1: Clean finding title (left) + rule code (right)
        let line1_rect = egui::Rect::from_min_size(
            egui::pos2(item_rect.left() + 7.0, item_rect.top() + 2.0),
            egui::vec2((item_rect.width() - 12.0).max(40.0), 16.0),
        );
        let mut line1 = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(line1_rect)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        line1.allocate_ui_with_layout(
            egui::vec2((line1_rect.width() - 42.0).max(40.0), 16.0),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.add(
                    egui::Label::new(
                        RichText::new(title)
                            .size(11.0)
                            .color(ui.visuals().strong_text_color()),
                    )
                    .truncate(),
                );
            },
        );
        line1.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(
                RichText::new(f.rule_id.code())
                    .monospace()
                    .size(10.0)
                    .color(severity_color(f.severity, dark)),
            );
        });

        // Line 2: File / layer / location metadata (left) + inline quick action (right)
        let right_pad = if quick.is_some() { btn_w + 14.0 } else { 12.0 };
        let line2_rect = egui::Rect::from_min_size(
            egui::pos2(item_rect.left() + 7.0, item_rect.top() + 18.0),
            egui::vec2((item_rect.width() - right_pad).max(40.0), 16.0),
        );
        let mut line2 = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(line2_rect)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        line2.add(
            egui::Label::new(
                RichText::new(&meta_str)
                    .monospace()
                    .size(10.0)
                    .color(sec_col),
            )
            .truncate(),
        );

        if let Some((btn_label, btn_tip, btn_act)) = quick {
            let mut btn_ui = ui.new_child(egui::UiBuilder::new().max_rect(btn_rect).layout(
                egui::Layout::centered_and_justified(egui::Direction::LeftToRight),
            ));
            if btn_ui
                .add(
                    egui::Button::new(RichText::new(btn_label).size(9.5))
                        .min_size(egui::vec2(btn_w, btn_h)),
                )
                .on_hover_text(btn_tip)
                .clicked()
            {
                quick_clicked = Some(btn_act);
            }
        }
    }

    row_resp.context_menu(|ui| {
        if let Some(act) = show_finding_context_menu(ui, orig_idx, f, has_board, solo_layer) {
            action = Some(act);
        }
    });

    let mut hover_tip = format!("{} · {}\n{}", f.rule_id.code(), title, f.plain_summary());
    if let Some(file) = f.file.as_deref() {
        hover_tip.push_str(&format!("\nFile: {}", short_filename(file)));
    }
    if let Some(loc) = f.location_nm {
        hover_tip.push_str(&format!("\nLocation: {}", units.format_xy(loc)));
    }

    if let Some(qa) = quick_clicked {
        action = Some(qa);
    } else if row_resp
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(hover_tip)
        .clicked()
    {
        action = Some(PreflightUiAction::SelectFinding(orig_idx));
    }
    action
}

fn show_finding_context_menu(
    ui: &mut egui::Ui,
    orig_idx: usize,
    f: &PreflightFinding,
    has_board: bool,
    solo_layer: Option<usize>,
) -> Option<PreflightUiAction> {
    let inspect_lbl = if f.location_nm.is_some() {
        "Inspect & Jump to Finding"
    } else {
        "Inspect Finding"
    };
    if ui.button(inspect_lbl).clicked() {
        ui.close();
        return Some(PreflightUiAction::SelectFinding(orig_idx));
    }
    if !has_board {
        return None;
    }
    if let Some(qa) = &f.quick_action {
        match qa {
            PreflightQuickAction::OpenExcellonFormatOverride { layer_idx } => {
                if ui.button("Fix Drill Units & Format…").clicked() {
                    ui.close();
                    return Some(PreflightUiAction::OpenExcellonFormatOverride {
                        layer_idx: *layer_idx,
                    });
                }
            }
            PreflightQuickAction::FocusLayer { layer_idx } => {
                if ui.button("Focus Layer").clicked() {
                    ui.close();
                    return Some(PreflightUiAction::FocusLayer {
                        layer_idx: *layer_idx,
                    });
                }
            }
            PreflightQuickAction::OpenDefineOutline => {
                let lbl = if f.rule_id == PreflightRuleId::PF024GuessedOutline {
                    "Edit Outline…"
                } else {
                    "Define Board Outline…"
                };
                if ui.button(lbl).clicked() {
                    ui.close();
                    return Some(PreflightUiAction::OpenDefineOutline);
                }
                if f.rule_id == PreflightRuleId::PF024GuessedOutline
                    && ui.button("Confirm Outline").clicked()
                {
                    ui.close();
                    return Some(PreflightUiAction::ConfirmGuessedOutline);
                }
            }
            PreflightQuickAction::ConfirmGuessedOutline => {
                if ui.button("Confirm Outline").clicked() {
                    ui.close();
                    return Some(PreflightUiAction::ConfirmGuessedOutline);
                }
            }
        }
    }
    if let Some(layer_idx) = f.layer_idx {
        let solo_lbl = if solo_layer == Some(layer_idx) {
            "Exit Solo Layer"
        } else {
            "Solo Layer"
        };
        if ui.button(solo_lbl).clicked() {
            ui.close();
            return Some(PreflightUiAction::SoloLayer { layer_idx });
        }
    }
    if let Some(loc) = f.location_nm
        && ui.button("Jump to Location").clicked()
    {
        ui.close();
        return Some(PreflightUiAction::Jump {
            location_nm: loc,
            affected_features: f.affected_features.clone(),
            layer_idx: f.layer_idx,
            physical_nets: f.physical_nets.clone(),
        });
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_preflight_rule_maps_to_a_category() {
        for rule in PreflightRuleId::ALL {
            let cat = PreflightCategory::from_rule(rule);
            assert!(PreflightCategory::ALL.contains(&cat));
            assert!(!cat.title().is_empty());
        }
    }

    #[test]
    fn filter_state_defaults_and_severity_matching() {
        let mut filter = PreflightFilterState::default();
        assert!(filter.collapsed_categories.is_empty());
        assert!(filter.expanded_rules.is_empty());

        let err = PreflightFinding {
            rule_id: PreflightRuleId::PF003DrillRegistrationMismatch,
            severity: PreflightSeverity::Error,
            title: "Drill mismatch".into(),
            detail: String::new(),
            layer_idx: Some(0),
            file: None,
            location_nm: None,
            affected_features: Vec::new(),
            physical_nets: Vec::new(),
            quick_action: None,
        };
        assert!(filter.matches(&err));
        filter.show_errors = false;
        assert!(!filter.matches(&err));
    }
}
