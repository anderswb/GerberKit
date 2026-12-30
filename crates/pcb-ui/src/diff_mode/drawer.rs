//! Diff Layers panel, Drill & Rout Diff panel, and bottom Changes drawer.

use egui::Color32;
use pcb_diff::{DiffRegionKind, DrillChangeKind, DrillDiffItem, LayerDiffStatus, LayerPairKind};
use pcb_ir::{BBoxNm, Board, PointNm};
use pcb_render::DiffViewMode;

use crate::config::{DisplayUnit, UnitsConfig};
use crate::icons::{Icon, tinted_icon_button};
use crate::import_dialog::role_short_label;
use crate::widgets::{wheel_cycle_index, wheel_cycle_slice};

use super::state::{ChangesFilter, DiffSessionState, DiffUiAction};

/// Diff-aware Layers panel with global Old/New/Overlay/Diff Only switcher, per-pair overrides,
/// live XOR status pills, and expandable Old/New filenames + post-import re-linking.
pub fn show_diff_layers_panel(
    ui: &mut egui::Ui,
    session: &mut DiffSessionState,
    board_old: &Board,
) -> Vec<DiffUiAction> {
    let mut actions = Vec::new();

    ui.strong("Diff Layers");

    // Quick visibility presets
    let has_linked = session
        .pairs
        .iter()
        .any(|p| matches!(p.kind, LayerPairKind::Matched { .. }));
    let has_changed = session.pairs.iter().any(|p| {
        matches!(
            session.layer_results.get(&p.id).map(|r| &r.status),
            Some(LayerDiffStatus::Changed { .. })
        )
    });
    let has_any_hidden = session.pair_states.iter().any(|s| !s.visible);
    let has_any_visible = session.pair_states.iter().any(|s| s.visible);
    let has_any_override = session
        .pair_states
        .iter()
        .any(|s| s.override_mode.is_some());

    ui.horizontal_wrapped(|ui| {
        if ui
            .add_enabled(has_linked, egui::Button::new("Linked").small())
            .on_hover_text("Show linked layer pairs only")
            .on_disabled_hover_text("No linked layer pairs in this diff")
            .clicked()
        {
            session.solo_pair = None;
            for (i, p) in session.pairs.iter().enumerate() {
                session.pair_states[i].visible = matches!(p.kind, LayerPairKind::Matched { .. });
            }
        }
        if ui
            .add_enabled(has_changed, egui::Button::new("Changed").small())
            .on_hover_text("Show only layer pairs with detected changes")
            .on_disabled_hover_text("No layer pairs have detected changes")
            .clicked()
        {
            session.solo_pair = None;
            for (i, p) in session.pairs.iter().enumerate() {
                let changed = matches!(
                    session.layer_results.get(&p.id).map(|r| &r.status),
                    Some(LayerDiffStatus::Changed { .. })
                );
                session.pair_states[i].visible = changed;
            }
        }
        if ui
            .add_enabled(has_any_hidden, egui::Button::new("All").small())
            .on_disabled_hover_text("All layer pairs are already visible")
            .clicked()
        {
            session.solo_pair = None;
            for st in &mut session.pair_states {
                st.visible = true;
            }
        }
        if ui
            .add_enabled(has_any_visible, egui::Button::new("Off").small())
            .on_disabled_hover_text("All layer pairs are already hidden")
            .clicked()
        {
            session.solo_pair = None;
            for st in &mut session.pair_states {
                st.visible = false;
            }
        }
        if ui
            .add_enabled(has_any_override, egui::Button::new("Reset Modes").small())
            .on_hover_text("Clear per-layer Old/New/Diff Only overrides")
            .on_disabled_hover_text("No per-layer display overrides to reset")
            .clicked()
        {
            for st in &mut session.pair_states {
                st.override_mode = None;
            }
        }
    });

    ui.separator();

    let pair_count = session.pairs.len();
    egui::ScrollArea::vertical()
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
        .show(ui, |ui| {
            for idx in 0..pair_count {
                let pair = session.pairs[idx].clone();
                let is_solo = session.solo_pair == Some(idx);
                let is_matched = matches!(pair.kind, LayerPairKind::Matched { .. });

                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    // Expand chevron
                    let chev = if session.pair_states[idx].expanded {
                        Icon::ChevronDown
                    } else {
                        Icon::ChevronRight
                    };
                    if tinted_icon_button(ui, chev, 13.0, ui.visuals().weak_text_color(), false)
                        .on_hover_text("Expand Old/New filenames & re-link")
                        .clicked()
                    {
                        session.pair_states[idx].expanded = !session.pair_states[idx].expanded;
                    }

                    // Eye toggle
                    let vis = session.pair_states[idx].visible;
                    let (vis_icon, vis_tint) = if vis {
                        (Icon::Eye, ui.visuals().text_color())
                    } else {
                        (
                            Icon::EyeOff,
                            ui.visuals().weak_text_color().gamma_multiply(0.85),
                        )
                    };
                    if tinted_icon_button(ui, vis_icon, 14.0, vis_tint, false).clicked() {
                        session.pair_states[idx].visible = !vis;
                    }

                    // Solo toggle (crosshair icon matching Layers panel, JR-04)
                    let solo_enabled = pair_count > 1 || is_solo;
                    let solo_resp = ui
                        .add_enabled_ui(solo_enabled, |ui| {
                            let (srect, sresp) = ui
                                .allocate_exact_size(egui::vec2(18.0, 18.0), egui::Sense::click());
                            if ui.is_rect_visible(srect) {
                                if is_solo {
                                    ui.painter().rect_filled(
                                        srect,
                                        egui::CornerRadius::same(3),
                                        ui.visuals().selection.bg_fill,
                                    );
                                } else if sresp.hovered() {
                                    ui.painter().rect_filled(
                                        srect,
                                        egui::CornerRadius::same(3),
                                        ui.visuals().widgets.hovered.weak_bg_fill,
                                    );
                                }
                                let col = if !solo_enabled {
                                    ui.visuals().weak_text_color().gamma_multiply(0.5)
                                } else if is_solo {
                                    ui.visuals().selection.stroke.color
                                } else if sresp.hovered() {
                                    ui.visuals().strong_text_color()
                                } else {
                                    ui.visuals().text_color().gamma_multiply(0.82)
                                };
                                crate::widgets::paint_crosshair_icon(
                                    ui.painter(),
                                    srect.center(),
                                    5.0,
                                    col,
                                );
                            }
                            sresp
                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                .on_hover_text("Solo this layer pair")
                        })
                        .inner;
                    if solo_resp.clicked() {
                        session.toggle_solo(idx);
                    }

                    // Reserve fixed right-side width for status badge (+ Auto dropdown on matched pairs)
                    // so the layer name truncates cleanly with ellipsis and never collides.
                    let right_reserved_w = if is_matched { 116.0 } else { 62.0 };
                    let label_w = (ui.available_width() - right_reserved_w).max(28.0);
                    let label_resp = ui
                        .allocate_ui_with_layout(
                            egui::vec2(label_w, 18.0),
                            egui::Layout::left_to_right(egui::Align::Center),
                            |ui| {
                                ui.set_max_width(label_w);
                                ui.add(
                                    egui::Label::new(&pair.label)
                                        .truncate()
                                        .sense(egui::Sense::click()),
                                )
                            },
                        )
                        .inner
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .on_hover_text(&pair.label);
                    if label_resp.clicked() {
                        if ui.input(|i| i.modifiers.alt) {
                            session.toggle_solo(idx);
                        } else {
                            session.pair_states[idx].expanded = !session.pair_states[idx].expanded;
                        }
                    }

                    // Status pill + per-pair mode override right-aligned
                    let dark = ui.visuals().dark_mode;
                    let sem = DiffSemanticColors::for_theme(dark);
                    let muted_badge_col = ui.visuals().text_color().gamma_multiply(0.65);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        match pair.kind {
                            LayerPairKind::OnlyInA { .. } => {
                                ui.colored_label(muted_badge_col, "Only Old");
                            }
                            LayerPairKind::OnlyInB { .. } => {
                                ui.colored_label(muted_badge_col, "Only New");
                            }
                            LayerPairKind::Matched { .. } => {
                                match session.layer_results.get(&pair.id).map(|r| &r.status) {
                                    None => {
                                        ui.weak("…");
                                    }
                                    Some(LayerDiffStatus::Identical) => {
                                        ui.colored_label(sem.added, "Identical");
                                    }
                                    Some(LayerDiffStatus::Changed { region_count, .. }) => {
                                        ui.label(
                                            egui::RichText::new(format!("{region_count}Δ"))
                                                .strong()
                                                .color(sem.modified),
                                        );
                                    }
                                    Some(LayerDiffStatus::Error(err)) => {
                                        ui.colored_label(sem.removed, "Err").on_hover_text(err);
                                    }
                                    _ => {}
                                }
                            }
                        }

                        // Per-pair mode override pill (for matched pairs)
                        if is_matched {
                            let cur_override = session.pair_states[idx].override_mode;
                            let pill_text = match cur_override {
                                None => "Auto".to_string(),
                                Some(m) => m.short_label().to_string(),
                            };
                            let mode_resp = egui::ComboBox::from_id_salt(("pair_mode", pair.id))
                                .selected_text(pill_text)
                                .width(54.0)
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(
                                        &mut session.pair_states[idx].override_mode,
                                        None,
                                        "Auto (Global)",
                                    );
                                    for &m in DiffViewMode::ALL {
                                        ui.selectable_value(
                                            &mut session.pair_states[idx].override_mode,
                                            Some(m),
                                            m.label(),
                                        );
                                    }
                                });
                            const PAIR_MODE_OPTS: [Option<DiffViewMode>; 5] = [
                                None,
                                Some(DiffViewMode::Old),
                                Some(DiffViewMode::New),
                                Some(DiffViewMode::Overlay),
                                Some(DiffViewMode::DiffOnly),
                            ];
                            wheel_cycle_slice(
                                ui,
                                &mode_resp.response,
                                &mut session.pair_states[idx].override_mode,
                                &PAIR_MODE_OPTS,
                            );
                        }
                    });
                });

                if session.pair_states[idx].expanded {
                    ui.indent(("pair_details", pair.id), |ui| match pair.kind {
                        LayerPairKind::Matched { rev_a, rev_b } => {
                            let la = &board_old.layers[rev_a];
                            let lb = &session.board_new.layers[rev_b];
                            ui.small(format!("Old: {}", basename(&la.source_filename)));
                            ui.small(format!("New: {}", basename(&lb.source_filename)));
                            if pair.polarity_changed {
                                ui.colored_label(
                                    crate::widgets::warning_amber(ui.visuals().dark_mode),
                                    "[!] Polarity differs between Old and New",
                                );
                            }
                            show_relink_combo(
                                ui,
                                pair.id,
                                rev_b,
                                Some(rev_a),
                                board_old,
                                &mut actions,
                            );
                        }
                        LayerPairKind::OnlyInA { rev_a } => {
                            let la = &board_old.layers[rev_a];
                            ui.small(format!("Old: {}", basename(&la.source_filename)));
                            ui.weak("Unlinked Old layer (shown as reference context)");
                        }
                        LayerPairKind::OnlyInB { rev_b } => {
                            let lb = &session.board_new.layers[rev_b];
                            ui.small(format!("New: {}", basename(&lb.source_filename)));
                            show_relink_combo(ui, pair.id, rev_b, None, board_old, &mut actions);
                        }
                    });
                }
            }
        });

    actions
}

