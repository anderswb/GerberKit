//! Main workbench panel layout, central viewport wiring, and modal orchestration.

mod bottom_drawers;
mod canvas;
mod canvas_input;
mod popups;
mod side_panels;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use crate::diff_mode::{DiffUiAction, show_diff_controls_bar};
use crate::panels::{PreflightUiAction, show_preflight_banner, show_two_object_align_bar};

use super::{GerberKitApp, LeftTab, RoamTrigger, RulerMode, shortcuts};

impl GerberKitApp {
    pub(crate) fn render_ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();

        // Update frame time / FPS telemetry (only sample continuous active bursts; ignore reactive idle gaps)
        let now = Instant::now();
        let dt_ms = (now - self.last_frame_instant).as_secs_f32() * 1000.0;
        self.last_frame_instant = now;
        let camera_before = self.camera;

        // Poll background import, project load, single-layer reload, export, auto-save & diff XOR worker
        self.poll_background_import(&ctx);
        self.poll_pending_project_load(&ctx);
        self.poll_pending_project_save();
        self.poll_pending_layer_reload();
        self.poll_pending_export(&ctx);
        self.poll_preflight_worker(&ctx);
        self.poll_drc_worker(&ctx);
        self.poll_update_worker(&ctx);
        self.tick_autosave(&ctx);
        self.sync_window_title(&ctx);
        if ctx.input(|i| i.viewport().close_requested()) {
            if self.needs_save_prompt() && !self.session.allow_close_confirmed {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.session.pending_unsaved_action =
                    Some(crate::session::PendingBoardAction::CloseApp);
            } else if self.session.autosave_dirty_since.is_some() {
                self.flush_autosave_sync();
            }
        }
        if let Some(session) = &mut self.diff_session {
            session.poll_worker();
            session.tick_auto_blink(&ctx);
        }

        // Handle positional CLI startup paths once on the first frame
        if !self.pending_startup_paths.is_empty() {
            let startup_paths = std::mem::take(&mut self.pending_startup_paths);
            self.welcome_modal_open = false;
            if startup_paths.len() == 1
                && startup_paths[0]
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("gkproj"))
            {
                self.open_project_from_path(startup_paths[0].clone(), ctx.clone());
            } else {
                self.stage_import_paths(&startup_paths);
            }
        }

        // Handle OS drag-and-drop onto window (.gkproj opens directly; others stage via Import dialog)
        let (dropped, hovering_files): (Vec<PathBuf>, bool) = ctx.input(|i| {
            let paths = i
                .raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .collect();
            (paths, !i.raw.hovered_files.is_empty())
        });
        if !dropped.is_empty() && !self.theme_prompt_modal_open {
            self.welcome_modal_open = false;
            if dropped.len() == 1
                && dropped[0]
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("gkproj"))
            {
                self.request_board_action(
                    crate::session::PendingBoardAction::OpenProject(dropped[0].clone()),
                    &ctx,
                );
            } else if !self.import_dialog.open && self.needs_save_prompt() {
                self.request_board_action(
                    crate::session::PendingBoardAction::ImportFresh(dropped),
                    &ctx,
                );
            } else {
                self.stage_import_paths(&dropped);
            }
        }

        // Global keyboard shortcuts
        self.handle_shortcuts(&ctx);

        // Classic top menu bar
        egui::Panel::top("menu_bar").show(ui, |ui| {
            self.show_menu_bar(ui, &ctx);
        });

        // Swap top toolbar in Diff Mode (§7.9 / UX-12): no double stacked toolbars
        let mut pending_diff_actions: Vec<DiffUiAction> = Vec::new();
        let mut coach_mark_dismissed = false;
        if let (Some(board_old), Some(session)) = (&self.board, &mut self.diff_session) {
            let units = self.config.units.clone();
            egui::Panel::top("diff_controls_bar").show(ui, |ui| {
                pending_diff_actions.extend(show_diff_controls_bar(
                    ui,
                    session,
                    board_old,
                    &units,
                    &mut self.config.seen_diff_coach_mark,
                    &mut coach_mark_dismissed,
                ));
            });
        } else {
            // Compact action toolbar (toggleable via View -> Toolbar)
            self.show_top_toolbar(ui);
        }
        if coach_mark_dismissed {
            let _ = self.config.save();
        }

        // Two-Object Per-Layer Alignment contextual bar (§6.4)
        if self.two_object_align.active
            && let Some(board) = self.board.clone()
            && let Some(act) =
                show_two_object_align_bar(ui, &self.two_object_align, &board, &self.config.units)
        {
            self.handle_two_object_align_action(act);
        }

        // Dismissible CAM Intake Pre-Flight banner (only when blocking errors exist;
        // warnings are surfaced via the Audit activity-rail dot and status-bar pill;
        // auto-collapses into the status-bar pill after 6 seconds, paused while hovered).
        let mut preflight_action: Option<PreflightUiAction> = None;
        let mut banner_hovered = false;
        let preflight_tab_open =
            self.left_drawer_open && self.left_tab == super::LeftTab::PreFlight;
        if self.board.is_some()
            && self.diff_session.is_none()
            && !preflight_tab_open
            && self.preflight_banner_dismissed_gen != Some(self.board_gen)
            && let Some(report) = &self.preflight_report
            && report.counts().0 > 0
        {
            egui::Panel::top("preflight_banner")
                .frame(
                    egui::Frame::NONE
                        .fill(ui.visuals().panel_fill)
                        .inner_margin(egui::Margin::symmetric(6, 3)),
                )
                .show(ui, |ui| {
                    let (act, hov) = show_preflight_banner(ui, report);
                    preflight_action = act;
                    banner_hovered = hov;
                });
            if !banner_hovered {
                let dt = ctx.input(|i| i.stable_dt).clamp(0.0, 0.25);
                self.preflight_banner_elapsed_secs += dt;
                if self.preflight_banner_elapsed_secs >= 6.0 {
                    self.preflight_banner_dismissed_gen = Some(self.board_gen);
                } else {
                    ctx.request_repaint_after(Duration::from_millis(250));
                }
            }
        }
        if let Some(act) = preflight_action.take() {
            self.apply_preflight_action(act, &ctx);
        }

        // Bottom status bar
        self.show_status_bar(ui);

        self.render_bottom_drawers(ui, &ctx, &mut pending_diff_actions);
        self.render_side_panels(ui, &ctx, &mut pending_diff_actions);
        self.render_central_canvas(ui, &ctx, hovering_files, &mut pending_diff_actions);
        self.render_popups_and_modals(ui, &ctx, hovering_files, pending_diff_actions);
        let active_now = self.camera != camera_before || self.pending_import.is_some();
        if self.last_frame_was_active && active_now && dt_ms > 0.1 && dt_ms < 500.0 {
            self.smoothed_frame_ms = self.smoothed_frame_ms * 0.85 + dt_ms * 0.15;
        } else if !active_now && dt_ms > 0.1 && dt_ms < 40.0 {
            self.smoothed_frame_ms = self.smoothed_frame_ms * 0.90 + dt_ms * 0.10;
        }
        self.last_frame_was_active = active_now;
    }
}
