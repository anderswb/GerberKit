//! Drills & Apertures summary panels and feature highlight collection.

use std::collections::BTreeMap;

use egui::{Color32, CornerRadius, RichText};
use pcb_ir::{
    ApertureId, ApertureShape, Board, ContourSegment, LayerDisplay, LayerParseStats, LayerRole,
    LayerSpan, PointNm, PrimitiveKind,
};

use crate::config::UnitsConfig;
use crate::widgets::{secondary_text_color, warning_amber};

use super::inspector::aperture_summary;
use super::layers::format_drill_span_label;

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

/// Sort column for the flat Apertures table (`CAM-11`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ApertureSortColumn {
    #[default]
    DCode,
    Shape,
    Size,
    Layer,
    Flashes,
    Draws,
}

#[derive(Debug, Clone)]
pub struct DrillToolRow {
    pub tool_number: Option<u32>,
    pub diameter_nm: i64,
    pub tolerance: Option<(i64, i64)>,
    pub plated: bool,
    pub span: LayerSpan,
    pub hits: usize,
    pub slots: usize,
    pub total_slot_len_nm: i64,
}

#[derive(Debug, Clone)]
pub struct DrillFileSpanEntry {
    pub layer_name: String,
    pub plated: bool,
    pub span: LayerSpan,
    pub valid_span: bool,
}

#[derive(Debug, Clone)]
pub struct ApertureFlatRow {
    pub layer_idx: usize,
    pub layer_name: String,
    pub aperture_id: ApertureId,
    pub d_code: i32,
    pub shape_kind: &'static str,
    pub size_key_nm: i64,
    pub flashes: u64,
    pub draws: u64,
}

/// Cached Drills & Apertures summary statistics computed once per `(board_gen, layer_revs)`.
#[derive(Debug, Default, Clone)]
pub struct DrillsAndAperturesStats {
    pub copper_count: usize,
    pub drill_rows: Vec<DrillToolRow>,
    pub drill_file_spans: Vec<DrillFileSpanEntry>,
    pub aperture_rows: Vec<ApertureFlatRow>,
    /// Per-layer `(flashes, draws)` counts indexed by `[layer_idx][aperture_idx]`.
    pub aperture_counts: Vec<Vec<(u64, u64)>>,
}