fn show_relink_combo(
    ui: &mut egui::Ui,
    pair_id: usize,
    rev_b: usize,
    current_rev_a: Option<usize>,
    board_old: &Board,
    actions: &mut Vec<DiffUiAction>,
) {
    let mut selected = current_rev_a;
    let cur_text = match selected {
        Some(oi) => board_old
            .layers
            .get(oi)
            .map(|l| {
                format!(
                    "{} — {}",
                    role_short_label(l.role),
                    basename(&l.source_filename)
                )
            })
            .unwrap_or_else(|| "(New Only)".into()),
        None => "(New Only)".into(),
    };
    ui.horizontal(|ui| {
        ui.small("Link Old:");
        let resp = egui::ComboBox::from_id_salt(("relink_old", pair_id))
            .selected_text(cur_text)
            .width(170.0)
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut selected, None, "(New Only / Unlinked)");
                for (oi, ol) in board_old.layers.iter().enumerate() {
                    let lbl = format!(
                        "{} — {}",
                        role_short_label(ol.role),
                        basename(&ol.source_filename)
                    );
                    ui.selectable_value(&mut selected, Some(oi), lbl);
                }
            });
        // Options layout: index 0 = None, index (oi + 1) = Some(oi)
        let cur_slot = selected.map_or(0, |oi| oi + 1);
        if let Some(next_slot) =
            wheel_cycle_index(ui, &resp.response, cur_slot, board_old.layers.len() + 1)
        {
            selected = if next_slot == 0 {
                None
            } else {
                Some(next_slot - 1)
            };
        }
    });
    if selected != current_rev_a {
        actions.push(DiffUiAction::RelinkPair {
            rev_b,
            new_rev_a: selected,
        });
    }
}

