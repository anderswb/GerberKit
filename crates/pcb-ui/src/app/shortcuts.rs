//! Keyboard shortcut dispatch and keybinding chord matching.

use egui::Key;

use crate::diff_mode::SnapAlignState;
use crate::outline_tool::OutlineSubMode;
use crate::session::PendingBoardAction;

use super::{GerberKitApp, InputMode, RulerMode};

impl GerberKitApp {
    pub(super) fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        if ctx.egui_wants_keyboard_input() || self.settings_dialog.is_capturing_key() {
            return;
        }
        // Block main-window shortcuts while Welcome, Theme Prompt, About, Export, DRC Rules, or Unsaved Changes modal is open.
        if self.welcome_modal_open
            || self.theme_prompt_modal_open
            || self.about_modal_open
            || self.export_dialog.open
            || self.drc_dialog.is_open()
            || self.session.pending_unsaved_action.is_some()
        {
            return;
        }
        let kb = self.config.keybindings.clone();

        // Standard desktop application shortcuts
        if shortcut_pressed(ctx, "Ctrl+Shift+O") {
            self.request_board_action(PendingBoardAction::OpenProjectDialog, ctx);
            return;
        }
        if shortcut_pressed(ctx, "Ctrl+Shift+S") && self.board.is_some() {
            self.save_project_as(ctx.clone());
            return;
        }
        if shortcut_pressed(ctx, "Ctrl+Shift+E") && self.board.is_some() {
            self.open_export_dialog(crate::panels::ExportFormat::Png);
            return;
        }
        if shortcut_pressed(ctx, "Ctrl+Shift+D")
            && self.board.is_some()
            && self.diff_session.is_none()
        {
            self.start_drc_run();
            return;
        }
        if shortcut_pressed(ctx, &kb.save_session) && self.board.is_some() {
            self.save_project(ctx.clone());
            return;
        }
        if shortcut_pressed(ctx, "Ctrl+Shift+I")
            && self.board.is_some()
            && self.diff_session.is_none()
        {
            self.open_stackup_editor(None, None);
            return;
        }
        if shortcut_pressed(ctx, "Ctrl+O") {
            self.open_import_dialog();
            return;
        }
        if ctx.input(|i| i.key_pressed(Key::F5) && i.modifiers.is_none())
            && self.board.is_some()
            && self.diff_session.is_none()
        {
            if let Some(li) = self.active_layer_idx {
                self.reload_single_layer(li, ctx.clone());
                return;
            } else if !self.last_import_paths.is_empty() && self.pending_import.is_none() {
                self.reload_board(ctx.clone());
                return;
            }
        }
        if shortcut_pressed(ctx, "Ctrl+R")
            && !self.last_import_paths.is_empty()
            && self.pending_import.is_none()
        {
            self.reload_board(ctx.clone());
            return;
        }
        if shortcut_pressed(ctx, "Ctrl+W") && self.board.is_some() {
            self.request_board_action(PendingBoardAction::CloseBoard, ctx);
            return;
        }
        if shortcut_pressed(ctx, "Ctrl+Q") {
            self.request_board_action(PendingBoardAction::CloseApp, ctx);
            return;
        }
        if shortcut_pressed(ctx, "Ctrl+Shift+C") && self.board.is_some() {
            self.copy_cursor_coords(ctx);
            return;
        }
        if shortcut_pressed(ctx, "Ctrl+C") && self.overlap_stack.get(self.overlap_index).is_some() {
            self.copy_selected_feature(ctx);
            return;
        }
        if ctx.input(|i| {
            i.modifiers.command
                && !i.modifiers.shift
                && !i.modifiers.alt
                && i.key_pressed(Key::Comma)
        }) {
            if self.settings_dialog.open {
                self.settings_dialog.cancel_and_close();
            } else {
                self.settings_dialog.open = true;
            }
            return;
        }
        if shortcut_pressed(ctx, "Ctrl+B") {
            self.left_drawer_open = !self.left_drawer_open;
            return;
        }
        if shortcut_pressed(ctx, "Ctrl+J") {
            self.diagnostics_open = !self.diagnostics_open;
            return;
        }
        if ctx.input(|i| i.key_pressed(Key::F1) && i.modifiers.is_none()) {
            self.shortcuts_modal_open = !self.shortcuts_modal_open;
            return;
        }
        if self.board.is_some()
            && ctx.input(|i| {
                !i.modifiers.command
                    && !i.modifiers.alt
                    && (i.key_pressed(Key::Plus) || i.key_pressed(Key::Equals))
            })
        {
            let hover = ctx.input(|i| i.pointer.hover_pos());
            self.zoom_viewport_at(1.25, hover);
        }
        if self.board.is_some()
            && ctx.input(|i| !i.modifiers.command && !i.modifiers.alt && i.key_pressed(Key::Minus))
        {
            let hover = ctx.input(|i| i.pointer.hover_pos());
            self.zoom_viewport_at(1.0 / 1.25, hover);
        }