fn contour_path_length_nm(path: &[ContourSegment]) -> i64 {
    let mut total = 0.0f64;
    for seg in path {
        match *seg {
            ContourSegment::Line { start, end } => {
                let dx = (end.x - start.x) as f64;
                let dy = (end.y - start.y) as f64;
                total += dx.hypot(dy);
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

fn span_is_valid(span: LayerSpan, copper_count: usize) -> bool {
    let max_l = copper_count.max(1) as u16;
    match span {
        LayerSpan::ThroughHole => true,
        LayerSpan::Blind { from, to }
        | LayerSpan::Buried { from, to }
        | LayerSpan::Backdrill { from, to } => from >= 1 && to >= 1 && from <= max_l && to <= max_l,
    }
}

fn aperture_shape_kind_and_size(shape: &ApertureShape) -> (&'static str, i64) {
    match shape {
        ApertureShape::Circle { diameter_nm, .. } => ("Circle", *diameter_nm),
        ApertureShape::Rectangle {
            width_nm,
            height_nm,
            ..
        } => ("Rect", (*width_nm).max(*height_nm)),
        ApertureShape::Obround {
            width_nm,
            height_nm,
            ..
        } => ("Obround", (*width_nm).max(*height_nm)),
        ApertureShape::Polygon {
            outer_diameter_nm, ..
        } => ("Polygon", *outer_diameter_nm),
        ApertureShape::Macro { .. } => ("Macro", 0),
    }
}

fn span_sort_key(span: LayerSpan) -> (u8, u16, u16) {
    match span {
        LayerSpan::ThroughHole => (0, 0, 0),
        LayerSpan::Blind { from, to } => (1, from, to),
        LayerSpan::Buried { from, to } => (2, from, to),
        LayerSpan::Backdrill { from, to } => (3, from, to),
    }
}

impl DrillsAndAperturesStats {
    pub fn compute(board: &Board) -> Self {
        let copper_count = board
            .layers
            .iter()
            .filter(|l| matches!(l.role, LayerRole::Copper { .. }))
            .count()
            .max(2);

        // Key by (diameter_nm, plated, span_sort_key, tool_number) for clean grouping
        #[allow(clippy::type_complexity)]
        let mut drill_map: BTreeMap<
            (i64, bool, (u8, u16, u16), Option<u32>),
            DrillToolRow,
        > = BTreeMap::new();
        let mut drill_file_spans = Vec::new();
        let mut aperture_rows = Vec::new();
        let mut aperture_counts = Vec::with_capacity(board.layers.len());

        for (layer_idx, layer) in board.layers.iter().enumerate() {
            if let LayerRole::Drill { plated, span, .. } = layer.role {
                drill_file_spans.push(DrillFileSpanEntry {
                    layer_name: layer.name.clone(),
                    plated,
                    span,
                    valid_span: span_is_valid(span, copper_count),
                });
            }

            let mut counts = vec![(0u64, 0u64); layer.apertures.len()];
            // Populate from GerberCodeStats when available (has both D03 flashes and D01 draws)
            if let Some(LayerParseStats::Gerber(gs)) = &layer.parse_stats {
                for (&raw_id, &(flashes, draws, _moves)) in &gs.aperture_usage {
                    if let Some(c) = counts.get_mut(raw_id as usize) {
                        *c = (flashes, draws);
                    }
                }
            }

            let has_gerber_stats = matches!(layer.parse_stats, Some(LayerParseStats::Gerber(_)));
            for prim in &layer.primitives {
                let tol = if prim.meta_id.is_none() {
                    None
                } else {
                    board.meta.get(prim.meta_id).drill_tolerance
                };
                match &prim.kind {
                    PrimitiveKind::DrillHit {
                        finished_diameter_nm,
                        plated,
                        span,
                        tool_number,
                        ..
                    } => {
                        let key = (
                            *finished_diameter_nm,
                            *plated,
                            span_sort_key(*span),
                            *tool_number,
                        );
                        let row = drill_map.entry(key).or_insert_with(|| DrillToolRow {
                            tool_number: *tool_number,
                            diameter_nm: *finished_diameter_nm,
                            tolerance: tol,
                            plated: *plated,
                            span: *span,
                            hits: 0,
                            slots: 0,
                            total_slot_len_nm: 0,
                        });
                        row.hits += 1;
                        if row.tolerance.is_none() && tol.is_some() {
                            row.tolerance = tol;
                        }
                    }
                    PrimitiveKind::DrillSlot {
                        path,
                        width_nm,
                        plated,
                        span,
                        tool_number,
                    } => {
                        let key = (*width_nm, *plated, span_sort_key(*span), *tool_number);
                        let row = drill_map.entry(key).or_insert_with(|| DrillToolRow {
                            tool_number: *tool_number,
                            diameter_nm: *width_nm,
                            tolerance: tol,
                            plated: *plated,
                            span: *span,
                            hits: 0,
                            slots: 0,
                            total_slot_len_nm: 0,
                        });
                        row.slots += 1;
                        row.total_slot_len_nm = row
                            .total_slot_len_nm
                            .saturating_add(contour_path_length_nm(path));
                        if row.tolerance.is_none() && tol.is_some() {
                            row.tolerance = tol;
                        }
                    }
                    PrimitiveKind::Flash { aperture_id, .. } if !has_gerber_stats => {
                        if let Some(c) = counts.get_mut(aperture_id.0 as usize) {
                            c.0 += 1;
                        }
                    }
                    _ => {}
                }
            }

            for (ap_idx, ap) in layer.apertures.iter().enumerate() {
                let (flashes, draws) = counts.get(ap_idx).copied().unwrap_or((0, 0));
                let (shape_kind, size_key_nm) = aperture_shape_kind_and_size(&ap.shape);
                aperture_rows.push(ApertureFlatRow {
                    layer_idx,
                    layer_name: layer.name.clone(),
                    aperture_id: ap.id,
                    d_code: ap.d_code,
                    shape_kind,
                    size_key_nm,
                    flashes,
                    draws,
                });
            }
            aperture_counts.push(counts);
        }

        Self {
            copper_count,
            drill_rows: drill_map.into_values().collect(),
            drill_file_spans,
            aperture_rows,
            aperture_counts,
        }
    }
}

fn show_highlight_toolbar(
    ui: &mut egui::Ui,
    board: &Board,
    highlight: &mut ToolHighlight,
    highlighted_features: &[(usize, usize)],
    zoom_cursor: &mut usize,
    dim_non_drill: Option<&mut bool>,
) -> Option<PointNm> {
    let mut jump_to: Option<PointNm> = None;
    if *highlight != ToolHighlight::None {
        ui.horizontal_wrapped(|ui| {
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
            if let Some(dim) = dim_non_drill
                && matches!(highlight, ToolHighlight::DrillDiameter { .. })
            {
                ui.checkbox(dim, "Dim non-drills").on_hover_text(
                    "Temporarily dim non-drill layers to 25% opacity while inspecting holes",
                );
            }
            if ui.small_button("Clear").clicked() {
                *highlight = ToolHighlight::None;
                *zoom_cursor = 0;
            }
        });
    }
    jump_to
}

/// Compact Drill Span Stackup Bar visualizing each drill file's vertical span across `L1..LN`.
fn show_drill_span_stackup_bar(ui: &mut egui::Ui, stats: &DrillsAndAperturesStats) {
    if stats.drill_file_spans.is_empty() {
        return;
    }
    let dark = ui.visuals().dark_mode;
    let sec_col = secondary_text_color(dark);
    let amber = warning_amber(dark);
    let max_l = stats.copper_count.max(2);

    egui::Frame::NONE
        .fill(ui.visuals().faint_bg_color)
        .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
        .corner_radius(CornerRadius::same(5))
        .inner_margin(egui::Margin::symmetric(8, 6))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("Drill Span Stackup (L1–L{max_l})"))
                        .size(crate::widgets::FONT_SIZE_BODY)
                        .strong(),
                );
            });
            ui.add_space(3.0);
            let bar_w = (ui.available_width() - 4.0).max(120.0);
            for entry in &stats.drill_file_spans {
                let (from, to) = match entry.span {
                    LayerSpan::ThroughHole => (1u16, max_l as u16),
                    LayerSpan::Blind { from, to }
                    | LayerSpan::Buried { from, to }
                    | LayerSpan::Backdrill { from, to } => (from.min(to), from.max(to)),
                };
                let span_lbl = format_drill_span_label(entry.span, max_l);
                let (rect, resp) =
                    ui.allocate_exact_size(egui::vec2(bar_w, 16.0), egui::Sense::hover());
                if ui.is_rect_visible(rect) {
                    let track_left = rect.left() + 82.0;
                    let track_right = (rect.right() - 4.0).max(track_left + 40.0);
                    let track_w = track_right - track_left;

                    // Left label
                    let lbl_col = if entry.valid_span { sec_col } else { amber };
                    let mut job = egui::text::LayoutJob::simple_singleline(
                        span_lbl.clone(),
                        egui::FontId::proportional(crate::widgets::FONT_SIZE_META),
                        lbl_col,
                    );
                    job.wrap.max_width = 78.0;
                    job.wrap.max_rows = 1;
                    let galley = ui.painter().layout_job(job);
                    ui.painter().galley(
                        egui::pos2(rect.left(), rect.center().y - galley.size().y * 0.5),
                        galley,
                        lbl_col,
                    );

                    // Background track + copper layer ticks
                    let track_rect = egui::Rect::from_min_max(
                        egui::pos2(track_left, rect.center().y - 3.5),
                        egui::pos2(track_right, rect.center().y + 3.5),
                    );
                    ui.painter().rect_filled(
                        track_rect,
                        CornerRadius::same(2),
                        ui.visuals().widgets.inactive.weak_bg_fill,
                    );
                    let denom = (max_l.saturating_sub(1)).max(1) as f32;
                    let f_clamped = (from.saturating_sub(1) as f32 / denom).clamp(0.0, 1.0);
                    let t_clamped = (to.saturating_sub(1) as f32 / denom).clamp(0.0, 1.0);
                    let seg_x0 = track_left + f_clamped * track_w;
                    let seg_x1 = (track_left + t_clamped * track_w).max(seg_x0 + 6.0);
                    let seg_col = if !entry.valid_span {
                        amber
                    } else if entry.plated {
                        if dark {
                            Color32::from_rgb(100, 195, 255)
                        } else {
                            Color32::from_rgb(0, 102, 185)
                        }
                    } else {
                        if dark {
                            Color32::from_rgb(240, 165, 75)
                        } else {
                            Color32::from_rgb(180, 95, 0)
                        }
                    };
                    let seg_rect = egui::Rect::from_min_max(
                        egui::pos2(seg_x0, rect.center().y - 3.5),
                        egui::pos2(seg_x1, rect.center().y + 3.5),
                    );
                    ui.painter()
                        .rect_filled(seg_rect, CornerRadius::same(2), seg_col);
                }
                let tip = if entry.valid_span {
                    format!(
                        "{} — {} ({})",
                        entry.layer_name,
                        span_lbl,
                        if entry.plated { "PTH" } else { "NPTH" }
                    )
                } else {
                    format!(
                        "{} — {} exceeds detected copper stackup (L1–L{})!",
                        entry.layer_name, span_lbl, max_l
                    )
                };
                resp.on_hover_text(tip);
            }
        });
}

