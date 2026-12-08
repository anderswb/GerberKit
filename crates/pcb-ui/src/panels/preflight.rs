//! CAM Intake Pre-Flight Audit UI: dismissible viewport banner, status-bar pill,
//! unified header filter chips, and Master-Detail bottom drawer tab.

use egui::{Color32, CornerRadius, Margin, RichText, Sense, Stroke, StrokeKind};
use pcb_drc::{PreflightFinding, PreflightQuickAction, PreflightReport, PreflightSeverity};
use pcb_ir::PointNm;

use crate::config::UnitsConfig;
use crate::icons::{Icon, icon_text_button, tinted_icon_button};
use crate::panels::NcLayerSource;

/// Active tab inside the collapsible bottom diagnostics drawer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum DiagnosticsTab {
    #[default]
    PreFlight,
    ParseWarnings,
}

/// UI action emitted by the Pre-Flight banner or drawer tab.
#[derive(Debug, Clone)]
pub(crate) enum PreflightUiAction {
    Jump {
        location_nm: PointNm,
        affected_features: Vec<(usize, usize)>,
    },
    OpenExcellonFormatOverride {
        layer_idx: usize,
    },
    FocusLayer {
        layer_idx: usize,
    },
    OpenDrawerOnPreFlight,
    DismissBanner,
}

fn severity_color(severity: PreflightSeverity, dark: bool) -> Color32 {
    match (severity, dark) {
        (PreflightSeverity::Error, true) => Color32::from_rgb(255, 115, 115),
        (PreflightSeverity::Error, false) => Color32::from_rgb(185, 28, 28),
        (PreflightSeverity::Warning, true) => Color32::from_rgb(255, 204, 86),
        (PreflightSeverity::Warning, false) => Color32::from_rgb(161, 98, 7),
        (PreflightSeverity::Info, true) => Color32::from_rgb(130, 198, 255),
        (PreflightSeverity::Info, false) => Color32::from_rgb(29, 78, 216),
    }
}

fn severity_pill_colors(severity: PreflightSeverity, dark: bool) -> (Color32, Color32, Color32) {
    // Returns (fill, stroke, text)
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

fn paint_severity_pill(ui: &mut egui::Ui, severity: PreflightSeverity) {
    let (fill, stroke, text) = severity_pill_colors(severity, ui.visuals().dark_mode);
    egui::Frame::NONE
        .fill(fill)
        .stroke(Stroke::new(1.0, stroke))
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::symmetric(6, 1))
        .show(ui, |ui| {
            ui.label(
                RichText::new(severity.badge())
                    .size(10.5)
                    .strong()
                    .color(text),
            );
        });
}

/// Strip a redundant trailing ` (<file>)` or ` (<basename>)` from a finding title when
/// the filename is already displayed in its own File column.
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

/// Slim dismissible banner shown at the top of the workspace when Pre-Flight has errors or warnings.
pub(crate) fn show_preflight_banner(
    ui: &mut egui::Ui,
    report: &PreflightReport,
) -> Option<PreflightUiAction> {
    let mut action = None;
    let dark = ui.visuals().dark_mode;
    let has_errors = report.error_count > 0;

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
    if report.error_count > 0 {
        counts.push(if report.error_count == 1 {
            "1 Error".to_owned()
        } else {
            format!("{} Errors", report.error_count)
        });
    }
    if report.warning_count > 0 {
        counts.push(if report.warning_count == 1 {
            "1 Warning".to_owned()
        } else {
            format!("{} Warnings", report.warning_count)
        });
    }
    let highlights: Vec<&str> = report
        .findings
        .iter()
        .filter(|f| f.severity != PreflightSeverity::Info)
        .take(2)
        .map(|f| f.title.as_str())
        .collect();

    egui::Frame::NONE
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
                        .on_hover_text("Open Pre-Flight Audit drawer")
                        .clicked()
                    {
                        action = Some(PreflightUiAction::OpenDrawerOnPreFlight);
                    }
                });
            });
        });

    action
}

