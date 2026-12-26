use std::collections::{HashMap, HashSet};

use egui::{Color32, FontId, Painter, Pos2, Rect, Stroke, Vec2};
use pcb_drc::{DrcReport, DrcRuleId, DrcSeverity};
use pcb_geom::{LayerSpatialIndex, compute_primitive_bbox};
use pcb_ir::{
    AperFunction, BBoxNm, Board, Layer, LayerDisplay, LayerId, LayerRole, PointNm, Primitive,
    PrimitiveKind, SymbolId,
};
use pcb_render::Camera2D;

use crate::config::UnitsConfig;

use super::super::input::{screen_to_world, world_bbox_to_screen_rect, world_to_screen};

/// Minimum projected component screen size (in logical `egui` points / px at 1x DPI)
/// required to draw world-space RefDes labels (`docs/PNP_SPEC.md` §4 `#67`).
pub const MIN_REFDES_LOD_PX: f64 = 18.0;

/// Fallback nominal component body extent (`1.2 mm`) when a component primitive has
/// neither `ComponentMeta::body_size_nm` nor a multi-primitive outline bbox.
const DEFAULT_COMPONENT_BODY_SPAN_NM: i64 = 1_200_000;

/// Draw a crisp highlight box (for active `DiffRegion`) or target crosshair (for `DrillDiffItem`)
/// on top of the Diff Mode canvas.
pub fn paint_diff_highlight(
    painter: &Painter,
    rect: Rect,
    camera: &Camera2D,
    ppp: f32,
    bbox: Option<BBoxNm>,
    point: Option<PointNm>,
) {
    let accent = Color32::from_rgb(250, 204, 21);
    if let Some(bb) = bbox {
        let p0 = world_to_screen(bb.min, camera, rect, ppp);
        let p1 = world_to_screen(bb.max, camera, rect, ppp);
        let r = Rect::from_two_pos(p0, p1).expand(6.0);
        painter.rect_stroke(r, 2.0, Stroke::new(2.0, accent), egui::StrokeKind::Outside);
        painter.rect_filled(r, 2.0, Color32::from_rgba_unmultiplied(250, 204, 21, 28));
    }
    if let Some(pt) = point {
        let sp = world_to_screen(pt, camera, rect, ppp);
        painter.circle_stroke(sp, 12.0, Stroke::new(2.0, accent));
        painter.line_segment(
            [Pos2::new(sp.x - 16.0, sp.y), Pos2::new(sp.x + 16.0, sp.y)],
            Stroke::new(1.5, accent),
        );
        painter.line_segment(
            [Pos2::new(sp.x, sp.y - 16.0), Pos2::new(sp.x, sp.y + 16.0)],
            Stroke::new(1.5, accent),
        );
    }
}

/// Draw a dashed axis-aligned rectangle in screen space.
fn paint_dashed_rect(painter: &Painter, r: Rect, stroke: Stroke, dash_len: f32, gap_len: f32) {
    let corners = [
        r.left_top(),
        r.right_top(),
        r.right_bottom(),
        r.left_bottom(),
    ];
    for i in 0..4 {
        let a = corners[i];
        let b = corners[(i + 1) % 4];
        let delta = b - a;
        let len = delta.length();
        if len < 0.5 {
            continue;
        }
        let dir = delta / len;
        let mut t = 0.0;
        while t < len {
            let seg_end = (t + dash_len).min(len);
            painter.line_segment([a + dir * t, a + dir * seg_end], stroke);
            t += dash_len + gap_len;
        }
    }
}

