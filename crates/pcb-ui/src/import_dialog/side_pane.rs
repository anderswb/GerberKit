//! Right-docked contextual side pane for the Import / Edit Stackup dialog (`UX-10`, `Flow-1`):
//! - **Preview**: Lightweight 2D outline + drill-hit registration mini-preview (no copper rendering)
//! - **Advisor**: Clickable import quirks & warnings linked to table rows (`JR-06`)
//! - **Layer Info**: Selected file metadata + explicit File Polarity vs. Canvas Display (`CAM-09`)
//! - **Format**: Gerber / NC Drill coordinate format override editor with live coordinate example (`CAM-01`)

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use egui::{Color32, CornerRadius, Margin, Pos2, Rect, RichText, Sense, Stroke, Vec2};
use pcb_import::{
    AdvisorLevel, CoordinateFormat, DetectedFileKind, ImportPlan, Units, ZeroSuppression,
};
use pcb_ir::{
    BBoxNm, FilePolarity, FormatDialect, LayerId, LayerRole, MetaTable, PointNm, PrimitiveKind,
    SymbolInterner,
};

use crate::panels::format_live_sample_coord;
use crate::widgets::{
    paint_scroll_bottom_fade, primary_button_sized, secondary_text_color, warning_amber,
};

use super::format_popover::{FormatPopoverKind, FormatPopoverState, file_matches_popover_kind};
use super::helpers::ReviewCounts;
use super::table::role_short_label;
use super::{file_kind_label, secondary_label, source_badge};

/// Active tab inside the right-docked Import side pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum SidePaneTab {
    #[default]
    Preview,
    Advisor,
    LayerInfo,
    Format,
}

/// Actions emitted by the right-docked side pane back to `ImportDialogState`.
#[derive(Debug, Default)]
pub(super) struct SidePaneActions {
    pub(super) highlight_advisor_rows: Option<Vec<usize>>,
    pub(super) scroll_to_row: Option<usize>,
    pub(super) clear_advisor_highlight: bool,
}

/// Cached lightweight geometry for the Import mini-preview (`Flow-1`, `CAM-02`).
///
/// Only parses included board outline files (contour/bbox) and drill files (hit centers) —
/// never parses or renders copper layers.
#[derive(Debug, Default)]
pub(super) struct MiniPreviewCache {
    fingerprint: u64,
    outline_segments: Vec<(PointNm, PointNm)>,
    outline_bbox: Option<BBoxNm>,
    drill_hits: Vec<PointNm>,
    drill_bbox: Option<BBoxNm>,
    hits_inside: usize,
    hits_total: usize,
    bbox_ratio: Option<f32>,
}

