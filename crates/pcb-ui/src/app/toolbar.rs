//! Compact top action toolbar (`View -> Toolbar`) for [`GerberKitApp`].

use pcb_render::{RenderMode, SilkscreenColor, SolderMaskColor, SurfaceFinish};

use crate::icons::{Icon, icon_text_button};
use crate::widgets::{
    FONT_SIZE_BODY, FONT_SIZE_META, secondary_text_color, tertiary_text_color,
    toolbar_toggle_button,
};

use super::{GerberKitApp, RulerMode};

impl GerberKitApp {
    pub(super) fn show_top_toolbar(&mut self, ui: &mut egui::Ui) {
        if !self.show_toolbar {
            return;
        }
        egui::Panel::top("top_toolbar").show(ui, |ui| {
            ui.horizontal(|ui| {
                let sec_col = secondary_text_color(ui.visuals().dark_mode);
                ui.add(Icon::CircuitBoard.image(ui.ctx(), 14.0, sec_col));
                let title = self
                    .board
                    .as_ref()
                    .map_or("No board loaded", |b| b.name.as_str());
                ui.strong(title);
                if let Some(board) = &self.board {
                    let dims = self.board_dimensions_nm().map(|(w_nm, h_nm)| {
                        let u = &self.config.units;
                        format!(
                            "W {} × H {} {}",
                            u.format_val(w_nm),
                            u.format_val(h_nm),
                            u.suffix()
                        )
                    });
                    if let Some(dims_str) = dims {
                        ui.colored_label(
                            sec_col,
                            format!("{dims_str} · {} layers", board.layers.len()),
                        )
                        .on_hover_text("Board dimensions (from board outline or layer bounds)");
                    } else {
                        ui.colored_label(sec_col, format!("({} layers)", board.layers.len()));
                    }
                    if ui
                        .small_button("Compare")
                        .on_hover_text(
                            "Compare Revisions... (overlay or XOR diff against another board)",
                        )
                        .clicked()
                    {
                        self.open_diff_import_dialog();
                    }
                }
                if let Some(loading_name) = &self.pending_import_name {
                    ui.separator();
                    ui.spinner();
                    ui.label(format!("Importing {loading_name}..."));
                }
                ui.separator();
                let has_board = self.board.is_some();
                let in_diff_mode = self.diff_session.is_some();
                if has_board {
                    if icon_text_button(ui, Icon::Focus, 14.0, "Fit", false)
                        .on_hover_text("Fit board to view (F)")
                        .clicked()
                    {
                        self.fit_board_to_view();
                    }
                    let ruler_label = match self.ruler_mode {
                        RulerMode::Off => "Ruler",
                        RulerMode::PointToPoint => "Ruler: P2P",
                        RulerMode::MinEdgeGap => "Ruler: Edge Gap",
                    };
                    if toolbar_toggle_button(
                        ui,
                        Icon::Ruler,
                        14.0,
                        ruler_label,
                        self.ruler_mode != RulerMode::Off,
                    )
                    .on_hover_text("Toggle Ruler (M) · Shift+M cycles Point-to-Point / Edge Gap")
                    .clicked()
                    {
                        let next = match self.ruler_mode {
                            RulerMode::Off => RulerMode::PointToPoint,
                            RulerMode::PointToPoint => RulerMode::MinEdgeGap,
                            RulerMode::MinEdgeGap => RulerMode::Off,
                        };
                        self.set_ruler_mode(next);
                    }
                    if toolbar_toggle_button(
                        ui,
                        Icon::FlipHorizontal2,
                        14.0,
                        "Flip",
                        self.camera.flipped_x,
                    )
                    .on_hover_text("Flip board horizontally / view bottom side (V)")
                    .clicked()
                    {
                        self.toggle_flip_view();
                    }
                }
                ui.add_enabled_ui(has_board, |ui| {
                    if toolbar_toggle_button(
                        ui,
                        Icon::Grid3x3,
                        14.0,
                        "Grid",
                        has_board && self.config.viewport.show_grid,
                    )
                    .on_hover_text("Toggle background grid (G)")
                    .on_disabled_hover_text("Load a board to toggle the grid")
                    .clicked()
                    {
                        self.config.viewport.show_grid = !self.config.viewport.show_grid;
                        let _ = self.config.save();
                    }
                });
                if has_board {
                    ui.separator();
                    let is_realistic = self.render_mode == RenderMode::Realistic2D;
                    ui.add_enabled_ui(!in_diff_mode, |ui| {
                        let resp = toolbar_toggle_button(
                            ui,
                            Icon::Contrast,
                            14.0,
                            "Realistic",
                            !in_diff_mode && is_realistic,
                        )
                        .on_hover_text("Toggle Realistic 2D PCB Preview / CAM X-Ray (R)")
                        .on_disabled_hover_text("Realistic 2D is unavailable during Revision Diff");
                        if resp.clicked() {
                            self.toggle_realistic_mode();
                        }
                    });
                    if is_realistic {
                        let (eff_mask, eff_finish) = self.realistic_style.resolve_materials(
                            self.board.as_deref().and_then(|b| b.specs.as_ref()),
                        );
                        let badge = format!("{} · {}", eff_mask.label(), eff_finish.label());
                        let caret_tint = ui.visuals().text_color();
                        ui.menu_button(
                            (badge, Icon::ChevronDown.image(ui.ctx(), 12.0, caret_tint)),
                            |ui| {
                                ui.strong("Solder Mask");
                                if ui
                                    .radio(
                                        self.realistic_style.mask_color.is_none(),
                                        "Auto (.gbrjob)",
                                    )
                                    .clicked()
                                {
                                    self.realistic_style.mask_color = None;
                                }
                                for &color in SolderMaskColor::ALL {
                                    if ui
                                        .radio(
                                            self.realistic_style.mask_color == Some(color),
                                            color.label(),
                                        )
                                        .clicked()
                                    {
                                        self.realistic_style.mask_color = Some(color);
                                    }
                                }
                                ui.separator();
                                ui.strong("Surface Finish");
                                if ui
                                    .radio(
                                        self.realistic_style.surface_finish.is_none(),
                                        "Auto (.gbrjob)",
                                    )
                                    .clicked()
                                {
                                    self.realistic_style.surface_finish = None;
                                }
                                for &finish in SurfaceFinish::ALL {
                                    if ui
                                        .radio(
                                            self.realistic_style.surface_finish == Some(finish),
                                            finish.label(),
                                        )
                                        .clicked()
                                    {
                                        self.realistic_style.surface_finish = Some(finish);
                                    }
                                }
                                ui.separator();
                                ui.strong("Silkscreen Ink");
                                for &silk in SilkscreenColor::ALL {
                                    if ui
                                        .radio(
                                            self.realistic_style.silkscreen_color == silk,
                                            silk.label(),
                                        )
                                        .clicked()
                                    {
                                        self.realistic_style.silkscreen_color = silk;
                                    }
                                }
                            },
                        );
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let dark = ui.visuals().dark_mode;
                    let mut job = egui::text::LayoutJob::default();
                    job.append(
                        "Command Palette",
                        0.0,
                        egui::text::TextFormat {
                            font_id: egui::FontId::proportional(FONT_SIZE_BODY),
                            color: ui.visuals().text_color(),
                            ..Default::default()
                        },
                    );
                    job.append(
                        "Ctrl+K",
                        8.0,
                        egui::text::TextFormat {
                            font_id: egui::FontId::monospace(FONT_SIZE_META),
                            color: tertiary_text_color(dark),
                            ..Default::default()
                        },
                    );
                    let resp = ui.scope(|ui| {
                        let w = &mut ui.style_mut().visuals.widgets;
                        w.hovered.expansion = 0.0;
                        w.active.expansion = 0.0;
                        ui.add(
                            egui::Button::image_and_text(
                                Icon::Search.image(ui.ctx(), 14.0, ui.visuals().text_color()),
                                job,
                            )
                            .frame_when_inactive(false),
                        )
                    });
                    if resp
                        .inner
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .on_hover_text("Open Command Palette (Ctrl+K)")
                        .clicked()
                    {
                        self.palette_open = true;
                    }
                });
            });
        });
    }
}