/// Compact clickable status-bar pill (`Pre-Flight: OK`, `Pre-Flight: OK · 1I`, or `Pre-Flight: 1E 2W`).
pub(crate) fn show_preflight_status_pill(
    ui: &mut egui::Ui,
    report: &PreflightReport,
    active: bool,
) -> egui::Response {
    let dark = ui.visuals().dark_mode;
    let (label, color) = if report.is_clean() {
        if report.info_count > 0 {
            (
                format!("Pre-Flight: OK · {}I", report.info_count),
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
        if report.error_count > 0 {
            parts.push(format!("{}E", report.error_count));
        }
        if report.warning_count > 0 {
            parts.push(format!("{}W", report.warning_count));
        }
        if report.info_count > 0 {
            parts.push(format!("{}I", report.info_count));
        }
        let col = if report.error_count > 0 {
            severity_color(PreflightSeverity::Error, dark)
        } else {
            severity_color(PreflightSeverity::Warning, dark)
        };
        (format!("Pre-Flight: {}", parts.join(" ")), col)
    };

    let text_color = if active {
        ui.visuals().selection.stroke.color
    } else {
        color
    };

    ui.add(egui::Button::selectable(
        active,
        RichText::new(label).color(text_color).strong(),
    ))
    .on_hover_text("Toggle CAM Intake Pre-Flight Audit drawer")
}

/// Inline severity filter chips placed directly in the unified `diagnostics_drawer` header bar.
pub(crate) fn show_preflight_header_filters(
    ui: &mut egui::Ui,
    report: &PreflightReport,
    severity_filter: &mut Option<PreflightSeverity>,
) {
    let dark = ui.visuals().dark_mode;
    let sel_text = ui.visuals().selection.stroke.color;
    let total = report.findings.len();

    let all_active = severity_filter.is_none();
    let all_text = if all_active {
        RichText::new(format!("All {total}")).color(sel_text)
    } else {
        RichText::new(format!("All {total}"))
    };
    if ui.selectable_label(all_active, all_text).clicked() {
        *severity_filter = None;
    }

    for (sev, label, count) in [
        (PreflightSeverity::Error, "Errors", report.error_count),
        (PreflightSeverity::Warning, "Warnings", report.warning_count),
        (PreflightSeverity::Info, "Info", report.info_count),
    ] {
        let active = *severity_filter == Some(sev);
        let col = if active {
            sel_text
        } else {
            severity_color(sev, dark)
        };
        if ui
            .selectable_label(active, RichText::new(format!("{label} {count}")).color(col))
            .clicked()
        {
            *severity_filter = Some(sev);
        }
    }
}

/// Master-Detail split-pane contents of the `Pre-Flight (N)` tab inside `diagnostics_drawer`.
pub(crate) fn show_preflight_drawer_tab(
    ui: &mut egui::Ui,
    report: Option<&PreflightReport>,
    severity_filter: Option<PreflightSeverity>,
    selected_row: &mut Option<usize>,
    nc_sources: &[Option<NcLayerSource>],
    units: &UnitsConfig,
    has_board: bool,
) -> Option<PreflightUiAction> {
    let mut action = None;

    let Some(report) = report else {
        ui.label("Load a board to run the CAM Intake Pre-Flight Audit.");
        return None;
    };

    let visible_indices: Vec<usize> = report
        .findings
        .iter()
        .enumerate()
        .filter(|(_, f)| severity_filter.is_none_or(|want| f.severity == want))
        .map(|(i, _)| i)
        .collect();

    if visible_indices.is_empty() {
        *selected_row = None;
        let dark = ui.visuals().dark_mode;
        if report.findings.is_empty() {
            let ok_col = if dark {
                Color32::from_rgb(100, 220, 140)
            } else {
                Color32::from_rgb(21, 128, 61)
            };
            ui.colored_label(ok_col, "All Pre-Flight checks passed with zero findings.");
        } else {
            ui.label("No findings match the selected severity filter.");
        }
        return None;
    }

    // Auto-select first visible finding when selection is missing or filtered out
    if selected_row.is_none_or(|idx| !visible_indices.contains(&idx)) {
        *selected_row = Some(visible_indices[0]);
    }
    let active_idx = selected_row.unwrap_or(visible_indices[0]);
    let avail_w = ui.available_width();
    let avail_h = ui.available_height().max(90.0);

    if avail_w >= 720.0 {
        let gap = 8.0;
        let right_w = (avail_w * 0.38).clamp(290.0, 480.0);
        let left_w = (avail_w - right_w - gap).max(320.0);

        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = gap;

            // Left Master list (~62%)
            ui.allocate_ui_with_layout(
                egui::vec2(left_w, avail_h),
                egui::Layout::top_down(egui::Align::LEFT),
                |ui| {
                    show_findings_list(
                        ui,
                        report,
                        &visible_indices,
                        selected_row,
                        &mut action,
                        has_board,
                    );
                },
            );

            // Right Finding Detail Card (~38%)
            ui.allocate_ui_with_layout(
                egui::vec2(right_w, avail_h),
                egui::Layout::top_down(egui::Align::LEFT),
                |ui| {
                    if let Some(finding) = report.findings.get(active_idx) {
                        show_finding_detail_card(
                            ui,
                            finding,
                            nc_sources,
                            units,
                            has_board,
                            &mut action,
                        );
                    }
                },
            );
        });
    } else {
        // Narrow fallback: stacked list + detail card
        let list_h = (avail_h * 0.55).max(60.0);
        ui.allocate_ui_with_layout(
            egui::vec2(avail_w, list_h),
            egui::Layout::top_down(egui::Align::LEFT),
            |ui| {
                show_findings_list(
                    ui,
                    report,
                    &visible_indices,
                    selected_row,
                    &mut action,
                    has_board,
                );
            },
        );
        ui.add_space(4.0);
        if let Some(finding) = report.findings.get(active_idx) {
            show_finding_detail_card(ui, finding, nc_sources, units, has_board, &mut action);
        }
    }

    action
}