/// Paint canvas visual markers for the currently selected Pre-Flight finding (`CAM-03`):
/// - Pulsing high-contrast ring + crosshair at `location_nm` with a rule code callout (`PF003`)
/// - Optional dashed bounding-box comparison of the board profile vs. offending layer extents
#[allow(clippy::too_many_arguments)]
pub fn paint_preflight_marker(
    painter: &Painter,
    rect: Rect,
    camera: &Camera2D,
    ppp: f32,
    location_nm: Option<PointNm>,
    rule_code: &str,
    severity_is_error: bool,
    profile_bbox: Option<BBoxNm>,
    offending_bbox: Option<BBoxNm>,
    time_secs: f64,
    canvas_dark: bool,
) {
    let accent = match (severity_is_error, canvas_dark) {
        (true, true) => Color32::from_rgb(255, 92, 92),
        (true, false) => Color32::from_rgb(200, 24, 24),
        (false, true) => Color32::from_rgb(255, 200, 70),
        (false, false) => Color32::from_rgb(168, 76, 10),
    };
    let profile_col = if canvas_dark {
        Color32::from_rgb(90, 210, 145)
    } else {
        Color32::from_rgb(18, 128, 64)
    };

    // Dashed bounding-box comparison for PF003 / PF004 registration & extent findings
    if let Some(pb) = profile_bbox {
        let pr = world_bbox_to_screen_rect(pb, camera, rect, ppp);
        paint_dashed_rect(painter, pr, Stroke::new(1.5, profile_col), 6.0, 4.0);
    }
    if let Some(ob) = offending_bbox {
        let or = world_bbox_to_screen_rect(ob, camera, rect, ppp);
        paint_dashed_rect(painter, or, Stroke::new(1.8, accent), 8.0, 4.0);
    }

    // Pulsing ring + crosshair + callout tag at location_nm
    if let Some(pt) = location_nm {
        let sp = world_to_screen(pt, camera, rect, ppp);
        let pulse = ((time_secs * 3.5).sin() * 0.5 + 0.5) as f32;
        let outer_r = 14.0 + pulse * 8.0;
        let outer_alpha = (180.0 - pulse * 110.0).clamp(50.0, 200.0) as u8;
        let halo_col =
            Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), outer_alpha);

        painter.circle_stroke(sp, outer_r, Stroke::new(2.0, halo_col));
        painter.circle_stroke(sp, 10.0, Stroke::new(2.2, accent));

        // Crosshair lines
        painter.line_segment(
            [Pos2::new(sp.x - 16.0, sp.y), Pos2::new(sp.x - 5.0, sp.y)],
            Stroke::new(1.6, accent),
        );
        painter.line_segment(
            [Pos2::new(sp.x + 5.0, sp.y), Pos2::new(sp.x + 16.0, sp.y)],
            Stroke::new(1.6, accent),
        );
        painter.line_segment(
            [Pos2::new(sp.x, sp.y - 16.0), Pos2::new(sp.x, sp.y - 5.0)],
            Stroke::new(1.6, accent),
        );
        painter.line_segment(
            [Pos2::new(sp.x, sp.y + 5.0), Pos2::new(sp.x, sp.y + 16.0)],
            Stroke::new(1.6, accent),
        );

        // Callout tag (e.g. "PF003")
        let galley = painter.layout_no_wrap(
            rule_code.to_owned(),
            FontId::monospace(11.0),
            Color32::WHITE,
        );
        let tag_pos = Pos2::new(sp.x + 14.0, sp.y - 22.0);
        let tag_rect = Rect::from_min_size(tag_pos, galley.size() + Vec2::new(10.0, 4.0));
        let tag_bg = Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 235);
        painter.rect_filled(tag_rect, 3.0, tag_bg);
        painter.galley(tag_pos + Vec2::new(5.0, 2.0), galley, Color32::WHITE);
    }
}

fn drc_overlay_accent(severity: DrcSeverity, canvas_dark: bool) -> Color32 {
    match (severity, canvas_dark) {
        (DrcSeverity::Error, true) => Color32::from_rgb(255, 92, 92),
        (DrcSeverity::Error, false) => Color32::from_rgb(200, 24, 24),
        (DrcSeverity::Warning, true) => Color32::from_rgb(255, 200, 70),
        (DrcSeverity::Warning, false) => Color32::from_rgb(168, 76, 10),
        (DrcSeverity::Info, true) => Color32::from_rgb(110, 190, 255),
        (DrcSeverity::Info, false) => Color32::from_rgb(29, 78, 216),
    }
}

