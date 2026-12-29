//! Interactive Board Outline tool (`InputMode::DefineOutline`):
//! Pick Loop, From Lines, Draw Rect, and floating top-center toolbar.

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use egui::{Color32, CornerRadius, Margin, RichText, Stroke};
use pcb_geom::{
    ExtractedLoops, chain_connected_primitives, collect_selected_loop_geometry,
    extract_closed_loops_from_layer, extract_closed_loops_from_segments, linearize_contour,
    point_in_ring, point_to_arc_closest, point_to_segment_dist_sq,
};
use pcb_ir::{
    BBoxNm, Board, Contour, ContourSegment, LayerDisplay, PointNm, PrimitiveKind, ProfileSource,
};

use crate::config::UnitsConfig;
use crate::viewport::OutlineOverlayPreview;
use crate::widgets::{primary_button, secondary_text_color, warning_amber};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OutlineTarget {
    #[default]
    Outer,
    Cutout,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OutlineSubMode {
    #[default]
    PickLoop,
    FromLines,
    DrawRect,
}

#[derive(Debug, Clone)]
pub struct HoveredLoop {
    pub layer_name: String,
    pub contour: Contour,
    pub width_nm: i64,
    pub height_nm: i64,
    pub seg_count: usize,
    pub anchor_world: PointNm,
}

/// Action emitted by the `DefineOutline` toolbar or canvas interactions.
#[derive(Debug)]
pub enum OutlineToolAction {
    SetProfile(pcb_ir::BoardProfile),
    ResetAuto,
    ClearProfile,
    Done,
}

/// Persistent state for the interactive `DefineOutline` tool.
pub struct OutlineToolState {
    pub target: OutlineTarget,
    pub mode: OutlineSubMode,

    // Pick Loop cache & hover
    loop_cache_key: Option<(u64, Vec<u64>)>,
    cached_layer_loops: HashMap<usize, Vec<Contour>>,
    pub hovered_loop: Option<HoveredLoop>,

    // From Lines state
    pub selected_prims: Vec<(usize, usize)>,
    pub chain_connected: bool,
    pub snap_tol_nm: i64,
    pub from_lines_loops: Option<ExtractedLoops>,
    pub from_lines_extra_segments: Vec<ContourSegment>,

    // Draw Rect state
    pub rect_corner1: Option<PointNm>,

    // Inline feedback hint (e.g. "Set outer outline first")
    hint: Option<(String, PointNm, Instant)>,
}

impl Default for OutlineToolState {
    fn default() -> Self {
        Self {
            target: OutlineTarget::Outer,
            mode: OutlineSubMode::PickLoop,
            loop_cache_key: None,
            cached_layer_loops: HashMap::new(),
            hovered_loop: None,
            selected_prims: Vec::new(),
            chain_connected: true,
            snap_tol_nm: 200_000, // 0.20 mm default
            from_lines_loops: None,
            from_lines_extra_segments: Vec::new(),
            rect_corner1: None,
            hint: None,
        }
    }
}

impl OutlineToolState {
    pub fn reset_transient(&mut self) {
        self.hovered_loop = None;
        self.selected_prims.clear();
        self.from_lines_loops = None;
        self.from_lines_extra_segments.clear();
        self.rect_corner1 = None;
        self.hint = None;
    }

    pub fn invalidate_cache(&mut self) {
        self.loop_cache_key = None;
        self.cached_layer_loops.clear();
        self.hovered_loop = None;
    }

    pub fn set_hint(&mut self, msg: impl Into<String>, world_pt: PointNm) {
        self.hint = Some((msg.into(), world_pt, Instant::now()));
    }

    pub fn active_hint(&self) -> Option<(&str, PointNm)> {
        self.hint.as_ref().and_then(|(msg, pt, at)| {
            (at.elapsed().as_secs_f32() < 2.8).then_some((msg.as_str(), *pt))
        })
    }

    /// Build overlay preview struct for `paint_outline_tool_preview`.
    pub fn overlay_preview<'a>(
        &'a self,
        units: &UnitsConfig,
        cursor_world_nm: PointNm,
        active_snap_pt: Option<PointNm>,
    ) -> OutlineOverlayPreview<'a> {
        let hovered_loop = if self.mode == OutlineSubMode::PickLoop {
            self.hovered_loop.as_ref().map(|h| {
                let tip = format!(
                    "{} · {} × {} · {} segs",
                    h.layer_name,
                    units.format_len(h.width_nm),
                    units.format_len(h.height_nm),
                    h.seg_count
                );
                (&h.contour, tip)
            })
        } else {
            None
        };
        let hovered_anchor_world = self.hovered_loop.as_ref().map(|h| h.anchor_world);

        let (from_lines_closed_loop, from_lines_open_endpoints) =
            if self.mode == OutlineSubMode::FromLines {
                if let Some(ext) = &self.from_lines_loops {
                    (ext.closed.first(), ext.open_endpoints.as_slice())
                } else {
                    (None, &[][..])
                }
            } else {
                (None, &[][..])
            };

        let draw_rect_preview = if self.mode == OutlineSubMode::DrawRect {
            self.rect_corner1
                .map(|p0| (p0, active_snap_pt.unwrap_or(cursor_world_nm)))
        } else {
            None
        };

        OutlineOverlayPreview {
            hovered_loop,
            hovered_anchor_world,
            from_lines_closed_loop,
            from_lines_open_endpoints,
            draw_rect_preview,
            status_hint: self.active_hint(),
        }
    }

    /// Ensure loop cache matches `(board_gen, layer_revs)` and populate visible layers lazily.
    fn ensure_layer_loops(
        &mut self,
        board: &Board,
        board_gen: u64,
        layer_revs: &[u64],
        layer_displays: &[LayerDisplay],
    ) {
        let key_matches = self
            .loop_cache_key
            .as_ref()
            .is_some_and(|(bg, revs)| *bg == board_gen && revs.as_slice() == layer_revs);
        if !key_matches {
            self.loop_cache_key = Some((board_gen, layer_revs.to_vec()));
            self.cached_layer_loops.clear();
        }
        for (li, layer) in board.layers.iter().enumerate() {
            if !layer_displays.get(li).is_some_and(|d| d.visible) {
                continue;
            }
            self.cached_layer_loops.entry(li).or_insert_with(|| {
                let extracted = extract_closed_loops_from_layer(layer, 100_000, true);
                extracted.closed
            });
        }
    }

    /// Update hovered loop for Pick Loop mode.
    #[allow(clippy::too_many_arguments)]
    pub fn update_hover(
        &mut self,
        board: &Board,
        board_gen: u64,
        layer_revs: &[u64],
        layer_displays: &[LayerDisplay],
        active_layer_idx: Option<usize>,
        world_pt: PointNm,
        nm_per_pixel: f64,
    ) {
        if self.mode != OutlineSubMode::PickLoop {
            self.hovered_loop = None;
            return;
        }
        self.ensure_layer_loops(board, board_gen, layer_revs, layer_displays);
        let hit_tol_nm = (10.0 * nm_per_pixel).clamp(50_000.0, 2_000_000.0).round() as i64;

        // Prioritize active layer first, then remaining visible layers.
        let mut order: Vec<usize> = Vec::with_capacity(board.layers.len());
        if let Some(active) = active_layer_idx
            && layer_displays.get(active).is_some_and(|d| d.visible)
        {
            order.push(active);
        }
        for li in 0..board.layers.len() {
            if Some(li) != active_layer_idx && layer_displays.get(li).is_some_and(|d| d.visible) {
                order.push(li);
            }
        }

        let mut best: Option<(i128, HoveredLoop)> = None;
        for li in order {
            let Some(loops) = self.cached_layer_loops.get(&li) else {
                continue;
            };
            let mut layer_best: Option<(i128, &Contour, BBoxNm)> = None;
            for contour in loops {
                let Some(bb) = contour_bbox(contour) else {
                    continue;
                };
                if world_pt.x < bb.min.x - hit_tol_nm
                    || world_pt.x > bb.max.x + hit_tol_nm
                    || world_pt.y < bb.min.y - hit_tol_nm
                    || world_pt.y > bb.max.y + hit_tol_nm
                {
                    continue;
                }
                if point_hits_contour(world_pt, contour, hit_tol_nm) {
                    let area = bb.width() * bb.height();
                    if layer_best
                        .as_ref()
                        .is_none_or(|(best_a, _, _)| area < *best_a)
                    {
                        layer_best = Some((area, contour, bb));
                    }
                }
            }
            if let Some((area, contour, bb)) = layer_best {
                let layer = &board.layers[li];
                let hl = HoveredLoop {
                    layer_name: layer.name.clone(),
                    contour: contour.clone(),
                    width_nm: bb.width().min(i128::from(i64::MAX)) as i64,
                    height_nm: bb.height().min(i128::from(i64::MAX)) as i64,
                    seg_count: contour.segments.len(),
                    anchor_world: world_pt,
                };
                best = Some((area, hl));
                break; // Active layer or first visible layer with a match wins
            }
        }
        self.hovered_loop = best.map(|(_, h)| h);
    }

    /// Handle primary click in `PickLoop` mode.
    pub fn handle_pick_loop_click(
        &mut self,
        board: &Board,
        world_pt: PointNm,
        shift_held: bool,
    ) -> Option<OutlineToolAction> {
        let effective_target = if shift_held {
            OutlineTarget::Cutout
        } else {
            self.target
        };

        // If Cutout target, check if clicking an existing cutout to toggle-remove it.
        if effective_target == OutlineTarget::Cutout
            && let Some(profile) = &board.profile
        {
            for (ci, cutout) in profile.cutouts.iter().enumerate() {
                if point_hits_contour(world_pt, cutout, 250_000) {
                    let mut next = profile.clone();
                    next.cutouts.remove(ci);
                    return Some(OutlineToolAction::SetProfile(next));
                }
            }
        }

        let hovered = self.hovered_loop.clone()?;
        match effective_target {
            OutlineTarget::Outer => {
                let existing_cutouts = board
                    .profile
                    .as_ref()
                    .map(|p| p.cutouts.clone())
                    .unwrap_or_default();
                let kept_cutouts = existing_cutouts
                    .into_iter()
                    .filter(|c| contour_strictly_inside(c, &hovered.contour))
                    .collect();
                let profile = pcb_ir::BoardProfile {
                    outer: hovered.contour,
                    cutouts: kept_cutouts,
                    is_closed: true,
                    source: ProfileSource::UserPicked {
                        layer_name: Some(hovered.layer_name),
                    },
                };
                Some(OutlineToolAction::SetProfile(profile))
            }
            OutlineTarget::Cutout => {
                let Some(existing) = &board.profile else {
                    self.set_hint("Set outer outline first", world_pt);
                    return None;
                };
                if !contour_strictly_inside(&hovered.contour, &existing.outer) {
                    self.set_hint("Cutout must lie inside outer outline", world_pt);
                    return None;
                }
                let mut next = existing.clone();
                next.cutouts.push(hovered.contour);
                Some(OutlineToolAction::SetProfile(next))
            }
        }
    }

    /// Handle primary click in `FromLines` mode.
    pub fn handle_from_lines_click(
        &mut self,
        board: &Board,
        hits: &[(usize, usize)],
        ctrl_held: bool,
    ) {
        let stroke_hit = hits.iter().copied().find(|&(li, pi)| {
            board
                .layers
                .get(li)
                .and_then(|l| l.primitives.get(pi))
                .is_some_and(|p| {
                    matches!(
                        p.kind,
                        PrimitiveKind::TraceSegment { .. }
                            | PrimitiveKind::TraceArc { .. }
                            | PrimitiveKind::Region { .. }
                    )
                })
        });

        let Some((li, pi)) = stroke_hit else {
            if !ctrl_held {
                self.selected_prims.clear();
                self.from_lines_extra_segments.clear();
                self.recompute_from_lines(board);
            }
            return;
        };

        let to_toggle: Vec<(usize, usize)> = if self.chain_connected {
            chain_connected_primitives(&board.layers[li], pi, self.snap_tol_nm)
                .into_iter()
                .map(|idx| (li, idx))
                .collect()
        } else {
            vec![(li, pi)]
        };

        if ctrl_held {
            let mut set: HashSet<(usize, usize)> = self.selected_prims.iter().copied().collect();
            let all_present = to_toggle.iter().all(|item| set.contains(item));
            if all_present {
                for item in &to_toggle {
                    set.remove(item);
                }
                self.selected_prims.retain(|item| set.contains(item));
            } else {
                for item in to_toggle {
                    if set.insert(item) {
                        self.selected_prims.push(item);
                    }
                }
            }
        } else {
            self.selected_prims = to_toggle;
            self.from_lines_extra_segments.clear();
        }
        self.recompute_from_lines(board);
    }

    /// Add/replace marquee-selected primitives in `FromLines` mode.
    pub fn handle_from_lines_marquee(
        &mut self,
        board: &Board,
        selected: Vec<(usize, usize)>,
        ctrl_held: bool,
    ) {
        let filtered: Vec<(usize, usize)> = selected
            .into_iter()
            .filter(|&(li, pi)| {
                board
                    .layers
                    .get(li)
                    .and_then(|l| l.primitives.get(pi))
                    .is_some_and(|p| {
                        matches!(
                            p.kind,
                            PrimitiveKind::TraceSegment { .. }
                                | PrimitiveKind::TraceArc { .. }
                                | PrimitiveKind::Region { .. }
                        )
                    })
            })
            .collect();

        if ctrl_held {
            let mut set: HashSet<(usize, usize)> = self.selected_prims.iter().copied().collect();
            for item in filtered {
                if set.insert(item) {
                    self.selected_prims.push(item);
                }
            }
        } else {
            self.selected_prims = filtered;
            self.from_lines_extra_segments.clear();
        }
        self.recompute_from_lines(board);
    }

    /// Re-run `extract_closed_loops_from_segments` on `selected_prims` + `from_lines_extra_segments`.
    pub fn recompute_from_lines(&mut self, board: &Board) {
        if self.selected_prims.is_empty() && self.from_lines_extra_segments.is_empty() {
            self.from_lines_loops = None;
            return;
        }
        let mut by_layer: HashMap<usize, Vec<usize>> = HashMap::new();
        for &(li, pi) in &self.selected_prims {
            by_layer.entry(li).or_default().push(pi);
        }
        let mut all_segments = Vec::new();
        let mut region_loops = Vec::new();
        for (li, indices) in by_layer {
            if let Some(layer) = board.layers.get(li) {
                let (regs, segs) = collect_selected_loop_geometry(layer, &indices);
                region_loops.extend(regs);
                all_segments.extend(segs);
            }
        }
        all_segments.extend(self.from_lines_extra_segments.iter().copied());
        let mut extracted = extract_closed_loops_from_segments(&all_segments, self.snap_tol_nm);
        if !region_loops.is_empty() {
            let mut closed = region_loops;
            closed.append(&mut extracted.closed);
            extracted.closed = closed;
        }
        self.from_lines_loops = Some(extracted);
    }

    /// Connect the two open endpoints of a single open chain with a straight segment.
    pub fn close_from_lines_gap(&mut self, board: &Board) {
        if let Some(ext) = &self.from_lines_loops
            && ext.open_endpoints.len() == 2
        {
            self.from_lines_extra_segments.push(ContourSegment::Line {
                start: ext.open_endpoints[0],
                end: ext.open_endpoints[1],
            });
            self.recompute_from_lines(board);
        }
    }

    /// Apply the closed loop from `FromLines` as Outer or Cutout.
    pub fn apply_from_lines(&mut self, board: &Board) -> Option<OutlineToolAction> {
        let contour = self
            .from_lines_loops
            .as_ref()
            .and_then(|e| e.closed.first())?
            .clone();
        let action = match self.target {
            OutlineTarget::Outer => {
                let existing_cutouts = board
                    .profile
                    .as_ref()
                    .map(|p| p.cutouts.clone())
                    .unwrap_or_default();
                let kept_cutouts = existing_cutouts
                    .into_iter()
                    .filter(|c| contour_strictly_inside(c, &contour))
                    .collect();
                Some(OutlineToolAction::SetProfile(pcb_ir::BoardProfile {
                    outer: contour,
                    cutouts: kept_cutouts,
                    is_closed: true,
                    source: ProfileSource::UserSelected,
                }))
            }
            OutlineTarget::Cutout => {
                let Some(existing) = &board.profile else {
                    if let Some(bb) = contour_bbox(&contour) {
                        self.set_hint("Set outer outline first", bb.center());
                    }
                    return None;
                };
                if !contour_strictly_inside(&contour, &existing.outer) {
                    if let Some(bb) = contour_bbox(&contour) {
                        self.set_hint("Cutout must lie inside outer outline", bb.center());
                    }
                    return None;
                }
                let mut next = existing.clone();
                next.cutouts.push(contour);
                Some(OutlineToolAction::SetProfile(next))
            }
        };
        if action.is_some() {
            self.selected_prims.clear();
            self.from_lines_extra_segments.clear();
            self.from_lines_loops = None;
        }
        action
    }

    /// Handle primary click in `DrawRect` mode.
    pub fn handle_draw_rect_click(
        &mut self,
        board: &Board,
        pt: PointNm,
    ) -> Option<OutlineToolAction> {
        let Some(p0) = self.rect_corner1 else {
            self.rect_corner1 = Some(pt);
            return None;
        };
        self.rect_corner1 = None;
        let min_x = p0.x.min(pt.x);
        let max_x = p0.x.max(pt.x);
        let min_y = p0.y.min(pt.y);
        let max_y = p0.y.max(pt.y);
        if max_x - min_x < 10_000 || max_y - min_y < 10_000 {
            return None;
        }
        let c0 = PointNm::new(min_x, min_y);
        let c1 = PointNm::new(max_x, min_y);
        let c2 = PointNm::new(max_x, max_y);
        let c3 = PointNm::new(min_x, max_y);
        let contour = Contour {
            segments: vec![
                ContourSegment::Line { start: c0, end: c1 },
                ContourSegment::Line { start: c1, end: c2 },
                ContourSegment::Line { start: c2, end: c3 },
                ContourSegment::Line { start: c3, end: c0 },
            ],
        };
        match self.target {
            OutlineTarget::Outer => {
                let existing_cutouts = board
                    .profile
                    .as_ref()
                    .map(|p| p.cutouts.clone())
                    .unwrap_or_default();
                let kept_cutouts = existing_cutouts
                    .into_iter()
                    .filter(|c| contour_strictly_inside(c, &contour))
                    .collect();
                Some(OutlineToolAction::SetProfile(pcb_ir::BoardProfile {
                    outer: contour,
                    cutouts: kept_cutouts,
                    is_closed: true,
                    source: ProfileSource::UserDrawn,
                }))
            }
            OutlineTarget::Cutout => {
                let Some(existing) = &board.profile else {
                    self.set_hint("Set outer outline first", pt);
                    return None;
                };
                if !contour_strictly_inside(&contour, &existing.outer) {
                    self.set_hint("Cutout must lie inside outer outline", pt);
                    return None;
                }
                let mut next = existing.clone();
                next.cutouts.push(contour);
                Some(OutlineToolAction::SetProfile(next))
            }
        }
    }

    /// Render the floating top-center toolbar over `viewport_rect`.
    pub fn show_floating_toolbar(
        &mut self,
        ctx: &egui::Context,
        viewport_rect: egui::Rect,
        board: &Board,
        units: &UnitsConfig,
    ) -> Option<OutlineToolAction> {
        let mut action = None;
        let dark = ctx.global_style().visuals.dark_mode;
        let bg = if dark {
            Color32::from_rgba_unmultiplied(24, 28, 36, 238)
        } else {
            Color32::from_rgba_unmultiplied(248, 250, 252, 242)
        };
        let border = if dark {
            Color32::from_rgb(56, 68, 86)
        } else {
            Color32::from_rgb(203, 213, 225)
        };
        let secondary = secondary_text_color(dark);

        let anchor_pos = egui::pos2(viewport_rect.center().x, viewport_rect.top() + 10.0);
        egui::Area::new(egui::Id::unique("define_outline_toolbar"))
            .order(egui::Order::Foreground)
            .pivot(egui::Align2::CENTER_TOP)
            .fixed_pos(anchor_pos)
            .show(ctx, |ui| {
                egui::Frame::NONE
                    .fill(bg)
                    .stroke(Stroke::new(1.0, border))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::symmetric(10, 6))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new("Target:")
                                    .size(crate::widgets::FONT_SIZE_BODY)
                                    .color(secondary),
                            );
                            if ui
                                .add(egui::Button::selectable(
                                    self.target == OutlineTarget::Outer,
                                    "Outer",
                                ))
                                .clicked()
                            {
                                self.target = OutlineTarget::Outer;
                            }
                            if ui
                                .add(egui::Button::selectable(
                                    self.target == OutlineTarget::Cutout,
                                    "Cutout",
                                ))
                                .clicked()
                            {
                                self.target = OutlineTarget::Cutout;
                            }

                            ui.separator();
                            ui.label(
                                RichText::new("Mode:")
                                    .size(crate::widgets::FONT_SIZE_BODY)
                                    .color(secondary),
                            );
                            if ui
                                .add(egui::Button::selectable(
                                    self.mode == OutlineSubMode::PickLoop,
                                    "Pick Loop",
                                ))
                                .clicked()
                            {
                                self.mode = OutlineSubMode::PickLoop;
                                self.rect_corner1 = None;
                            }
                            if ui
                                .add(egui::Button::selectable(
                                    self.mode == OutlineSubMode::FromLines,
                                    "From Lines",
                                ))
                                .clicked()
                            {
                                self.mode = OutlineSubMode::FromLines;
                                self.hovered_loop = None;
                                self.rect_corner1 = None;
                            }
                            if ui
                                .add(egui::Button::selectable(
                                    self.mode == OutlineSubMode::DrawRect,
                                    "Draw Rect",
                                ))
                                .clicked()
                            {
                                self.mode = OutlineSubMode::DrawRect;
                                self.hovered_loop = None;
                            }

                            ui.separator();
                            if ui
                                .button("Reset Auto")
                                .on_hover_text("Re-run automatic board outline detection")
                                .clicked()
                            {
                                self.reset_transient();
                                action = Some(OutlineToolAction::ResetAuto);
                            }
                            if ui
                                .button("Clear")
                                .on_hover_text("Clear board outline (explicit None)")
                                .clicked()
                            {
                                self.reset_transient();
                                action = Some(OutlineToolAction::ClearProfile);
                            }
                            if primary_button(ui, "Done").clicked() {
                                action = Some(OutlineToolAction::Done);
                            }
                        });

                        if self.mode == OutlineSubMode::FromLines {
                            ui.add_space(4.0);
                            ui.horizontal(|ui| {
                                if ui
                                    .checkbox(&mut self.chain_connected, "Chain Connected")
                                    .on_hover_text(
                                        "Clicking one stroke selects all transitively connected strokes within tolerance",
                                    )
                                    .changed()
                                {
                                    // setting takes effect on next click
                                }
                                ui.separator();
                                ui.label(
                                    RichText::new("Tol:")
                                        .size(crate::widgets::FONT_SIZE_BODY)
                                        .color(secondary),
                                );
                                for tol_nm in [50_000_i64, 200_000, 500_000] {
                                    let label = units.format_len(tol_nm);
                                    if ui
                                        .add(egui::Button::selectable(
                                            self.snap_tol_nm == tol_nm,
                                            &label,
                                        ))
                                        .clicked()
                                    {
                                        self.snap_tol_nm = tol_nm;
                                        self.recompute_from_lines(board);
                                    }
                                }
                                ui.separator();
                                let has_closed = self
                                    .from_lines_loops
                                    .as_ref()
                                    .is_some_and(|e| !e.closed.is_empty());
                                let open_eps = self
                                    .from_lines_loops
                                    .as_ref()
                                    .map_or(0, |e| e.open_endpoints.len());

                                if has_closed {
                                    let apply_label = match self.target {
                                        OutlineTarget::Outer => "Apply as Outer",
                                        OutlineTarget::Cutout => "Add as Cutout",
                                    };
                                    if primary_button(ui, apply_label).clicked()
                                        && let Some(act) = self.apply_from_lines(board)
                                    {
                                        action = Some(act);
                                    }
                                } else if open_eps == 2 {
                                    if ui
                                        .button("Close Gap")
                                        .on_hover_text(
                                            "Connect the two open endpoints with a straight line",
                                        )
                                        .clicked()
                                    {
                                        self.close_from_lines_gap(board);
                                    }
                                } else if !self.selected_prims.is_empty() {
                                    let amber = warning_amber(dark);
                                    ui.label(
                                        RichText::new(format!(
                                            "{} open endpoint(s) — select missing strokes or increase tolerance",
                                            open_eps
                                        ))
                                        .size(crate::widgets::FONT_SIZE_BODY)
                                        .color(amber),
                                    );
                                } else {
                                    ui.label(
                                        RichText::new(
                                            "Click, Ctrl+Click, or Shift+Drag strokes to build outline",
                                        )
                                        .size(crate::widgets::FONT_SIZE_BODY)
                                        .color(secondary),
                                    );
                                }
                                if !self.selected_prims.is_empty() && ui.button("Clear Sel").clicked() {
                                    self.selected_prims.clear();
                                    self.from_lines_extra_segments.clear();
                                    self.recompute_from_lines(board);
                                }
                            });
                        }
                    });
            });

        action
    }
}

