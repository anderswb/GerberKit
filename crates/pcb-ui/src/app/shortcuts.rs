//! Keyboard shortcut dispatch and keybinding chord matching.

use egui::Key;
use pcb_render::RenderMode;

use crate::diff_mode::SnapAlignState;

use super::{GerberKitApp, RulerMode};

impl GerberKitApp {
    pub(super) fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        if ctx.egui_wants_keyboard_input() || self.settings_dialog.is_capturing_key() {
            return;
        }
        // Block main-window shortcuts while Welcome or About modal is open
        // (`egui::Modal::should_close` handles Escape dismissal).
        if self.welcome_modal_open || self.about_modal_open {
            return;
        }
        let kb = self.config.keybindings.clone();

        // Standard desktop application shortcuts
        if shortcut_pressed(ctx, "Ctrl+Shift+O") {
            self.trigger_folder_import();
            return;
        }
        if shortcut_pressed(ctx, "Ctrl+O") {
            self.trigger_file_import();
            return;
        }
        if shortcut_pressed(ctx, "Ctrl+R")
            || ctx.input(|i| i.key_pressed(Key::F5) && i.modifiers.is_none())
        {
            self.reload_board(ctx.clone());
            return;
        }
        if shortcut_pressed(ctx, "Ctrl+W") && self.board.is_some() {
            self.close_board();
            return;
        }
        if shortcut_pressed(ctx, "Ctrl+Q") {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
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
        if ctx.input(|i| {
            !i.modifiers.command
                && !i.modifiers.alt
                && (i.key_pressed(Key::Plus) || i.key_pressed(Key::Equals))
        }) {
            self.zoom_viewport(1.25);
        }
        if ctx.input(|i| !i.modifiers.command && !i.modifiers.alt && i.key_pressed(Key::Minus)) {
            self.zoom_viewport(1.0 / 1.25);
        }

        if shortcut_pressed(ctx, &kb.command_palette) || ctx.input(|i| i.key_pressed(Key::Slash)) {
            self.palette_open = true;
            return;
        }
        if shortcut_pressed(ctx, &kb.search) {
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
        if shortcut_pressed(ctx, &kb.fit_view) {
            self.fit_board_to_view();
        }
        if shortcut_pressed(ctx, &kb.flip_view) {
            self.camera.flipped_x = !self.camera.flipped_x;
        }
        if shortcut_pressed(ctx, &kb.toggle_grid) {
            self.config.viewport.show_grid = !self.config.viewport.show_grid;
        }
        if ctx.input(|i| i.key_pressed(Key::R) && i.modifiers.is_none()) {
            self.render_mode = match self.render_mode {
                RenderMode::CamXRay => RenderMode::Realistic2D,
                RenderMode::Realistic2D => RenderMode::CamXRay,
                RenderMode::Diff => RenderMode::Diff,
            };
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
            if ctx.input(|i| i.key_pressed(Key::Space) && i.modifiers.is_none())
                && let Some(session) = &mut self.diff_session
            {
                session.auto_blink_hz = None;
                let next_new = !session.style.blink_override.unwrap_or(false);
                session.blink_show_new = next_new;
                session.style.blink_override = Some(next_new);
                return;
            }
            if let Some(session) = &mut self.diff_session {
                if ctx.input(|i| i.key_pressed(Key::Num1) && i.modifiers.is_none()) {
                    session.style.show_added = !session.style.show_added;
                    return;
                }
                if ctx.input(|i| i.key_pressed(Key::Num2) && i.modifiers.is_none()) {
                    session.style.show_removed = !session.style.show_removed;
                    return;
                }
                if ctx.input(|i| i.key_pressed(Key::Num3) && i.modifiers.is_none()) {
                    session.style.show_unchanged = !session.style.show_unchanged;
                    return;
                }
            }
        }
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
        if !self.overlap_stack.is_empty() {
            if shortcut_pressed(ctx, &kb.cycle_overlap_prev) {
                let n = self.overlap_stack.len();
                self.overlap_index = (self.overlap_index + n - 1) % n;
            } else if shortcut_pressed(ctx, &kb.cycle_overlap_next) {
                self.overlap_index = (self.overlap_index + 1) % self.overlap_stack.len();
            }
        }

        // Quick layer visibility toggle (keys 1..9)
        if !self.layer_displays.is_empty() {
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
                }
            }
        }
    }
}

fn shortcut_pressed(ctx: &egui::Context, binding: &str) -> bool {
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

    let Some(key) = Key::from_name(key_token) else {
        return false;
    };

    ctx.input(|i| {
        i.key_pressed(key)
            && i.modifiers.command == want_ctrl
            && i.modifiers.shift == want_shift
            && i.modifiers.alt == want_alt
    })
}
