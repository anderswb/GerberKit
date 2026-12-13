//! Drills & Apertures summary panels and feature highlight collection.

use std::collections::BTreeMap;

use egui::Color32;
use pcb_ir::{ApertureId, Board, LayerDisplay, LayerSpan, PointNm, PrimitiveKind};

use crate::config::UnitsConfig;

use super::inspector::aperture_summary;

/// Active highlight selection from the Drills & Apertures view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolHighlight {
    None,
    DrillDiameter {
        diameter_nm: i64,
        plated: bool,
    },
    Aperture {
        layer_idx: usize,
        aperture_id: ApertureId,
    },
}

/// Cached Drills & Apertures summary statistics computed once per `(board_gen, layer_revs)`.
#[derive(Debug, Default, Clone)]
pub struct DrillsAndAperturesStats {
    pub drill_stats: BTreeMap<(i64, bool), (usize, usize, Option<LayerSpan>)>,
    /// Per-layer aperture flash counts indexed by `[layer_idx][aperture_idx]`.
    pub aperture_flash_counts: Vec<Vec<usize>>,
}

impl DrillsAndAperturesStats {
    pub fn compute(board: &Board) -> Self {
        let mut drill_stats: BTreeMap<(i64, bool), (usize, usize, Option<LayerSpan>)> =
            BTreeMap::new();
        let mut aperture_flash_counts = Vec::with_capacity(board.layers.len());

        for layer in &board.layers {
            let mut counts = vec![0usize; layer.apertures.len()];
            for prim in &layer.primitives {
                match &prim.kind {
                    PrimitiveKind::DrillHit {
                        finished_diameter_nm,
                        plated,
                        span,
                        ..
                    } => {
                        let entry = drill_stats
                            .entry((*finished_diameter_nm, *plated))
                            .or_insert((0, 0, Some(*span)));
                        entry.0 += 1;
                    }
                    PrimitiveKind::DrillSlot {
                        width_nm,
                        plated,
                        span,
                        ..
                    } => {
                        let entry =
                            drill_stats
                                .entry((*width_nm, *plated))
                                .or_insert((0, 0, Some(*span)));
                        entry.1 += 1;
                    }
                    PrimitiveKind::Flash { aperture_id, .. } => {
                        if let Some(c) = counts.get_mut(aperture_id.0 as usize) {
                            *c += 1;
                        }
                    }
                    _ => {}
                }
            }
            aperture_flash_counts.push(counts);
        }

        Self {
            drill_stats,
            aperture_flash_counts,
        }
    }
}

fn show_highlight_toolbar(
    ui: &mut egui::Ui,
    board: &Board,
    highlight: &mut ToolHighlight,
    highlighted_features: &[(usize, usize)],
    zoom_cursor: &mut usize,
) -> Option<PointNm> {
    let mut jump_to: Option<PointNm> = None;
    if *highlight != ToolHighlight::None {
        ui.horizontal(|ui| {
            ui.small(format!("{} highlighted", highlighted_features.len()));
            if !highlighted_features.is_empty() && ui.small_button("Zoom to Next").clicked() {
                let idx = *zoom_cursor % highlighted_features.len();
                *zoom_cursor = idx + 1;
                let (li, pi) = highlighted_features[idx];
                if let Some(layer) = board.layers.get(li)
                    && let Some(prim) = layer.primitives.get(pi)
                    && let Some(bb) = pcb_geom::compute_primitive_bbox(prim, layer)
                {
                    jump_to = Some(bb.center());
                }
            }
            if ui.small_button("Clear").clicked() {
                *highlight = ToolHighlight::None;
                *zoom_cursor = 0;
            }
        });
    }
    jump_to
}

