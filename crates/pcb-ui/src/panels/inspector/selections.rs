use egui::RichText;
use pcb_drc::{
    DrcRuleId, DrcSeverity, DrcViolation, PreflightQuickAction, PreflightRuleId, PreflightSeverity,
};
use pcb_geom::{center_to_center_distance, compute_primitive_bbox};
use pcb_ir::{BBoxNm, Board, ContourSegment, LayerDisplay, NetRef, PhysicalNetlist, PrimitiveKind};

use crate::config::UnitsConfig;
use crate::panels::drc::format_drc_margin;
use crate::widgets::{FONT_SIZE_BODY, FONT_SIZE_HERO, secondary_text_color};

use super::InspectorAction;
use super::primitive::show_layer_chip;
use super::widgets::{
    badge_pill, inspector_card, inspector_hero, kv_dim_row, kv_grid, kv_mono_row, kv_point_row,
    kv_text_row, kv_value_row, section_divider, section_eyebrow,
};

/// Aggregate Inspector view when `multi_selection.len() > 1` (§6.5, `#74`, `#75`).
pub(super) fn show_multi_selection_inspector(
    ui: &mut egui::Ui,
    board: &Board,
    multi_selection: &[(usize, usize)],
    units: &UnitsConfig,
    action: &mut Option<InspectorAction>,
) {
    use std::collections::BTreeSet;

    let mut traces = 0usize;
    let mut arcs = 0usize;
    let mut flashes = 0usize;
    let mut regions = 0usize;
    let mut drills = 0usize;
    let mut slots = 0usize;
    let mut blocks = 0usize;
    let mut total_trace_len_nm: f64 = 0.0;
    let mut combined_bbox: Option<BBoxNm> = None;
    let mut distinct_layers: BTreeSet<usize> = BTreeSet::new();
    let mut distinct_nets: BTreeSet<String> = BTreeSet::new();

    for &(li, pi) in multi_selection {
        let Some(layer) = board.layers.get(li) else {
            continue;
        };
        let Some(prim) = layer.primitives.get(pi) else {
            continue;
        };
        distinct_layers.insert(li);
        if !prim.meta_id.is_none()
            && let NetRef::Nets(syms) = &board.meta.get(prim.meta_id).nets
        {
            for &sym in syms {
                if let Some(name) = board.interner.resolve(sym) {
                    distinct_nets.insert(name.to_owned());
                }
            }
        }
        if let Some(bb) = compute_primitive_bbox(prim, layer) {
            combined_bbox = Some(match combined_bbox {
                Some(acc) => acc.union(bb),
                None => bb,
            });
        }
        match &prim.kind {
            PrimitiveKind::TraceSegment { start, end, .. } => {
                traces += 1;
                let dx = (end.x - start.x) as f64;
                let dy = (end.y - start.y) as f64;
                total_trace_len_nm += dx.hypot(dy);
            }
            PrimitiveKind::TraceArc {
                start,
                end,
                center,
                clockwise,
                full_circle,
                ..
            } => {
                arcs += 1;
                let r = ((start.x - center.x) as f64).hypot((start.y - center.y) as f64);
                let sweep = if *full_circle {
                    std::f64::consts::TAU
                } else {
                    let a0 = ((start.y - center.y) as f64).atan2((start.x - center.x) as f64);
                    let a1 = ((end.y - center.y) as f64).atan2((end.x - center.x) as f64);
                    let mut d = if *clockwise { a0 - a1 } else { a1 - a0 };
                    while d <= 0.0 {
                        d += std::f64::consts::TAU;
                    }
                    d
                };
                total_trace_len_nm += r * sweep;
            }
            PrimitiveKind::Flash { .. } => flashes += 1,
            PrimitiveKind::Region { .. } => regions += 1,
            PrimitiveKind::DrillHit { .. } => drills += 1,
            PrimitiveKind::DrillSlot { .. } => slots += 1,
            PrimitiveKind::BlockInstance { .. } => blocks += 1,
        }
    }

    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.add_space(2.0);
            inspector_hero(ui, |ui| {
                ui.label(
                    RichText::new(format!("{} Objects Selected", multi_selection.len()))
                        .size(FONT_SIZE_HERO)
                        .strong(),
                );
                let mut breakdown = Vec::new();
                if traces > 0 {
                    breakdown.push(format!("{traces} Traces"));
                }
                if arcs > 0 {
                    breakdown.push(format!("{arcs} Arcs"));
                }
                if flashes > 0 {
                    breakdown.push(format!("{flashes} Flashes"));
                }
                if regions > 0 {
                    breakdown.push(format!("{regions} Regions"));
                }
                if drills > 0 {
                    breakdown.push(format!("{drills} Drills"));
                }
                if slots > 0 {
                    breakdown.push(format!("{slots} Slots"));
                }
                if blocks > 0 {
                    breakdown.push(format!("{blocks} Blocks"));
                }
                if !breakdown.is_empty() {
                    ui.label(breakdown.join(", "));
                }
            });

            // Center-to-Center Flash / Drill Distance card when exactly 2 flashes/drills selected (§6.5)
            if multi_selection.len() == 2 {
                let (la, pa) = multi_selection[0];
                let (lb, pb) = multi_selection[1];
                if let (Some(layer_a), Some(layer_b)) = (board.layers.get(la), board.layers.get(lb))
                    && let Some(c2c) = center_to_center_distance(layer_a, pa, layer_b, pb)
                {
                    section_eyebrow(ui, "SELECTION DISTANCE");
                    inspector_card(ui, |ui| {
                        kv_grid(ui, "inspector_c2c_grid", |ui| {
                            let d_str = units.format_len(c2c.distance_nm.round() as i64);
                            kv_text_row(ui, "Center-to-Center D", &d_str, action);
                            let dx_str = units.format_len(c2c.dx_nm);
                            kv_text_row(ui, "ΔX", &dx_str, action);
                            let dy_str = units.format_len(c2c.dy_nm);
                            kv_text_row(ui, "ΔY", &dy_str, action);
                            let ang_str = format!("{:.2}°", c2c.angle_deg);
                            kv_text_row(ui, "Angle", &ang_str, action);
                            if let Some(gap) = c2c.edge_gap {
                                let gap_str = if gap.overlapping {
                                    "Overlapping (0)".to_owned()
                                } else {
                                    units.format_len(gap.gap_nm.round() as i64)
                                };
                                kv_text_row(ui, "Edge-to-Edge Gap", &gap_str, action);
                            }
                        });
                    });
                }
            }

            section_eyebrow(ui, "AGGREGATE METRICS");
            inspector_card(ui, |ui| {
                kv_grid(ui, "inspector_multi_metrics_grid", |ui| {
                    if total_trace_len_nm > 0.0 {
                        let len_str = units.format_len(total_trace_len_nm.round() as i64);
                        kv_text_row(ui, "Total Trace/Arc Len", &len_str, action);
                    }
                    if let Some(bb) = combined_bbox {
                        let w = bb.width().clamp(0, i128::from(i64::MAX)) as i64;
                        let h = bb.height().clamp(0, i128::from(i64::MAX)) as i64;
                        let wh = format!(
                            "{} × {} {}",
                            units.format_val(w),
                            units.format_val(h),
                            units.suffix()
                        );
                        kv_text_row(ui, "Combined W × H", &wh, action);
                        kv_point_row(ui, "Min X/Y", bb.min, units, action);
                        kv_point_row(ui, "Max X/Y", bb.max, units, action);
                    }
                    let layers_str = format!("{}", distinct_layers.len());
                    kv_text_row(ui, "Distinct Layers", &layers_str, action);
                    let nets_str = if distinct_nets.is_empty() {
                        "—".to_owned()
                    } else {
                        let list: Vec<&str> =
                            distinct_nets.iter().take(6).map(String::as_str).collect();
                        if distinct_nets.len() > 6 {
                            format!("{} (+{} more)", list.join(", "), distinct_nets.len() - 6)
                        } else {
                            list.join(", ")
                        }
                    };
                    kv_text_row(ui, "Distinct Nets", &nets_str, action);
                });
            });
            ui.add_space(12.0);
        });
}