/// Paint subtle severity-colored markers for all DRC violations in `report`, highlight the
/// selected violation with a crisp ring, and draw its exact `witness_segment_nm` gap bar
/// with perpendicular end-ticks and a measured-distance callout in the active display unit.
#[allow(clippy::too_many_arguments)]
pub fn draw_drc_violations_overlay(
    painter: &Painter,
    rect: Rect,
    camera: &Camera2D,
    ppp: f32,
    report: &DrcReport,
    selected_idx: Option<usize>,
    units: &UnitsConfig,
    canvas_dark: bool,
) {
    let view_bounds = rect.expand(24.0);

    // Subtle background markers for unselected active (unwaived) violations
    for (idx, violation) in report.violations.iter().enumerate() {
        if selected_idx == Some(idx) || violation.waived {
            continue;
        }
        let sp = world_to_screen(violation.location_nm, camera, rect, ppp);
        if !view_bounds.contains(sp) {
            continue;
        }
        let accent = drc_overlay_accent(violation.severity, canvas_dark);
        let fill = Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 170);
        let ring = Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 150);
        painter.circle_filled(sp, 3.2, fill);
        painter.circle_stroke(sp, 6.0, Stroke::new(1.2, ring));
    }

    // Highlight selected violation and witness segment on top
    let Some(sel_idx) = selected_idx else {
        return;
    };
    let Some(violation) = report.violations.get(sel_idx) else {
        return;
    };

    let accent = drc_overlay_accent(violation.severity, canvas_dark);
    let sp = world_to_screen(violation.location_nm, camera, rect, ppp);
    let halo_col = Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 130);
    painter.circle_stroke(sp, 14.0, Stroke::new(2.0, halo_col));
    painter.circle_stroke(sp, 9.0, Stroke::new(2.2, accent));

    if let Some((a, b)) = violation.witness_segment_nm {
        let sa = world_to_screen(a, camera, rect, ppp);
        let sb = world_to_screen(b, camera, rect, ppp);
        let delta = sb - sa;
        let len = delta.length();
        let (dir, perp) = if len >= 1.0 {
            let d = delta / len;
            (d, Vec2::new(-d.y, d.x))
        } else {
            (Vec2::X, Vec2::Y)
        };
        let _ = dir;

        let casing = if canvas_dark {
            Color32::from_rgba_unmultiplied(10, 14, 22, 210)
        } else {
            Color32::from_rgba_unmultiplied(255, 255, 255, 225)
        };
        let tick_half = 6.0;

        // Casing stroke for high contrast against any copper color
        painter.line_segment([sa, sb], Stroke::new(4.2, casing));
        painter.line_segment(
            [sa - perp * tick_half, sa + perp * tick_half],
            Stroke::new(3.8, casing),
        );
        painter.line_segment(
            [sb - perp * tick_half, sb + perp * tick_half],
            Stroke::new(3.8, casing),
        );

        // Foreground gap bar + perpendicular end-ticks
        painter.line_segment([sa, sb], Stroke::new(2.0, accent));
        painter.line_segment(
            [sa - perp * tick_half, sa + perp * tick_half],
            Stroke::new(1.8, accent),
        );
        painter.line_segment(
            [sb - perp * tick_half, sb + perp * tick_half],
            Stroke::new(1.8, accent),
        );

        // Measured-distance (or acid-trap angle) pill callout in active display unit
        let label = if violation.rule_id == DrcRuleId::Drc052AcidTrap {
            match violation.measured_nm {
                Some(mdeg) => format!("{:.1}°", mdeg as f64 / 1_000.0),
                None => violation.rule_id.code().to_owned(),
            }
        } else {
            let dist_nm = violation.measured_nm.unwrap_or_else(|| {
                let dx = (b.x as i128 - a.x as i128) as f64;
                let dy = (b.y as i128 - a.y as i128) as f64;
                dx.hypot(dy).round() as i64
            });
            units.format_len(dist_nm)
        };
        let text_col = if canvas_dark {
            Color32::WHITE
        } else {
            Color32::from_rgb(20, 24, 32)
        };
        let pill_bg = if canvas_dark {
            Color32::from_rgba_unmultiplied(15, 20, 30, 232)
        } else {
            Color32::from_rgba_unmultiplied(255, 255, 255, 242)
        };
        let galley = painter.layout_no_wrap(label, FontId::monospace(10.5), text_col);
        let pad = Vec2::new(5.0, 2.0);
        let box_size = galley.size() + pad * 2.0;
        let mid = Pos2::new((sa.x + sb.x) * 0.5, (sa.y + sb.y) * 0.5);
        // Push callout slightly perpendicular to the gap line so the bar remains visible
        let offset = perp * (box_size.y * 0.5 + 8.0);
        let mut center = mid + offset;
        if !rect.contains(center) {
            center = mid - offset;
        }
        let pill_rect = Rect::from_center_size(center, box_size);
        painter.rect(
            pill_rect,
            3.0,
            pill_bg,
            Stroke::new(1.2, accent),
            egui::StrokeKind::Inside,
        );
        painter.galley(pill_rect.min + pad, galley, text_col);
    } else {
        // Fallback rule code callout tag when no witness segment is present
        let text_col = if canvas_dark {
            Color32::WHITE
        } else {
            Color32::from_rgb(20, 24, 32)
        };
        let pill_bg = if canvas_dark {
            Color32::from_rgba_unmultiplied(15, 20, 30, 232)
        } else {
            Color32::from_rgba_unmultiplied(255, 255, 255, 242)
        };
        let galley = painter.layout_no_wrap(
            violation.rule_id.code().to_owned(),
            FontId::monospace(10.5),
            text_col,
        );
        let pad = Vec2::new(5.0, 2.0);
        let tag_pos = Pos2::new(sp.x + 14.0, sp.y - 22.0);
        let tag_rect = Rect::from_min_size(tag_pos, galley.size() + pad * 2.0);
        painter.rect(
            tag_rect,
            3.0,
            pill_bg,
            Stroke::new(1.2, accent),
            egui::StrokeKind::Inside,
        );
        painter.galley(tag_rect.min + pad, galley, text_col);
    }
}

