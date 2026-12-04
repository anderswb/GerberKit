//! Hybrid Workbench `egui` desktop shell (`GerberToolkitApp`).

use std::path::PathBuf;

use pcb_import::{import_plan, stage_paths};
use pcb_ir::{Board, ParseWarning, PointNm};
use pcb_render::Camera2D;

use crate::config::{DisplayUnit, ThemeMode, UserConfig};
use crate::import_dialog::ImportDialogState;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LeftTab {
    Layers,
    DrillsAndApertures,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RulerMode {
    Off,
    PointToPoint,
    MinEdgeGap,
}

pub struct GerberToolkitApp {
    config: UserConfig,
    board: Option<Board>,
    camera: Camera2D,
    left_tab: LeftTab,
    left_drawer_open: bool,
    diagnostics_open: bool,
    ruler_mode: RulerMode,
    cursor_world_nm: PointNm,
    startup_warnings: Vec<ParseWarning>,
    import_dialog: ImportDialogState,
}

impl GerberToolkitApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let (config, config_warning) = UserConfig::load();
        match config.appearance.theme {
            ThemeMode::Dark => cc.egui_ctx.set_visuals(egui::Visuals::dark()),
            ThemeMode::Light => cc.egui_ctx.set_visuals(egui::Visuals::light()),
            ThemeMode::System => {}
        }

        let mut startup_warnings = Vec::new();
        if let Some(w) = config_warning {
            startup_warnings.push(w);
        }

        Self {
            config,
            board: None,
            camera: Camera2D::default(),
            left_tab: LeftTab::Layers,
            left_drawer_open: true,
            diagnostics_open: false,
            ruler_mode: RulerMode::Off,
            cursor_world_nm: PointNm::ZERO,
            startup_warnings,
            import_dialog: ImportDialogState::default(),
        }
    }

    fn warning_count(&self) -> usize {
        self.startup_warnings.len() + self.board.as_ref().map_or(0, |b| b.warnings.len())
    }

    fn stage_import_paths(&mut self, paths: &[PathBuf]) {
        if paths.is_empty() {
            return;
        }
        match stage_paths(paths) {
            Ok(plan) => self.import_dialog.stage(plan),
            Err(err) => {
                tracing::warn!("Import staging failed: {err}");
            }
        }
    }

    fn trigger_file_import(&mut self) {
        if let Some(files) = rfd::FileDialog::new()
            .set_title("Import Gerber / Excellon / Zip Package")
            .pick_files()
        {
            self.stage_import_paths(&files);
        }
    }

    fn trigger_folder_import(&mut self) {
        if let Some(folder) = rfd::FileDialog::new()
            .set_title("Import Manufacturing Folder")
            .pick_folder()
        {
            self.stage_import_paths(&[folder]);
        }
    }
}