/// Left-rail `Drill Diff` tab showing tool histogram delta and clickable drill changes.
pub fn show_drill_diff_panel(
    ui: &mut egui::Ui,
    session: &mut DiffSessionState,
    units: &UnitsConfig,
) -> Vec<DiffUiAction> {
    let mut actions = Vec::new();
    ui.strong("Drill & Rout Diff");

    let Some(summary) = &session.drill_diff else {
        ui.weak("Computing drill diff…");
        return actions;
    };

    ui.horizontal_wrapped(|ui| {
        ui.colored_label(
            Color32::from_rgb(34, 197, 94),
            format!("+{} Added", summary.added_count),
        );
        ui.colored_label(
            Color32::from_rgb(239, 68, 68),
            format!("-{} Removed", summary.removed_count),
        );
        ui.colored_label(
            Color32::from_rgb(245, 158, 11),
            format!("{} Resized", summary.resized_count),
        );
        if summary.attribute_changed_count > 0 {
            ui.colored_label(
                Color32::from_rgb(168, 85, 247),
                format!("{} Attr", summary.attribute_changed_count),
            );
        }
    });
    ui.separator();

    egui::ScrollArea::vertical()
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
        .show(ui, |ui| {
            if !summary.tool_deltas.is_empty() {
                ui.small("Tool Histogram");
                egui::Grid::new("drill_diff_tool_grid")
                    .striped(true)
                    .spacing([8.0, 2.0])
                    .show(ui, |ui| {
                        ui.strong("Diam");
                        ui.strong("PTH");
                        ui.strong("Old");
                        ui.strong("New");
                        ui.strong("Δ");
                        ui.end_row();
                        for td in &summary.tool_deltas {
                            let delta = td.count_b as isize - td.count_a as isize;
                            ui.monospace(units.format_len(td.diameter_nm));
                            ui.label(if td.plated { "PTH" } else { "NPTH" });
                            ui.monospace(td.count_a.to_string());
                            ui.monospace(td.count_b.to_string());
                            let delta_text = if delta > 0 {
                                format!("+{delta}")
                            } else {
                                delta.to_string()
                            };
                            let col = if delta > 0 {
                                Color32::from_rgb(34, 197, 94)
                            } else if delta < 0 {
                                Color32::from_rgb(239, 68, 68)
                            } else {
                                ui.visuals().weak_text_color()
                            };
                            ui.colored_label(col, delta_text);
                            ui.end_row();
                        }
                    });
                ui.separator();
            }

            if summary.items.is_empty() {
                ui.colored_label(Color32::from_rgb(34, 197, 94), "All drills identical");
            } else {
                ui.small(format!("Changes ({})", summary.items.len()));
                for (idx, item) in summary.items.iter().enumerate() {
                    let selected = session.selected_drill == Some(idx);
                    let label = format_drill_item(item, units);
                    if ui.selectable_label(selected, label).clicked() {
                        session.selected_drill = Some(idx);
                        session.highlight_point = Some(item.location_nm);
                        session.highlight_bbox = None;
                        actions.push(DiffUiAction::JumpToPoint {
                            point: item.location_nm,
                        });
                    }
                }
            }
        });

    actions
}