/// Screen-projected candidate RefDes label produced by [`collect_visible_refdes_labels`].
#[derive(Debug, Clone, PartialEq)]
pub struct ProjectedRefdesLabel {
    pub layer_idx: usize,
    pub refdes: String,
    pub world_centroid: PointNm,
    pub screen_anchor: Pos2,
    pub projected_span_px: f32,
}

#[derive(Default)]
struct ComponentCandidate {
    first_prim_idx: usize,
    main_origin: Option<PointNm>,
    meta_ref_pos: Option<PointNm>,
    body_span_nm: Option<i64>,
    union_bbox: Option<BBoxNm>,
    has_outline: bool,
}

impl ComponentCandidate {
    fn observe(&mut self, board: &Board, layer: &Layer, prim: &Primitive) {
        let meta = board.meta.get(prim.meta_id);
        if let Some(cm) = &meta.component_meta {
            if self.body_span_nm.is_none()
                && let Some((w, h)) = cm.body_size_nm
            {
                let span = w.max(h);
                if span > 0 {
                    self.body_span_nm = Some(span);
                }
            }
            if self.meta_ref_pos.is_none() {
                self.meta_ref_pos = cm.ref_pos_nm;
            }
        }

        if meta.aper_function == Some(AperFunction::ComponentOutline) {
            self.has_outline = true;
        }

        if self.main_origin.is_none()
            && meta.aper_function == Some(AperFunction::ComponentMain)
            && let Some(pt) = primitive_centroid_hint(prim, layer)
        {
            self.main_origin = Some(pt);
        }

        if let Some(bb) = compute_primitive_bbox(prim, layer) {
            self.union_bbox = Some(match self.union_bbox {
                Some(acc) => acc.union(bb),
                None => bb,
            });
        }
    }

    fn resolve_centroid_and_span(&self) -> Option<(PointNm, i64)> {
        let centroid = self
            .main_origin
            .or(self.meta_ref_pos)
            .or_else(|| self.union_bbox.map(|b| b.center()))?;

        let span_nm = if let Some(body) = self.body_span_nm {
            body
        } else if let Some(bb) = self.union_bbox {
            let bw = bb.width().clamp(0, i128::from(i64::MAX)) as i64;
            let bh = bb.height().clamp(0, i128::from(i64::MAX)) as i64;
            let bbox_span = bw.max(bh);
            if self.has_outline && bbox_span > 0 {
                bbox_span
            } else {
                bbox_span.max(DEFAULT_COMPONENT_BODY_SPAN_NM)
            }
        } else {
            DEFAULT_COMPONENT_BODY_SPAN_NM
        };

        Some((centroid, span_nm))
    }
}