fn show_findings_list(
    ui: &mut egui::Ui,
    report: &PreflightReport,
    visible_indices: &[usize],
    selected_row: &mut Option<usize>,
    action: &mut Option<PreflightUiAction>,
    has_board: bool,
) {
    let dark = ui.visuals().dark_mode;
    let row_h = 26.0;
    let pill_w = 52.0;
    let rule_w = 48.0;
    let file_w = 165.0;

    egui::ScrollArea::vertical()
        .id_salt(egui::IdSalt::new("preflight_findings_scroll"))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            for &idx in visible_indices {
                let finding = &report.findings[idx];
                let is_selected = *selected_row == Some(idx);
                let row_w = ui.available_width();
                let (rect, resp) = ui.allocate_exact_size(egui::vec2(row_w, row_h), Sense::click());

                if ui.is_rect_visible(rect) {
                    let sev_col = severity_color(finding.severity, dark);
                    if is_selected {
                        ui.painter().rect_filled(
                            rect,
                            CornerRadius::same(4),
                            ui.visuals().selection.bg_fill,
                        );
                        // 2 px severity-colored left accent bar
                        let bar = egui::Rect::from_min_max(
                            rect.min,
                            egui::pos2(rect.min.x + 2.5, rect.max.y),
                        );
                        ui.painter()
                            .rect_filled(bar, CornerRadius::same(1), sev_col);
                    } else if resp.hovered() {
                        ui.painter().rect_filled(
                            rect,
                            CornerRadius::same(4),
                            ui.visuals().widgets.hovered.weak_bg_fill,
                        );
                    }

                    let inner = rect.shrink2(egui::vec2(8.0, 2.0));
                    let mut x = inner.left();
                    let cy = inner.center().y;

                    // 1. Rounded severity pill
                    let (p_fill, p_stroke, p_text) = severity_pill_colors(finding.severity, dark);
                    let pill_galley = ui.painter().layout_no_wrap(
                        finding.severity.badge().to_owned(),
                        egui::FontId::proportional(10.5),
                        p_text,
                    );
                    let p_rect = egui::Rect::from_min_size(
                        egui::pos2(x, cy - 8.5),
                        egui::vec2(pill_w - 6.0, 17.0),
                    );
                    ui.painter().rect(
                        p_rect,
                        CornerRadius::same(4),
                        p_fill,
                        Stroke::new(1.0, p_stroke),
                        StrokeKind::Inside,
                    );
                    let p_text_pos = egui::pos2(
                        p_rect.center().x - pill_galley.size().x * 0.5,
                        p_rect.center().y - pill_galley.size().y * 0.5,
                    );
                    ui.painter().galley(p_text_pos, pill_galley, p_text);
                    x += pill_w;

                    let primary_col = if is_selected {
                        ui.visuals().selection.stroke.color
                    } else {
                        ui.visuals().strong_text_color()
                    };
                    let secondary_col = if is_selected {
                        ui.visuals().selection.stroke.color.gamma_multiply(0.85)
                    } else {
                        ui.visuals().text_color().gamma_multiply(0.8)
                    };

                    // 2. Monospace Rule ID
                    let rule_galley = ui.painter().layout_no_wrap(
                        finding.rule_id.code().to_owned(),
                        egui::FontId::monospace(11.5),
                        secondary_col,
                    );
                    ui.painter().galley(
                        egui::pos2(x, cy - rule_galley.size().y * 0.5),
                        rule_galley,
                        secondary_col,
                    );
                    x += rule_w;

                    // 4. Right-aligned File column
                    let show_file = inner.width() > 360.0;
                    let title_max_x = if show_file {
                        (inner.right() - file_w - 8.0).max(x + 80.0)
                    } else {
                        inner.right()
                    };

                    // 3. Title (single-line ellipsized)
                    let title_avail = (title_max_x - x).max(40.0);
                    let mut title_job = egui::text::LayoutJob::simple_singleline(
                        clean_finding_title(finding).to_owned(),
                        egui::FontId::proportional(12.5),
                        primary_col,
                    );
                    title_job.wrap.max_width = title_avail;
                    title_job.wrap.max_rows = 1;
                    title_job.wrap.break_anywhere = true;
                    let title_galley = ui.painter().layout_job(title_job);
                    ui.painter().galley(
                        egui::pos2(x, cy - title_galley.size().y * 0.5),
                        title_galley,
                        primary_col,
                    );

                    if show_file && let Some(file) = finding.file.as_deref() {
                        let fname = short_filename(file);
                        let mut file_job = egui::text::LayoutJob::simple_singleline(
                            fname.to_owned(),
                            egui::FontId::monospace(11.0),
                            secondary_col,
                        );
                        file_job.wrap.max_width = file_w;
                        file_job.wrap.max_rows = 1;
                        file_job.wrap.break_anywhere = true;
                        let file_galley = ui.painter().layout_job(file_job);
                        let fx = (inner.right() - file_galley.size().x).max(title_max_x + 8.0);
                        ui.painter().galley(
                            egui::pos2(fx, cy - file_galley.size().y * 0.5),
                            file_galley,
                            secondary_col,
                        );
                    }
                }

                if resp.clicked() {
                    *selected_row = Some(idx);
                }
                if resp.double_clicked() && has_board {
                    *selected_row = Some(idx);
                    if let Some(loc) = finding.location_nm {
                        *action = Some(PreflightUiAction::Jump {
                            location_nm: loc,
                            affected_features: finding.affected_features.clone(),
                        });
                    } else if let Some(layer_idx) = finding.layer_idx {
                        *action = Some(PreflightUiAction::FocusLayer { layer_idx });
                    }
                }
            }
        });
}

