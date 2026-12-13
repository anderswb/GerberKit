//! Compact top action toolbar (`View -> Toolbar`) for [`GerberKitApp`].

use pcb_render::{RenderMode, SilkscreenColor, SolderMaskColor, SurfaceFinish};

use crate::icons::{Icon, icon_text_button};
use crate::widgets::{secondary_text_color, toolbar_toggle_button};

use super::{GerberKitApp, RulerMode};

impl GerberKitApp {
    pub(super) fn show_top_toolbar(&mut self, ui: &mut egui::Ui) {
        if !self.show_toolbar {
            return;
        }
        egui::Panel::top("top_toolbar").show(ui, |ui| {
            ui.horizontal(|ui| {
                if ui
                    .button("Import...")
                    .on_hover_text("Import files, folder, or archive (Ctrl+O)")
                    .clicked()
                {
                    self.open_import_dialog();
                }
                ui.separator();
                let sec_col = secondary_text_color(ui.visuals().dark_mode);
                ui.add(Icon::CircuitBoard.image(14.0, sec_col));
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
                        .on_hover_text("Board dimensions (from outline profile or layer bounds)");
                    } else {
                        ui.colored_label(sec_col, format!("({} layers)", board.layers.len()));
                    }
                    if ui
                        .small_button("Compare")
                        .on_hover_text("Compare this board against another revision (File → Compare Revisions...)")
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
                ui.add_enabled_ui(has_board, |ui| {
                    if icon_text_button(ui, Icon::Maximize2, 14.0, "Fit (F)", false).clicked() {
                        self.fit_board_to_view();
                    }
                    let ruler_label = match self.ruler_mode {
                        RulerMode::Off => "Ruler (M)",
                        RulerMode::PointToPoint => "Ruler: P2P (Shift+M)",
                        RulerMode::MinEdgeGap => "Ruler: Edge Gap (Shift+M)",
                    };
                    if toolbar_toggle_button(
                        ui,
                        Icon::Ruler,
                        14.0,
                        ruler_label,
                        has_board && self.ruler_mode != RulerMode::Off,
                    )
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
                        "Flip (V)",
                        has_board && self.camera.flipped_x,
                    )
                    .clicked()
                    {
                        self.camera.flipped_x = !self.camera.flipped_x;
                    }
                });
                if toolbar_toggle_button(
                    ui,
                    Icon::Grid3x3,
                    14.0,
                    "Grid (G)",
                    self.config.viewport.show_grid,
                )
                .clicked()
                {
                    self.config.viewport.show_grid = !self.config.viewport.show_grid;
                    let _ = self.config.save();
                }
                ui.separator();
                let is_realistic = self.render_mode == RenderMode::Realistic2D;
                ui.add_enabled_ui(has_board && !in_diff_mode, |ui| {
                    let resp = toolbar_toggle_button(
                        ui,
                        Icon::CircuitBoard,
                        14.0,
                        "Realistic (R)",
                        has_board && !in_diff_mode && is_realistic,
                    )
                    .on_hover_text("Toggle Realistic 2D PCB Preview / CAM X-Ray (R)")
                    .on_disabled_hover_text(if in_diff_mode {
                        "Realistic 2D is unavailable during Revision Diff"
                    } else {
                        "Load a board to enable Realistic 2D Preview"
                    });
                    if resp.clicked() {
                        self.render_mode = if is_realistic {
                            RenderMode::CamXRay
                        } else {
                            RenderMode::Realistic2D
                        };
                    }
                });
                if has_board && is_realistic {
                    let (eff_mask, eff_finish) = self
                        .realistic_style
                        .resolve_materials(self.board.as_deref().and_then(|b| b.specs.as_ref()));
                    let badge = format!("{} · {}", eff_mask.label(), eff_finish.label());
                    let caret_tint = ui.visuals().text_color();
                    ui.menu_button((badge, Icon::ChevronDown.image(12.0, caret_tint)), |ui| {
                        ui.strong("Solder Mask");
                        if ui
                            .radio(self.realistic_style.mask_color.is_none(), "Auto (.gbrjob)")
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
                        ui.strong("Silkscreen");
                        for &silk in SilkscreenColor::ALL {
                            if ui
                                .radio(self.realistic_style.silkscreen_color == silk, silk.label())
                                .clicked()
                            {
                                self.realistic_style.silkscreen_color = silk;
                            }
                        }
                    });
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if icon_text_button(ui, Icon::Search, 14.0, "Command Palette (Ctrl+K)", false)
                        .clicked()
                    {
                        self.palette_open = true;
                    }
                });
            });
        });
    }
}