fn primitive_centroid_hint(prim: &Primitive, layer: &Layer) -> Option<PointNm> {
    match &prim.kind {
        PrimitiveKind::Flash { position, .. } => Some(*position),
        PrimitiveKind::TraceSegment { start, end, .. } => Some(PointNm::new(
            ((i128::from(start.x) + i128::from(end.x)) / 2) as i64,
            ((i128::from(start.y) + i128::from(end.y)) / 2) as i64,
        )),
        PrimitiveKind::TraceArc { center, .. } => Some(*center),
        PrimitiveKind::DrillHit { center, .. } => Some(*center),
        _ => compute_primitive_bbox(prim, layer).map(|bb| bb.center()),
    }
}

/// Compute high-contrast `(bg_col, text_col, border_col)` for a component RefDes pill
/// matching `docs/GUI_STYLE_GUIDE.md` across Dark and Light canvas backgrounds.
#[must_use]
pub fn refdes_pill_colors(layer_rgb: [u8; 3], canvas_dark: bool) -> (Color32, Color32, Color32) {
    let [lr, lg, lb] = layer_rgb;
    if canvas_dark {
        // Guarantee WCAG AA legibility against dark slate pill background even if user chose a dark swatch.
        let boost = 210_u8.saturating_sub(lr.max(lg).max(lb)).max(60);
        (
            Color32::from_rgba_unmultiplied(12, 16, 24, 215),
            Color32::from_rgb(
                lr.saturating_add(boost),
                lg.saturating_add(boost),
                lb.saturating_add(boost),
            ),
            Color32::from_rgba_unmultiplied(lr.max(90), lg.max(90), lb.max(90), 170),
        )
    } else {
        (
            Color32::from_rgba_unmultiplied(252, 253, 255, 234),
            Color32::from_rgb(22, 28, 38),
            Color32::from_rgba_unmultiplied(lr / 2, lg / 2, lb / 2, 185),
        )
    }
}