impl MiniPreviewCache {
    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }

    fn compute_fingerprint(plan: &ImportPlan) -> u64 {
        let mut h = DefaultHasher::new();
        plan.files.len().hash(&mut h);
        plan.odb_job.is_some().hash(&mut h);
        plan.odb_step.hash(&mut h);
        for f in &plan.files {
            let is_outline = f.include
                && f.kind == DetectedFileKind::Gerber
                && matches!(f.role, LayerRole::Outline { .. } | LayerRole::Cutout);
            let is_drill = f.include
                && matches!(
                    f.kind,
                    DetectedFileKind::NcDrill
                        | DetectedFileKind::NcRout
                        | DetectedFileKind::OdbDrill
                );
            if is_outline || is_drill {
                f.relative_path.hash(&mut h);
                f.include.hash(&mut h);
                std::mem::discriminant(&f.role).hash(&mut h);
                f.effective_format().hash(&mut h);
            }
        }
        h.finish()
    }

    fn ensure_fresh(&mut self, plan: &ImportPlan) {
        let fp = Self::compute_fingerprint(plan);
        if self.fingerprint == fp && fp != 0 {
            return;
        }
        self.fingerprint = fp;
        self.outline_segments.clear();
        self.outline_bbox = None;
        self.drill_hits.clear();
        self.drill_bbox = None;
        self.hits_inside = 0;
        self.hits_total = 0;
        self.bbox_ratio = None;

        let mut interner = SymbolInterner::new();
        let mut meta = MetaTable::new();
        let mut warnings = Vec::new();

        // 0. ODB++ fast path: profile + included ODB++ drill layers
        if let Some(job) = plan.odb_job.as_deref() {
            let step = plan
                .odb_step
                .as_deref()
                .or_else(|| job.matrix.steps.first().map(|s| s.name.as_str()));
            if let Some(step_name) = step {
                if let Ok(Some(prof)) = job.parse_step_profile(step_name, &mut warnings) {
                    let all_contours = std::iter::once(&prof.outer).chain(prof.cutouts.iter());
                    for contour in all_contours {
                        for seg in &contour.segments {
                            let (start, end) = match *seg {
                                pcb_ir::ContourSegment::Line { start, end }
                                | pcb_ir::ContourSegment::Arc { start, end, .. } => (start, end),
                            };
                            self.outline_bbox = Some(match self.outline_bbox {
                                Some(cur) => cur.expand_point(start).expand_point(end),
                                None => BBoxNm::from_point(start).expand_point(end),
                            });
                            if self.outline_segments.len() < 2_500 {
                                self.outline_segments.push((start, end));
                            }
                        }
                    }
                }
                for f in &plan.files {
                    if !f.include || f.kind != DetectedFileKind::OdbDrill {
                        continue;
                    }
                    let Some(mlayer) = job.matrix.layer_by_name(&f.relative_path) else {
                        continue;
                    };
                    let Ok(Some(out)) = job.parse_drill_layer(
                        step_name,
                        mlayer,
                        LayerId(0),
                        &mut interner,
                        &mut meta,
                    ) else {
                        continue;
                    };
                    for prim in &out.layer.primitives {
                        let pt = match &prim.kind {
                            PrimitiveKind::DrillHit { center, .. } => Some(*center),
                            PrimitiveKind::DrillSlot { path, .. } => {
                                path.first().map(|seg| match *seg {
                                    pcb_ir::ContourSegment::Line { start, end }
                                    | pcb_ir::ContourSegment::Arc { start, end, .. } => {
                                        PointNm::new(
                                            start.x / 2 + end.x / 2,
                                            start.y / 2 + end.y / 2,
                                        )
                                    }
                                })
                            }
                            _ => None,
                        };
                        if let Some(p) = pt {
                            self.hits_total += 1;
                            if let Some(ob) = self.outline_bbox
                                && ob.expand_by(500_000).contains_point(p)
                            {
                                self.hits_inside += 1;
                            }
                            self.drill_bbox = Some(match self.drill_bbox {
                                Some(cur) => cur.expand_point(p),
                                None => BBoxNm::from_point(p),
                            });
                            if self.drill_hits.len() < 4_000 {
                                self.drill_hits.push(p);
                            }
                        }
                    }
                }
            }
            if let (Some(ob), Some(db)) = (self.outline_bbox, self.drill_bbox) {
                let ow = ob.width().max(1) as f64;
                let oh = ob.height().max(1) as f64;
                let o_diag = (ow * ow + oh * oh).sqrt();
                let dw = db.width().max(1) as f64;
                let dh = db.height().max(1) as f64;
                let d_diag = (dw * dw + dh * dh).sqrt();
                if o_diag > 1.0 {
                    self.bbox_ratio = Some((d_diag / o_diag) as f32);
                }
            }
            return;
        }

        // 1. Lightweight outline contour & bbox extraction (no copper parsing)
        for f in &plan.files {
            if !f.include
                || f.kind != DetectedFileKind::Gerber
                || !matches!(f.role, LayerRole::Outline { .. } | LayerRole::Cutout)
            {
                continue;
            }
            let layer = pcb_import::gerber::parse_gerber_with_art_param(
                &f.bytes,
                LayerId(0),
                f.relative_path.clone(),
                f.relative_path.clone(),
                f.role,
                plan.companion.art_param.as_ref(),
                f.format_override,
                &mut interner,
                &mut meta,
                &mut warnings,
            );
            if let Some(bb) = layer.bbox {
                self.outline_bbox = Some(match self.outline_bbox {
                    Some(cur) => cur.union(bb),
                    None => bb,
                });
            }
            for prim in &layer.primitives {
                if self.outline_segments.len() >= 2_500 {
                    break;
                }
                match &prim.kind {
                    PrimitiveKind::TraceSegment { start, end, .. }
                    | PrimitiveKind::TraceArc { start, end, .. } => {
                        self.outline_segments.push((*start, *end));
                    }
                    PrimitiveKind::Region { contours } => {
                        for contour in contours {
                            for seg in &contour.segments {
                                let (start, end) = match *seg {
                                    pcb_ir::ContourSegment::Line { start, end }
                                    | pcb_ir::ContourSegment::Arc { start, end, .. } => {
                                        (start, end)
                                    }
                                };
                                self.outline_segments.push((start, end));
                                if self.outline_segments.len() >= 2_500 {
                                    break;
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
        }

        // 2. Lightweight drill hit dot extraction using effective coordinate format
        let ref_bbox = self.outline_bbox;
        for f in &plan.files {
            if !f.include || !matches!(f.kind, DetectedFileKind::NcDrill | DetectedFileKind::NcRout)
            {
                continue;
            }
            let layer = pcb_import::excellon::parse_excellon_with_companion_and_ref(
                &f.bytes,
                LayerId(0),
                f.relative_path.clone(),
                f.relative_path.clone(),
                f.role,
                f.format_override,
                Some(&plan.companion),
                ref_bbox,
                &mut interner,
                &mut meta,
                &mut warnings,
            );
            for prim in &layer.primitives {
                let pt = match &prim.kind {
                    PrimitiveKind::DrillHit { center, .. } => Some(*center),
                    PrimitiveKind::DrillSlot { path, .. } => path.first().map(|seg| match *seg {
                        pcb_ir::ContourSegment::Line { start, end }
                        | pcb_ir::ContourSegment::Arc { start, end, .. } => {
                            PointNm::new(start.x / 2 + end.x / 2, start.y / 2 + end.y / 2)
                        }
                    }),
                    PrimitiveKind::Flash { position, .. } => Some(*position),
                    PrimitiveKind::TraceSegment { start, end, .. } => Some(PointNm::new(
                        start.x / 2 + end.x / 2,
                        start.y / 2 + end.y / 2,
                    )),
                    _ => None,
                };
                if let Some(p) = pt {
                    self.hits_total += 1;
                    if let Some(ob) = self.outline_bbox
                        && ob.expand_by(500_000).contains_point(p)
                    {
                        self.hits_inside += 1;
                    }
                    self.drill_bbox = Some(match self.drill_bbox {
                        Some(cur) => cur.expand_point(p),
                        None => BBoxNm::from_point(p),
                    });
                    if self.drill_hits.len() < 4_000 {
                        self.drill_hits.push(p);
                    }
                }
            }
        }

        if let (Some(ob), Some(db)) = (self.outline_bbox, self.drill_bbox) {
            let ow = ob.width().max(1) as f64;
            let oh = ob.height().max(1) as f64;
            let o_diag = (ow * ow + oh * oh).sqrt();
            let dw = db.width().max(1) as f64;
            let dh = db.height().max(1) as f64;
            let d_diag = (dw * dw + dh * dh).sqrt();
            if o_diag > 1.0 {
                self.bbox_ratio = Some((d_diag / o_diag) as f32);
            }
        }
    }
}

/// Render the right-docked contextual side pane (Preview / Advisor / Layer Info / Format).
#[allow(clippy::too_many_arguments)]
pub(super) fn show_side_pane(
    ui: &mut egui::Ui,
    plan: &mut ImportPlan,
    active_tab: &mut SidePaneTab,
    preview_cache: &mut MiniPreviewCache,
    focused_file: &mut Option<String>,
    format_popover: &mut Option<FormatPopoverState>,
    copied_flag: &mut bool,
    review_counts: ReviewCounts,
) -> SidePaneActions {
    let mut actions = SidePaneActions::default();
    let dark = ui.visuals().dark_mode;

    // Compact tab strip at the top of the side pane
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        ui.selectable_value(active_tab, SidePaneTab::Preview, "Preview");

        let (adv_label, adv_tip) = if review_counts.review_items > 0 {
            let tip = if review_counts.total_notes > review_counts.review_items {
                format!(
                    "{} item(s) to review ({} total advisor notes)",
                    review_counts.review_items, review_counts.total_notes
                )
            } else {
                format!("{} item(s) to review", review_counts.review_items)
            };
            (
                RichText::new(format!("Advisor ({})", review_counts.review_items))
                    .color(warning_amber(dark))
                    .strong(),
                tip,
            )
        } else if review_counts.attention_notes > 0 {
            let tip = if review_counts.total_notes > review_counts.attention_notes {
                format!(
                    "{} attention item(s) ({} total advisor notes)",
                    review_counts.attention_notes, review_counts.total_notes
                )
            } else {
                format!("{} attention item(s)", review_counts.attention_notes)
            };
            (
                RichText::new(format!("Advisor ({})", review_counts.attention_notes))
                    .color(warning_amber(dark))
                    .strong(),
                tip,
            )
        } else if review_counts.total_notes > 0 {
            (
                RichText::new(format!("Advisor ({})", review_counts.total_notes)),
                format!(
                    "{} informational advisor note(s)",
                    review_counts.total_notes
                ),
            )
        } else {
            (
                RichText::new("Advisor"),
                "No import quirks or warnings".to_owned(),
            )
        };
        if ui
            .selectable_label(*active_tab == SidePaneTab::Advisor, adv_label)
            .on_hover_text(adv_tip)
            .clicked()
        {
            *active_tab = SidePaneTab::Advisor;
        }

        ui.selectable_value(active_tab, SidePaneTab::LayerInfo, "Layer Info");
        ui.selectable_value(active_tab, SidePaneTab::Format, "Format");
    });
    ui.separator();

    match *active_tab {
        SidePaneTab::Preview => {
            show_mini_preview_tab(ui, plan, preview_cache);
        }
        SidePaneTab::Advisor => {
            show_advisor_tab(ui, plan, copied_flag, review_counts, &mut actions);
        }
        SidePaneTab::LayerInfo => {
            show_layer_info_tab(ui, plan, focused_file, copied_flag);
        }
        SidePaneTab::Format => {
            show_format_tab(ui, plan, format_popover);
        }
    }

    actions
}

fn show_mini_preview_tab(ui: &mut egui::Ui, plan: &ImportPlan, cache: &mut MiniPreviewCache) {
    cache.ensure_fresh(plan);
    let dark = ui.visuals().dark_mode;
    let sec_col = secondary_text_color(dark);

    ui.label(
        RichText::new("Outline & Drill Registration Preview")
            .strong()
            .size(12.5),
    );
    ui.colored_label(
        sec_col,
        RichText::new("Lightweight check of board outline vs. drill hits (no copper rendered).")
            .size(11.0),
    );
    ui.add_space(6.0);

    let canvas_w = ui.available_width().max(180.0);
    let canvas_h = (ui.available_height() - 88.0).clamp(160.0, 320.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(canvas_w, canvas_h), Sense::hover());

    let bg = if dark {
        Color32::from_rgb(12, 16, 24)
    } else {
        Color32::from_rgb(245, 247, 250)
    };
    let painter = ui.painter_at(rect);
    painter.rect(
        rect,
        CornerRadius::same(5),
        bg,
        ui.visuals().widgets.noninteractive.bg_stroke,
        egui::StrokeKind::Inside,
    );

    let combined_bb = match (cache.outline_bbox, cache.drill_bbox) {
        (Some(a), Some(b)) => Some(a.union(b)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    };

    if let Some(bb) = combined_bb {
        let pad = 16.0;
        let inner = rect.shrink(pad);
        let bw = (bb.width().max(1)) as f64;
        let bh = (bb.height().max(1)) as f64;
        let scale = (inner.width() as f64 / bw).min(inner.height() as f64 / bh);
        let draw_w = (bw * scale) as f32;
        let draw_h = (bh * scale) as f32;
        let ox = inner.left() + (inner.width() - draw_w) * 0.5;
        let oy = inner.top() + (inner.height() - draw_h) * 0.5;

        let map_pt = |p: PointNm| -> Pos2 {
            let x = ox + ((p.x - bb.min.x) as f64 * scale) as f32;
            let y = oy + draw_h - ((p.y - bb.min.y) as f64 * scale) as f32;
            Pos2::new(x, y)
        };

        let outline_col = if dark {
            Color32::from_rgb(80, 220, 145)
        } else {
            Color32::from_rgb(20, 130, 68)
        };
        if !cache.outline_segments.is_empty() {
            let stroke = Stroke::new(1.4, outline_col);
            for &(a, b) in &cache.outline_segments {
                painter.line_segment([map_pt(a), map_pt(b)], stroke);
            }
        } else if let Some(ob) = cache.outline_bbox {
            let r = Rect::from_two_pos(map_pt(ob.min), map_pt(ob.max));
            painter.rect_stroke(
                r,
                0.0,
                Stroke::new(1.5, outline_col),
                egui::StrokeKind::Inside,
            );
        }

        let in_col = if dark {
            Color32::from_rgb(110, 200, 255)
        } else {
            Color32::from_rgb(20, 100, 195)
        };
        let out_col = if dark {
            Color32::from_rgb(255, 110, 95)
        } else {
            Color32::from_rgb(190, 30, 30)
        };
        let tol_ob = cache.outline_bbox.map(|ob| ob.expand_by(500_000));
        for &hit in &cache.drill_hits {
            let inside = tol_ob.is_none_or(|ob| ob.contains_point(hit));
            painter.circle_filled(map_pt(hit), 1.8, if inside { in_col } else { out_col });
        }
    } else {
        painter.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            "No outline or drill files staged",
            egui::FontId::proportional(12.0),
            sec_col,
        );
    }

    // Alignment metrics footer
    ui.add_space(6.0);
    egui::Frame::NONE
        .fill(ui.visuals().faint_bg_color)
        .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::symmetric(8, 6))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            if cache.hits_total > 0 && cache.outline_bbox.is_some() {
                let pct = (cache.hits_inside as f32 / cache.hits_total as f32) * 100.0;
                let status_col = if pct >= 95.0 {
                    if dark {
                        Color32::from_rgb(100, 220, 140)
                    } else {
                        Color32::from_rgb(21, 128, 61)
                    }
                } else if pct >= 50.0 {
                    warning_amber(dark)
                } else if dark {
                    Color32::from_rgb(255, 115, 115)
                } else {
                    Color32::from_rgb(185, 28, 28)
                };
                ui.horizontal_wrapped(|ui| {
                    ui.colored_label(
                        status_col,
                        RichText::new(format!("Hits inside outline: {pct:.1}%")).strong(),
                    );
                    if let Some(ratio) = cache.bbox_ratio {
                        ui.colored_label(sec_col, format!("· Bounds ratio: {ratio:.2}×"))
                            .on_hover_text(
                                "Ratio of the drill pattern's bounding-box diagonal to the board outline's diagonal (expect ~0.7×–1.0× when drill units and digits match).",
                            );
                    }
                });
                ui.colored_label(
                    sec_col,
                    RichText::new(format!(
                        "{} / {} drill hits inside board outline",
                        cache.hits_inside, cache.hits_total
                    ))
                    .size(11.0),
                );
            } else if cache.hits_total > 0 {
                ui.colored_label(
                    sec_col,
                    format!(
                        "{} drill hits staged (no board outline detected)",
                        cache.hits_total
                    ),
                );
            } else if cache.outline_bbox.is_some() {
                ui.colored_label(sec_col, "Board outline staged (no drill files included)");
            } else {
                ui.colored_label(sec_col, "Stage outline and drill files to check alignment.");
            }
        });
}

