//! Viewport camera, diff actions, theme, clipboard, and hit-test helpers for `GerberKitApp`.

use std::collections::HashMap;
use std::sync::Arc;

use egui::Pos2;
use pcb_ir::PointNm;
use pcb_render::RenderMode;

use crate::config::{InputDeviceMode, ThemeMode, UserConfig};
use crate::diff_mode::{DiffSessionState, DiffUiAction, SnapAlignState};
use crate::panels::format_selected_feature_summary;

use super::*;

impl GerberKitApp {
    pub(super) fn exit_diff_mode(&mut self) {
        let had_diff = self.diff_session.is_some();
        if let Some(mut s) = self.diff_session.take() {
            s.cancel_worker();
        }
        if self.render_mode == RenderMode::Diff {
            self.render_mode = RenderMode::CamXRay;
        }
        if had_diff {
            self.mark_project_dirty();
        }
    }

    pub(super) fn swap_diff_revisions(&mut self, ctx: egui::Context) {
        let (Some(old_board), Some(session)) = (self.board.take(), self.diff_session.take()) else {
            return;
        };
        let mut session = session;
        session.cancel_worker();

        let new_old_board = session.board_new;
        let new_old_displays = session.layer_displays_new;
        let new_old_spatial = session.spatial_indices_new;
        let new_old_sources = session.source_paths_new;
        let new_new_sources = std::mem::replace(&mut self.last_import_paths, new_old_sources);
        self.layer_source_paths.clear();

        let new_new_board = old_board;
        let new_new_spatial = match Arc::try_unwrap(std::mem::take(&mut self.spatial_indices)) {
            Ok(vec) => vec,
            Err(_) => new_new_board
                .layers
                .iter()
                .map(pcb_geom::LayerSpatialIndex::from_layer)
                .collect(),
        };
        self.preflight_run = None;

        let n = new_old_board.layers.len();
        self.board = Some(Arc::clone(&new_old_board));
        self.board_gen = self.board_gen.wrapping_add(1);
        self.layer_revs = vec![1; n];
        self.layer_displays = new_old_displays;
        self.spatial_indices = Arc::new(new_old_spatial);
        self.preflight_report = Some(pcb_drc::run_preflight(
            &new_old_board,
            &self.spatial_indices,
        ));
        self.expanded_layers = vec![false; n];
        self.solo_layer = None;
        self.pre_solo_visibility.clear();
        self.sync_component_refdes_defaults();

        self.diff_board_gen = self.diff_board_gen.wrapping_add(1).max(1);
        let mut swapped = DiffSessionState::new_with_options(
            &new_old_board,
            new_new_board,
            self.diff_board_gen,
            new_new_spatial,
            new_new_sources,
            session.alignment.negated(),
            HashMap::new(),
            ctx,
        );
        swapped.global_mode = session.global_mode;
        swapped.style = session.style;
        self.diff_session = Some(swapped);
        self.mark_project_dirty();
        self.show_toast("Swapped Old <-> New revisions");
    }

    pub(super) fn fit_bbox_to_view(&mut self, bbox: pcb_ir::BBoxNm) {
        let w_px = (self.last_viewport_rect.width() * self.last_ppp).max(1.0) as f64;
        let h_px = (self.last_viewport_rect.height() * self.last_ppp).max(1.0) as f64;
        let pad_x = (bbox.width().max(500_000) as f64 * 0.4).round() as i64;
        let pad_y = (bbox.height().max(500_000) as f64 * 0.4).round() as i64;
        let padded = pcb_ir::BBoxNm::new(
            PointNm::new(
                bbox.min.x.saturating_sub(pad_x),
                bbox.min.y.saturating_sub(pad_y),
            ),
            PointNm::new(
                bbox.max.x.saturating_add(pad_x),
                bbox.max.y.saturating_add(pad_y),
            ),
        );
        self.camera.fit_bbox(padded, w_px, h_px, 0.12);
    }

