//! Central canvas pointer input, camera roam, zoom, pan, marquee select, and context menu.

use egui::Rect;
use pcb_geom::{find_nearest_snap_indexed, min_edge_gap};
use pcb_ir::PointNm;

use crate::config::{InputDeviceMode, PanMode};
use crate::diff_mode::{DiffUiAction, SnapAlignState};
use crate::outline_tool::OutlineSubMode;
use crate::panels::ActiveSelection;
use crate::viewport::screen_to_world;

use super::{GerberKitApp, RoamTrigger, RulerMode, shortcuts};
use crate::app::InputMode;

impl GerberKitApp {
    pub(super) fn handle_canvas_input(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        rect: Rect,
        ppp: f32,
        response: &egui::Response,
        pending_diff_actions: &mut Vec<DiffUiAction>,
    ) {
        // Safety invariant: always exit Camera Roam if window loses focus, modal opens,
        // or the active trigger (Middle Mouse Button or Roam Hold key) is released.
        let roam_binding = self.config.keybindings.roam_hold.clone();
        let can_use_roam_key = !ctx.egui_wants_keyboard_input()
            && !self.any_modal_open()
            && !self.settings_dialog.is_capturing_key();
        let roam_key_pressed = can_use_roam_key && shortcuts::shortcut_pressed(ctx, &roam_binding);
        let roam_key_down = can_use_roam_key && shortcuts::binding_key_down(ctx, &roam_binding);

        let (window_focused, mmb_down, mmb_pressed, raw_mouse_delta) = ctx.input(|i| {
            let mut raw = egui::Vec2::ZERO;
            for ev in &i.events {
                if let egui::Event::MouseMoved(d) = ev {
                    raw += *d;
                }
            }
            (
                i.focused,
                i.pointer.button_down(egui::PointerButton::Middle),
                i.pointer.button_pressed(egui::PointerButton::Middle),
                raw,
            )
        });
        if self.roam_pan.active {
            let should_exit = match self.roam_pan.trigger {
                Some(RoamTrigger::MiddleMouse) => {
                    !window_focused
                        || !mmb_down
                        || self.any_modal_open()
                        || self.config.viewport.pan_mode != PanMode::CameraRoam
                }
                Some(RoamTrigger::Key) => !window_focused || !roam_key_down || !can_use_roam_key,
                None => true,
            };
            if should_exit {
                let was_unmoved_space_tap = self.roam_pan.trigger == Some(RoamTrigger::Key)
                    && !self.roam_pan.moved
                    && !roam_key_down
                    && roam_binding.eq_ignore_ascii_case("Space");
                self.end_camera_roam(ctx, window_focused);
                // In Diff Mode, a quick Space tap (no pointer motion) blinks Old <-> New.
                if was_unmoved_space_tap && let Some(session) = &mut self.diff_session {
                    session.auto_blink_hz = None;
                    let next_new = !session.style.blink_override.unwrap_or(false);
                    session.blink_show_new = next_new;
                    session.style.blink_override = Some(next_new);
                }
            }
        }

        // Cursor world tracking + magnetic snap preview for P2P ruler (paused during Camera Roam)
        if !self.roam_pan.active
            && let Some(pointer) = response.hover_pos()
        {
            let world_pt = screen_to_world(pointer, &self.camera, rect, ppp);
            self.cursor_world_nm = world_pt;

            let snap_px = self.config.viewport.snap_radius_px.clamp(4.0, 32.0) as f64;
            if let Some(session) = &self.diff_session
                && session.snap_align != SnapAlignState::Off
                && let Some(board_old) = &self.board
            {
                let snap_radius_nm = (snap_px * self.camera.nm_per_pixel).round() as i64;
                self.active_snap = match session.snap_align {
                    SnapAlignState::PickOld => find_nearest_snap_indexed(
                        &board_old.layers,
                        &self.spatial_indices,
                        board_old.profile.as_ref(),
                        world_pt,
                        snap_radius_nm,
                    ),
                    SnapAlignState::PickNew { .. } => {
                        let unshifted = session.alignment.unapply(world_pt);
                        find_nearest_snap_indexed(
                            &session.board_new.layers,
                            &session.spatial_indices_new,
                            session.board_new.profile.as_ref(),
                            unshifted,
                            snap_radius_nm,
                        )
                        .map(|mut s| {
                            s.point = session.alignment.apply(s.point);
                            s
                        })
                    }
                    SnapAlignState::Off => None,
                };
            } else if (self.ruler_mode == RulerMode::PointToPoint
                || (self.input_mode == InputMode::DefineOutline
                    && self.outline_tool.mode == OutlineSubMode::DrawRect))
                && self.config.viewport.magnetic_snap
                && let Some(board) = &self.board
            {
                let snap_radius_nm = (snap_px * self.camera.nm_per_pixel).round() as i64;
                self.active_snap = find_nearest_snap_indexed(
                    &board.layers,
                    &self.spatial_indices,
                    board.profile.as_ref(),
                    world_pt,
                    snap_radius_nm,
                );
            } else {
                self.active_snap = None;
            }

            if self.input_mode == InputMode::DefineOutline
                && self.outline_tool.mode == OutlineSubMode::PickLoop
                && let Some(board) = &self.board
            {
                self.outline_tool.update_hover(
                    board,
                    self.board_gen,
                    &self.layer_revs,
                    &self.layer_displays,
                    self.active_layer_idx,
                    world_pt,
                    self.camera.nm_per_pixel,
                );
            }
        }

        // Smooth cursor-centered zoom (pinch / Ctrl+scroll in all modes; scroll wheel in Mouse mode)
        // and 2-finger scroll panning in Trackpad mode.
        let flip = if self.camera.flipped_x { -1.0 } else { 1.0 };
        if !self.roam_pan.active && response.hovered() {
            let (pinch_zoom, scroll_delta) =
                ui.input(|i| (i.zoom_delta() as f64, i.smooth_scroll_delta));
            if (pinch_zoom - 1.0).abs() > 1e-4
                && let Some(pointer) = response.hover_pos()
            {
                let sx = ((pointer.x - rect.left()) * ppp) as f64;
                let sy = ((pointer.y - rect.top()) * ppp) as f64;
                let w_px = (rect.width() * ppp).max(1.0) as f64;
                let h_px = (rect.height() * ppp).max(1.0) as f64;
                self.camera.zoom_at(pinch_zoom, sx, sy, w_px, h_px);
            } else {
                match self.config.viewport.input_device {
                    InputDeviceMode::Mouse => {
                        let scroll_y = scroll_delta.y;
                        if scroll_y.abs() > 0.01
                            && let Some(pointer) = response.hover_pos()
                        {
                            let sens =
                                self.config.viewport.zoom_sensitivity.clamp(1.02, 2.0) as f64;
                            let dir = if self.config.viewport.invert_scroll_zoom {
                                -1.0
                            } else {
                                1.0
                            };
                            let factor = sens.powf((scroll_y as f64 / 40.0) * dir);
                            let sx = ((pointer.x - rect.left()) * ppp) as f64;
                            let sy = ((pointer.y - rect.top()) * ppp) as f64;
                            let w_px = (rect.width() * ppp).max(1.0) as f64;
                            let h_px = (rect.height() * ppp).max(1.0) as f64;
                            self.camera.zoom_at(factor, sx, sy, w_px, h_px);
                        }
                    }
                    InputDeviceMode::Trackpad => {
                        if scroll_delta.x.abs() > 0.01 || scroll_delta.y.abs() > 0.01 {
                            self.camera.center_x_nm -=
                                (scroll_delta.x * ppp) as f64 * self.camera.nm_per_pixel * flip;
                            self.camera.center_y_nm +=
                                (scroll_delta.y * ppp) as f64 * self.camera.nm_per_pixel;
                        }
                    }
                }
            }
        }

        // Pan: Hold-Key Camera Roam, Middle Mouse Button (CameraRoam / CanvasDrag), and Right-Drag Pan
        if !self.roam_pan.active
            && roam_key_pressed
            && response.hovered()
            && let Some(pointer) = response.hover_pos()
        {
            self.begin_camera_roam(ctx, pointer, RoamTrigger::Key);
        } else if !self.roam_pan.active
            && self.config.viewport.pan_mode == PanMode::CameraRoam
            && mmb_pressed
            && !self.any_modal_open()
            && let Some(pointer) = response.hover_pos()
        {
            self.begin_camera_roam(ctx, pointer, RoamTrigger::MiddleMouse);
        } else if self.roam_pan.active && raw_mouse_delta != egui::Vec2::ZERO {
            self.roam_pan.moved = true;
            let roam_sens = self.config.viewport.roam_sensitivity.clamp(0.5, 10.0) as f64;
            let scale = self.camera.nm_per_pixel * roam_sens;
            // Camera Roam: moving mouse up (-y) moves view up (+center_y);
            // moving mouse right (+x) moves view right (+center_x, flipped when bottom view).
            self.camera.center_x_nm += raw_mouse_delta.x as f64 * scale * flip;
            self.camera.center_y_nm -= raw_mouse_delta.y as f64 * scale;
            #[cfg(target_os = "windows")]
            ctx.send_viewport_cmd(egui::ViewportCommand::CursorPosition(rect.center()));
        } else if !self.roam_pan.active {
            let mmb_drag = self.config.viewport.pan_mode == PanMode::CanvasDrag
                && response.dragged_by(egui::PointerButton::Middle);
            let rmb_drag = self.config.viewport.right_drag_pan
                && response.dragged_by(egui::PointerButton::Secondary);
            if mmb_drag || rmb_drag {
                ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
                let delta = response.drag_delta();
                self.camera.center_x_nm -= (delta.x * ppp) as f64 * self.camera.nm_per_pixel * flip;
                self.camera.center_y_nm += (delta.y * ppp) as f64 * self.camera.nm_per_pixel;
            }
        }

        // Marquee (Box) Multi-Select via Shift + Left-Drag (§6.5, #74)
        let shift_held = ctx.input(|i| i.modifiers.shift);
        let allow_marquee = self.input_mode == InputMode::Normal
            || (self.input_mode == InputMode::DefineOutline
                && self.outline_tool.mode == OutlineSubMode::FromLines);
        if !self.roam_pan.active
            && allow_marquee
            && self.ruler_mode == RulerMode::Off
            && self.diff_session.is_none()
            && !self.two_object_align.active
        {
            if shift_held && response.drag_started_by(egui::PointerButton::Primary) {
                self.marquee_drag_start = response.interact_pointer_pos();
                self.marquee_drag_current = self.marquee_drag_start;
            }
            if self.marquee_drag_start.is_some()
                && response.dragged_by(egui::PointerButton::Primary)
            {
                self.marquee_drag_current = response.interact_pointer_pos();
            }
            if let (Some(start), Some(end)) = (self.marquee_drag_start, self.marquee_drag_current)
                && response.drag_stopped_by(egui::PointerButton::Primary)
            {
                self.marquee_drag_start = None;
                self.marquee_drag_current = None;
                if (end - start).length() > 4.0
                    && let Some(board) = &self.board
                {
                    let p0 = screen_to_world(start, &self.camera, rect, ppp);
                    let p1 = screen_to_world(end, &self.camera, rect, ppp);
                    let bbox = pcb_ir::BBoxNm::new(
                        PointNm::new(p0.x.min(p1.x), p0.y.min(p1.y)),
                        PointNm::new(p0.x.max(p1.x), p0.y.max(p1.y)),
                    );
                    let fully_enclosed = end.x >= start.x;
                    let mut selected = Vec::new();
                    for (li, layer) in board.layers.iter().enumerate() {
                        if !self.layer_displays.get(li).is_some_and(|d| d.visible) {
                            continue;
                        }
                        if let Some(index) = self.spatial_indices.get(li) {
                            for hit in index.query_bbox_features(layer, bbox, fully_enclosed) {
                                selected.push((li, hit.primitive_index));
                            }
                        }
                    }
                    if self.input_mode == InputMode::DefineOutline
                        && self.outline_tool.mode == OutlineSubMode::FromLines
                    {
                        let ctrl_held = ctx.input(|i| i.modifiers.command);
                        let board_clone = std::sync::Arc::clone(board);
                        self.outline_tool.handle_from_lines_marquee(
                            &board_clone,
                            selected,
                            ctrl_held,
                        );
                    } else if selected.len() == 1 {
                        let (li, pi) = selected[0];
                        self.overlap_stack = selected;
                        self.overlap_index = 0;
                        self.multi_selection.clear();
                        self.active_selection = ActiveSelection::Primitive(li, pi);
                    } else if selected.len() > 1 {
                        self.overlap_stack.clear();
                        self.overlap_index = 0;
                        self.active_selection = ActiveSelection::Multi(selected.clone());
                        self.multi_selection = selected;
                    } else {
                        self.overlap_stack.clear();
                        self.overlap_index = 0;
                        self.multi_selection.clear();
                        self.active_selection = ActiveSelection::None;
                    }
                }
            }
        }

        // Click / double-click interactions
        if !self.roam_pan.active
            && response.double_clicked_by(egui::PointerButton::Primary)
            && let Some(pos) = response.interact_pointer_pos()
        {
            let world_pt = screen_to_world(pos, &self.camera, rect, ppp);
            let hits = self.hit_test_all_visible(world_pt);
            if !hits.is_empty() {
                let first = hits[0];
                self.multi_selection.clear();
                self.overlap_stack = hits;
                self.overlap_index = 0;
                self.active_selection = ActiveSelection::Primitive(first.0, first.1);
                if self.overlap_stack.len() > 1 {
                    self.overlap_popup_pos = Some(pos);
                }
            }
        } else if !self.roam_pan.active
            && response.clicked_by(egui::PointerButton::Primary)
            && let Some(pos) = response.interact_pointer_pos()
        {
            let world_pt = screen_to_world(pos, &self.camera, rect, ppp);
            self.overlap_popup_pos = None;

            // Intercept click for 2-Point Snap Alignment in Diff Mode
            let handled_snap_align = if let Some(session) = &mut self.diff_session
                && session.snap_align != SnapAlignState::Off
            {
                let snapped = self.active_snap.map_or(world_pt, |s| s.point);
                match session.snap_align {
                    SnapAlignState::PickOld => {
                        session.snap_align = SnapAlignState::PickNew { p_old: snapped };
                        self.show_toast("Now click the matching feature on the NEW board");
                    }
                    SnapAlignState::PickNew { p_old } => {
                        let p_new_unshifted = session.alignment.unapply(snapped);
                        let offset = pcb_diff::align_from_two_points(p_old, p_new_unshifted);
                        pending_diff_actions.push(DiffUiAction::SetAlignment(offset));
                        self.show_toast("2-Point Snap Alignment applied");
                    }
                    SnapAlignState::Off => {}
                }
                true
            } else {
                false
            };

            if !handled_snap_align {
                if self.input_mode == InputMode::DefineOutline {
                    match self.outline_tool.mode {
                        OutlineSubMode::PickLoop => {
                            let act = self.board.as_ref().and_then(|b| {
                                self.outline_tool
                                    .handle_pick_loop_click(b, world_pt, shift_held)
                            });
                            if let Some(a) = act {
                                self.apply_outline_tool_action(a);
                            }
                        }
                        OutlineSubMode::FromLines => {
                            let hits = self.hit_test_all_visible(world_pt);
                            let ctrl_held = ctx.input(|i| i.modifiers.command);
                            if let Some(b) = self.board.as_ref().map(std::sync::Arc::clone) {
                                self.outline_tool
                                    .handle_from_lines_click(&b, &hits, ctrl_held);
                            }
                        }
                        OutlineSubMode::DrawRect => {
                            let pt = self.active_snap.map_or(world_pt, |s| s.point);
                            let act = self
                                .board
                                .as_ref()
                                .and_then(|b| self.outline_tool.handle_draw_rect_click(b, pt));
                            if let Some(a) = act {
                                self.apply_outline_tool_action(a);
                            }
                        }
                    }
                } else if self.picking_custom_datum {
                    let pt = self.active_snap.map_or(world_pt, |s| s.point);
                    self.user_datum_nm = pt;
                    self.project_origin_mode = crate::project::ProjectOriginMode::UserDatum;
                    self.picking_custom_datum = false;
                    self.mark_project_dirty();
                    self.show_toast(format!(
                        "Custom Datum set to {}",
                        self.config.units.format_point(pt)
                    ));
                } else if self.two_object_align.active {
                    let hits = self.hit_test_all_visible(world_pt);
                    let picked = if let Some((src_li, _, _)) = self.two_object_align.source {
                        hits.iter()
                            .copied()
                            .find(|&(li, _)| li != src_li)
                            .or_else(|| hits.first().copied())
                    } else {
                        hits.first().copied()
                    };
                    if let Some((li, pi)) = picked {
                        self.handle_two_object_align_pick(li, pi);
                    }
                } else {
                    match self.ruler_mode {
                        RulerMode::PointToPoint => {
                            let pt = self.active_snap.map_or(world_pt, |s| s.point);
                            if self.p2p_start.is_none() || self.p2p_end.is_some() {
                                self.p2p_start = Some(pt);
                                self.p2p_end = None;
                            } else {
                                self.p2p_end = Some(pt);
                            }
                        }
                        RulerMode::MinEdgeGap => {
                            let hits = self.hit_test_all_visible(world_pt);
                            if let Some(&picked) = hits.first() {
                                if self.gap_feature_a.is_none() || self.gap_feature_b.is_some() {
                                    self.gap_feature_a = Some(picked);
                                    self.gap_feature_b = None;
                                    self.gap_result = None;
                                } else if let (Some(fa), Some(board)) =
                                    (self.gap_feature_a, &self.board)
                                {
                                    self.gap_feature_b = Some(picked);
                                    self.gap_result = min_edge_gap(
                                        &board.layers[fa.0],
                                        fa.1,
                                        &board.layers[picked.0],
                                        picked.1,
                                    );
                                }
                            }
                        }
                        RulerMode::Off if ctx.input(|i| i.modifiers.command) => {
                            self.handle_ctrl_click_net(world_pt);
                        }
                        RulerMode::Off => {
                            let hits = self.hit_test_all_visible(world_pt);
                            if shift_held {
                                if let Some(&picked) = hits.first() {
                                    if self.multi_selection.is_empty()
                                        && let Some(&cur) =
                                            self.overlap_stack.get(self.overlap_index)
                                    {
                                        self.multi_selection.push(cur);
                                    }
                                    if let Some(pos_idx) =
                                        self.multi_selection.iter().position(|&x| x == picked)
                                    {
                                        self.multi_selection.remove(pos_idx);
                                    } else {
                                        self.multi_selection.push(picked);
                                    }
                                    if self.multi_selection.len() > 1 {
                                        self.overlap_stack.clear();
                                        self.overlap_index = 0;
                                        self.active_selection =
                                            ActiveSelection::Multi(self.multi_selection.clone());
                                    } else if let Some(&(li, pi)) = self.multi_selection.first() {
                                        self.overlap_stack = vec![(li, pi)];
                                        self.overlap_index = 0;
                                        self.multi_selection.clear();
                                        self.active_selection = ActiveSelection::Primitive(li, pi);
                                    } else {
                                        self.overlap_stack.clear();
                                        self.overlap_index = 0;
                                        self.active_selection = ActiveSelection::None;
                                    }
                                }
                            } else {
                                self.multi_selection.clear();
                                self.overlap_stack = hits;
                                self.overlap_index = 0;
                                self.active_selection = self
                                    .overlap_stack
                                    .first()
                                    .map_or(ActiveSelection::None, |&(li, pi)| {
                                        ActiveSelection::Primitive(li, pi)
                                    });
                            }
                        }
                    }
                }
            }
        }

        // Short right-click canvas context menu (net highlight / extraction)
        if !self.roam_pan.active && self.diff_session.is_none() {
            let world_pt = response
                .interact_pointer_pos()
                .map(|p| screen_to_world(p, &self.camera, rect, ppp));
            self.show_canvas_context_menu(ctx, response, world_pt);
        }
    }
}