/// Draw the Drills summary panel with "highlight all", "Zoom to Next", and "Report" button.
/// Returns `(Option<point_nm>, open_code_report)`.
pub fn show_drills_panel(
    ui: &mut egui::Ui,
    board: &Board,
    stats: &DrillsAndAperturesStats,
    highlight: &mut ToolHighlight,
    highlighted_features: &[(usize, usize)],
    zoom_cursor: &mut usize,
    units: &UnitsConfig,
) -> (Option<PointNm>, bool) {
    let mut open_report = false;
    ui.horizontal(|ui| {
        ui.strong("Drills");
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui
                .small_button("Report")
                .on_hover_text("Open Drill Code Statistics Report")
                .clicked()
            {
                open_report = true;
            }
        });
    });
    let jump_to = show_highlight_toolbar(ui, board, highlight, highlighted_features, zoom_cursor);
    ui.separator();

    let drill_stats = &stats.drill_stats;

    egui::ScrollArea::vertical().show(ui, |ui| {
        if let Some((&(min_dia, _), _)) = drill_stats.iter().next() {
            let accent = if ui.visuals().dark_mode {
                Color32::from_rgb(130, 210, 255)
            } else {
                Color32::from_rgb(0, 102, 180)
            };
            ui.colored_label(
                accent,
                format!("Smallest Drill: {}", units.format_len(min_dia)),
            );
            ui.add_space(4.0);
        }

        if drill_stats.is_empty() {
            ui.weak("No drill tools found.");
        } else {
            ui.label(format!("Drill Tools ({})", drill_stats.len()));
            ui.add_space(4.0);
            let avail_w = ui.available_width().max(210.0);
            let col_slots = 40.0;
            let col_holes = 48.0;
            let col_diam = 76.0;
            let muted_hdr = ui.visuals().text_color().gamma_multiply(0.75);

            // Column header row
            {
                let (hdr_rect, _) =
                    ui.allocate_exact_size(egui::vec2(avail_w, 18.0), egui::Sense::hover());
                let cy = hdr_rect.center().y;
                let left = hdr_rect.left() + 6.0;
                let right = hdr_rect.right() - 6.0;
                let paint_l = |x: f32, t: &str| {
                    let g = ui.painter().layout_no_wrap(
                        t.to_owned(),
                        egui::FontId::proportional(11.0),
                        muted_hdr,
                    );
                    ui.painter()
                        .galley(egui::pos2(x, cy - g.size().y * 0.5), g, muted_hdr);
                };
                let paint_r = |xr: f32, t: &str| {
                    let g = ui.painter().layout_no_wrap(
                        t.to_owned(),
                        egui::FontId::proportional(11.0),
                        muted_hdr,
                    );
                    ui.painter().galley(
                        egui::pos2(xr - g.size().x, cy - g.size().y * 0.5),
                        g,
                        muted_hdr,
                    );
                };
                paint_l(left, "Diam");
                paint_l(left + col_diam, "Type");
                paint_r(right - col_slots - 6.0, "Holes");
                paint_r(right, "Slots");
            }

            ui.spacing_mut().item_spacing.y = 2.0;
            for (&(dia_nm, plated), &(hits, slots, span)) in drill_stats {
                let target = ToolHighlight::DrillDiameter {
                    diameter_nm: dia_nm,
                    plated,
                };
                let selected = *highlight == target;
                let badge = if plated { "PTH" } else { "NPTH" };
                let span_s = match span {
                    Some(LayerSpan::Blind { from, to }) => format!(" Bld {from}-{to}"),
                    Some(LayerSpan::Buried { from, to }) => format!(" Bur {from}-{to}"),
                    Some(LayerSpan::Backdrill { from, to }) => format!(" BD {from}-{to}"),
                    _ => String::new(),
                };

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

                    let left = rect.left() + 6.0;
                    let right = rect.right() - 6.0;
                    let cy = rect.center().y;
                    let fg = if selected {
                        ui.visuals().selection.stroke.color
                    } else {
                        ui.visuals().strong_text_color()
                    };
                    let fg_num = if selected {
                        ui.visuals().selection.stroke.color
                    } else {
                        ui.visuals().text_color()
                    };

                    // Diameter
                    let dg = ui.painter().layout_no_wrap(
                        units.format_len(dia_nm),
                        egui::FontId::proportional(12.0),
                        fg,
                    );
                    ui.painter()
                        .galley(egui::pos2(left, cy - dg.size().y * 0.5), dg, fg);

                    // Compact rounded PTH / NPTH pill (matching Inspector)
                    let pill_x = left + col_diam;
                    let pill_fg = fg;
                    let pg = ui.painter().layout_no_wrap(
                        badge.to_owned(),
                        egui::FontId::proportional(10.5),
                        pill_fg,
                    );
                    let pill_w = pg.size().x + 10.0;
                    let pill_rect = egui::Rect::from_min_size(
                        egui::pos2(pill_x, cy - 8.0),
                        egui::vec2(pill_w, 16.0),
                    );
                    ui.painter().rect(
                        pill_rect,
                        egui::CornerRadius::same(4),
                        ui.visuals().widgets.inactive.weak_bg_fill,
                        ui.visuals().widgets.noninteractive.bg_stroke,
                        egui::StrokeKind::Inside,
                    );
                    ui.painter().galley(
                        egui::pos2(
                            pill_rect.center().x - pg.size().x * 0.5,
                            pill_rect.center().y - pg.size().y * 0.5,
                        ),
                        pg,
                        pill_fg,
                    );
                    if !span_s.is_empty() {
                        let sg = ui.painter().layout_no_wrap(
                            span_s,
                            egui::FontId::proportional(10.5),
                            fg_num,
                        );
                        ui.painter().galley(
                            egui::pos2(pill_rect.right() + 3.0, cy - sg.size().y * 0.5),
                            sg,
                            fg_num,
                        );
                    }

                    // Right-aligned Holes
                    let hg = ui.painter().layout_no_wrap(
                        hits.to_string(),
                        egui::FontId::monospace(11.5),
                        fg_num,
                    );
                    let holes_right = (right - col_slots - 6.0).max(left + col_diam + col_holes);
                    ui.painter().galley(
                        egui::pos2(holes_right - hg.size().x, cy - hg.size().y * 0.5),
                        hg,
                        fg_num,
                    );

                    // Right-aligned Slots
                    let slg = ui.painter().layout_no_wrap(
                        slots.to_string(),
                        egui::FontId::monospace(11.5),
                        fg_num,
                    );
                    ui.painter().galley(
                        egui::pos2(right - slg.size().x, cy - slg.size().y * 0.5),
                        slg,
                        fg_num,
                    );
                }

                if resp
                    .on_hover_text("Click to highlight all holes of this diameter")
                    .clicked()
                {
                    *highlight = if selected {
                        ToolHighlight::None
                    } else {
                        target
                    };
                    *zoom_cursor = 0;
                }
            }
        }
    });

    (jump_to, open_report)
}