    pub(super) fn apply_diff_action(&mut self, action: DiffUiAction, ctx: &egui::Context) {
        match action {
            DiffUiAction::JumpToBBox { bbox, pair_id } => {
                if let (Some(pid), Some(session)) = (pair_id, &mut self.diff_session)
                    && let Some(st) = session.pair_states.get_mut(pid)
                {
                    st.visible = true;
                }
                self.fit_bbox_to_view(bbox);
            }
            DiffUiAction::JumpToPoint { point } => {
                self.camera.center_x_nm = point.x as f64;
                self.camera.center_y_nm = point.y as f64;
                let max_nm_per_px = 50_000.0; // zoom in to comfortable inspection scale
                if self.camera.nm_per_pixel > max_nm_per_px {
                    self.camera.nm_per_pixel = max_nm_per_px;
                }
            }
            DiffUiAction::SwapRevisions => self.swap_diff_revisions(ctx.clone()),
            DiffUiAction::ExitDiff => self.exit_diff_mode(),
            DiffUiAction::StartSnapAlign => {
                if let Some(session) = &mut self.diff_session {
                    session.snap_align = SnapAlignState::PickOld;
                    self.show_toast("Click reference feature on OLD board");
                }
            }
            DiffUiAction::CancelSnapAlign => {
                if let Some(session) = &mut self.diff_session {
                    session.snap_align = SnapAlignState::Off;
                }
            }
            DiffUiAction::SetAlignment(offset) => {
                let mut updated = false;
                if let (Some(board_old), Some(session)) = (&self.board, &mut self.diff_session) {
                    session.alignment = offset;
                    session.snap_align = SnapAlignState::Off;
                    session.restart_worker(board_old, ctx.clone());
                    updated = true;
                }
                if updated {
                    self.mark_project_dirty();
                }
            }
            DiffUiAction::RelinkPair { rev_b, new_rev_a } => {
                let mut updated = false;
                if let (Some(board_old), Some(session)) = (&self.board, &mut self.diff_session) {
                    session.relink_pair(board_old, rev_b, new_rev_a, ctx.clone());
                    updated = true;
                }
                if updated {
                    self.mark_project_dirty();
                }
            }
            DiffUiAction::StepRegion(delta) => {
                let target = self
                    .diff_session
                    .as_mut()
                    .and_then(|s| s.step_region(delta));
                if let Some((pid, bbox)) = target {
                    if let Some(session) = &mut self.diff_session
                        && let Some(st) = session.pair_states.get_mut(pid)
                    {
                        st.visible = true;
                    }
                    self.fit_bbox_to_view(bbox);
                }
            }
        }
    }

    pub(super) fn fit_net_to_view(&mut self, net_idx: u32) {
        let Some(board) = &self.board else {
            return;
        };
        let Some(nl) = &board.netlist else {
            return;
        };
        let Some(net) = nl.nets.get(net_idx as usize) else {
            return;
        };
        let mut bb: Option<pcb_ir::BBoxNm> = None;
        for &pi in &net.padstack_indices {
            if let Some(ps) = nl.padstacks.get(pi as usize) {
                let pbb = pcb_ir::BBoxNm::from_point(nl.registered_position(ps));
                bb = Some(match bb {
                    Some(acc) => acc.union(pbb),
                    None => pbb,
                });
            }
        }
        let Some(bb) = bb else {
            return;
        };
        if bb.width() < 500_000 && bb.height() < 500_000 {
            self.jump_camera_to(bb.center());
        } else {
            let w_px = (self.last_viewport_rect.width() * self.last_ppp).max(1.0) as f64;
            let h_px = (self.last_viewport_rect.height() * self.last_ppp).max(1.0) as f64;
            let pad = (bb.width().max(bb.height()) as i64 / 5).max(1_000_000);
            let padded = pcb_ir::BBoxNm {
                min: PointNm::new(bb.min.x - pad, bb.min.y - pad),
                max: PointNm::new(bb.max.x + pad, bb.max.y + pad),
            };
            self.camera.fit_bbox(padded, w_px, h_px, 0.08);
        }
    }

    pub(super) fn zoom_viewport(&mut self, factor: f64) {
        self.zoom_viewport_at(factor, None);
    }

    pub(super) fn zoom_viewport_at(&mut self, factor: f64, anchor: Option<Pos2>) {
        if self.board.is_none() {
            return;
        }
        let rect = self.last_viewport_rect;
        let ppp = self.last_ppp;
        let w_px = (rect.width() * ppp).max(1.0) as f64;
        let h_px = (rect.height() * ppp).max(1.0) as f64;
        let (sx, sy) = match anchor {
            Some(pos) if rect.contains(pos) => (
                ((pos.x - rect.left()) * ppp) as f64,
                ((pos.y - rect.top()) * ppp) as f64,
            ),
            _ => (w_px * 0.5, h_px * 0.5),
        };
        self.camera.zoom_at(factor, sx, sy, w_px, h_px);
    }