/// Bottom collapsible `Changes` drawer listing navigable `DiffRegion`s.
pub fn show_changes_drawer(
    ui: &mut egui::Ui,
    session: &mut DiffSessionState,
    units: &UnitsConfig,
) -> Vec<DiffUiAction> {
    let mut actions = Vec::new();

    ui.horizontal_wrapped(|ui| {
        ui.strong(format!("Changes ({})", session.total_region_count()));
        ui.separator();
        for (filter, label) in [
            (ChangesFilter::All, "All"),
            (ChangesFilter::Added, "Added"),
            (ChangesFilter::Removed, "Removed"),
            (ChangesFilter::Modified, "Modified"),
        ] {
            ui.selectable_value(&mut session.changes_filter, filter, label);
        }
        ui.separator();
        ui.checkbox(
            &mut session.changes_current_layer_only,
            "Visible layers only",
        );
    });

    ui.separator();

    let rows: Vec<(usize, usize, String, DiffRegionKind, PointNm, BBoxNm, u128)> = session
        .filtered_regions()
        .into_iter()
        .map(|(pid, r)| {
            let pair_label = session
                .pairs
                .get(pid)
                .map(|p| p.label.clone())
                .unwrap_or_default();
            (
                pid,
                r.id,
                pair_label,
                r.kind,
                r.center,
                r.bbox,
                r.added_area_nm2.saturating_add(r.removed_area_nm2),
            )
        })
        .collect();

    let dark = ui.visuals().dark_mode;
    let sem = DiffSemanticColors::for_theme(dark);
    if rows.is_empty() {
        if session.worker_running {
            ui.weak("Computing exact vector XOR diff…");
        } else {
            ui.colored_label(sem.added, "No changes matching filter");
        }
        return actions;
    }

    // Proportionally distributed columns across the available drawer width
    let muted_hdr = ui.visuals().text_color().gamma_multiply(0.75);
    let usable_w = (ui.available_width() - 22.0).max(360.0);
    let col_delta = 58.0;
    let rem_w = (usable_w - col_delta).max(300.0);
    let col_layer = (rem_w * 0.40).max(160.0);
    let col_loc = (rem_w * 0.38).max(160.0);
    {
        let (hdr_rect, _) =
            ui.allocate_exact_size(egui::vec2(ui.available_width(), 18.0), egui::Sense::hover());
        let x0 = hdr_rect.left() + 6.0;
        let cy = hdr_rect.center().y;
        let paint_hdr = |x: f32, text: &str| {
            let g = ui.painter().layout_no_wrap(
                text.to_owned(),
                egui::FontId::proportional(crate::widgets::FONT_SIZE_META),
                muted_hdr,
            );
            ui.painter()
                .galley(egui::pos2(x, cy - g.size().y * 0.5), g, muted_hdr);
        };
        paint_hdr(x0, "Delta");
        paint_hdr(x0 + col_delta, "Layer");
        paint_hdr(x0 + col_delta + col_layer, "Location");
        paint_hdr(x0 + col_delta + col_layer + col_loc, "Area");
    }

    let panel_bg = ui.visuals().panel_fill;
    let scroll_out = egui::ScrollArea::vertical()
        .id_salt(egui::IdSalt::new("diff_changes_scroll"))
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            for (pid, rid, pair_label, kind, center, bbox, area_nm2) in rows {
                let selected = session.selected_region == Some((pid, rid));
                let (badge, p_fill, p_stroke, p_text) = match (kind, dark) {
                    (DiffRegionKind::Added, true) => (
                        "ADD",
                        Color32::from_rgb(20, 66, 36),
                        Color32::from_rgb(46, 160, 86),
                        Color32::from_rgb(134, 239, 172),
                    ),
                    (DiffRegionKind::Added, false) => (
                        "ADD",
                        Color32::from_rgb(220, 252, 231),
                        Color32::from_rgb(34, 197, 94),
                        Color32::from_rgb(21, 128, 61),
                    ),
                    (DiffRegionKind::Removed, true) => (
                        "DEL",
                        Color32::from_rgb(82, 26, 30),
                        Color32::from_rgb(175, 58, 66),
                        Color32::from_rgb(255, 150, 150),
                    ),
                    (DiffRegionKind::Removed, false) => (
                        "DEL",
                        Color32::from_rgb(254, 226, 226),
                        Color32::from_rgb(239, 68, 68),
                        Color32::from_rgb(153, 27, 27),
                    ),
                    (DiffRegionKind::Modified, true) => (
                        "MOD",
                        Color32::from_rgb(78, 56, 18),
                        Color32::from_rgb(180, 132, 36),
                        Color32::from_rgb(255, 214, 110),
                    ),
                    (DiffRegionKind::Modified, false) => (
                        "MOD",
                        Color32::from_rgb(254, 243, 199),
                        Color32::from_rgb(217, 119, 6),
                        Color32::from_rgb(146, 64, 14),
                    ),
                };
                let area_str = match units.primary {
                    DisplayUnit::Mm => format!("{:.4} mm²", (area_nm2 as f64) / 1.0e12),
                    DisplayUnit::Mil => {
                        format!("{:.2} mil²", (area_nm2 as f64) / (25_400.0 * 25_400.0))
                    }
                    DisplayUnit::Inch => format!(
                        "{:.6} in²",
                        (area_nm2 as f64) / (25_400_000.0 * 25_400_000.0)
                    ),
                };
                let loc_str = units.format_point(center);

                let (rect, resp) = ui.allocate_exact_size(
                    egui::vec2(ui.available_width(), 24.0),
                    egui::Sense::click(),
                );
                if ui.is_rect_visible(rect) {
                    if selected {
                        ui.painter().rect_filled(
                            rect,
                            egui::CornerRadius::same(4),
                            ui.visuals().selection.bg_fill,
                        );
                    } else if resp.hovered() {
                        ui.painter().rect_filled(
                            rect,
                            egui::CornerRadius::same(4),
                            ui.visuals().widgets.hovered.weak_bg_fill,
                        );
                    }
                    let x0 = rect.left() + 6.0;
                    let cy = rect.center().y;
                    let fg = if selected {
                        ui.visuals().selection.stroke.color
                    } else {
                        ui.visuals().strong_text_color()
                    };
                    let fg_sub = if selected {
                        ui.visuals().selection.stroke.color.gamma_multiply(0.85)
                    } else {
                        ui.visuals().text_color()
                    };

                    // Rounded Delta pill
                    let pill_rect =
                        egui::Rect::from_min_size(egui::pos2(x0, cy - 8.0), egui::vec2(40.0, 16.0));
                    ui.painter().rect(
                        pill_rect,
                        egui::CornerRadius::same(4),
                        p_fill,
                        egui::Stroke::new(1.0, p_stroke),
                        egui::StrokeKind::Inside,
                    );
                    let pg = ui.painter().layout_no_wrap(
                        badge.to_owned(),
                        egui::FontId::proportional(crate::widgets::FONT_SIZE_META),
                        p_text,
                    );
                    ui.painter().galley(
                        egui::pos2(
                            pill_rect.center().x - pg.size().x * 0.5,
                            pill_rect.center().y - pg.size().y * 0.5,
                        ),
                        pg,
                        p_text,
                    );

                    // Layer column
                    let mut ljob = egui::text::LayoutJob::simple_singleline(
                        pair_label,
                        egui::FontId::proportional(crate::widgets::FONT_SIZE_BODY),
                        fg,
                    );
                    ljob.wrap.max_width = col_layer - 10.0;
                    ljob.wrap.max_rows = 1;
                    ljob.wrap.break_anywhere = true;
                    let lg = ui.painter().layout_job(ljob);
                    ui.painter()
                        .galley(egui::pos2(x0 + col_delta, cy - lg.size().y * 0.5), lg, fg);

                    // Location column
                    let loc_g = ui.painter().layout_no_wrap(
                        loc_str,
                        egui::FontId::monospace(crate::widgets::FONT_SIZE_BODY),
                        fg_sub,
                    );
                    ui.painter().galley(
                        egui::pos2(x0 + col_delta + col_layer, cy - loc_g.size().y * 0.5),
                        loc_g,
                        fg_sub,
                    );

                    // Area column
                    let area_g = ui.painter().layout_no_wrap(
                        area_str,
                        egui::FontId::monospace(crate::widgets::FONT_SIZE_BODY),
                        fg_sub,
                    );
                    ui.painter().galley(
                        egui::pos2(
                            x0 + col_delta + col_layer + col_loc,
                            cy - area_g.size().y * 0.5,
                        ),
                        area_g,
                        fg_sub,
                    );
                }

                if resp.clicked() {
                    session.selected_region = Some((pid, rid));
                    session.highlight_bbox = Some(bbox);
                    session.highlight_point = None;
                    actions.push(DiffUiAction::JumpToBBox {
                        bbox,
                        pair_id: Some(pid),
                    });
                }
            }
        });
    crate::widgets::paint_scroll_bottom_fade(ui, &scroll_out, panel_bg);

    actions
}