        // Arrow-key viewport panning (15% of viewport; Shift+Arrow = 40% fast pan)
        if self.board.is_some() && !self.roam_pan.active {
            let (dx_dir, dy_dir, fast) = ctx.input(|i| {
                if i.modifiers.command || i.modifiers.alt {
                    return (0.0_f64, 0.0_f64, false);
                }
                let mut dx = 0.0_f64;
                let mut dy = 0.0_f64;
                if i.key_pressed(Key::ArrowLeft) {
                    dx -= 1.0;
                }
                if i.key_pressed(Key::ArrowRight) {
                    dx += 1.0;
                }
                if i.key_pressed(Key::ArrowUp) {
                    dy += 1.0;
                }
                if i.key_pressed(Key::ArrowDown) {
                    dy -= 1.0;
                }
                (dx, dy, i.modifiers.shift)
            });
            if dx_dir != 0.0 || dy_dir != 0.0 {
                let frac = if fast { 0.40 } else { 0.15 };
                self.pan_viewport_fraction(dx_dir * frac, dy_dir * frac);
            }
        }

        if shortcut_pressed(ctx, &kb.command_palette) || ctx.input(|i| i.key_pressed(Key::Slash)) {
            self.palette_open = true;
            return;
        }
        if shortcut_pressed(ctx, &kb.search) && self.board.is_some() {
            self.palette_open = true;
            return;
        }
        if shortcut_pressed(ctx, &kb.cancel) {
            if let Some(session) = &mut self.diff_session
                && session.snap_align != SnapAlignState::Off
            {
                session.snap_align = SnapAlignState::Off;
                self.show_toast("2-Point Snap Alignment cancelled");
                return;
            }
            if self.input_mode == InputMode::DefineOutline {
                if self.outline_tool.mode == OutlineSubMode::DrawRect
                    && self.outline_tool.rect_corner1.is_some()
                {
                    self.outline_tool.rect_corner1 = None;
                } else {
                    self.exit_define_outline_mode();
                }
                return;
            }
            if self.picking_custom_datum {
                self.picking_custom_datum = false;
                self.show_toast("Custom Datum pick cancelled");
                return;
            }
            if self.roam_pan.active {
                self.end_camera_roam(ctx, true);
            } else if self.settings_dialog.handle_escape() {
                // handled
            } else if self.shortcuts_modal_open {
                self.shortcuts_modal_open = false;
            } else if self.palette_open {
                self.palette_open = false;
            } else if self.overlap_popup_pos.is_some() {
                self.overlap_popup_pos = None;
            } else {
                self.clear_selection_and_tools();
            }
            return;
        }
        if shortcut_pressed(ctx, &kb.fit_view) && self.board.is_some() {
            self.fit_board_to_view();
        }
        if shortcut_pressed(ctx, &kb.flip_view) && self.board.is_some() {
            self.toggle_flip_view();
        }
        if shortcut_pressed(ctx, &kb.toggle_grid) && self.board.is_some() {
            self.config.viewport.show_grid = !self.config.viewport.show_grid;
            let _ = self.config.save();
        }
        if self.board.is_some()
            && self.diff_session.is_none()
            && shortcut_pressed(ctx, &kb.toggle_realistic)
        {
            self.toggle_realistic_mode();
        }