    pub(super) fn pan_viewport_fraction(&mut self, dx_frac: f64, dy_frac: f64) {
        if self.board.is_none() {
            return;
        }
        let rect = self.last_viewport_rect;
        let ppp = self.last_ppp;
        let w_px = (rect.width() * ppp).max(1.0) as f64;
        let h_px = (rect.height() * ppp).max(1.0) as f64;
        let flip = if self.camera.flipped_x { -1.0 } else { 1.0 };
        self.camera.center_x_nm += dx_frac * w_px * self.camera.nm_per_pixel * flip;
        self.camera.center_y_nm += dy_frac * h_px * self.camera.nm_per_pixel;
    }

    pub(super) fn toggle_input_device(&mut self) {
        self.config.viewport.input_device = match self.config.viewport.input_device {
            InputDeviceMode::Mouse => InputDeviceMode::Trackpad,
            InputDeviceMode::Trackpad => InputDeviceMode::Mouse,
        };
        let _ = self.config.save();
        let msg = match self.config.viewport.input_device {
            InputDeviceMode::Mouse => "Input Mode: Mouse (scroll zooms)",
            InputDeviceMode::Trackpad => "Input Mode: Trackpad (2-finger scroll pans, pinch zooms)",
        };
        self.show_toast(msg);
    }

    pub(super) fn apply_theme_visuals(&mut self, ctx: &egui::Context, theme: ThemeMode) {
        self.config.appearance.theme = theme;
        match theme {
            ThemeMode::Dark => ctx.set_visuals(egui::Visuals::dark()),
            ThemeMode::Light => ctx.set_visuals(egui::Visuals::light()),
            ThemeMode::System => {
                let visuals = match ctx.system_theme() {
                    Some(egui::Theme::Light) => egui::Visuals::light(),
                    _ => egui::Visuals::dark(),
                };
                ctx.set_visuals(visuals);
            }
        }
        crate::widgets::configure_scroll_style(ctx);
    }

    pub(super) fn apply_theme(&mut self, ctx: &egui::Context, theme: ThemeMode) {
        self.apply_theme_visuals(ctx, theme);
        let _ = self.config.save();
    }

    pub(super) fn set_ruler_mode(&mut self, mode: RulerMode) {
        self.ruler_mode = mode;
        self.p2p_start = None;
        self.p2p_end = None;
        self.active_snap = None;
        self.gap_feature_a = None;
        self.gap_feature_b = None;
        self.gap_result = None;
    }

    pub(super) fn copy_cursor_coords(&mut self, ctx: &egui::Context) {
        let u = &self.config.units;
        let text = format!(
            "{}, {} {}",
            u.format_val(self.cursor_world_nm.x),
            u.format_val(self.cursor_world_nm.y),
            u.suffix()
        );
        ctx.copy_text(text.clone());
        self.show_toast(format!("Copied coordinates: {text}"));
    }

    pub(super) fn copy_selected_feature(&mut self, ctx: &egui::Context) {
        let Some(board) = &self.board else {
            return;
        };
        let Some(&(li, pi)) = self.overlap_stack.get(self.overlap_index) else {
            return;
        };
        if let Some(summary) = format_selected_feature_summary(
            board,
            li,
            pi,
            self.netlist_index.as_ref(),
            &self.config.units,
        ) {
            ctx.copy_text(summary);
            self.show_toast("Copied selected feature info");
        }
    }

    pub(super) fn open_config_file(&mut self) {
        match self.config.ensure_config_file() {
            Ok(path) => {
                if let Err(err) = open_path_in_os(&path) {
                    self.show_toast(format!("Could not open config.toml: {err}"));
                } else {
                    self.show_toast(format!("Opened {}", path.display()));
                }
            }
            Err(err) => self.show_toast(format!("Could not create config.toml: {err}")),
        }
    }