/// Draw the Drills summary panel with stackup span bar, expanded columns, summary footer,
/// "highlight all", "Dim non-drills", "Zoom to Next", and "Report" button.
/// Returns `(Option<point_nm>, open_code_report)`.
#[allow(clippy::too_many_arguments)]
pub fn show_drills_panel(
    ui: &mut egui::Ui,
    board: &Board,
    stats: &DrillsAndAperturesStats,
    highlight: &mut ToolHighlight,
    highlighted_features: &[(usize, usize)],
    zoom_cursor: &mut usize,
    dim_non_drill: &mut bool,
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
    let jump_to = show_highlight_toolbar(
        ui,
        board,
        highlight,
        highlighted_features,
        zoom_cursor,
        Some(dim_non_drill),
    );
    ui.separator();

    let rows = &stats.drill_rows;
    let has_slots = rows.iter().any(|r| r.slots > 0);
    let has_tol = rows.iter().any(|r| r.tolerance.is_some());
    let board_thickness_nm = board.specs.as_ref().and_then(|s| s.total_thickness_nm);
    let dark = ui.visuals().dark_mode;
    let amber = warning_amber(dark);
    let sec_col = secondary_text_color(dark);

    let total_pth: usize = rows
        .iter()
        .filter(|r| r.plated)
        .map(|r| r.hits + r.slots)
        .sum();
    let total_npth: usize = rows
        .iter()
        .filter(|r| !r.plated)
        .map(|r| r.hits + r.slots)
        .sum();
    let total_all = total_pth + total_npth;

    egui::ScrollArea::both()
        .id_salt("drills_table_scroll")
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
        .show(ui, |ui| {
            show_drill_span_stackup_bar(ui, stats);
            if !stats.drill_file_spans.is_empty() {
                ui.add_space(6.0);
            }

            if let Some(min_row) = rows.first() {
                let accent = if dark {
                    Color32::from_rgb(130, 210, 255)
                } else {
                    Color32::from_rgb(0, 102, 180)
                };
                ui.colored_label(
                    accent,
                    format!("Smallest Drill: {}", units.format_len(min_row.diameter_nm)),
                );
                ui.add_space(4.0);
            }

            if rows.is_empty() {
                ui.colored_label(sec_col, "No drill tools found.");
                return;
            }

            egui::Grid::new("drills_summary_grid")
                .striped(true)
                .spacing([10.0, 4.0])
                .show(ui, |ui| {
                    ui.strong("Tool");
                    ui.strong("Diameter");
                    if has_tol {
                        ui.strong("Tol");
                    }
                    ui.strong("Type");
                    ui.strong("Span");
                    ui.strong("Holes");
                    if has_slots {
                        ui.strong("Slots");
                        ui.strong("Slot Len");
                    }
                    if board_thickness_nm.is_some() {
                        ui.strong("Aspect").on_hover_text(
                            "Board thickness / hole diameter (>10:1 highlighted amber)",
                        );
                    }
                    ui.end_row();

                    for row in rows {
                        let target = ToolHighlight::DrillDiameter {
                            diameter_nm: row.diameter_nm,
                            plated: row.plated,
                        };
                        let selected = *highlight == target;
                        let tool_lbl = row
                            .tool_number
                            .map_or_else(|| "—".into(), |t| format!("T{t:02}"));

                        let tool_resp = ui
                            .add(
                                egui::Button::selectable(
                                    selected,
                                    RichText::new(tool_lbl).size(crate::widgets::FONT_SIZE_BODY),
                                )
                                .wrap_mode(egui::TextWrapMode::Extend),
                            )
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .on_hover_text("Click to highlight all holes of this diameter");

                        let dia_resp = ui
                            .add(
                                egui::Button::selectable(
                                    selected,
                                    RichText::new(units.format_len(row.diameter_nm))
                                        .size(crate::widgets::FONT_SIZE_BODY),
                                )
                                .wrap_mode(egui::TextWrapMode::Extend),
                            )
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .on_hover_text("Click to highlight all holes of this diameter");

                        if tool_resp.clicked() || dia_resp.clicked() {
                            *highlight = if selected {
                                ToolHighlight::None
                            } else {
                                target
                            };
                            *zoom_cursor = 0;
                        }

                        if has_tol {
                            if let Some((pos, neg)) = row.tolerance {
                                ui.label(
                                    RichText::new(format!(
                                        "+{}/-{}",
                                        units.format_val(pos),
                                        units.format_val(neg.abs())
                                    ))
                                    .size(crate::widgets::FONT_SIZE_BODY),
                                );
                            } else {
                                ui.colored_label(sec_col, "—");
                            }
                        }

                        ui.label(
                            RichText::new(if row.plated { "PTH" } else { "NPTH" })
                                .size(crate::widgets::FONT_SIZE_BODY),
                        );
                        ui.label(
                            RichText::new(format_drill_span_label(row.span, stats.copper_count))
                                .size(crate::widgets::FONT_SIZE_BODY),
                        );
                        ui.label(
                            RichText::new(row.hits.to_string())
                                .size(crate::widgets::FONT_SIZE_BODY),
                        );

                        if has_slots {
                            ui.label(
                                RichText::new(row.slots.to_string())
                                    .size(crate::widgets::FONT_SIZE_BODY),
                            );
                            if row.slots > 0 {
                                ui.label(
                                    RichText::new(units.format_len(row.total_slot_len_nm))
                                        .size(crate::widgets::FONT_SIZE_BODY),
                                );
                            } else {
                                ui.colored_label(sec_col, "—");
                            }
                        }

                        if let Some(thick_nm) = board_thickness_nm {
                            if row.diameter_nm > 0 {
                                let ratio = thick_nm as f64 / row.diameter_nm as f64;
                                let txt = format!("{ratio:.1}:1");
                                if ratio > 10.0 {
                                    ui.colored_label(
                                        amber,
                                        RichText::new(txt)
                                            .size(crate::widgets::FONT_SIZE_BODY)
                                            .strong(),
                                    )
                                    .on_hover_text("High drill aspect ratio (> 10:1)");
                                } else {
                                    ui.label(
                                        RichText::new(txt).size(crate::widgets::FONT_SIZE_BODY),
                                    );
                                }
                            } else {
                                ui.colored_label(sec_col, "—");
                            }
                        }

                        ui.end_row();
                    }
                });

            ui.add_space(6.0);
            ui.separator();
            ui.strong(format!(
                "Total: {total_all} (PTH {total_pth} · NPTH {total_npth})"
            ));
        });

    (jump_to, open_report)
}

