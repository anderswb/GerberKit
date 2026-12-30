//! Bottom status bar (coordinates, units, input mode, render mode, zoom, diagnostics, FPS).

use std::time::Duration;

use egui::Color32;
use pcb_render::RenderMode;

use crate::config::{DisplayUnit, InputDeviceMode};
use crate::icons::{Icon, icon_text_button};
use crate::panels::show_preflight_status_pill;
use crate::project::ProjectOriginMode;
use crate::widgets::{FONT_SIZE_BODY, tertiary_text_color};

use super::{GerberKitApp, RulerMode};

impl GerberKitApp {
    pub(super) fn show_status_bar(&mut self, ui: &mut egui::Ui) {
        egui::Panel::bottom("status_bar").show(ui, |ui| {
            ui.horizontal(|ui| {
                if self.board.is_some() {
                    let origin = self.active_origin_nm();
                    let rel_pt = pcb_ir::PointNm::new(
                        self.cursor_world_nm.x.saturating_sub(origin.x),
                        self.cursor_world_nm.y.saturating_sub(origin.y),
                    );
                    ui.label(
                        egui::RichText::new(self.config.units.format_xy(rel_pt))
                            .size(FONT_SIZE_BODY),
                    );
                    status_bar_divider(ui);
                }

                let origin_label = if self.picking_custom_datum {
                    "Origin: Click canvas..."
                } else {
                    match self.project_origin_mode {
                        ProjectOriginMode::GerberZero => "Origin: Gerber (0,0)",
                        ProjectOriginMode::BoardLowerLeft => "Origin: Board LL",
                        ProjectOriginMode::UserDatum => "Origin: Custom Datum",
                    }
                };
                ui.scope(|ui| {
                    apply_flat_status_segment_style(ui);
                    ui.menu_button(
                        egui::RichText::new(origin_label).size(FONT_SIZE_BODY),
                        |ui| {
                            if ui
                                .selectable_label(
                                    self.project_origin_mode == ProjectOriginMode::GerberZero
                                        && !self.picking_custom_datum,
                                    "Origin: Gerber (0,0)",
                                )
                                .clicked()
                            {
                                self.project_origin_mode = ProjectOriginMode::GerberZero;
                                self.picking_custom_datum = false;
                                self.mark_project_dirty();
                                ui.close();
                            }
                            if ui
                                .add_enabled(
                                    self.board.is_some(),
                                    egui::Button::selectable(
                                        self.project_origin_mode
                                            == ProjectOriginMode::BoardLowerLeft
                                            && !self.picking_custom_datum,
                                        "Board Lower-Left",
                                    ),
                                )
                                .on_disabled_hover_text(
                                    "Load a board to use Board Lower-Left origin",
                                )
                                .clicked()
                            {
                                self.project_origin_mode = ProjectOriginMode::BoardLowerLeft;
                                self.picking_custom_datum = false;
                                self.mark_project_dirty();
                                ui.close();
                            }
                            if ui
                                .selectable_label(
                                    self.project_origin_mode == ProjectOriginMode::UserDatum
                                        && !self.picking_custom_datum,
                                    format!(
                                        "Custom Datum ({})",
                                        self.config.units.format_point(self.user_datum_nm)
                                    ),
                                )
                                .clicked()
                            {
                                self.project_origin_mode = ProjectOriginMode::UserDatum;
                                self.picking_custom_datum = false;
                                self.mark_project_dirty();
                                ui.close();
                            }
                            ui.separator();
                            if ui
                                .add_enabled(
                                    self.board.is_some(),
                                    egui::Button::new("Set Datum on Canvas..."),
                                )
                                .on_disabled_hover_text("Load a board to pick a custom datum")
                                .clicked()
                            {
                                self.picking_custom_datum = true;
                                self.show_toast("Click anywhere on the canvas to set Custom Datum (Esc to cancel)");
                                ui.close();
                            }
                        },
                    )
                    .response
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text("Coordinate origin datum for status-bar readout");
                });

                status_bar_divider(ui);
                let units_label = match self.config.units.primary {
                    DisplayUnit::Mm => "Units: mm",
                    DisplayUnit::Mil => "Units: mil",
                    DisplayUnit::Inch => "Units: in",
                };
                if status_bar_flat_button(
                    ui,
                    units_label,
                    "Click to cycle display units (mm / mil / in)",
                )
                .clicked()
                {
                    self.config.units.primary = match self.config.units.primary {
                        DisplayUnit::Mm => DisplayUnit::Mil,
                        DisplayUnit::Mil => DisplayUnit::Inch,
                        DisplayUnit::Inch => DisplayUnit::Mm,
                    };
                    let _ = self.config.save();
                }
                status_bar_divider(ui);
                let input_label = match self.config.viewport.input_device {
                    InputDeviceMode::Mouse => "Input: Mouse",
                    InputDeviceMode::Trackpad => "Input: Trackpad",
                };
                if status_bar_flat_button(
                    ui,
                    input_label,
                    "Click to switch between Mouse (scroll zooms) and Trackpad (2-finger scroll pans, pinch zooms)",
                )
                .clicked()
                {
                    self.toggle_input_device();
                }
                status_bar_divider(ui);
                ui.label(
                    egui::RichText::new(match (self.render_mode, self.camera.flipped_x) {
                        (RenderMode::CamXRay, false) => "TOP VIEW",
                        (RenderMode::CamXRay, true) => "BOTTOM FLIPPED",
                        (RenderMode::Realistic2D, false) => "TOP REALISTIC",
                        (RenderMode::Realistic2D, true) => "BOTTOM REALISTIC",
                        (RenderMode::Diff, false) => "TOP DIFF",
                        (RenderMode::Diff, true) => "BOTTOM DIFF",
                    })
                    .size(FONT_SIZE_BODY),
                );
                if self.board.is_some() {
                    status_bar_divider(ui);
                    ui.label(
                        egui::RichText::new(format!(
                            "{:.2} µm/px",
                            self.camera.nm_per_pixel / 1000.0
                        ))
                        .size(FONT_SIZE_BODY),
                    );
                }
                if self.ruler_mode != RulerMode::Off {
                    ui.separator();
                    let dark = ui.visuals().dark_mode;
                    let pill_col = if dark {
                        Color32::from_rgb(125, 200, 255)
                    } else {
                        Color32::from_rgb(18, 95, 175)
                    };
                    let pill_label = match self.ruler_mode {
                        RulerMode::PointToPoint => "Measure: P2P (Esc)",
                        RulerMode::MinEdgeGap => "Measure: Edge Gap (Esc)",
                        RulerMode::Off => "",
                    };
                    if ui
                        .add(egui::Button::selectable(
                            true,
                            egui::RichText::new(pill_label)
                                .color(pill_col)
                                .size(crate::widgets::FONT_SIZE_BODY)
                                .strong(),
                        ))
                        .on_hover_text("Click or press Esc to return to Select / Inspect")
                        .clicked()
                    {
                        self.set_ruler_mode(RulerMode::Off);
                    }
                }
                if let Some((msg, at)) = &self.status_toast {
                    if at.elapsed() < Duration::from_secs(3) {
                        ui.separator();
                        let toast_col = if ui.visuals().dark_mode {
                            Color32::from_rgb(120, 210, 255)
                        } else {
                            Color32::from_rgb(0, 102, 180)
                        };
                        ui.colored_label(toast_col, msg);
                    } else {
                        self.status_toast = None;
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let count = self.warning_count();
                    let parse_clicked = ui
                        .scope(|ui| {
                            apply_flat_status_segment_style(ui);
                            if count > 0 {
                                icon_text_button(
                                    ui,
                                    Icon::TriangleAlert,
                                    13.0,
                                    egui::RichText::new(format!("Parse Log ({count})"))
                                        .size(FONT_SIZE_BODY),
                                    self.diagnostics_open,
                                )
                            } else {
                                let dark = ui.visuals().dark_mode;
                                if self.diagnostics_open {
                                    let active_bg = if dark {
                                        Color32::from_rgba_unmultiplied(255, 255, 255, 16)
                                    } else {
                                        Color32::from_rgba_unmultiplied(0, 0, 0, 12)
                                    };
                                    ui.style_mut().visuals.widgets.inactive.weak_bg_fill =
                                        active_bg;
                                    ui.style_mut().visuals.widgets.inactive.bg_fill = active_bg;
                                }
                                let text_col = if self.diagnostics_open {
                                    ui.visuals().strong_text_color()
                                } else {
                                    ui.visuals().text_color()
                                };
                                ui.add(
                                    egui::Button::new(
                                        egui::RichText::new("Parse Log (0)")
                                            .size(FONT_SIZE_BODY)
                                            .color(text_col),
                                    )
                                    .corner_radius(egui::CornerRadius::same(3)),
                                )
                            }
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .on_hover_text("Toggle Parse Log drawer (Ctrl+J)")
                            .clicked()
                        })
                        .inner;
                    if parse_clicked {
                        self.diagnostics_open = !self.diagnostics_open;
                    }
                    let export_progress = self.export_status_pill();
                    if let Some(label) = &export_progress {
                        ui.separator();
                        ui.spinner();
                        ui.colored_label(
                            crate::widgets::secondary_text_color(ui.visuals().dark_mode),
                            label,
                        );
                    }
                    let netlist_progress = self.physical_nets.status_label();
                    let dark = ui.visuals().dark_mode;
                    if let Some(run) = &self.drc_run {
                        ui.separator();
                        let drc_active =
                            self.left_drawer_open && self.left_tab == super::LeftTab::Drc;
                        let run_label = if run.progress.total > 0 {
                            format!(
                                "DRC: Running ({}/{})",
                                run.progress.completed, run.progress.total
                            )
                        } else {
                            "DRC: Running…".to_owned()
                        };
                        let run_dot = if dark {
                            Color32::from_rgb(115, 185, 250)
                        } else {
                            Color32::from_rgb(37, 99, 235)
                        };
                        let run_text_col = if drc_active {
                            ui.visuals().strong_text_color()
                        } else {
                            ui.visuals().text_color()
                        };
                        let tooltip = if run.progress.stage.is_empty() {
                            "Toggle DRC panel".to_owned()
                        } else {
                            format!("{}\nToggle DRC panel", run.progress.stage)
                        };
                        let btn_resp = status_bar_drc_indicator(
                            ui,
                            run_dot,
                            &run_label,
                            run_text_col,
                            drc_active,
                            &tooltip,
                        );
                        let spin_resp = ui.spinner().on_hover_text(&tooltip);
                        if btn_resp.clicked() || spin_resp.clicked() {
                            if drc_active {
                                self.left_drawer_open = false;
                            } else {
                                self.left_tab = super::LeftTab::Drc;
                                self.left_drawer_open = true;
                            }
                        }
                    } else if let Some(report) = &self.drc_report {
                        ui.separator();
                        let drc_active =
                            self.left_drawer_open && self.left_tab == super::LeftTab::Drc;
                        let err_n = report.error_count;
                        let warn_n = report.warning_count;
                        let pill_text = if err_n == 0 && warn_n == 0 {
                            "DRC: 0 errors".to_owned()
                        } else if warn_n > 0 {
                            format!("DRC: {err_n} errors, {warn_n} warn")
                        } else {
                            format!("DRC: {err_n} errors")
                        };
                        let dot_col = if err_n > 0 {
                            if dark {
                                Color32::from_rgb(245, 105, 105)
                            } else {
                                Color32::from_rgb(210, 45, 45)
                            }
                        } else if warn_n > 0 {
                            crate::widgets::warning_amber(dark)
                        } else if dark {
                            Color32::from_rgb(100, 220, 140)
                        } else {
                            Color32::from_rgb(22, 145, 65)
                        };
                        let text_col = if drc_active {
                            ui.visuals().strong_text_color()
                        } else {
                            ui.visuals().text_color()
                        };
                        if status_bar_drc_indicator(
                            ui,
                            dot_col,
                            &pill_text,
                            text_col,
                            drc_active,
                            "Toggle DRC panel",
                        )
                        .clicked()
                        {
                            if drc_active {
                                self.left_drawer_open = false;
                            } else {
                                self.left_tab = super::LeftTab::Drc;
                                self.left_drawer_open = true;
                            }
                        }
                    } else if self.board.is_some() && self.diff_session.is_none() {
                        ui.separator();
                        let drc_active =
                            self.left_drawer_open && self.left_tab == super::LeftTab::Drc;
                        let idle_col = crate::widgets::secondary_text_color(dark);
                        let dot_col = idle_col.gamma_multiply(0.75);
                        if status_bar_drc_indicator(
                            ui,
                            dot_col,
                            "DRC: Not run",
                            idle_col,
                            drc_active,
                            "Toggle DRC panel",
                        )
                        .clicked()
                        {
                            if drc_active {
                                self.left_drawer_open = false;
                            } else {
                                self.left_tab = super::LeftTab::Drc;
                                self.left_drawer_open = true;
                            }
                        }
                    }
                    if self.preflight_run.is_some() {
                        ui.separator();
                        let pf_active =
                            self.left_drawer_open && self.left_tab == super::LeftTab::PreFlight;
                        let pf_dot = if dark {
                            Color32::from_rgb(115, 185, 250)
                        } else {
                            Color32::from_rgb(37, 99, 235)
                        };
                        let pf_text_col = if pf_active {
                            ui.visuals().strong_text_color()
                        } else {
                            ui.visuals().text_color()
                        };
                        let pf_label = match &netlist_progress {
                            Some(np) => format!("Pre-Flight: Running… · {np}"),
                            None => "Pre-Flight: Running…".to_owned(),
                        };
                        let tooltip = "Toggle Pre-Flight Audit panel";
                        let btn_resp = status_bar_drc_indicator(
                            ui,
                            pf_dot,
                            &pf_label,
                            pf_text_col,
                            pf_active,
                            tooltip,
                        );
                        let spin_resp = ui.spinner().on_hover_text(tooltip);
                        if btn_resp.clicked() || spin_resp.clicked() {
                            if pf_active {
                                self.left_drawer_open = false;
                            } else {
                                self.left_tab = super::LeftTab::PreFlight;
                                self.left_drawer_open = true;
                            }
                        }
                    } else if let Some(report) = &self.preflight_report {
                        ui.separator();
                        let pf_active =
                            self.left_drawer_open && self.left_tab == super::LeftTab::PreFlight;
                        if show_preflight_status_pill(
                            ui,
                            report,
                            pf_active,
                            netlist_progress.as_deref(),
                        )
                        .clicked()
                        {
                            if pf_active {
                                self.left_drawer_open = false;
                            } else {
                                self.left_tab = super::LeftTab::PreFlight;
                                self.left_drawer_open = true;
                            }
                        }
                        if netlist_progress.is_some() {
                            ui.spinner();
                        }
                    } else if let Some(label) = &netlist_progress {
                        ui.separator();
                        ui.weak(label);
                        ui.spinner();
                    }
                    if self.config.viewport.show_fps {
                        ui.separator();
                        let fps = (1000.0 / self.smoothed_frame_ms.max(0.1)).min(999.0);
                        ui.weak(format!("{fps:.0} FPS ({:.1} ms)", self.smoothed_frame_ms));
                    }
                });
            });
        });
    }
}