fn format_drill_item(item: &DrillDiffItem, units: &UnitsConfig) -> String {
    let tag = match item.kind {
        DrillChangeKind::Added => "[ADD]",
        DrillChangeKind::Removed => "[DEL]",
        DrillChangeKind::Resized { .. } => "[RESIZE]",
        DrillChangeKind::PlatingOrSpanChanged => "[ATTR]",
    };
    let kind_s = if item.is_slot { "Slot" } else { "Hole" };
    match item.kind {
        DrillChangeKind::Resized {
            old_diam_nm,
            new_diam_nm,
        } => format!(
            "{tag} {kind_s} {} → {} @ {}",
            units.format_len(old_diam_nm),
            units.format_len(new_diam_nm),
            units.format_point(item.location_nm),
        ),
        _ => format!(
            "{tag} {kind_s} {} @ {}",
            units.format_len(item.diameter_nm),
            units.format_point(item.location_nm),
        ),
    }
}

struct DiffSemanticColors {
    added: Color32,
    removed: Color32,
    modified: Color32,
}

impl DiffSemanticColors {
    fn for_theme(dark_mode: bool) -> Self {
        if dark_mode {
            Self {
                added: Color32::from_rgb(0x4A, 0xDE, 0x80),
                removed: Color32::from_rgb(0xFF, 0x6B, 0x6B),
                modified: Color32::from_rgb(0xFB, 0xBF, 0x24),
            }
        } else {
            Self {
                added: Color32::from_rgb(21, 128, 61),
                removed: Color32::from_rgb(185, 28, 28),
                modified: Color32::from_rgb(180, 83, 9),
            }
        }
    }
}

fn basename(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}