/// Draw the Gerber Apertures summary panel with a flat sortable table (default) or
/// "Group by Layer" view, "highlight all", "Zoom to Next", and "Report" button.
/// Returns `(Option<point_nm>, open_code_report)`.
#[allow(clippy::too_many_arguments)]
pub fn show_apertures_panel(
    ui: &mut egui::Ui,
    board: &Board,
    stats: &DrillsAndAperturesStats,
    highlight: &mut ToolHighlight,
    highlighted_features: &[(usize, usize)],
    zoom_cursor: &mut usize,
    group_by_layer: &mut bool,
    sort_col: &mut ApertureSortColumn,
    sort_asc: &mut bool,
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
            if ui
                .selectable_label(*group_by_layer, "Group by Layer")
                .on_hover_text("Toggle between flat sortable table and per-layer grouped list")
                .clicked()
            {
                *group_by_layer = !*group_by_layer;
            }
        });
    });
    let jump_to = show_highlight_toolbar(
        ui,
        board,
        highlight,
        highlighted_features,
        zoom_cursor,
        None,
    );
    ui.separator();

    let sec_col = secondary_text_color(ui.visuals().dark_mode);

    if stats.aperture_rows.is_empty() {
        ui.colored_label(sec_col, "No Gerber apertures found.");
        return (jump_to, open_report);
    }

    if *group_by_layer {
        egui::ScrollArea::vertical()
            .id_salt("apertures_grouped_scroll")
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
            .show(ui, |ui| {
                for (layer_idx, layer) in board.layers.iter().enumerate() {
                    if layer.apertures.is_empty() {
                        continue;
                    }
                    let counts = stats
                        .aperture_counts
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
                                let (flashes, draws) =
                                    counts.get(ap_idx).copied().unwrap_or((0, 0));
                                let label =
                                    format!("D{}  {desc}  ({flashes}F / {draws}D)", ap.d_code);
                                let resp = ui
                                    .add_enabled(
                                        flashes > 0 || draws > 0 || selected,
                                        egui::Button::selectable(selected, label),
                                    )
                                    .on_disabled_hover_text("Aperture is defined but unused");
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
            });
    } else {
        // Flat sortable table (default, CAM-11)
        let mut indices: Vec<usize> = (0..stats.aperture_rows.len()).collect();
        indices.sort_by(|&a, &b| {
            let ra = &stats.aperture_rows[a];
            let rb = &stats.aperture_rows[b];
            let ord = match *sort_col {
                ApertureSortColumn::DCode => ra.d_code.cmp(&rb.d_code),
                ApertureSortColumn::Shape => ra.shape_kind.cmp(rb.shape_kind),
                ApertureSortColumn::Size => ra.size_key_nm.cmp(&rb.size_key_nm),
                ApertureSortColumn::Layer => ra.layer_name.cmp(&rb.layer_name),
                ApertureSortColumn::Flashes => ra.flashes.cmp(&rb.flashes),
                ApertureSortColumn::Draws => ra.draws.cmp(&rb.draws),
            };
            let ord = if *sort_asc { ord } else { ord.reverse() };
            ord.then_with(|| ra.layer_idx.cmp(&rb.layer_idx))
                .then_with(|| ra.d_code.cmp(&rb.d_code))
        });

        let sort_hdr = |ui: &mut egui::Ui,
                        col: ApertureSortColumn,
                        label: &str,
                        cur_col: &mut ApertureSortColumn,
                        cur_asc: &mut bool| {
            let suffix = if *cur_col == col {
                if *cur_asc { " ^" } else { " v" }
            } else {
                ""
            };
            if ui
                .add(
                    egui::Button::new(RichText::new(format!("{label}{suffix}")).strong())
                        .frame(false),
                )
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .clicked()
            {
                if *cur_col == col {
                    *cur_asc = !*cur_asc;
                } else {
                    *cur_col = col;
                    *cur_asc = true;
                }
            }
        };

        egui::ScrollArea::both()
            .id_salt("apertures_flat_scroll")
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
            .show(ui, |ui| {
                egui::Grid::new("apertures_flat_grid")
                    .striped(true)
                    .spacing([10.0, 3.0])
                    .show(ui, |ui| {
                        sort_hdr(ui, ApertureSortColumn::DCode, "D-Code", sort_col, sort_asc);
                        sort_hdr(ui, ApertureSortColumn::Shape, "Shape", sort_col, sort_asc);
                        sort_hdr(ui, ApertureSortColumn::Size, "Size", sort_col, sort_asc);
                        sort_hdr(ui, ApertureSortColumn::Layer, "Layer", sort_col, sort_asc);
                        sort_hdr(
                            ui,
                            ApertureSortColumn::Flashes,
                            "Flashes (D03)",
                            sort_col,
                            sort_asc,
                        );
                        sort_hdr(
                            ui,
                            ApertureSortColumn::Draws,
                            "Draws (D01)",
                            sort_col,
                            sort_asc,
                        );
                        ui.end_row();

                        for idx in indices {
                            let row = &stats.aperture_rows[idx];
                            let target = ToolHighlight::Aperture {
                                layer_idx: row.layer_idx,
                                aperture_id: row.aperture_id,
                            };
                            let selected = *highlight == target;
                            let size_desc = board
                                .layers
                                .get(row.layer_idx)
                                .and_then(|l| {
                                    l.apertures
                                        .iter()
                                        .find(|a| a.id == row.aperture_id)
                                        .map(|a| aperture_summary(&a.shape, units))
                                })
                                .unwrap_or_default();

                            let resp = ui
                                .add(
                                    egui::Button::selectable(
                                        selected,
                                        RichText::new(format!("D{}", row.d_code))
                                            .size(crate::widgets::FONT_SIZE_BODY),
                                    )
                                    .wrap_mode(egui::TextWrapMode::Extend),
                                )
                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                .on_hover_text(
                                    "Click to highlight all flashes using this aperture",
                                );
                            if resp.clicked() {
                                *highlight = if selected {
                                    ToolHighlight::None
                                } else {
                                    target
                                };
                                *zoom_cursor = 0;
                            }
                            ui.label(
                                RichText::new(row.shape_kind).size(crate::widgets::FONT_SIZE_BODY),
                            );
                            ui.label(RichText::new(size_desc).size(crate::widgets::FONT_SIZE_BODY));
                            ui.label(
                                RichText::new(&row.layer_name).size(crate::widgets::FONT_SIZE_BODY),
                            );
                            ui.label(
                                RichText::new(row.flashes.to_string())
                                    .size(crate::widgets::FONT_SIZE_BODY),
                            );
                            ui.label(
                                RichText::new(row.draws.to_string())
                                    .size(crate::widgets::FONT_SIZE_BODY),
                            );
                            ui.end_row();
                        }
                    });
            });
    }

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