fn show_advisor_tab(
    ui: &mut egui::Ui,
    plan: &ImportPlan,
    copied_flag: &mut bool,
    review_counts: ReviewCounts,
    actions: &mut SidePaneActions,
) {
    let dark = ui.visuals().dark_mode;
    let check_col = warning_amber(dark);
    let panel_bg = ui.visuals().panel_fill;

    let heading = if review_counts.review_items > 0 {
        if review_counts.total_notes > review_counts.review_items {
            format!(
                "Import Advisor ({} to review · {} total)",
                review_counts.review_items, review_counts.total_notes
            )
        } else {
            format!("Import Advisor ({} to review)", review_counts.review_items)
        }
    } else if review_counts.total_notes > 0 {
        format!("Import Advisor ({})", review_counts.total_notes)
    } else {
        "Import Advisor".to_owned()
    };

    ui.horizontal(|ui| {
        ui.strong(heading);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let copy_label = if *copied_flag {
                "Copied!"
            } else {
                "Copy Report"
            };
            if ui
                .small_button(copy_label)
                .on_hover_text("Copy full package detection and advisor report to clipboard")
                .clicked()
            {
                ui.ctx().copy_text(plan.format_debug_report());
                *copied_flag = true;
            }
        });
    });
    secondary_label(
        ui,
        "Click any item to highlight and scroll to affected rows.",
    );
    ui.add_space(4.0);

    let scroll_out = egui::ScrollArea::vertical()
        .id_salt("import_side_advisor_scroll")
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if plan.advisor_notes.is_empty() {
                ui.label(
                    "No import quirks or workarounds needed — all files had explicit metadata and coordinate formats.",
                );
                return;
            }
            for (idx, note) in plan.advisor_notes.iter().enumerate() {
                let has_links = !note.affected_file_indices.is_empty();
                let resp = egui::Frame::NONE
                    .fill(ui.visuals().faint_bg_color)
                    .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
                    .corner_radius(CornerRadius::same(4))
                    .inner_margin(Margin::symmetric(8, 6))
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.horizontal_wrapped(|ui| {
                            match note.level {
                                AdvisorLevel::Attention => {
                                    ui.label(RichText::new("[Check]").strong().color(check_col));
                                }
                                AdvisorLevel::Info => {
                                    secondary_label(ui, "[Info]");
                                }
                            }
                            ui.strong(&note.title);
                        });
                        if let Some(file) = &note.file {
                            ui.monospace(RichText::new(file).size(crate::widgets::FONT_SIZE_META));
                        }
                        secondary_label(ui, &note.detail);
                        if has_links {
                            ui.add_space(2.0);
                            ui.colored_label(
                                ui.visuals().selection.stroke.color,
                                RichText::new(format!(
                                    "Highlight {} affected row(s)",
                                    note.affected_file_indices.len()
                                ))
                                .size(crate::widgets::FONT_SIZE_META),
                            );
                        }
                    })
                    .response;
                let click_resp = ui.interact(
                    resp.rect,
                    ui.scope_id().with(("advisor_card_click", idx)),
                    Sense::click(),
                );
                if has_links && click_resp.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                if has_links && click_resp.clicked() {
                    actions.scroll_to_row = note.affected_file_indices.first().copied();
                    actions.highlight_advisor_rows = Some(note.affected_file_indices.clone());
                }
                ui.add_space(4.0);
            }
        });
    paint_scroll_bottom_fade(ui, &scroll_out, panel_bg);
}