        // Diff Mode shortcuts: N/P next/prev change, Space blink Old↔New, 1/2/3 channel toggles
        if self.diff_session.is_some() {
            if ctx.input(|i| i.key_pressed(Key::N) && i.modifiers.is_none()) {
                self.apply_diff_action(crate::diff_mode::DiffUiAction::StepRegion(1), ctx);
                return;
            }
            if ctx.input(|i| i.key_pressed(Key::P) && i.modifiers.is_none()) {
                self.apply_diff_action(crate::diff_mode::DiffUiAction::StepRegion(-1), ctx);
                return;
            }
            let space_is_roam_on_canvas = kb.roam_hold.eq_ignore_ascii_case("Space")
                && ctx
                    .input(|i| i.pointer.hover_pos())
                    .is_some_and(|p| self.last_viewport_rect.contains(p));
            if !space_is_roam_on_canvas
                && ctx.input(|i| i.key_pressed(Key::Space) && i.modifiers.is_none())
                && let Some(session) = &mut self.diff_session
            {
                session.auto_blink_hz = None;
                let next_new = !session.style.blink_override.unwrap_or(false);
                session.blink_show_new = next_new;
                session.style.blink_override = Some(next_new);
                return;
            }
            if let Some(session) = &mut self.diff_session {
                let any_diff_view = session.has_any_diff_view();
                let any_overlay_view = session.has_any_overlay_view();
                if any_diff_view && ctx.input(|i| i.key_pressed(Key::Num1) && i.modifiers.is_none())
                {
                    session.style.show_added = !session.style.show_added;
                    return;
                }
                if any_diff_view && ctx.input(|i| i.key_pressed(Key::Num2) && i.modifiers.is_none())
                {
                    session.style.show_removed = !session.style.show_removed;
                    return;
                }
                if any_overlay_view
                    && ctx.input(|i| i.key_pressed(Key::Num3) && i.modifiers.is_none())
                {
                    session.style.show_unchanged = !session.style.show_unchanged;
                    return;
                }
            }
        }
        if self.board.is_some() {
            if shortcut_pressed(ctx, &kb.ruler_cycle_mode) {
                let next = match self.ruler_mode {
                    RulerMode::Off | RulerMode::MinEdgeGap => RulerMode::PointToPoint,
                    RulerMode::PointToPoint => RulerMode::MinEdgeGap,
                };
                self.set_ruler_mode(next);
            } else if shortcut_pressed(ctx, &kb.ruler_toggle) {
                let next = if self.ruler_mode == RulerMode::Off {
                    RulerMode::PointToPoint
                } else {
                    RulerMode::Off
                };
                self.set_ruler_mode(next);
            }
        }
        if !self.overlap_stack.is_empty() {
            if shortcut_pressed(ctx, &kb.cycle_overlap_prev) {
                let n = self.overlap_stack.len();
                self.overlap_index = (self.overlap_index + n - 1) % n;
            } else if shortcut_pressed(ctx, &kb.cycle_overlap_next) {
                self.overlap_index = (self.overlap_index + 1) % self.overlap_stack.len();
            }
        }

        // Quick layer visibility toggle (keys 1..9) — single-board mode only
        if !self.layer_displays.is_empty() && self.diff_session.is_none() {
            let num_keys = [
                Key::Num1,
                Key::Num2,
                Key::Num3,
                Key::Num4,
                Key::Num5,
                Key::Num6,
                Key::Num7,
                Key::Num8,
                Key::Num9,
            ];
            for (idx, key) in num_keys.into_iter().enumerate() {
                if ctx.input(|i| i.key_pressed(key) && i.modifiers.is_none())
                    && let Some(disp) = self.layer_displays.get_mut(idx)
                {
                    disp.visible = !disp.visible;
                    self.solo_layer = None;
                    self.pre_solo_visibility.clear();
                    self.mark_project_dirty();
                }
            }
        }
    }
}

fn parse_binding(binding: &str) -> Option<(bool, bool, bool, Key)> {
    let mut want_ctrl = false;
    let mut want_shift = false;
    let mut want_alt = false;
    let mut key_token = "";

    for part in binding.split('+').map(str::trim) {
        match part.to_ascii_lowercase().as_str() {
            "ctrl" | "control" | "cmd" | "command" => want_ctrl = true,
            "shift" => want_shift = true,
            "alt" => want_alt = true,
            _ => key_token = part,
        }
    }

    let key = Key::from_name(key_token)?;
    Some((want_ctrl, want_shift, want_alt, key))
}

pub(super) fn shortcut_pressed(ctx: &egui::Context, binding: &str) -> bool {
    let Some((want_ctrl, want_shift, want_alt, key)) = parse_binding(binding) else {
        return false;
    };

    ctx.input(|i| {
        i.key_pressed(key)
            && i.modifiers.command == want_ctrl
            && i.modifiers.shift == want_shift
            && i.modifiers.alt == want_alt
    })
}

pub(super) fn binding_key_down(ctx: &egui::Context, binding: &str) -> bool {
    let Some((_, _, _, key)) = parse_binding(binding) else {
        return false;
    };

    ctx.input(|i| i.key_down(key))
}