fn show_finding_detail_card(
    ui: &mut egui::Ui,
    finding: &PreflightFinding,
    nc_sources: &[Option<NcLayerSource>],
    units: &UnitsConfig,
    has_board: bool,
    action: &mut Option<PreflightUiAction>,
) {
    let strong_col = ui.visuals().strong_text_color();
    let muted_col = ui.visuals().text_color().gamma_multiply(0.8);

    egui::Frame::NONE
        .fill(ui.visuals().faint_bg_color)
        .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
        .corner_radius(CornerRadius::same(5))
        .inner_margin(Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.set_min_height(ui.available_height());

            // Header: severity pill + rule code + bold title
            ui.horizontal_wrapped(|ui| {
                paint_severity_pill(ui, finding.severity);
                ui.label(
                    RichText::new(finding.rule_id.code())
                        .monospace()
                        .size(11.5)
                        .color(muted_col),
                );
                ui.label(
                    RichText::new(clean_finding_title(finding))
                        .strong()
                        .color(strong_col),
                );
            });

            ui.add_space(5.0);

            // Detail body
            ui.label(RichText::new(&finding.detail).color(strong_col));

            // Compact metadata strip
            if finding.file.is_some() || finding.location_nm.is_some() {
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    if let Some(file) = finding.file.as_deref() {
                        ui.label(RichText::new("File:").size(11.5).color(muted_col));
                        ui.label(
                            RichText::new(short_filename(file))
                                .monospace()
                                .size(11.5)
                                .color(strong_col),
                        );
                    }
                    if finding.file.is_some() && finding.location_nm.is_some() {
                        ui.label(RichText::new("·").color(muted_col));
                    }
                    if let Some(loc) = finding.location_nm {
                        ui.label(RichText::new("Location:").size(11.5).color(muted_col));
                        ui.label(
                            RichText::new(units.format_xy(loc))
                                .monospace()
                                .size(11.5)
                                .color(strong_col),
                        );
                    }
                });
            }

            // Bottom action bar
            if finding.quick_action.is_some() || finding.location_nm.is_some() {
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    ui.add_enabled_ui(has_board, |ui| {
                        if let Some(qa) = &finding.quick_action {
                            match qa {
                                PreflightQuickAction::OpenExcellonFormatOverride { layer_idx }
                                    if nc_sources.get(*layer_idx).is_some_and(Option::is_some) =>
                                {
                                    if icon_text_button(
                                        ui,
                                        Icon::SlidersHorizontal,
                                        13.0,
                                        "Fix NC Format",
                                        false,
                                    )
                                    .on_hover_text("Open live Excellon format override popover")
                                    .clicked()
                                    {
                                        *action =
                                            Some(PreflightUiAction::OpenExcellonFormatOverride {
                                                layer_idx: *layer_idx,
                                            });
                                    }
                                }
                                PreflightQuickAction::OpenExcellonFormatOverride { layer_idx }
                                | PreflightQuickAction::FocusLayer { layer_idx } => {
                                    if icon_text_button(
                                        ui,
                                        Icon::Layers,
                                        13.0,
                                        "Focus Layer",
                                        false,
                                    )
                                    .on_hover_text("Open Layers panel and focus this layer")
                                    .clicked()
                                    {
                                        *action = Some(PreflightUiAction::FocusLayer {
                                            layer_idx: *layer_idx,
                                        });
                                    }
                                }
                            }
                        }

                        if let Some(loc) = finding.location_nm
                            && ui
                                .button("Jump to Location")
                                .on_hover_text("Center view on finding location")
                                .clicked()
                        {
                            *action = Some(PreflightUiAction::Jump {
                                location_nm: loc,
                                affected_features: finding.affected_features.clone(),
                            });
                        }
                    });
                });
            }
        });
}