pub(super) fn slot_path_length_nm(path: &[ContourSegment]) -> i64 {
    let mut total = 0.0f64;
    for seg in path {
        match *seg {
            ContourSegment::Line { start, end } => {
                total += ((end.x - start.x) as f64).hypot((end.y - start.y) as f64);
            }
            ContourSegment::Arc {
                start,
                end,
                center,
                clockwise,
                full_circle,
            } => {
                let r = ((start.x - center.x) as f64).hypot((start.y - center.y) as f64);
                if full_circle {
                    total += std::f64::consts::TAU * r;
                } else {
                    let a0 = ((start.y - center.y) as f64).atan2((start.x - center.x) as f64);
                    let a1 = ((end.y - center.y) as f64).atan2((end.x - center.x) as f64);
                    let mut sweep = if clockwise { a0 - a1 } else { a1 - a0 };
                    if sweep <= 0.0 {
                        sweep += std::f64::consts::TAU;
                    }
                    total += sweep * r;
                }
            }
        }
    }
    total.round() as i64
}

pub(super) fn show_net_selection_inspector(
    ui: &mut egui::Ui,
    board: &Board,
    net_idx: u32,
    units: &UnitsConfig,
    action: &mut Option<InspectorAction>,
) {
    let Some(nl) = &board.netlist else {
        return;
    };
    let Some(net) = nl.nets.get(net_idx as usize) else {
        return;
    };
    let net_name = board.interner.resolve(net.name).unwrap_or("?");
    let vias = net
        .padstack_indices
        .iter()
        .filter(|&&pi| nl.padstacks.get(pi as usize).is_some_and(|p| p.is_via))
        .count();
    let pins = net.padstack_indices.len().saturating_sub(vias);

    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
        .show(ui, |ui| {
            inspector_hero(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(net_name).size(FONT_SIZE_HERO).strong());
                    badge_pill(ui, "Net");
                });
                ui.add_space(2.0);
                ui.label(format!("{pins} pins · {vias} vias"));
            });

            section_eyebrow(ui, "NET SUMMARY");
            inspector_card(ui, |ui| {
                kv_grid(ui, "inspector_net_summary_grid", |ui| {
                    kv_text_row(ui, "Name", net_name, action);
                    kv_text_row(ui, "Pins", &pins.to_string(), action);
                    kv_text_row(ui, "Vias", &vias.to_string(), action);
                    kv_text_row(
                        ui,
                        "Total Nodes",
                        &net.padstack_indices.len().to_string(),
                        action,
                    );
                });
            });

            if !net.padstack_indices.is_empty() {
                section_eyebrow(ui, "CONNECTED NODES");
                inspector_card(ui, |ui| {
                    for &pi in net.padstack_indices.iter().take(40) {
                        let Some(ps) = nl.padstacks.get(pi as usize) else {
                            continue;
                        };
                        let node_lbl = if ps.is_via {
                            "VIA".to_owned()
                        } else if let Some(cs) = ps.component {
                            let c = board.interner.resolve(cs).unwrap_or("?");
                            let p = ps
                                .pin
                                .and_then(|s| board.interner.resolve(s))
                                .unwrap_or("—");
                            format!("{c}.{p}")
                        } else {
                            "Node".to_owned()
                        };
                        let pos = nl.registered_position(ps);
                        if ui
                            .link(format!("{node_lbl}  {}", units.format_point(pos)))
                            .on_hover_text("Click to jump to node")
                            .clicked()
                        {
                            *action = Some(InspectorAction::JumpToPoint(pos));
                        }
                    }
                    if net.padstack_indices.len() > 40 {
                        ui.colored_label(
                            secondary_text_color(ui.visuals().dark_mode),
                            format!("... +{} more nodes", net.padstack_indices.len() - 40),
                        );
                    }
                });
            }
            ui.add_space(12.0);
        });
}