/// Subtle `|` divider between flat status-bar segments.
fn status_bar_divider(ui: &mut egui::Ui) {
    let col = tertiary_text_color(ui.visuals().dark_mode);
    ui.label(egui::RichText::new("|").size(FONT_SIZE_BODY).color(col));
}

/// Configure scoped widget visuals for a flat, borderless hoverable status-bar segment
/// with zero hover/active size jump.
fn apply_flat_status_segment_style(ui: &mut egui::Ui) {
    let hover_bg = ui.visuals().widgets.hovered.weak_bg_fill;
    let active_bg = ui.visuals().widgets.active.weak_bg_fill;
    let w = &mut ui.style_mut().visuals.widgets;
    w.inactive.weak_bg_fill = Color32::TRANSPARENT;
    w.inactive.bg_fill = Color32::TRANSPARENT;
    w.inactive.bg_stroke = egui::Stroke::NONE;
    w.hovered.weak_bg_fill = hover_bg;
    w.hovered.bg_fill = hover_bg;
    w.hovered.bg_stroke = egui::Stroke::NONE;
    w.hovered.expansion = 0.0;
    w.active.weak_bg_fill = active_bg;
    w.active.bg_fill = active_bg;
    w.active.bg_stroke = egui::Stroke::NONE;
    w.active.expansion = 0.0;
    w.open.weak_bg_fill = hover_bg;
    w.open.bg_fill = hover_bg;
    w.open.bg_stroke = egui::Stroke::NONE;
    w.open.expansion = 0.0;
}

