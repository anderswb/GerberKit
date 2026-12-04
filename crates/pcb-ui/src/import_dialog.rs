//! Interactive `File -> Import...` Review Dialog staging discovered files prior to commit.

use pcb_import::ImportPlan;

#[derive(Debug, Default)]
pub struct ImportDialogState {
    pub open: bool,
    pub plan: Option<ImportPlan>,
}

impl ImportDialogState {
    pub fn stage(&mut self, plan: ImportPlan) {
        self.plan = Some(plan);
        self.open = true;
    }

    /// Show modal review dialog; returns `Some(plan)` when the user clicks **Import**.
    pub fn show(&mut self, ctx: &egui::Context) -> Option<ImportPlan> {
        if !self.open {
            return None;
        }
        let mut committed = None;
        let mut keep_open = self.open;

        egui::Window::new("Import Manufacturing Package")
            .collapsible(false)
            .resizable(true)
            .default_width(780.0)
            .open(&mut keep_open)
            .show(ctx, |ui| {
                if let Some(plan) = &mut self.plan {
                    ui.horizontal(|ui| {
                        ui.label("Board:");
                        ui.text_edit_singleline(&mut plan.board_name);
                    });
                    ui.separator();

                    egui::ScrollArea::vertical()
                        .max_height(360.0)
                        .show(ui, |ui| {
                            egui::Grid::new("import_review_grid")
                                .striped(true)
                                .show(ui, |ui| {
                                    ui.strong("Use");
                                    ui.strong("File");
                                    ui.strong("Type");
                                    ui.strong("Role");
                                    ui.strong("Polarity");
                                    ui.strong("Source");
                                    ui.end_row();

                                    for file in &mut plan.files {
                                        ui.checkbox(&mut file.include, "");
                                        ui.monospace(&file.relative_path);
                                        ui.label(format!("{:?}", file.kind));
                                        ui.label(format!("{:?}", file.role));
                                        ui.label(format!("{:?}", file.polarity));
                                        ui.label(format!("{:?}", file.detection_source));
                                        ui.end_row();
                                    }
                                });
                        });

                    ui.separator();
                    ui.horizontal(|ui| {
                        if ui.button("Import").clicked() {
                            committed = Some(plan.clone());
                        }
                        if ui.button("Cancel").clicked() {
                            self.open = false;
                        }
                    });
                }
            });

        self.open = keep_open && committed.is_none();
        if committed.is_some() {
            self.plan = None;
        }
        committed
    }
}