    pub(super) fn open_config_folder(&mut self) {
        let _ = self.config.ensure_config_file();
        if let Some(dir) = UserConfig::config_dir() {
            if let Err(err) = open_path_in_os(&dir) {
                self.show_toast(format!("Could not open config folder: {err}"));
            }
        } else {
            self.show_toast("Config folder unavailable on this OS");
        }
    }

    pub(super) fn apply_layer_colors_to_loaded_board(&mut self, show_toast: bool) {
        let Some(board) = &self.board else {
            return;
        };
        for (layer, disp) in board.layers.iter().zip(self.layer_displays.iter_mut()) {
            disp.color_rgb = self.config.layer_colors.color_for_role(layer.role);
        }
        if show_toast {
            self.show_toast("Applied layer color palette to loaded board");
        }
    }

    pub(super) fn apply_opacity_to_loaded_board(&mut self, show_toast: bool) {
        let opacity = self
            .config
            .appearance
            .default_layer_opacity
            .clamp(0.05, 1.0);
        for disp in &mut self.layer_displays {
            disp.opacity = opacity;
        }
        if show_toast {
            self.show_toast(format!(
                "Applied {:.0}% opacity to loaded board",
                opacity * 100.0
            ));
        }
    }

    pub(super) fn any_modal_open(&self) -> bool {
        self.settings_dialog.open
            || self.shortcuts_modal_open
            || self.about_modal_open
            || self.welcome_modal_open
            || self.palette_open
            || self.import_dialog.open
            || self.layer_transform_dialog.open
            || self.pending_unload_layer.is_some()
            || self.session.pending_unsaved_action.is_some()
    }

    pub(super) fn begin_camera_roam(
        &mut self,
        ctx: &egui::Context,
        anchor_pos: Pos2,
        trigger: RoamTrigger,
    ) {
        self.roam_pan.active = true;
        self.roam_pan.trigger = Some(trigger);
        self.roam_pan.anchor_pos = Some(anchor_pos);
        self.roam_pan.moved = false;
        ctx.send_viewport_cmd(egui::ViewportCommand::CursorVisible(false));
        #[cfg(target_os = "windows")]
        ctx.send_viewport_cmd(egui::ViewportCommand::CursorGrab(
            egui::CursorGrab::Confined,
        ));
        #[cfg(not(target_os = "windows"))]
        ctx.send_viewport_cmd(egui::ViewportCommand::CursorGrab(egui::CursorGrab::Locked));
    }

    pub(super) fn end_camera_roam(&mut self, ctx: &egui::Context, restore_cursor: bool) {
        if !self.roam_pan.active {
            return;
        }
        self.roam_pan.active = false;
        self.roam_pan.trigger = None;
        self.roam_pan.moved = false;
        ctx.send_viewport_cmd(egui::ViewportCommand::CursorGrab(egui::CursorGrab::None));
        if restore_cursor && let Some(anchor) = self.roam_pan.anchor_pos.take() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CursorPosition(anchor));
        } else {
            self.roam_pan.anchor_pos = None;
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::CursorVisible(true));
    }

    pub(super) fn exit_solo_mode(&mut self) {
        if self.solo_layer.is_some() {
            for (i, disp) in self.layer_displays.iter_mut().enumerate() {
                if let Some(&vis) = self.pre_solo_visibility.get(i) {
                    disp.visible = vis;
                }
            }
            self.solo_layer = None;
            self.pre_solo_visibility.clear();
        }
    }

    pub(super) fn set_all_layers_expanded(&mut self, expanded: bool) {
        if let Some(board) = &self.board {
            self.expanded_layers.resize(board.layers.len(), false);
            self.expanded_layers.fill(expanded);
        }
    }

    pub(super) fn hit_test_all_visible(&self, world_pt: PointNm) -> Vec<(usize, usize)> {
        let Some(board) = &self.board else {
            return Vec::new();
        };
        let tol_nm = (4.0 * self.camera.nm_per_pixel).round() as i64;
        let mut hits = Vec::new();
        for (li, layer) in board.layers.iter().enumerate() {
            if !self.layer_displays.get(li).is_some_and(|d| d.visible) {
                continue;
            }
            if let Some(index) = self.spatial_indices.get(li)
                && let Some(hit) = index.hit_test_layer(layer, world_pt, tol_nm)
            {
                hits.push((li, hit.primitive_index));
            }
        }
        hits
    }
}