/// Flat hoverable status-bar button (no bordered pill frame, subtle hover tint, zero size jump).
fn status_bar_flat_button(ui: &mut egui::Ui, label: &str, tooltip: &str) -> egui::Response {
    ui.scope(|ui| {
        apply_flat_status_segment_style(ui);
        ui.add(
            egui::Button::new(
                egui::RichText::new(label)
                    .size(FONT_SIZE_BODY)
                    .color(ui.visuals().text_color()),
            )
            .corner_radius(egui::CornerRadius::same(3)),
        )
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(tooltip)
    })
    .inner
}

/// Flat status-bar DRC indicator: small painted colored status dot + calm text,
/// with subtle neutral hover/active tint (no solid blue pill fill).
fn status_bar_drc_indicator(
    ui: &mut egui::Ui,
    dot_color: Color32,
    label: &str,
    text_color: Color32,
    active: bool,
    tooltip: &str,
) -> egui::Response {
    let font_id = egui::FontId::proportional(crate::widgets::FONT_SIZE_BODY);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font_id, text_color);
    let dot_radius = 3.5;
    let pad_x = 6.0;
    let dot_gap = 6.0;
    let w = pad_x + dot_radius * 2.0 + dot_gap + galley.size().x + pad_x;
    let h = ui.spacing().interact_size.y.max(galley.size().y + 4.0);
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, h), egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let dark = ui.visuals().dark_mode;
        if resp.hovered() {
            ui.painter().rect_filled(
                rect,
                egui::CornerRadius::same(3),
                ui.visuals().widgets.hovered.weak_bg_fill,
            );
        } else if active {
            let active_bg = if dark {
                Color32::from_rgba_unmultiplied(255, 255, 255, 16)
            } else {
                Color32::from_rgba_unmultiplied(0, 0, 0, 12)
            };
            ui.painter()
                .rect_filled(rect, egui::CornerRadius::same(3), active_bg);
        }
        let dot_center = egui::pos2(rect.left() + pad_x + dot_radius, rect.center().y);
        ui.painter()
            .circle_filled(dot_center, dot_radius, dot_color);
        let text_pos = egui::pos2(
            rect.left() + pad_x + dot_radius * 2.0 + dot_gap,
            rect.center().y - galley.size().y * 0.5,
        );
        ui.painter().galley(text_pos, galley, text_color);
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(tooltip)
}