fn preflight_severity_colors(
    severity: PreflightSeverity,
    dark_mode: bool,
) -> (egui::Color32, egui::Color32) {
    let fg = match (severity, dark_mode) {
        (PreflightSeverity::Error, true) => egui::Color32::from_rgb(255, 110, 110),
        (PreflightSeverity::Error, false) => egui::Color32::from_rgb(185, 28, 28),
        (PreflightSeverity::Warning, true) => egui::Color32::from_rgb(255, 195, 80),
        (PreflightSeverity::Warning, false) => egui::Color32::from_rgb(146, 64, 14),
        (PreflightSeverity::Info, true) => egui::Color32::from_rgb(130, 195, 255),
        (PreflightSeverity::Info, false) => egui::Color32::from_rgb(29, 78, 216),
    };
    let bg = egui::Color32::from_rgba_unmultiplied(fg.r(), fg.g(), fg.b(), 30);
    (fg, bg)
}

fn preflight_severity_badge_pill(ui: &mut egui::Ui, severity: PreflightSeverity, label: &str) {
    let (fg, bg) = preflight_severity_colors(severity, ui.visuals().dark_mode);
    egui::Frame::NONE
        .fill(bg)
        .stroke(egui::Stroke::new(
            1.0,
            egui::Color32::from_rgba_unmultiplied(fg.r(), fg.g(), fg.b(), 120),
        ))
        .corner_radius(egui::CornerRadius::same(4))
        .inner_margin(egui::Margin::symmetric(6, 1))
        .show(ui, |ui| {
            ui.label(RichText::new(label).size(FONT_SIZE_BODY).strong().color(fg));
        });
}