fn show_layer_info_tab(
    ui: &mut egui::Ui,
    plan: &ImportPlan,
    focused_file: &mut Option<String>,
    copied_flag: &mut bool,
) {
    let panel_bg = ui.visuals().panel_fill;
    ui.horizontal(|ui| {
        ui.strong("Layer Info");
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let copy_label = if *copied_flag {
                "Copied!"
            } else {
                "Copy Report"
            };
            if ui
                .small_button(copy_label)
                .on_hover_text("Copy full package and per-file detection report to clipboard")
                .clicked()
            {
                ui.ctx().copy_text(plan.format_debug_report());
                *copied_flag = true;
            }
        });
    });
    ui.add_space(4.0);

    let scroll_out = egui::ScrollArea::vertical()
        .id_salt("import_side_layer_info_scroll")
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let inspected = focused_file
                .as_deref()
                .and_then(|ff| plan.files.iter().find(|f| f.relative_path == ff));
            if let Some(sf) = inspected {
                let dialect = if matches!(
                    sf.kind,
                    DetectedFileKind::NcDrill | DetectedFileKind::NcRout
                ) {
                    FormatDialect::Excellon
                } else {
                    FormatDialect::Gerber
                };
                let val_max_w = (ui.available_width() - 105.0).max(160.0);
                egui::Grid::new("import_side_layer_info_kv")
                    .num_columns(2)
                    .max_col_width(val_max_w)
                    .spacing([10.0, 5.0])
                    .show(ui, |ui| {
                        secondary_label(ui, "File:");
                        ui.add(
                            egui::Label::new(RichText::new(&sf.relative_path).monospace().strong())
                                .wrap(),
                        );
                        ui.end_row();

                        secondary_label(ui, "Type:");
                        ui.label(file_kind_label(sf.kind));
                        ui.end_row();

                        secondary_label(ui, "Layer Role:");
                        ui.vertical(|ui| {
                            ui.label(role_short_label(sf.role));
                            if let Some(detail) = &sf.role_detail {
                                secondary_label(ui, detail);
                            } else {
                                secondary_label(ui, source_badge(sf.detection_source));
                            }
                        });
                        ui.end_row();

                        // Explicit File Polarity vs. Canvas Display (CAM-09)
                        secondary_label(ui, "File Polarity:");
                        ui.label(match sf.polarity {
                            FilePolarity::Positive => "Positive — openings / features drawn",
                            FilePolarity::Negative => "Negative — material cleared",
                        });
                        ui.end_row();

                        secondary_label(ui, "Canvas Display:");
                        let display_desc = if matches!(sf.role, LayerRole::SolderMask { .. })
                            || sf.polarity == FilePolarity::Negative
                        {
                            "Resist film (inverted)"
                        } else {
                            "Raw film"
                        };
                        ui.label(display_desc);
                        ui.end_row();

                        if let Some(fmt) = sf.effective_format() {
                            secondary_label(ui, "Format:");
                            ui.vertical(|ui| {
                                ui.monospace(fmt.unambiguous_label(dialect));
                                secondary_label(ui, fmt.verbose_zero_mode(dialect));
                                if let Some(detail) = sf.effective_format_detail() {
                                    secondary_label(ui, detail);
                                }
                            });
                            ui.end_row();
                        }
                    });
            } else {
                secondary_label(
                    ui,
                    "Click any filename in the table on the left to inspect its layer details.",
                );
            }

            ui.add_space(8.0);
            egui::CollapsingHeader::new("Package & Companion Metadata")
                .id_salt("side_layer_info_pkg_meta")
                .default_open(inspected.is_none())
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.strong("Detected EDA:");
                        if let Some(eda) = &plan.provenance.detected_eda {
                            ui.label(RichText::new(eda).strong());
                            if let Some(ev) = &plan.provenance.eda_evidence {
                                secondary_label(ui, format!("({ev})"));
                            }
                        } else {
                            secondary_label(ui, "Not identified from headers");
                        }
                    });
                    if !plan.provenance.companion_files.is_empty() {
                        for cf in &plan.provenance.companion_files {
                            ui.horizontal_wrapped(|ui| {
                                ui.monospace(&cf.relative_path);
                                secondary_label(ui, format!("[{}]", cf.kind_label));
                                if !cf.settings.is_empty() {
                                    let summary = cf
                                        .settings
                                        .iter()
                                        .map(|(k, v)| format!("{k}: {v}"))
                                        .collect::<Vec<_>>()
                                        .join(" · ");
                                    ui.label(summary);
                                }
                            });
                        }
                    } else {
                        secondary_label(
                            ui,
                            "No companion parameter files (.gbrjob, art_param.txt, nc_param.txt) found.",
                        );
                    }
                });
        });
    paint_scroll_bottom_fade(ui, &scroll_out, panel_bg);
}