fn contour_bbox(contour: &Contour) -> Option<BBoxNm> {
    let pts = linearize_contour(contour, 50_000);
    let first = *pts.first()?;
    let mut bb = BBoxNm::from_point(first);
    for p in pts.into_iter().skip(1) {
        bb = bb.expand_point(p);
    }
    Some(bb)
}

fn point_hits_contour(pt: PointNm, contour: &Contour, tol_nm: i64) -> bool {
    let tol_sq = (tol_nm as f64) * (tol_nm as f64);
    for seg in &contour.segments {
        let dist_sq = match *seg {
            ContourSegment::Line { start, end } => point_to_segment_dist_sq(pt, start, end),
            ContourSegment::Arc {
                start,
                end,
                center,
                clockwise,
                full_circle,
            } => {
                let (_, d2) = point_to_arc_closest(pt, start, end, center, clockwise, full_circle);
                d2
            }
        };
        if dist_sq <= tol_sq {
            return true;
        }
    }
    let ring = linearize_contour(contour, 50_000);
    point_in_ring(pt, &ring)
}

fn contour_strictly_inside(inner: &Contour, outer: &Contour) -> bool {
    let inner_pts = linearize_contour(inner, 50_000);
    let outer_ring = linearize_contour(outer, 50_000);
    if inner_pts.is_empty() || outer_ring.len() < 3 {
        return false;
    }
    inner_pts.iter().all(|&p| point_in_ring(p, &outer_ring))
}