fn accent_small_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
    let dark = ui.visuals().dark_mode;
    let fill = if dark {
        egui::Color32::from_rgba_unmultiplied(56, 132, 230, 56)
    } else {
        egui::Color32::from_rgba_unmultiplied(24, 100, 198, 28)
    };
    let hover_fill = if dark {
        egui::Color32::from_rgba_unmultiplied(56, 132, 230, 82)
    } else {
        egui::Color32::from_rgba_unmultiplied(24, 100, 198, 44)
    };
    let border = if dark {
        egui::Color32::from_rgb(90, 155, 240)
    } else {
        egui::Color32::from_rgb(24, 100, 198)
    };
    let fg = if dark {
        egui::Color32::from_rgb(165, 212, 255)
    } else {
        egui::Color32::from_rgb(18, 82, 168)
    };
    ui.scope(|ui| {
        let w = &mut ui.style_mut().visuals.widgets;
        w.inactive.weak_bg_fill = fill;
        w.inactive.bg_fill = fill;
        w.inactive.bg_stroke = egui::Stroke::new(1.0, border);
        w.hovered.weak_bg_fill = hover_fill;
        w.hovered.bg_fill = hover_fill;
        w.hovered.bg_stroke = egui::Stroke::new(1.0, border);
        w.hovered.expansion = 0.0;
        w.active.weak_bg_fill = hover_fill;
        w.active.bg_fill = hover_fill;
        w.active.bg_stroke = egui::Stroke::new(1.0, border);
        w.active.expansion = 0.0;

        ui.add(
            egui::Button::new(RichText::new(label).size(FONT_SIZE_BODY).strong().color(fg))
                .small()
                .corner_radius(egui::CornerRadius::same(4)),
        )
        .on_hover_cursor(egui::CursorIcon::PointingHand)
    })
    .inner
}

