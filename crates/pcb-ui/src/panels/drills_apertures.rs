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

/// Draw the Drills summary panel with "highlight all" and "Zoom to Next".
/// Returns `Some(point_nm)` if the user clicked "Zoom to Next" on a highlighted tool.
pub fn show_drills_panel(
    ui: &mut egui::Ui,
    board: &Board,
    stats: &DrillsAndAperturesStats,
    highlight: &mut ToolHighlight,
    highlighted_features: &[(usize, usize)],
    zoom_cursor: &mut usize,
    units: &UnitsConfig,
) -> Option<PointNm> {
    ui.strong("Drills");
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
            egui::Grid::new("drills_summary_grid")
                .striped(true)
                .spacing([8.0, 3.0])
                .show(ui, |ui| {
                    ui.strong("Diam");
                    ui.strong("Type");
                    ui.strong("Holes");
                    ui.strong("Slots");
                    ui.end_row();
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
                        if ui
                            .selectable_label(selected, units.format_len(dia_nm))
                            .clicked()
                        {
                            *highlight = if selected {
                                ToolHighlight::None
                            } else {
                                target
                            };
                            *zoom_cursor = 0;
                        }
                        ui.label(format!("{badge}{span_s}"));
                        ui.monospace(hits.to_string());
                        ui.monospace(slots.to_string());
                        ui.end_row();
                    }
                });
        }
    });

    jump_to
}

/// Draw the Gerber Apertures summary panel with "highlight all" and "Zoom to Next".
/// Returns `Some(point_nm)` if the user clicked "Zoom to Next" on a highlighted aperture.
pub fn show_apertures_panel(
    ui: &mut egui::Ui,
    board: &Board,
    stats: &DrillsAndAperturesStats,
    highlight: &mut ToolHighlight,
    highlighted_features: &[(usize, usize)],
    zoom_cursor: &mut usize,
    units: &UnitsConfig,
) -> Option<PointNm> {
    ui.strong("Apertures");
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

    jump_to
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