fn show_format_tab(
    ui: &mut egui::Ui,
    plan: &mut ImportPlan,
    format_popover: &mut Option<FormatPopoverState>,
) {
    let dark = ui.visuals().dark_mode;
    let sec_col = secondary_text_color(dark);

    // Seed a default format card if none is active yet
    if format_popover.is_none() {
        let has_drill = plan
            .files
            .iter()
            .any(|f| matches!(f.kind, DetectedFileKind::NcDrill | DetectedFileKind::NcRout));
        let kind = if has_drill {
            FormatPopoverKind::Drill
        } else {
            FormatPopoverKind::Gerber
        };
        let seed = plan
            .files
            .iter()
            .find(|f| file_matches_popover_kind(f.kind, kind))
            .and_then(|f| f.effective_format())
            .unwrap_or_else(|| super::format_popover::default_format_for_kind(kind));
        *format_popover = Some(FormatPopoverState {
            kind,
            target_file: None,
            draft: seed,
        });
    }

    let Some(pop) = format_popover.as_mut() else {
        return;
    };

    let mut apply_override: Option<Option<CoordinateFormat>> = None;
    let kind = pop.kind;
    let dialect = match kind {
        FormatPopoverKind::Gerber => FormatDialect::Gerber,
        FormatPopoverKind::Drill => FormatDialect::Excellon,
    };

    ui.horizontal(|ui| {
        ui.selectable_value(&mut pop.kind, FormatPopoverKind::Gerber, "Gerber");
        ui.selectable_value(&mut pop.kind, FormatPopoverKind::Drill, "NC Drill / Rout");
    });
    if pop.kind != kind {
        pop.target_file = None;
        if let Some(fmt) = plan
            .files
            .iter()
            .find(|f| file_matches_popover_kind(f.kind, pop.kind))
            .and_then(|f| f.effective_format())
        {
            pop.draft = fmt;
        }
    }
    let kind = pop.kind;

    let matching_files: Vec<(String, Option<CoordinateFormat>)> = plan
        .files
        .iter()
        .filter(|f| file_matches_popover_kind(f.kind, kind))
        .map(|f| (f.relative_path.clone(), f.effective_format()))
        .collect();

    ui.add_space(4.0);
    let all_label = match kind {
        FormatPopoverKind::Gerber => format!("All Gerbers ({})", matching_files.len()),
        FormatPopoverKind::Drill => format!("All Drills & Routs ({})", matching_files.len()),
    };
    let selected_scope_label = pop
        .target_file
        .as_deref()
        .map(|p| p.rsplit(['/', '\\']).next().unwrap_or(p).to_owned())
        .unwrap_or_else(|| all_label.clone());
    let prev_scope = pop.target_file.clone();

    egui::Grid::new("import_side_format_grid")
        .num_columns(2)
        .spacing([10.0, 6.0])
        .show(ui, |ui| {
            ui.label("Scope:");
            egui::ComboBox::from_id_salt("side_format_scope")
                .selected_text(selected_scope_label)
                .width(190.0)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut pop.target_file, None, &all_label);
                    for (path, _) in &matching_files {
                        let short = path.rsplit(['/', '\\']).next().unwrap_or(path);
                        ui.selectable_value(&mut pop.target_file, Some(path.clone()), short);
                    }
                });
            ui.end_row();

            if pop.target_file != prev_scope
                && let Some(target_path) = &pop.target_file
                && let Some((_, Some(fmt))) = matching_files.iter().find(|(p, _)| p == target_path)
            {
                pop.draft = *fmt;
            }

            ui.label("Units:");
            ui.horizontal(|ui| {
                ui.selectable_value(&mut pop.draft.units, Units::Millimeters, "MM");
                ui.selectable_value(&mut pop.draft.units, Units::Inches, "IN");
            });
            ui.end_row();

            ui.label("Int : Dec:");
            ui.horizontal(|ui| {
                ui.add(
                    egui::DragValue::new(&mut pop.draft.integer_digits)
                        .range(1..=6)
                        .speed(0.1),
                );
                ui.label(":");
                ui.add(
                    egui::DragValue::new(&mut pop.draft.decimal_digits)
                        .range(1..=6)
                        .speed(0.1),
                );
            });
            ui.end_row();

            ui.label("Zero Mode:");
            ui.vertical(|ui| {
                let (lz_lbl, tz_lbl) = match dialect {
                    FormatDialect::Gerber => ("Omit leading 0s (FSLA)", "Omit trailing 0s (FSTA)"),
                    FormatDialect::Excellon => ("Omit leading 0s (TZ)", "Keep leading 0s (LZ)"),
                };
                ui.selectable_value(
                    &mut pop.draft.zero_suppression,
                    ZeroSuppression::Leading,
                    lz_lbl,
                );
                ui.selectable_value(
                    &mut pop.draft.zero_suppression,
                    ZeroSuppression::Trailing,
                    tz_lbl,
                );
                ui.selectable_value(
                    &mut pop.draft.zero_suppression,
                    ZeroSuppression::None,
                    "Fixed width (None)",
                );
            });
            ui.end_row();
        });

    ui.add_space(6.0);
    ui.horizontal_wrapped(|ui| {
        secondary_label(ui, "Presets:");
        let presets: &[(&str, Units, u8, u8, ZeroSuppression)] = match kind {
            FormatPopoverKind::Gerber => &[
                ("4:6 MM", Units::Millimeters, 4, 6, ZeroSuppression::Leading),
                ("3:4 MM", Units::Millimeters, 3, 4, ZeroSuppression::Leading),
                ("2:4 IN", Units::Inches, 2, 4, ZeroSuppression::Leading),
            ],
            FormatPopoverKind::Drill => &[
                ("3:3 MM", Units::Millimeters, 3, 3, ZeroSuppression::Leading),
                ("3:2 MM", Units::Millimeters, 3, 2, ZeroSuppression::Leading),
                ("2:4 IN", Units::Inches, 2, 4, ZeroSuppression::Leading),
            ],
        };
        for &(label, u, i, d, zs) in presets {
            if ui.small_button(label).clicked() {
                pop.draft = CoordinateFormat {
                    units: u,
                    integer_digits: i,
                    decimal_digits: d,
                    zero_suppression: zs,
                };
            }
        }
    });

    // Live unambiguous format summary & parsed coordinate example (CAM-01)
    ui.add_space(6.0);
    egui::Frame::NONE
        .fill(ui.visuals().faint_bg_color)
        .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::symmetric(8, 6))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(
                RichText::new(pop.draft.unambiguous_label(dialect))
                    .monospace()
                    .strong()
                    .size(crate::widgets::FONT_SIZE_BODY),
            );
            ui.label(
                RichText::new(format_live_sample_coord(pop.draft, dialect))
                    .monospace()
                    .size(crate::widgets::FONT_SIZE_META)
                    .color(sec_col),
            );
        });

    ui.add_space(8.0);
    ui.horizontal(|ui| {
        if ui
            .button("Reset to Auto")
            .on_hover_text("Clear user format override and restore detected format")
            .clicked()
        {
            apply_override = Some(None);
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if primary_button_sized(ui, "Apply", egui::vec2(76.0, 24.0)).clicked() {
                apply_override = Some(Some(pop.draft));
            }
        });
    });

    if let Some(new_ovr) = apply_override {
        let target_file = pop.target_file.clone();
        for f in &mut plan.files {
            if !file_matches_popover_kind(f.kind, kind) {
                continue;
            }
            if target_file
                .as_deref()
                .is_none_or(|tp| tp == f.relative_path.as_str())
            {
                f.format_override = new_ovr;
            }
        }
    }
}