pub(super) fn show_preflight_finding_inspector(
    ui: &mut egui::Ui,
    finding: &pcb_drc::PreflightFinding,
    solo_layer: Option<usize>,
    units: &UnitsConfig,
    action: &mut Option<InspectorAction>,
) {
    let sev_label = match finding.severity {
        PreflightSeverity::Error => "Error",
        PreflightSeverity::Warning => "Warning",
        PreflightSeverity::Info => "Info",
    };
    let dark = ui.visuals().dark_mode;
    let (sev_fg, _) = preflight_severity_colors(finding.severity, dark);
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
        .show(ui, |ui| {
            inspector_hero(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(finding.rule_id.code())
                            .size(FONT_SIZE_HERO)
                            .strong(),
                    );
                    preflight_severity_badge_pill(ui, finding.severity, sev_label);
                });
                ui.add_space(4.0);
                ui.label(RichText::new(&finding.title).strong());
            });

            section_eyebrow(ui, "PRE-FLIGHT FINDING");
            inspector_card(ui, |ui| {
                kv_grid(ui, "inspector_pf_finding_grid", |ui| {
                    kv_text_row(ui, "Rule", finding.rule_id.code(), action);
                    ui.label(RichText::new("Severity").color(secondary_text_color(dark)));
                    let sev_resp = ui.add(
                        egui::Label::new(RichText::new(sev_label).strong().color(sev_fg))
                            .truncate()
                            .sense(egui::Sense::click()),
                    );
                    sev_resp.context_menu(|ui| {
                        if ui.button(format!("Copy \"{sev_label}\"")).clicked() {
                            *action = Some(InspectorAction::CopyValue {
                                text: sev_label.to_owned(),
                                label: sev_label.to_owned(),
                            });
                            ui.close();
                        }
                    });
                    ui.end_row();
                    if let Some(file) = &finding.file {
                        kv_text_row(ui, "File", file, action);
                    }
                    if let Some(loc) = finding.location_nm {
                        let display = units.format_xy(loc);
                        let x_s = units.format_val(loc.x);
                        let y_s = units.format_val(loc.y);
                        let suffix = units.suffix();
                        let bare = format!("{x_s}, {y_s}");
                        let x_unit = format!("{x_s} {suffix}");
                        let y_unit = format!("{y_s} {suffix}");
                        kv_value_row(
                            ui,
                            "Location",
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
                });
                ui.add_space(6.0);
                ui.label(RichText::new(finding.plain_summary()).strong());
                if finding.detail != finding.plain_summary() {
                    ui.add_space(2.0);
                    ui.label(&finding.detail);
                }
                ui.add_space(4.0);
                let muted = secondary_text_color(dark);
                let mut why_job = egui::text::LayoutJob::default();
                why_job.append(
                    "Why it matters: ",
                    0.0,
                    egui::TextFormat {
                        font_id: egui::FontId::proportional(FONT_SIZE_BODY),
                        color: ui.visuals().strong_text_color(),
                        ..Default::default()
                    },
                );
                why_job.append(
                    finding.why_it_matters(),
                    0.0,
                    egui::TextFormat {
                        font_id: egui::FontId::proportional(FONT_SIZE_BODY),
                        color: muted,
                        ..Default::default()
                    },
                );
                ui.label(why_job);

                // Quick actions bar (Fix…, Outline…, Confirm, Solo Layer, Jump to Location)
                let mut solo_target = finding.layer_idx;
                if let Some(PreflightQuickAction::FocusLayer { layer_idx }) = &finding.quick_action
                {
                    solo_target = Some(*layer_idx);
                }
                let has_actions = finding.quick_action.is_some()
                    || solo_target.is_some()
                    || finding.location_nm.is_some();
                if has_actions {
                    ui.add_space(8.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = egui::vec2(6.0, 4.0);
                        if let Some(qa) = &finding.quick_action {
                            match qa {
                                PreflightQuickAction::OpenExcellonFormatOverride { layer_idx } => {
                                    if accent_small_button(ui, "Fix…")
                                        .on_hover_text(
                                            "Open docked Drill Format editor to adjust units/digits",
                                        )
                                        .clicked()
                                    {
                                        *action = Some(
                                            InspectorAction::OpenExcellonFormatOverride(*layer_idx),
                                        );
                                    }
                                }
                                PreflightQuickAction::AutoAlignDrillLayer { layer_idx } => {
                                    if accent_small_button(ui, "Auto-Align Drills")
                                        .on_hover_text(
                                            "Translate this drill layer (and any PTH/NPTH sibling) to match copper pads",
                                        )
                                        .clicked()
                                    {
                                        *action =
                                            Some(InspectorAction::AutoAlignDrillLayer(*layer_idx));
                                    }
                                    if ui
                                        .small_button("Format…")
                                        .on_hover_text(
                                            "Open docked Drill Format editor to adjust units/digits",
                                        )
                                        .clicked()
                                    {
                                        *action = Some(
                                            InspectorAction::OpenExcellonFormatOverride(*layer_idx),
                                        );
                                    }
                                }
                                PreflightQuickAction::OpenDefineOutline => {
                                    let lbl = if finding.rule_id
                                        == PreflightRuleId::PF024GuessedOutline
                                    {
                                        "Edit Outline…"
                                    } else {
                                        "Outline…"
                                    };
                                    if accent_small_button(ui, lbl)
                                        .on_hover_text("Open the interactive Define Board Outline tool")
                                        .clicked()
                                    {
                                        *action = Some(InspectorAction::OpenDefineOutline);
                                    }
                                    if finding.rule_id == PreflightRuleId::PF024GuessedOutline
                                        && ui
                                            .small_button("Confirm")
                                            .on_hover_text(
                                                "Accept the guessed board outline as confirmed",
                                            )
                                            .clicked()
                                    {
                                        *action = Some(InspectorAction::ConfirmGuessedOutline);
                                    }
                                }
                                PreflightQuickAction::ConfirmGuessedOutline => {
                                    if accent_small_button(ui, "Confirm")
                                        .on_hover_text(
                                            "Accept the guessed board outline as confirmed",
                                        )
                                        .clicked()
                                    {
                                        *action = Some(InspectorAction::ConfirmGuessedOutline);
                                    }
                                }
                                PreflightQuickAction::FocusLayer { .. } => {}
                            }
                        }
                        if let Some(layer_idx) = solo_target {
                            let is_solo = solo_layer == Some(layer_idx);
                            let solo_lbl = if is_solo {
                                "Exit Solo"
                            } else {
                                "Solo Layer"
                            };
                            if ui
                                .small_button(solo_lbl)
                                .on_hover_text("Toggle solo visibility for this finding's layer")
                                .clicked()
                            {
                                *action = Some(InspectorAction::SoloLayer(layer_idx));
                            }
                        }
                        if let Some(loc) = finding.location_nm
                            && ui.small_button("Jump to Location").clicked()
                        {
                            *action = Some(InspectorAction::JumpToPoint(loc));
                        }
                    });
                }
            });
            ui.add_space(12.0);
        });
}