/// Draw the Gerber Apertures summary panel with "highlight all", "Zoom to Next", and "Report" button.
/// Returns `(Option<point_nm>, open_code_report)`.
pub fn show_apertures_panel(
    ui: &mut egui::Ui,
    board: &Board,
    stats: &DrillsAndAperturesStats,
    highlight: &mut ToolHighlight,
    highlighted_features: &[(usize, usize)],
    zoom_cursor: &mut usize,
    units: &UnitsConfig,
) -> (Option<PointNm>, bool) {
    let mut open_report = false;
    ui.horizontal(|ui| {
        ui.strong("Apertures");
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui
                .small_button("Report")
                .on_hover_text("Open Gerber Code Statistics Report")
                .clicked()
            {
                open_report = true;
            }
        });
    });
    let jump_to = show_highlight_toolbar(ui, board, highlight, highlighted_features, zoom_cursor);
    ui.separator();

    egui::ScrollArea::vertical().show(ui, |ui| {
        let mut any_apertures = false;
        for (layer_idx, layer) in board.layers.iter().enumerate() {
            if layer.apertures.is_empty() {
                continue;
            }
            any_apertures = true;
            let counts = stats
                .aperture_flash_counts
                .get(layer_idx)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            ui.collapsing(
                format!("{} ({})", layer.name, layer.apertures.len()),
                |ui| {
                    for (ap_idx, ap) in layer.apertures.iter().enumerate() {
                        let target = ToolHighlight::Aperture {
                            layer_idx,
                            aperture_id: ap.id,
                        };
                        let selected = *highlight == target;
                        let desc = aperture_summary(&ap.shape, units);
                        let cnt = counts.get(ap_idx).copied().unwrap_or(0);
                        let label = format!("D{}  {desc}  ({cnt}×)", ap.d_code);
                        let resp = ui.add_enabled(
                            cnt > 0 || selected,
                            egui::Button::selectable(selected, label),
                        );
                        let resp = if cnt == 0 && !selected {
                            resp.on_disabled_hover_text("No flashes using this aperture")
                        } else {
                            resp
                        };
                        if resp.clicked() {
                            *highlight = if selected {
                                ToolHighlight::None
                            } else {
                                target
                            };
                            *zoom_cursor = 0;
                        }
                    }
                },
            );
        }
        if !any_apertures {
            ui.weak("No Gerber apertures found.");
        }
    });

    (jump_to, open_report)
}

/// Collect all `(layer_idx, prim_idx)` matching the active [`ToolHighlight`].
pub fn collect_highlighted_features(
    board: &Board,
    layer_displays: &[LayerDisplay],
    highlight: &ToolHighlight,
) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    match *highlight {
        ToolHighlight::None => {}
        ToolHighlight::DrillDiameter {
            diameter_nm,
            plated,
        } => {
            for (li, layer) in board.layers.iter().enumerate() {
                if !layer_displays.get(li).is_some_and(|d| d.visible) {
                    continue;
                }
                for (pi, prim) in layer.primitives.iter().enumerate() {
                    match prim.kind {
                        PrimitiveKind::DrillHit {
                            finished_diameter_nm,
                            plated: p,
                            ..
                        } if finished_diameter_nm == diameter_nm && p == plated => {
                            out.push((li, pi));
                        }
                        PrimitiveKind::DrillSlot {
                            width_nm,
                            plated: p,
                            ..
                        } if width_nm == diameter_nm && p == plated => {
                            out.push((li, pi));
                        }
                        _ => {}
                    }
                }
            }
        }
        ToolHighlight::Aperture {
            layer_idx,
            aperture_id,
        } => {
            if let Some(layer) = board.layers.get(layer_idx) {
                for (pi, prim) in layer.primitives.iter().enumerate() {
                    if let PrimitiveKind::Flash {
                        aperture_id: aid, ..
                    } = prim.kind
                        && aid == aperture_id
                    {
                        out.push((layer_idx, pi));
                    }
                }
            }
        }
    }
    out
}