impl eframe::App for GerberToolkitApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();

        // Handle OS drag-and-drop onto window
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .collect()
        });
        if !dropped.is_empty() {
            self.stage_import_paths(&dropped);
        }

        // Top toolbar
        egui::Panel::top("top_toolbar").show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.menu_button("File", |ui| {
                    if ui.button("Import Files / Zip...").clicked() {
                        ui.close();
                        self.trigger_file_import();
                    }
                    if ui.button("Import Folder...").clicked() {
                        ui.close();
                        self.trigger_folder_import();
                    }
                });
                ui.separator();
                let title = self
                    .board
                    .as_ref()
                    .map_or("No board loaded", |b| b.name.as_str());
                ui.strong(title);
                ui.separator();
                if ui
                    .selectable_label(self.ruler_mode != RulerMode::Off, "Ruler (M)")
                    .clicked()
                {
                    self.ruler_mode = match self.ruler_mode {
                        RulerMode::Off => RulerMode::PointToPoint,
                        RulerMode::PointToPoint => RulerMode::MinEdgeGap,
                        RulerMode::MinEdgeGap => RulerMode::Off,
                    };
                }
                if ui
                    .selectable_label(self.camera.flipped_x, "Flip (V)")
                    .clicked()
                {
                    self.camera.flipped_x = !self.camera.flipped_x;
                }
                if ui
                    .selectable_label(self.config.viewport.show_grid, "Grid (G)")
                    .clicked()
                {
                    self.config.viewport.show_grid = !self.config.viewport.show_grid;
                }
            });
        });

        // Bottom status bar
        egui::Panel::bottom("status_bar").show(ui, |ui| {
            ui.horizontal(|ui| {
                let x_mm = pcb_ir::coords::nm_to_mm(self.cursor_world_nm.x);
                let y_mm = pcb_ir::coords::nm_to_mm(self.cursor_world_nm.y);
                let x_mil = pcb_ir::coords::nm_to_mil(self.cursor_world_nm.x);
                let y_mil = pcb_ir::coords::nm_to_mil(self.cursor_world_nm.y);
                ui.monospace(format!(
                    "X {x_mm:.3} mm ({x_mil:.2} mil)  Y {y_mm:.3} mm ({y_mil:.2} mil)"
                ));
                ui.separator();
                if ui
                    .button(match self.config.units.primary {
                        DisplayUnit::Mm => "Units: mm",
                        DisplayUnit::Mil => "Units: mil",
                    })
                    .clicked()
                {
                    self.config.units.primary = match self.config.units.primary {
                        DisplayUnit::Mm => DisplayUnit::Mil,
                        DisplayUnit::Mil => DisplayUnit::Mm,
                    };
                }
                ui.separator();
                ui.label(if self.camera.flipped_x {
                    "BOTTOM FLIPPED"
                } else {
                    "TOP VIEW"
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let count = self.warning_count();
                    if ui
                        .selectable_label(self.diagnostics_open, format!("Diagnostics ({count})"))
                        .clicked()
                    {
                        self.diagnostics_open = !self.diagnostics_open;
                    }
                });
            });
        });

        // Collapsible bottom diagnostics drawer
        if self.diagnostics_open {
            egui::Panel::bottom("diagnostics_drawer")
                .resizable(true)
                .default_size(140.0)
                .show(ui, |ui| {
                    ui.strong("Parse Warnings & Diagnostics");
                    ui.separator();
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        let all_warnings = self
                            .startup_warnings
                            .iter()
                            .chain(self.board.iter().flat_map(|b| b.warnings.iter()));
                        let mut any = false;
                        for w in all_warnings {
                            any = true;
                            ui.label(format!("[{:?}] {}: {}", w.severity, w.file, w.message));
                        }
                        if !any {
                            ui.weak("No warnings.");
                        }
                    });
                });
        }

        // Slim left activity rail
        egui::Panel::left("activity_rail")
            .resizable(false)
            .exact_size(40.0)
            .show(ui, |ui| {
                ui.vertical_centered(|ui| {
                    if ui
                        .selectable_label(
                            self.left_drawer_open && self.left_tab == LeftTab::Layers,
                            "L",
                        )
                        .on_hover_text("Layers")
                        .clicked()
                    {
                        self.left_tab = LeftTab::Layers;
                        self.left_drawer_open = true;
                    }
                    if ui
                        .selectable_label(
                            self.left_drawer_open && self.left_tab == LeftTab::DrillsAndApertures,
                            "D",
                        )
                        .on_hover_text("Drills & Apertures")
                        .clicked()
                    {
                        self.left_tab = LeftTab::DrillsAndApertures;
                        self.left_drawer_open = true;
                    }
                    ui.separator();
                    if ui
                        .button(if self.left_drawer_open { "<<" } else { ">>" })
                        .on_hover_text("Toggle drawer")
                        .clicked()
                    {
                        self.left_drawer_open = !self.left_drawer_open;
                    }
                });
            });

        // Collapsible left compact drawer
        if self.left_drawer_open {
            egui::Panel::left("left_drawer")
                .resizable(true)
                .default_size(250.0)
                .show(ui, |ui| match self.left_tab {
                    LeftTab::Layers => {
                        ui.strong("Layers");
                        ui.separator();
                        if let Some(board) = &mut self.board {
                            for layer in &mut board.layers {
                                ui.horizontal(|ui| {
                                    ui.checkbox(&mut layer.display.visible, "");
                                    ui.label(&layer.name);
                                });
                            }
                        } else {
                            ui.weak("Drop a .zip or folder to load layers.");
                        }
                    }
                    LeftTab::DrillsAndApertures => {
                        ui.strong("Drills & Apertures");
                        ui.separator();
                        ui.weak("No drill tools or apertures loaded.");
                    }
                });
        }

        // Permanent right Inspector dock
        egui::Panel::right("right_inspector")
            .resizable(true)
            .default_size(270.0)
            .show(ui, |ui| {
                ui.strong("Inspector");
                ui.separator();
                ui.weak("Click any feature on the canvas to inspect coordinates, aperture, and X2/X3 attributes.");
            });

        // Center viewport canvas
        egui::CentralPanel::default().show(ui, |ui| {
            if self.board.is_none() {
                ui.centered_and_justified(|ui| {
                    ui.vertical_centered(|ui| {
                        ui.heading("Gerber Toolkit");
                        ui.add_space(6.0);
                        ui.weak("Drop a .zip archive, folder, or Gerber/Excellon files here — or use File -> Import...");
                    });
                });
            } else {
                ui.centered_and_justified(|ui| {
                    ui.weak("GPU viewport canvas ready for pcb-render wgpu callback.");
                });
            }
        });

        // Import Review modal dialog
        if let Some(plan) = self.import_dialog.show(&ctx) {
            match import_plan(&plan) {
                Ok(board) => {
                    self.board = Some(board);
                }
                Err(err) => {
                    tracing::error!("Board import failed: {err}");
                }
            }
        }
    }
}