fn drc_severity_colors(severity: DrcSeverity, dark_mode: bool) -> (egui::Color32, egui::Color32) {
    let fg = match (severity, dark_mode) {
        (DrcSeverity::Error, true) => egui::Color32::from_rgb(255, 110, 110),
        (DrcSeverity::Error, false) => egui::Color32::from_rgb(185, 28, 28),
        (DrcSeverity::Warning, true) => egui::Color32::from_rgb(255, 195, 80),
        (DrcSeverity::Warning, false) => egui::Color32::from_rgb(146, 64, 14),
        (DrcSeverity::Info, true) => egui::Color32::from_rgb(130, 195, 255),
        (DrcSeverity::Info, false) => egui::Color32::from_rgb(29, 78, 216),
    };
    let bg = egui::Color32::from_rgba_unmultiplied(fg.r(), fg.g(), fg.b(), 30);
    (fg, bg)
}

fn severity_badge_pill(ui: &mut egui::Ui, severity: DrcSeverity) {
    let (fg, bg) = drc_severity_colors(severity, ui.visuals().dark_mode);
    egui::Frame::NONE
        .fill(bg)
        .stroke(egui::Stroke::new(
            1.0,
            egui::Color32::from_rgba_unmultiplied(fg.r(), fg.g(), fg.b(), 120),
        ))
        .corner_radius(egui::CornerRadius::same(4))
        .inner_margin(egui::Margin::symmetric(6, 1))
        .show(ui, |ui| {
            ui.label(
                RichText::new(severity.label())
                    .size(FONT_SIZE_BODY)
                    .strong()
                    .color(fg),
            );
        });
}

