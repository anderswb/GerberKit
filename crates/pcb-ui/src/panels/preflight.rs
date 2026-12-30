//! CAM Intake Pre-Flight Audit UI: left sidebar panel, dismissible viewport banner,
//! status-bar pill, and expandable checklist.

use std::collections::{BTreeMap, HashSet};

use egui::{Color32, CornerRadius, Margin, RichText};
use pcb_drc::{
    PreflightFinding, PreflightQuickAction, PreflightReport, PreflightRuleId, PreflightSeverity,
};
use pcb_ir::{Board, PhysicalNetId, PointNm};

use crate::config::UnitsConfig;
use crate::icons::{Icon, tinted_icon_button};
use crate::widgets::{
    FONT_SIZE_BODY, FONT_SIZE_HEADER, FONT_SIZE_META, filter_chip, paint_scroll_bottom_fade,
    primary_button, secondary_text_color, text_eyebrow, warning_amber,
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
    AutoAlignDrillLayer {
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

fn short_filename(file: &str) -> &str {
    file.rsplit(['/', '\\']).next().unwrap_or(file)
}

/// Derive `(primary_line, secondary_line)` for a Pre-Flight child row under its parent rule group.
///
/// When `finding.title` duplicates the parent rule group (e.g. `"Layer extends outside board
/// profile (top.gtl)"` under `PF004`), promote the distinguishing layer/filename to the primary
/// line and put location or concise detail on the secondary line instead of repeating the same
/// sentence on every row.
fn finding_row_lines(
    f: &PreflightFinding,
    board: Option<&Board>,
    units: &UnitsConfig,
) -> (String, Option<String>) {
    let layer_name = f
        .layer_idx
        .and_then(|li| board.and_then(|b| b.layers.get(li)))
        .map(|l| l.name.as_str());
    let file_short = f.file.as_deref().map(short_filename);
    let loc_str = f.location_nm.map(|loc| units.format_xy(loc));

    // Check if `f.title` is a generic `"<Rule sentence> (<file_or_layer>)"` template
    let mut duplicates_parent = false;
    for candidate in [f.file.as_deref(), file_short, layer_name]
        .into_iter()
        .flatten()
    {
        let suffix = format!(" ({candidate})");
        if f.title.ends_with(&suffix) {
            duplicates_parent = true;
            break;
        }
    }
    if !duplicates_parent && f.title.eq_ignore_ascii_case(f.rule_id.check_name()) {
        duplicates_parent = true;
    }

    if duplicates_parent {
        if let Some(primary) = layer_name.or(file_short) {
            let secondary = loc_str
                .or_else(|| {
                    file_short
                        .filter(|fs| !fs.eq_ignore_ascii_case(primary))
                        .map(str::to_owned)
                })
                .or_else(|| {
                    (!f.detail.is_empty() && f.detail != f.plain_summary())
                        .then(|| f.detail.clone())
                });
            return (primary.to_owned(), secondary);
        }
        if let Some(loc) = loc_str {
            return (loc, None);
        }
    }

    let secondary = file_short
        .map(str::to_owned)
        .or_else(|| layer_name.map(str::to_owned))
        .or(loc_str);
    (f.title.clone(), secondary)
}

/// Slim dismissible banner shown at the top of the workspace when Pre-Flight has blocking errors.
/// Returns `(action, is_hovered)` so the caller can pause the 6-second auto-collapse timer while hovered.
pub(crate) fn show_preflight_banner(
    ui: &mut egui::Ui,
    report: &PreflightReport,
) -> (Option<PreflightUiAction>, bool) {
    let mut action = None;
    let dark = ui.visuals().dark_mode;
    let (errors, warnings, _infos) = report.counts();
    if errors == 0 {
        return (None, false);
    }

    let bg = if dark {
        Color32::from_rgb(38, 30, 32)
    } else {
        Color32::from_rgb(252, 246, 246)
    };
    let border = ui.visuals().widgets.noninteractive.bg_stroke;
    let accent_bar = if dark {
        Color32::from_rgb(225, 85, 90)
    } else {
        Color32::from_rgb(200, 38, 38)
    };
    let accent_text = severity_color(PreflightSeverity::Error, dark);

    let mut counts = Vec::new();
    counts.push(if errors == 1 {
        "1 Error".to_owned()
    } else {
        format!("{errors} Errors")
    });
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
        .filter(|f| f.severity == PreflightSeverity::Error)
        .take(2)
        .map(|f| f.title.as_str())
        .collect();

    let frame_resp = egui::Frame::NONE
        .fill(bg)
        .stroke(border)
        .corner_radius(3.0)
        .inner_margin(Margin {
            left: 11,
            right: 8,
            top: 4,
            bottom: 4,
        })
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.colored_label(
                    accent_text,
                    RichText::new(format!("Pre-Flight: {}", counts.join(", "))).strong(),
                );
                if !highlights.is_empty() {
                    ui.colored_label(
                        ui.visuals().text_color(),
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

    let rect = frame_resp.response.rect;
    let bar_rect = egui::Rect::from_min_max(
        egui::pos2(rect.left() + 1.0, rect.top() + 1.0),
        egui::pos2(rect.left() + 4.0, rect.bottom() - 1.0),
    );
    ui.painter()
        .rect_filled(bar_rect, CornerRadius::same(1), accent_bar);

    let hovered = ui.rect_contains_pointer(rect);
    (action, hovered)
}

/// Compact clickable status-bar indicator (`Pre-Flight: OK`, `Pre-Flight: 1E 2W`):
/// flat text + small painted severity dot with subtle neutral hover/active tint (no solid accent pill).
pub(crate) fn show_preflight_status_pill(
    ui: &mut egui::Ui,
    report: &PreflightReport,
    active: bool,
    netlist_progress: Option<&str>,
) -> egui::Response {
    let dark = ui.visuals().dark_mode;
    let (errors, warnings, infos) = report.counts();
    let (mut label, dot_color) = if errors == 0 && warnings == 0 {
        let ok_dot = if dark {
            Color32::from_rgb(100, 220, 140)
        } else {
            Color32::from_rgb(22, 145, 65)
        };
        if infos > 0 {
            (format!("Pre-Flight: OK · {infos}I"), ok_dot)
        } else {
            ("Pre-Flight: OK".to_owned(), ok_dot)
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
        let dot = if errors > 0 {
            severity_dot_color(PreflightSeverity::Error, dark)
        } else {
            severity_dot_color(PreflightSeverity::Warning, dark)
        };
        (format!("Pre-Flight: {}", parts.join(" ")), dot)
    };

    if let Some(progress) = netlist_progress {
        label = format!("{label} · {progress}");
    }

    let text_color = if active {
        ui.visuals().strong_text_color()
    } else {
        ui.visuals().text_color()
    };

    let font_id = egui::FontId::proportional(FONT_SIZE_BODY);
    let galley = ui.painter().layout_no_wrap(label, font_id, text_color);
    let dot_radius = 3.5;
    let pad_x = 6.0;
    let dot_gap = 6.0;
    let w = pad_x + dot_radius * 2.0 + dot_gap + galley.size().x + pad_x;
    let h = ui.spacing().interact_size.y.max(galley.size().y + 4.0);
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, h), egui::Sense::click());
    if ui.is_rect_visible(rect) {
        if resp.hovered() {
            ui.painter().rect_filled(
                rect,
                CornerRadius::same(3),
                ui.visuals().widgets.hovered.weak_bg_fill,
            );
        } else if active {
            let active_bg = if dark {
                Color32::from_rgba_unmultiplied(255, 255, 255, 16)
            } else {
                Color32::from_rgba_unmultiplied(0, 0, 0, 12)
            };
            ui.painter()
                .rect_filled(rect, CornerRadius::same(3), active_bg);
        }
        let dot_center = egui::pos2(rect.left() + pad_x + dot_radius, rect.center().y);
        ui.painter()
            .circle_filled(dot_center, dot_radius, dot_color);
        let text_pos = egui::pos2(
            rect.left() + pad_x + dot_radius * 2.0 + dot_gap,
            rect.center().y - galley.size().y * 0.5,
        );
        ui.painter().galley(text_pos, galley, text_color);
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text("Toggle Pre-Flight Audit panel")
}

/// Human-readable title for a rule group when it has active findings.
fn rule_finding_title(rule_id: PreflightRuleId) -> &'static str {
    match rule_id {
        PreflightRuleId::PF024GuessedOutline => "Board outline inferred",
        _ => rule_id.check_name(),
    }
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
                                        .size(FONT_SIZE_META)
                                        .color(skipped_col),
                                );
                                ui.colored_label(
                                    status_col,
                                    RichText::new(status_text).strong().size(FONT_SIZE_META),
                                );
                                let check_label = if matching.is_empty() {
                                    rule.check_name()
                                } else {
                                    rule_finding_title(rule)
                                };
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(check_label).size(FONT_SIZE_META),
                                    )
                                    .truncate(),
                                )
                                .on_hover_text(format!("{} · {check_label}", rule.code()));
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
            let chev = if *show_checklist {
                Icon::ChevronDown
            } else {
                Icon::ChevronRight
            };
            let enabled = report.is_some();
            let fg = if *show_checklist {
                ui.visuals().strong_text_color()
            } else {
                sec_col
            };
            let toggled = ui
                .add_enabled_ui(enabled, |ui| {
                    let base_fill = if *show_checklist {
                        if dark {
                            Color32::from_rgba_unmultiplied(255, 255, 255, 18)
                        } else {
                            Color32::from_rgba_unmultiplied(0, 0, 0, 14)
                        }
                    } else {
                        Color32::TRANSPARENT
                    };
                    let hover_fill = if dark {
                        Color32::from_rgba_unmultiplied(255, 255, 255, 26)
                    } else {
                        Color32::from_rgba_unmultiplied(0, 0, 0, 20)
                    };
                    let border = ui.visuals().widgets.noninteractive.bg_stroke;
                    let w = &mut ui.style_mut().visuals.widgets;
                    w.inactive.weak_bg_fill = base_fill;
                    w.inactive.bg_fill = base_fill;
                    w.inactive.bg_stroke = border;
                    w.hovered.weak_bg_fill = hover_fill;
                    w.hovered.bg_fill = hover_fill;
                    w.hovered.bg_stroke = border;
                    w.hovered.expansion = 0.0;
                    w.active.weak_bg_fill = hover_fill;
                    w.active.bg_fill = hover_fill;
                    w.active.bg_stroke = border;
                    w.active.expansion = 0.0;

                    ui.add(
                        egui::Button::image_and_text(
                            chev.image(ui.ctx(), 11.0, fg),
                            RichText::new("Checklist").size(FONT_SIZE_BODY).color(fg),
                        )
                        .corner_radius(CornerRadius::same(4)),
                    )
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text(format!(
                        "Toggle pass/fail checklist for all {} Pre-Flight checks",
                        PreflightRuleId::ALL.len(),
                    ))
                    .clicked()
                })
                .inner;
            if toggled {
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
                    .size(FONT_SIZE_BODY)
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
                            .size(FONT_SIZE_BODY)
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
                .size(FONT_SIZE_HEADER)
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
                    .size(FONT_SIZE_BODY)
                    .color(sec_col),
            );
        });
        return action;
    }

    // Severity filter chips (shared zero-jump chip widget)
    let (err_count, warn_count, info_count) = rep.counts();
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(4.0, 4.0);
        if filter_chip(
            ui,
            filter.show_errors,
            format!("Err {err_count}"),
            severity_pill_colors(PreflightSeverity::Error, dark),
            "Toggle Error findings",
        )
        .clicked()
        {
            filter.show_errors = !filter.show_errors;
        }
        if filter_chip(
            ui,
            filter.show_warnings,
            format!("Warn {warn_count}"),
            severity_pill_colors(PreflightSeverity::Warning, dark),
            "Toggle Warning findings",
        )
        .clicked()
        {
            filter.show_warnings = !filter.show_warnings;
        }
        if filter_chip(
            ui,
            filter.show_info,
            format!("Info {info_count}"),
            severity_pill_colors(PreflightSeverity::Info, dark),
            "Toggle Info findings",
        )
        .clicked()
        {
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
                RichText::new("No findings match the active filters.")
                    .size(FONT_SIZE_BODY)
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
                egui::Label::new(text_eyebrow(cat.title(), header_col)).sense(egui::Sense::click()),
            )
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        toggle |= title_resp.clicked();
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(
                RichText::new(format!("({count})"))
                    .size(FONT_SIZE_META)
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
        chev.image(child.ctx(), 11.0, sec_col)
            .paint_at(&child, chev_rect);
        child.add_space(14.0);

        let dot_center = egui::pos2(child.cursor().left() + 4.0, hdr_rect.center().y);
        child.painter().circle_filled(dot_center, 3.5, dot_col);
        child.add_space(10.0);

        let label_w = (child.available_width() - 36.0).max(40.0);
        let group_title = rule_finding_title(rule_id);
        child.allocate_ui_with_layout(
            egui::vec2(label_w, 18.0),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.add(
                    egui::Label::new(
                        RichText::new(group_title)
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
            ui.label(
                RichText::new(format!("{count}"))
                    .size(FONT_SIZE_META)
                    .strong()
                    .color(sec_col),
            );
        });
    }
    hdr_resp
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(format!(
            "{} · {}",
            rule_id.code(),
            rule_finding_title(rule_id)
        ))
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
    sec_col: Color32,
) -> Option<PreflightUiAction> {
    let mut action = None;
    let has_board = board.is_some();
    let (primary_line, secondary_line) = finding_row_lines(f, board, units);

    let indent = 22.0;
    let item_w = (ui.available_width() - indent).max(120.0);
    let row_h = if secondary_line.is_some() { 38.0 } else { 24.0 };
    let (full_rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), row_h),
        egui::Sense::hover(),
    );
    let item_rect = egui::Rect::from_min_size(
        egui::pos2(full_rect.left() + indent, full_rect.top()),
        egui::vec2(item_w, full_rect.height()),
    );
    let row_resp = ui.interact(
        item_rect,
        ui.scope_id().with(("pf_left_row", orig_idx)),
        egui::Sense::click(),
    );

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

        let text_w = (item_rect.width() - 14.0).max(40.0);
        if let Some(sec_text) = secondary_line.as_deref() {
            // Line 1: Distinguishing primary line (proportional Tier 2)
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
                    RichText::new(&primary_line)
                        .size(FONT_SIZE_BODY)
                        .color(ui.visuals().strong_text_color()),
                )
                .truncate(),
            );

            // Line 2: Secondary metadata (proportional Tier 3)
            let line2_rect = egui::Rect::from_min_size(
                egui::pos2(item_rect.left() + 7.0, item_rect.top() + 20.0),
                egui::vec2(text_w, 15.0),
            );
            let mut line2 = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(line2_rect)
                    .layout(egui::Layout::left_to_right(egui::Align::Center)),
            );
            line2.add(
                egui::Label::new(RichText::new(sec_text).size(FONT_SIZE_META).color(sec_col))
                    .truncate(),
            );
        } else {
            // Clean single-line row when no secondary metadata is needed
            let line_rect = egui::Rect::from_min_size(
                egui::pos2(item_rect.left() + 7.0, item_rect.top() + 4.0),
                egui::vec2(text_w, 16.0),
            );
            let mut line1 = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(line_rect)
                    .layout(egui::Layout::left_to_right(egui::Align::Center)),
            );
            line1.add(
                egui::Label::new(
                    RichText::new(&primary_line)
                        .size(FONT_SIZE_BODY)
                        .color(ui.visuals().strong_text_color()),
                )
                .truncate(),
            );
        }
    }

    row_resp.context_menu(|ui| {
        if let Some(act) = show_finding_context_menu(ui, orig_idx, f, has_board, solo_layer) {
            action = Some(act);
        }
    });

    let mut hover_tip = format!("{} · {}\n{}", f.rule_id.code(), f.title, f.plain_summary());
    if let Some(file) = f.file.as_deref() {
        hover_tip.push_str(&format!("\nFile: {}", short_filename(file)));
    }
    if let Some(loc) = f.location_nm {
        hover_tip.push_str(&format!("\nLocation: {}", units.format_xy(loc)));
    }

    if row_resp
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
    let mut focus_target: Option<usize> = None;
    let mut solo_target = f.layer_idx;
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
            PreflightQuickAction::AutoAlignDrillLayer { layer_idx } => {
                if ui.button("Auto-Align Drill to Copper").clicked() {
                    ui.close();
                    return Some(PreflightUiAction::AutoAlignDrillLayer {
                        layer_idx: *layer_idx,
                    });
                }
                if ui.button("Fix Drill Units & Format…").clicked() {
                    ui.close();
                    return Some(PreflightUiAction::OpenExcellonFormatOverride {
                        layer_idx: *layer_idx,
                    });
                }
            }
            PreflightQuickAction::FocusLayer { layer_idx } => {
                focus_target = Some(*layer_idx);
                solo_target = Some(*layer_idx);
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
    if let Some(layer_idx) = solo_target {
        let is_solo = solo_layer == Some(layer_idx);
        let solo_lbl = if is_solo {
            "Exit Solo Layer"
        } else {
            "Solo Layer"
        };
        if ui.button(solo_lbl).clicked() {
            ui.close();
            if !is_solo && focus_target == Some(layer_idx) {
                return Some(PreflightUiAction::FocusLayer { layer_idx });
            }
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

    #[test]
    fn deduplicates_child_row_when_title_repeats_parent_rule() {
        let units = UnitsConfig::default();
        let f = PreflightFinding {
            rule_id: PreflightRuleId::PF004LayerExtentsOutsideProfile,
            severity: PreflightSeverity::Warning,
            title: "Layer extends outside board profile (top.gtl)".into(),
            detail: "Extents exceed profile by 1.25 mm".into(),
            layer_idx: None,
            file: Some("gerbers/top.gtl".into()),
            location_nm: None,
            affected_features: Vec::new(),
            physical_nets: Vec::new(),
            quick_action: None,
        };
        let (primary, secondary) = finding_row_lines(&f, None, &units);
        assert_eq!(primary, "top.gtl");
        assert_eq!(
            secondary.as_deref(),
            Some("Extents exceed profile by 1.25 mm")
        );

        let f_unique = PreflightFinding {
            rule_id: PreflightRuleId::PF007MissingSolderMask,
            severity: PreflightSeverity::Warning,
            title: "Missing Top solder mask layer".into(),
            detail: String::new(),
            layer_idx: None,
            file: None,
            location_nm: None,
            affected_features: Vec::new(),
            physical_nets: Vec::new(),
            quick_action: None,
        };
        let (p2, s2) = finding_row_lines(&f_unique, None, &units);
        assert_eq!(p2, "Missing Top solder mask layer");
        assert_eq!(s2, None);
    }
}
