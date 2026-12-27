//! Central GPU viewport canvas, wgpu callback scheduling, and 2D vector overlays.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::{Color32, Rect, Sense};
use pcb_ir::PointNm;

use crate::component::expand_selection_group;
use crate::diff_mode::DiffUiAction;
use crate::icons::app_logo;
use crate::outline_tool::OutlineSubMode;
use crate::panels::{ActiveSelection, DiagnosticsTab};
use crate::viewport::{
    BoardViewportCallback, DiffViewportPayload, canvas_bg_is_dark, draw_drc_violations_overlay,
    paint_board_profile_overlay, paint_canvas_background, paint_component_refdes_overlay,
    paint_diff_highlight, paint_edge_gap_ruler, paint_feature_highlights, paint_grid,
    paint_netlist_overlay, paint_outline_tool_preview, paint_p2p_ruler, paint_preflight_marker,
    paint_snap_indicator,
};

use super::{GerberKitApp, RulerMode};
use crate::app::InputMode;

impl GerberKitApp {
    pub(super) fn render_central_canvas(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        hovering_files: bool,
        pending_diff_actions: &mut Vec<DiffUiAction>,
    ) {
        // Center GPU viewport canvas
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ui, |ui| {
                let rect = ui.available_rect_before_wrap();
                let ppp = ui.ctx().pixels_per_point();
                self.last_viewport_rect = rect;
                self.last_ppp = ppp;

                let ui_dark = ui.visuals().dark_mode;
                paint_canvas_background(ui.painter(), rect, &self.config.appearance, ui_dark);

                if self.needs_fit_on_next_frame && self.board.is_some() {
                    self.fit_board_to_view();
                    self.needs_fit_on_next_frame = false;
                }

                if self.board.is_none() {
                    if self.roam_pan.active {
                        self.end_camera_roam(ctx, true);
                    }
                    let recent_preview: Vec<(String, PathBuf, bool)> = self
                        .config
                        .recent_sessions
                        .iter()
                        .take(4)
                        .map(|r| (r.label.clone(), r.session_path.clone(), r.is_autosave))
                        .collect();
                    let extra_h = if recent_preview.is_empty() {
                        0.0
                    } else {
                        28.0 + recent_preview.len() as f32 * 22.0
                    };
                    let top_pad = ((rect.height() - (210.0 + extra_h)) * 0.5).max(16.0);
                    let mut open_recent_path: Option<PathBuf> = None;
                    let mut open_import_clicked = false;
                    let mut open_sample_clicked = false;
                    let canvas_dark = canvas_bg_is_dark(&self.config.appearance, ui_dark);
                    let title_col = if canvas_dark {
                        Color32::from_rgb(240, 244, 250)
                    } else {
                        Color32::from_rgb(24, 30, 40)
                    };
                    let sub_col = if canvas_dark {
                        Color32::from_rgb(180, 194, 214)
                    } else {
                        Color32::from_rgb(72, 82, 98)
                    };
                    let link_col = if canvas_dark {
                        Color32::from_rgb(120, 195, 255)
                    } else {
                        Color32::from_rgb(0, 102, 195)
                    };
                    ui.vertical_centered(|ui| {
                        ui.add_space(top_pad);
                        ui.add(app_logo(72.0));
                        ui.add_space(8.0);
                        ui.label(
                            egui::RichText::new(format!(
                                "GerberKit v{}",
                                env!("CARGO_PKG_VERSION")
                            ))
                            .heading()
                            .strong()
                            .color(title_col),
                        );
                        ui.label(egui::RichText::new("Anders Brandt").color(sub_col));
                        ui.add_space(8.0);
                        ui.label(
                            egui::RichText::new(
                                "Drop a .zip archive, folder, or Gerber/Excellon files here — or use File > Import...",
                            )
                            .color(sub_col),
                        );
                        ui.add_space(12.0);
                        ui.horizontal(|ui| {
                            let btn_w = 160.0;
                            let gap = 10.0;
                            let total_w = btn_w * 2.0 + gap;
                            let left_pad = ((ui.available_width() - total_w) * 0.5).max(0.0);
                            ui.add_space(left_pad);
                            if ui
                                .add(
                                    egui::Button::new("Import... (Ctrl+O)")
                                        .min_size(egui::vec2(btn_w, 30.0)),
                                )
                                .clicked()
                            {
                                open_import_clicked = true;
                            }
                            ui.add_space(gap);
                            if ui
                                .add(
                                    egui::Button::new("Open Sample Board")
                                        .min_size(egui::vec2(btn_w, 30.0)),
                                )
                                .on_hover_text("Load a built-in minimal 2-layer demo board")
                                .clicked()
                            {
                                open_sample_clicked = true;
                            }
                        });
                        if !recent_preview.is_empty() {
                            ui.add_space(14.0);
                            ui.label(egui::RichText::new("Recent").strong().color(sub_col));
                            ui.add_space(4.0);
                            for (label, path, is_autosave) in &recent_preview {
                                let display = if *is_autosave {
                                    format!("{label} (auto-save)")
                                } else {
                                    label.clone()
                                };
                                let hover = path.display().to_string();
                                if ui
                                    .link(egui::RichText::new(display).color(link_col))
                                    .on_hover_text(hover)
                                    .clicked()
                                {
                                    open_recent_path = Some(path.clone());
                                }
                            }
                        }
                    });
                    if hovering_files && !self.import_dialog.open {
                        paint_drop_overlay(ui.painter(), rect);
                    }
                    if open_import_clicked {
                        self.open_import_dialog();
                    } else if open_sample_clicked {
                        self.open_sample_board(ctx.clone());
                    } else if let Some(path) = open_recent_path {
                        self.open_project_from_path(path, ctx.clone());
                    }
                    return;
                }

                let response = ui.allocate_rect(rect, Sense::click_and_drag());

                self.handle_canvas_input(ui, ctx, rect, ppp, &response, pending_diff_actions);
                // 1. Schedule GPU BoardRenderer wgpu paint callback
                // Use fast 1x single-pass Stencil8 during active pan/zoom, automatically upgrading
                // to crisp 4x MSAA 100 ms after camera motion settles.
                if self.camera != self.prev_camera {
                    self.prev_camera = self.camera;
                    self.last_camera_motion = Some(Instant::now());
                }
                let use_msaa = self
                    .last_camera_motion
                    .is_none_or(|t| t.elapsed() >= Duration::from_millis(100));
                if !use_msaa {
                    ui.ctx().request_repaint_after(Duration::from_millis(110));
                }

                if let Some(board) = &self.board {
                    let viewport_px = (
                        (rect.width() * ppp).round().max(1.0) as u32,
                        (rect.height() * ppp).round().max(1.0) as u32,
                    );
                    let diff_payload = self.diff_session.as_ref().map(|session| {
                        DiffViewportPayload {
                            board_new: Arc::clone(&session.board_new),
                            board_new_gen: session.board_new_gen,
                            alignment_nm: PointNm::new(
                                session.alignment.dx_nm,
                                session.alignment.dy_nm,
                            ),
                            items: session.build_render_items(&self.layer_displays),
                            style: session.style,
                        }
                    });
                    let cb = egui_wgpu::Callback::new_paint_callback(
                        rect,
                        BoardViewportCallback {
                            board: Arc::clone(board),
                            board_gen: self.board_gen,
                            layer_revs: self.layer_revs.clone(),
                            layer_displays: self.effective_layer_displays(),
                            camera: self.camera,
                            viewport_px,
                            use_msaa,
                            render_mode: self.render_mode,
                            realistic_style: self.realistic_style,
                            diff_payload,
                            highlighted_physical_net: self.viewport_net_highlight(),
                        },
                    );
                    ui.painter().add(cb);

                    let painter = ui.painter_at(rect);

                    // Diff active region / drill change highlight box
                    if let Some(session) = &self.diff_session
                        && (session.highlight_bbox.is_some() || session.highlight_point.is_some())
                    {
                        paint_diff_highlight(
                            &painter,
                            rect,
                            &self.camera,
                            ppp,
                            session.highlight_bbox,
                            session.highlight_point,
                        );
                    }

                    // 2. Auto-scaling CAD grid
                    let canvas_dark = canvas_bg_is_dark(&self.config.appearance, ui_dark);
                    if self.config.viewport.show_grid {
                        paint_grid(
                            &painter,
                            rect,
                            &self.camera,
                            ppp,
                            self.config.units.primary,
                            canvas_dark,
                        );
                    }

                    // 3. Highlighted Drills & Apertures instances
                    let gold_hl = if canvas_dark {
                        Color32::from_rgb(255, 215, 75)
                    } else {
                        Color32::from_rgb(185, 110, 0)
                    };
                    let cyan_hl = if canvas_dark {
                        Color32::from_rgb(120, 235, 255)
                    } else {
                        Color32::from_rgb(0, 110, 195)
                    };
                    let green_hl = if canvas_dark {
                        Color32::from_rgb(120, 255, 150)
                    } else {
                        Color32::from_rgb(18, 130, 62)
                    };
                    if !self.highlighted_features.is_empty() {
                        paint_feature_highlights(
                            &painter,
                            board,
                            &self.layer_displays,
                            &self.highlighted_features,
                            &self.camera,
                            rect,
                            ppp,
                            gold_hl,
                        );
                    }

                    // 4. Selected feature highlight (and Edge-Gap A/B features)
                    if let Some(&sel) = self.overlap_stack.get(self.overlap_index) {
                        let sel_group = expand_selection_group(board, sel);
                        paint_feature_highlights(
                            &painter,
                            board,
                            &self.layer_displays,
                            &sel_group,
                            &self.camera,
                            rect,
                            ppp,
                            cyan_hl,
                        );
                    }
                    if !self.multi_selection.is_empty() {
                        paint_feature_highlights(
                            &painter,
                            board,
                            &self.layer_displays,
                            &self.multi_selection,
                            &self.camera,
                            rect,
                            ppp,
                            cyan_hl,
                        );
                    }
                    if let (Some(ms), Some(me)) =
                        (self.marquee_drag_start, self.marquee_drag_current)
                    {
                        let mrect = Rect::from_two_pos(ms, me);
                        painter.rect_filled(
                            mrect,
                            egui::CornerRadius::ZERO,
                            Color32::from_rgba_unmultiplied(
                                cyan_hl.r(),
                                cyan_hl.g(),
                                cyan_hl.b(),
                                36,
                            ),
                        );
                        painter.rect_stroke(
                            mrect,
                            egui::CornerRadius::ZERO,
                            egui::Stroke::new(1.5, cyan_hl),
                            egui::StrokeKind::Inside,
                        );
                    }
                    if let Some(fa) = self.gap_feature_a {
                        paint_feature_highlights(
                            &painter,
                            board,
                            &self.layer_displays,
                            &[fa],
                            &self.camera,
                            rect,
                            ppp,
                            green_hl,
                        );
                    }
                    if let Some(fb) = self.gap_feature_b {
                        paint_feature_highlights(
                            &painter,
                            board,
                            &self.layer_displays,
                            &[fb],
                            &self.camera,
                            rect,
                            ppp,
                            green_hl,
                        );
                    }

                    // 4.2. Selected Pre-Flight finding canvas markers (CAM-03)
                    if self.diagnostics_open
                        && self.diagnostics_tab == DiagnosticsTab::PreFlight
                        && let Some(sel_row) = self.preflight_selected_row
                        && let Some(finding) = self
                            .preflight_report
                            .as_ref()
                            .and_then(|r| r.findings.get(sel_row))
                    {
                        let is_reg = matches!(
                            finding.rule_id,
                            pcb_drc::PreflightRuleId::PF003DrillRegistrationMismatch
                                | pcb_drc::PreflightRuleId::PF004LayerExtentsOutsideProfile
                        );
                        let profile_bb = if is_reg {
                            board.profile.as_ref().and_then(|p| {
                                let mut bb: Option<pcb_ir::BBoxNm> = None;
                                for seg in &p.outer.segments {
                                    let (s, e) = match *seg {
                                        pcb_ir::ContourSegment::Line { start, end }
                                        | pcb_ir::ContourSegment::Arc { start, end, .. } => {
                                            (start, end)
                                        }
                                    };
                                    bb = Some(match bb {
                                        Some(b) => b.expand_point(s).expand_point(e),
                                        None => pcb_ir::BBoxNm::from_point(s).expand_point(e),
                                    });
                                }
                                bb
                            })
                        } else {
                            None
                        };
                        let offending_bb = if is_reg {
                            finding
                                .layer_idx
                                .and_then(|li| board.layers.get(li))
                                .and_then(|l| l.bbox)
                        } else {
                            None
                        };
                        let time_secs = ctx.input(|i| i.time);
                        paint_preflight_marker(
                            &painter,
                            rect,
                            &self.camera,
                            ppp,
                            finding.location_nm,
                            finding.rule_id.code(),
                            finding.severity == pcb_drc::PreflightSeverity::Error,
                            profile_bb,
                            offending_bb,
                            time_secs,
                            canvas_dark,
                        );
                        if finding.location_nm.is_some() {
                            ctx.request_repaint_after(Duration::from_millis(60));
                        }
                    }

                    // 4.3. Geometric DRC violation markers & selected witness segment
                    if let Some(drc_report) = &self.drc_report {
                        let drc_tab_active =
                            self.diagnostics_open && self.diagnostics_tab == DiagnosticsTab::Drc;
                        let selected_drc = match self.active_selection {
                            ActiveSelection::DrcViolation(i) => Some(i),
                            _ => None,
                        };
                        if drc_tab_active || selected_drc.is_some() {
                            draw_drc_violations_overlay(
                                &painter,
                                rect,
                                &self.camera,
                                ppp,
                                drc_report,
                                selected_drc,
                                &self.config.units,
                                canvas_dark,
                            );
                        }
                    }

                    // 4.4. World-space Component RefDes labels anchored at visible component centroids
                    if self.config.viewport.show_refdes_labels
                        && !self.component_refdes_visible.is_empty()
                        && self.diff_session.is_none()
                    {
                        paint_component_refdes_overlay(
                            &painter,
                            board,
                            &self.layer_displays,
                            &self.spatial_indices,
                            &self.component_refdes_visible,
                            self.config.viewport.show_refdes_labels,
                            &self.camera,
                            rect,
                            ppp,
                            canvas_dark,
                        );
                    }

                    // 4.5. IPC-D-356 test-point markers, selected-net halo & MST ratsnest
                    if self.show_ipc356_overlay || self.selected_net.is_some() {
                        paint_netlist_overlay(
                            &painter,
                            board,
                            self.netlist_index.as_ref(),
                            self.show_ipc356_overlay,
                            self.selected_net,
                            self.show_ipc356_ratsnest,
                            &self.camera,
                            rect,
                            ppp,
                        );
                    }

                    // 4.6. BoardProfile overlay (default ON) & interactive DefineOutline preview
                    let define_outline_active = self.input_mode == InputMode::DefineOutline;
                    if (self.show_board_profile || define_outline_active)
                        && let Some(profile) = &board.profile
                    {
                        paint_board_profile_overlay(
                            &painter,
                            profile,
                            &self.camera,
                            rect,
                            ppp,
                            canvas_dark,
                            define_outline_active,
                        );
                    }
                    if define_outline_active {
                        if self.outline_tool.mode == OutlineSubMode::FromLines
                            && !self.outline_tool.selected_prims.is_empty()
                        {
                            paint_feature_highlights(
                                &painter,
                                board,
                                &self.layer_displays,
                                &self.outline_tool.selected_prims,
                                &self.camera,
                                rect,
                                ppp,
                                cyan_hl,
                            );
                        }
                        let preview = self.outline_tool.overlay_preview(
                            &self.config.units,
                            self.cursor_world_nm,
                            self.active_snap.map(|s| s.point),
                        );
                        paint_outline_tool_preview(
                            &painter,
                            &preview,
                            &self.camera,
                            rect,
                            ppp,
                            &self.config.units,
                            canvas_dark,
                        );
                    }

                    // 5. Magnetic snap & Ruler overlays
                    if let Some(snap) = self.active_snap {
                        paint_snap_indicator(&painter, snap, &self.camera, rect, ppp);
                    }
                    if self.ruler_mode == RulerMode::PointToPoint
                        && let Some(start) = self.p2p_start
                    {
                        let end = self
                            .p2p_end
                            .or_else(|| self.active_snap.map(|s| s.point))
                            .unwrap_or(self.cursor_world_nm);
                        paint_p2p_ruler(
                            &painter,
                            start,
                            end,
                            &self.camera,
                            rect,
                            ppp,
                            &self.config.units,
                        );
                    }
                    if self.ruler_mode == RulerMode::MinEdgeGap
                        && let Some(gap) = self.gap_result
                    {
                        paint_edge_gap_ruler(
                            &painter,
                            gap,
                            &self.camera,
                            rect,
                            ppp,
                            &self.config.units,
                        );
                    }

                    if self.input_mode == InputMode::DefineOutline {
                        let board_clone = Arc::clone(board);
                        let units = self.config.units.clone();
                        if let Some(act) = self.outline_tool.show_floating_toolbar(
                            ctx,
                            rect,
                            &board_clone,
                            &units,
                        ) {
                            self.apply_outline_tool_action(act);
                        }
                    }
                }
            });
    }
}

/// Paint a translucent drop-zone cue over `rect` while OS files are hovered over the window.
pub(super) fn paint_drop_overlay(painter: &egui::Painter, rect: Rect) {
    let inner = rect.shrink(12.0);
    painter.rect_filled(
        inner,
        egui::CornerRadius::same(10),
        Color32::from_rgba_unmultiplied(30, 110, 210, 36),
    );
    painter.rect_stroke(
        inner,
        egui::CornerRadius::same(10),
        egui::Stroke::new(2.0, Color32::from_rgb(90, 170, 255)),
        egui::StrokeKind::Inside,
    );
    painter.text(
        inner.center(),
        egui::Align2::CENTER_CENTER,
        "Drop files, folders, or .zip archives to import",
        egui::FontId::proportional(18.0),
        Color32::WHITE,
    );
}