/// Inspector view for a selected geometric [`DrcViolation`].
#[allow(clippy::too_many_arguments)]
pub(super) fn show_drc_violation_section(
    ui: &mut egui::Ui,
    board: &Board,
    layer_displays: &[LayerDisplay],
    violation_idx: usize,
    violation: &DrcViolation,
    physical_netlist: Option<&PhysicalNetlist>,
    units: &UnitsConfig,
    action: &mut Option<InspectorAction>,
) {
    let is_angle_rule = violation.rule_id == DrcRuleId::Drc052AcidTrap;

    let mut involved_nets: Vec<String> = physical_netlist
        .map(|pnl| {
            use std::collections::BTreeSet;
            let mut ids = BTreeSet::new();
            for &(li, pi) in &violation.affected_features {
                if let Some(net_id) = pnl.net_for_primitive(li, pi as u32) {
                    ids.insert(net_id.0);
                }
            }
            ids.into_iter()
                .filter_map(|id| {
                    pnl.nets.get(id as usize).map(|net| {
                        net.resolved_name
                            .clone()
                            .unwrap_or_else(|| format!("Net #{}", net.id.0 + 1))
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    if involved_nets.is_empty() {
        for n in [&violation.net_a, &violation.net_b].into_iter().flatten() {
            if !n.is_empty() && !involved_nets.contains(n) {
                involved_nets.push(n.clone());
            }
        }
    }

    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
        .show(ui, |ui| {
            inspector_hero(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(violation.rule_id.code())
                            .size(FONT_SIZE_HERO)
                            .strong(),
                    );
                    severity_badge_pill(ui, violation.severity);
                    if violation.waived {
                        badge_pill(ui, "Waived");
                    }
                });
                ui.add_space(4.0);
                ui.label(RichText::new(&violation.title).strong());
                let rule_name = violation.rule_id.label();
                let subtitle = if violation.title.eq_ignore_ascii_case(rule_name) {
                    violation.category.label().to_owned()
                } else {
                    format!("{rule_name} · {}", violation.category.label())
                };
                ui.label(
                    RichText::new(subtitle)
                        .size(FONT_SIZE_BODY)
                        .color(secondary_text_color(ui.visuals().dark_mode)),
                );
                if let Some(li) = violation.layer_idx
                    && let Some(layer) = board.layers.get(li)
                {
                    ui.add_space(4.0);
                    let rgb = layer_displays
                        .get(li)
                        .map_or(layer.display.color_rgb, |d| d.color_rgb);
                    show_layer_chip(ui, layer, rgb, action);
                }
            });

            if violation.waived {
                section_eyebrow(ui, "WAIVER");
                inspector_card(ui, |ui| {
                    let reason = violation
                        .waiver_reason
                        .as_deref()
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or("Waived");
                    ui.label(reason);
                });
            }

            if !violation.detail.is_empty() {
                section_eyebrow(ui, "EXPLANATION");
                inspector_card(ui, |ui| {
                    ui.label(&violation.detail);
                });
            }

            if violation.measured_nm.is_some() || violation.required_nm.is_some() {
                section_eyebrow(ui, "MEASUREMENTS");
                inspector_card(ui, |ui| {
                    kv_grid(ui, "inspector_drc_metrics_grid", |ui| {
                        if let Some(meas) = violation.measured_nm {
                            if is_angle_rule {
                                let s = format!("{:.1}°", meas as f64 / 1_000.0);
                                kv_text_row(ui, "Measured", &s, action);
                            } else {
                                kv_dim_row(ui, "Measured", meas, units, action);
                            }
                        }
                        if let Some(req) = violation.required_nm {
                            if is_angle_rule {
                                let s = format!("{:.1}°", req as f64 / 1_000.0);
                                kv_text_row(ui, "Required", &s, action);
                            } else {
                                kv_dim_row(ui, "Required", req, units, action);
                            }
                        }
                        if let (Some(meas), Some(req)) =
                            (violation.measured_nm, violation.required_nm)
                        {
                            let (with_unit, bare) =
                                format_drc_margin(violation.rule_id, meas, req, units);
                            kv_value_row(
                                ui,
                                "Margin",
                                &with_unit,
                                &with_unit,
                                &[("Copy number only", bare)],
                                action,
                            );
                        }
                    });
                });
            }

            section_eyebrow(ui, "DETAILS");
            inspector_card(ui, |ui| {
                kv_grid(ui, "inspector_drc_details_grid", |ui| {
                    kv_point_row(ui, "Location", violation.location_nm, units, action);
                    if !involved_nets.is_empty() {
                        let net_label = if involved_nets.len() == 1 {
                            "Net"
                        } else {
                            "Nets"
                        };
                        let joined = involved_nets.join(", ");
                        kv_text_row(ui, net_label, &joined, action);
                    }
                    kv_text_row(
                        ui,
                        "Status",
                        if violation.waived { "Waived" } else { "Active" },
                        action,
                    );
                });
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.small_button("Jump to Location").clicked() {
                        *action = Some(InspectorAction::JumpToPoint(violation.location_nm));
                    }
                    let waive_lbl = if violation.waived {
                        "Remove Waiver"
                    } else {
                        "Waive Finding"
                    };
                    if ui.small_button(waive_lbl).clicked() {
                        *action = Some(InspectorAction::ToggleDrcWaiver(violation_idx));
                    }
                });
            });

            ui.add_space(10.0);
            section_divider(ui);
            ui.add_space(6.0);
            egui::CollapsingHeader::new("Advanced")
                .default_open(false)
                .show(ui, |ui| {
                    kv_grid(ui, "inspector_drc_advanced_grid", |ui| {
                        let fp = violation.effective_fingerprint();
                        kv_mono_row(ui, "Fingerprint", &fp, action);
                    });
                });
            ui.add_space(12.0);
        });
}