/// Collect visible, viewport-culled (`rstar`), Auto-LOD (`>= 18 px`), mirror-safe component
/// RefDes label anchors across all visible `LayerRole::Component` layers (`docs/PNP_SPEC.md` §4 `#67`).
#[allow(clippy::too_many_arguments)]
#[must_use]
pub fn collect_visible_refdes_labels(
    board: &Board,
    layer_displays: &[LayerDisplay],
    spatial_indices: &[LayerSpatialIndex],
    refdes_visible: &HashSet<LayerId>,
    show_refdes_labels: bool,
    camera: &Camera2D,
    rect: Rect,
    ppp: f32,
) -> Vec<ProjectedRefdesLabel> {
    if !show_refdes_labels
        || refdes_visible.is_empty()
        || rect.width() <= 0.0
        || rect.height() <= 0.0
        || camera.nm_per_pixel <= 0.0
    {
        return Vec::new();
    }

    let safe_ppp = f64::from(ppp.max(0.5));
    let nm_per_pt = camera.nm_per_pixel * safe_ppp;
    if !nm_per_pt.is_finite() || nm_per_pt <= 0.0 {
        return Vec::new();
    }

    // World-space viewport envelope (expanded slightly so edge centroids don't pop).
    let padded_screen = rect.expand(36.0);
    let c0 = screen_to_world(padded_screen.left_top(), camera, rect, ppp);
    let c1 = screen_to_world(padded_screen.right_bottom(), camera, rect, ppp);
    let world_view_bbox = BBoxNm::new(
        PointNm::new(c0.x.min(c1.x), c0.y.min(c1.y)),
        PointNm::new(c0.x.max(c1.x), c0.y.max(c1.y)),
    );

    let mut out = Vec::new();

    for (li, layer) in board.layers.iter().enumerate() {
        if !matches!(layer.role, LayerRole::Component { .. }) {
            continue;
        }
        if !refdes_visible.contains(&layer.id) {
            continue;
        }
        let Some(disp) = layer_displays.get(li) else {
            continue;
        };
        if !disp.visible || disp.opacity <= 0.0 {
            continue;
        }

        let mut grouped: HashMap<SymbolId, ComponentCandidate> = HashMap::new();

        let mut visit_prim = |prim_idx: usize, prim: &Primitive| {
            if prim.meta_id.is_none() {
                return;
            }
            let meta = board.meta.get(prim.meta_id);
            let Some(ref_sym) = meta.component_ref else {
                return;
            };
            let entry = grouped
                .entry(ref_sym)
                .and_modify(|c| {
                    if prim_idx < c.first_prim_idx {
                        c.first_prim_idx = prim_idx;
                    }
                })
                .or_insert_with(|| ComponentCandidate {
                    first_prim_idx: prim_idx,
                    ..ComponentCandidate::default()
                });
            entry.observe(board, layer, prim);
        };

        if let Some(index) = spatial_indices.get(li)
            && !index.is_empty()
        {
            index.visit_in_bbox(world_view_bbox, |indexed| {
                if let Some(prim) = layer.primitives.get(indexed.primitive_index) {
                    visit_prim(indexed.primitive_index, prim);
                }
            });
        } else {
            for (pi, prim) in layer.primitives.iter().enumerate() {
                visit_prim(pi, prim);
            }
        }

        // Order deterministically: larger components first (so ICs/connectors win collision
        // priority over adjacent passives without pan flicker), tie-broken by layer primitive order.
        let mut ordered_candidates: Vec<(SymbolId, &ComponentCandidate, PointNm, i64)> = grouped
            .iter()
            .filter_map(|(&sym, cand)| {
                let (pt, span) = cand.resolve_centroid_and_span()?;
                Some((sym, cand, pt, span))
            })
            .collect();
        ordered_candidates
            .sort_by_key(|&(_, cand, _, span)| (std::cmp::Reverse(span), cand.first_prim_idx));

        for (ref_sym, _, world_centroid, span_nm) in ordered_candidates {
            let Some(refdes) = board.interner.resolve(ref_sym) else {
                continue;
            };
            let projected_span = (span_nm as f64) / nm_per_pt;
            if projected_span < MIN_REFDES_LOD_PX {
                continue;
            }
            let screen_anchor = world_to_screen(world_centroid, camera, rect, ppp);
            if !padded_screen.contains(screen_anchor) {
                continue;
            }
            out.push(ProjectedRefdesLabel {
                layer_idx: li,
                refdes: refdes.to_owned(),
                world_centroid,
                screen_anchor,
                projected_span_px: projected_span as f32,
            });
        }
    }

    out
}

/// Paint crisp, right-reading, non-overlapping component RefDes text labels (`U4`, `R12`, `C103`, ...)
/// anchored at visible `LayerRole::Component` centroids (`docs/PNP_SPEC.md` §4 `#67`).
#[allow(clippy::too_many_arguments)]
pub fn paint_component_refdes_overlay(
    painter: &Painter,
    board: &Board,
    layer_displays: &[LayerDisplay],
    spatial_indices: &[LayerSpatialIndex],
    refdes_visible: &HashSet<LayerId>,
    show_refdes_labels: bool,
    camera: &Camera2D,
    rect: Rect,
    ppp: f32,
    canvas_dark: bool,
) {
    let candidates = collect_visible_refdes_labels(
        board,
        layer_displays,
        spatial_indices,
        refdes_visible,
        show_refdes_labels,
        camera,
        rect,
        ppp,
    );
    if candidates.is_empty() {
        return;
    }

    let mut occupied: Vec<Rect> = Vec::new();
    let font = FontId::monospace(10.5);
    let pad = Vec2::new(3.0, 1.0);

    for item in candidates {
        let Some(disp) = layer_displays.get(item.layer_idx) else {
            continue;
        };
        let (bg_col, text_col, border_col) = refdes_pill_colors(disp.color_rgb, canvas_dark);

        let galley = painter.layout_no_wrap(item.refdes, font.clone(), text_col);
        let box_size = galley.size() + pad * 2.0;
        // Centered right-reading screen-space pill (mirror-safe under `camera.flipped_x`).
        let label_rect = Rect::from_center_size(item.screen_anchor, box_size);

        if !rect.intersects(label_rect) {
            continue;
        }
        let padded_check = label_rect.expand(1.5);
        if occupied.iter().any(|r| r.intersects(padded_check)) {
            continue;
        }
        occupied.push(label_rect);

        painter.rect(
            label_rect,
            2.0,
            bg_col,
            Stroke::new(0.85, border_col),
            egui::StrokeKind::Inside,
        );
        painter.galley(label_rect.min + pad, galley, text_col);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pcb_ir::{CapStyle, ComponentMeta, FeatureKind, FeatureMeta, Layer, Polarity, Side};

    fn add_synthetic_pnp_component(
        board: &mut Board,
        layer_idx: usize,
        refdes: &str,
        center: PointNm,
        body_size_nm: (i64, i64),
    ) {
        let sym = board.interner.intern(refdes);
        let comp_meta = ComponentMeta {
            rotation_udeg: Some(90_000_000),
            body_size_nm: Some(body_size_nm),
            ..ComponentMeta::default()
        };
        let main_meta = board.meta.insert(FeatureMeta {
            kind: Some(FeatureKind::Component),
            aper_function: Some(AperFunction::ComponentMain),
            component_ref: Some(sym),
            component_meta: Some(Box::new(comp_meta.clone())),
            ..FeatureMeta::default()
        });
        let outline_meta = board.meta.insert(FeatureMeta {
            kind: Some(FeatureKind::Component),
            aper_function: Some(AperFunction::ComponentOutline),
            component_ref: Some(sym),
            component_meta: Some(Box::new(comp_meta)),
            ..FeatureMeta::default()
        });

        let layer = &mut board.layers[layer_idx];
        let arm = 200_000;
        let hw = body_size_nm.0 / 2;
        let hh = body_size_nm.1 / 2;
        for (s, e, meta_id) in [
            (
                PointNm::new(center.x - arm, center.y),
                PointNm::new(center.x + arm, center.y),
                main_meta,
            ),
            (
                PointNm::new(center.x, center.y - arm),
                PointNm::new(center.x, center.y + arm),
                main_meta,
            ),
            (
                PointNm::new(center.x - hw, center.y - hh),
                PointNm::new(center.x + hw, center.y - hh),
                outline_meta,
            ),
            (
                PointNm::new(center.x + hw, center.y - hh),
                PointNm::new(center.x + hw, center.y + hh),
                outline_meta,
            ),
        ] {
            let order = layer.primitives.len() as u32;
            layer.primitives.push(Primitive {
                polarity: Polarity::Dark,
                draw_order: order,
                meta_id,
                kind: PrimitiveKind::TraceSegment {
                    start: s,
                    end: e,
                    width_nm: 0,
                    cap_style: CapStyle::Round,
                },
            });
        }
    }

    #[test]
    fn refdes_overlay_auto_lod_culling_visibility_and_mirror_safety() {
        let mut board = Board::new("pnp_overlay_test");
        let comp_layer = Layer::new(
            LayerId(0),
            "Components Top".into(),
            "cpl_top.csv".into(),
            LayerRole::Component {
                side: Side::Top,
                layer_index: 1,
            },
        );
        board.layers.push(comp_layer);

        // U4: large 10 mm x 10 mm QFP at (+8 mm, +4 mm)
        add_synthetic_pnp_component(
            &mut board,
            0,
            "U4",
            PointNm::new(8_000_000, 4_000_000),
            (10_000_000, 10_000_000),
        );
        // R12: tiny 0402 passive (1.0 mm x 0.5 mm) at (-6 mm, +2 mm)
        add_synthetic_pnp_component(
            &mut board,
            0,
            "R12",
            PointNm::new(-6_000_000, 2_000_000),
            (1_000_000, 500_000),
        );
        // J99: far offscreen connector at (+500 mm, +500 mm)
        add_synthetic_pnp_component(
            &mut board,
            0,
            "J99",
            PointNm::new(500_000_000, 500_000_000),
            (12_000_000, 6_000_000),
        );

        let spatial: Vec<LayerSpatialIndex> = board
            .layers
            .iter()
            .map(LayerSpatialIndex::from_layer)
            .collect();
        let mut displays = vec![board.layers[0].display];
        displays[0].visible = true;
        let mut refdes_set = HashSet::new();
        refdes_set.insert(LayerId(0));

        let rect = Rect::from_min_size(Pos2::new(0.0, 0.0), Vec2::new(800.0, 600.0));

        // 1. Zoomed out (`100_000 nm/px` = 100 um/px):
        //    - U4 projects to 100 px (>= 18 px -> visible)
        //    - R12 projects to 10 px (< 18 px -> culled by Auto-LOD)
        //    - J99 is outside viewport -> culled by rstar spatial query
        let cam_overview = Camera2D {
            center_x_nm: 0.0,
            center_y_nm: 0.0,
            nm_per_pixel: 100_000.0,
            flipped_x: false,
        };
        let overview = collect_visible_refdes_labels(
            &board,
            &displays,
            &spatial,
            &refdes_set,
            true,
            &cam_overview,
            rect,
            1.0,
        );
        assert_eq!(overview.len(), 1);
        assert_eq!(overview[0].refdes, "U4");
        assert_eq!(
            overview[0].world_centroid,
            PointNm::new(8_000_000, 4_000_000)
        );

        // 2. Zoomed in (`40_000 nm/px` = 40 um/px):
        //    - R12 projects to 25 px (>= 18 px -> now visible alongside U4; J99 still culled)
        let cam_zoomed = Camera2D {
            nm_per_pixel: 40_000.0,
            ..cam_overview
        };
        let zoomed_top = collect_visible_refdes_labels(
            &board,
            &displays,
            &spatial,
            &refdes_set,
            true,
            &cam_zoomed,
            rect,
            1.0,
        );
        let names: Vec<&str> = zoomed_top.iter().map(|l| l.refdes.as_str()).collect();
        assert_eq!(names, vec!["U4", "R12"]);

        // 3. Mirror-safety under `Flip View (V)` (`camera.flipped_x = true`):
        //    - Screen X mirrors symmetrically across `rect.center().x` (400.0), Y stays identical,
        //      and label text remains right-reading ("U4", "R12").
        let cam_flipped = Camera2D {
            flipped_x: true,
            ..cam_zoomed
        };
        let zoomed_flipped = collect_visible_refdes_labels(
            &board,
            &displays,
            &spatial,
            &refdes_set,
            true,
            &cam_flipped,
            rect,
            1.0,
        );
        assert_eq!(zoomed_flipped.len(), 2);
        for (normal, flipped) in zoomed_top.iter().zip(zoomed_flipped.iter()) {
            assert_eq!(normal.refdes, flipped.refdes);
            let dx_top = normal.screen_anchor.x - rect.center().x;
            let dx_flip = flipped.screen_anchor.x - rect.center().x;
            assert!(
                (dx_top + dx_flip).abs() < 1e-3,
                "expected mirrored X anchor across center: top={dx_top}, flip={dx_flip}"
            );
            assert!((normal.screen_anchor.y - flipped.screen_anchor.y).abs() < 1e-3);
        }

        // 4. Companion Overlay `Show Refdes Labels = false` hides all labels.
        assert!(
            collect_visible_refdes_labels(
                &board,
                &displays,
                &spatial,
                &refdes_set,
                false,
                &cam_zoomed,
                rect,
                1.0,
            )
            .is_empty()
        );

        // 5. Hiding the `LayerRole::Component` layer eye toggle hides its RefDes labels too.
        displays[0].visible = false;
        assert!(
            collect_visible_refdes_labels(
                &board,
                &displays,
                &spatial,
                &refdes_set,
                true,
                &cam_zoomed,
                rect,
                1.0,
            )
            .is_empty()
        );
    }
}
