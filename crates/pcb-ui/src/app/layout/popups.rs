//! Overlapping hits popup, Command Palette, Settings, Import modal, and secondary modals.

use pcb_ir::NetRef;

use crate::component::resolve_component_selection;
use crate::config::UserConfig;
use crate::diff_mode::DiffUiAction;
use crate::drc_dialog::DrcDialogAction;
use crate::panels::{
    ActiveSelection, ExportFormat, PaletteAction, primitive_kind_title, show_code_report_window,
    show_command_palette, show_layer_transform_dialog,
};
use crate::settings_dialog::show_settings_dialog;

use super::{GerberKitApp, LeftTab};

use super::canvas::paint_drop_overlay;

impl GerberKitApp {
    pub(super) fn render_popups_and_modals(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        hovering_files: bool,
        pending_diff_actions: Vec<DiffUiAction>,
    ) {
        // Double-click Overlapping Hits cursor-anchored popup
        if let (Some(popup_pos), Some(board)) = (self.overlap_popup_pos, &self.board) {
            let mut close_popup = false;
            egui::Area::new(egui::Id::from(ctx.viewport_id()).with("overlap_hits_popup"))
                .fixed_pos(popup_pos + egui::vec2(10.0, 10.0))
                .order(egui::Order::Foreground)
                .show(ctx, |ui| {
                    egui::Frame::popup(ui.style()).show(ui, |ui| {
                        ui.strong("Overlapping Hits");
                        ui.separator();
                        for (i, &(li, pi)) in self.overlap_stack.iter().enumerate() {
                            let Some(layer) = board.layers.get(li) else {
                                continue;
                            };
                            let Some(prim) = layer.primitives.get(pi) else {
                                continue;
                            };
                            let label =
                                if let Some(comp) = resolve_component_selection(board, li, pi) {
                                    if let Some(refdes) = &comp.refdes {
                                        format!(
                                            "{} — {refdes} ({})",
                                            comp.part_kind.label(),
                                            layer.name
                                        )
                                    } else {
                                        format!("{} — {}", comp.part_kind.label(), layer.name)
                                    }
                                } else {
                                    let net_s = if prim.meta_id.is_none() {
                                        String::new()
                                    } else {
                                        match &board.meta.get(prim.meta_id).nets {
                                            NetRef::Nets(syms) => syms
                                                .first()
                                                .and_then(|&s| board.interner.resolve(s))
                                                .map(|n| format!(" [{n}]"))
                                                .unwrap_or_default(),
                                            _ => String::new(),
                                        }
                                    };
                                    format!(
                                        "{} — {}{}",
                                        primitive_kind_title(&prim.kind),
                                        layer.name,
                                        net_s
                                    )
                                };
                            let selected = i == self.overlap_index;
                            let resp = ui.selectable_label(selected, label);
                            if resp.hovered() {
                                self.overlap_index = i;
                            }
                            if resp.clicked() {
                                self.overlap_index = i;
                                close_popup = true;
                            }
                        }
                    });
                });
            if close_popup {
                self.overlap_popup_pos = None;
            }
        }

        // Command & Jump Palette modal (Ctrl+K / / / Ctrl+F)
        if let Some(action) = show_command_palette(
            ctx,
            &mut self.palette_open,
            &mut self.palette_query,
            self.board.as_deref(),
            self.diff_session.is_some(),
            self.active_plan.is_some(),
            &self.config.units,
        ) {
            match action {
                PaletteAction::JumpToPoint(pt) => self.jump_camera_to(pt),
                PaletteAction::FocusLayer(li) => {
                    if let Some(disp) = self.layer_displays.get_mut(li) {
                        disp.visible = true;
                    }
                    if li < self.expanded_layers.len() {
                        self.expanded_layers[li] = true;
                    }
                    self.left_tab = LeftTab::Layers;
                    self.left_drawer_open = true;
                }
                PaletteAction::SelectFeature(li, pi, pt) => {
                    self.multi_selection.clear();
                    self.overlap_stack = vec![(li, pi)];
                    self.overlap_index = 0;
                    self.active_selection = ActiveSelection::Primitive(li, pi);
                    self.jump_camera_to(pt);
                }
                PaletteAction::OpenImport => {
                    self.open_import_dialog();
                }
                PaletteAction::EditStackup => {
                    self.open_stackup_editor(None, None);
                }
                PaletteAction::OpenDiff => {
                    self.open_diff_import_dialog();
                }
                PaletteAction::ExportPng => {
                    self.open_export_dialog(ExportFormat::Png);
                }
                PaletteAction::ExportSvg => {
                    self.open_export_dialog(ExportFormat::Svg);
                }
                PaletteAction::OpenSettings => {
                    self.settings_dialog.open = true;
                }
                PaletteAction::OpenDrcRules => {
                    self.open_drc_dialog();
                }
                PaletteAction::RunDrc => {
                    self.start_drc_run();
                }
                PaletteAction::DefineOutline => {
                    self.enter_define_outline_mode();
                }
                PaletteAction::ToggleBoardProfile => {
                    self.show_board_profile = !self.show_board_profile;
                    self.config.show_board_profile = self.show_board_profile;
                    let _ = self.config.save();
                    self.mark_project_dirty();
                }
                PaletteAction::ToggleInputDevice => {
                    self.toggle_input_device();
                }
                PaletteAction::SelectNet(ni) => {
                    self.selected_net = Some(ni);
                    self.active_selection = ActiveSelection::Net(ni);
                    self.left_tab = LeftTab::Nets;
                    self.left_drawer_open = true;
                    self.fit_net_to_view(ni);
                }
            }
        }

        // Settings dialog modal (Edit -> Settings... / Ctrl+,)
        let touch_tol_before = self.config.netlist.touch_tolerance_um;
        let settings_outcome = show_settings_dialog(
            ctx,
            &mut self.settings_dialog,
            &mut self.config,
            self.board.is_some(),
        );
        if let Some(theme) = settings_outcome.theme_changed {
            self.apply_theme_visuals(ctx, theme);
        }
        if settings_outcome.saved {
            let _ = self.config.save();
            if self.config.netlist.touch_tolerance_um != touch_tol_before && self.board.is_some() {
                self.reextract_physical_nets(ctx);
            }
        }
        if settings_outcome.apply_layer_colors_to_board {
            self.apply_layer_colors_to_loaded_board(settings_outcome.saved);
        }
        if settings_outcome.apply_opacity_to_board {
            self.apply_opacity_to_loaded_board(settings_outcome.saved);
        }
        if settings_outcome.realistic_defaults_changed {
            self.realistic_style = self.config.appearance.to_realistic_style();
        }
        if settings_outcome.diff_defaults_changed
            && let Some(session) = &mut self.diff_session
        {
            session.style.palette = self.config.appearance.diff_palette.to_diff_palette();
            session.style.unchanged_opacity = self
                .config
                .appearance
                .diff_unchanged_opacity
                .clamp(0.05, 0.85);
        }
        if settings_outcome.saved {
            self.show_toast("Settings saved");
        }
        if settings_outcome.open_config_file {
            self.open_config_file();
        }
        if settings_outcome.open_sessions_folder
            && let Some(dir) = UserConfig::sessions_dir()
        {
            let _ = std::fs::create_dir_all(&dir);
            if let Err(err) = crate::app::open_path_in_os(&dir) {
                self.show_toast(format!("Could not open sessions folder: {err}"));
            }
        }
        if settings_outcome.copied_sessions_path {
            self.show_toast("Copied auto-save folder path");
        }
        if settings_outcome.clear_autosaves {
            self.config.clear_autosave_sessions();
            if self.project_path.is_none() {
                self.session.clear_autosave_state();
            } else {
                self.session.cancel_pending_autosave();
                self.session.autosave_dirty_since = None;
            }
            self.settings_dialog.invalidate_autosave_count();
            self.show_toast("Cleared auto-saved sessions");
        }

        // Process deferred Diff UI actions (jumps, alignment, relink, swap, exit)
        for act in pending_diff_actions {
            self.apply_diff_action(act, ctx);
        }

        // Unified Import / Edit Stackup modal dialog -> launches parallel background import thread
        if let Some(commit) = self.import_dialog.show(ctx, self.board.as_deref()) {
            self.start_background_import(
                commit.plan,
                commit.mode,
                commit.sources,
                commit.is_edit_loaded,
                ctx.clone(),
            );
        }

        if hovering_files && self.board.is_some() && !self.import_dialog.open {
            paint_drop_overlay(
                &ctx.layer_painter(egui::LayerId::new(
                    egui::Order::Foreground,
                    egui::Id::unique("main_window_drop_overlay"),
                )),
                self.last_viewport_rect,
            );
        }

        // Help, transform, code report & unload modals
        if self.layer_transform_dialog.open
            && let Some(board) = self.board.clone()
            && let Some(act) = show_layer_transform_dialog(
                ctx,
                &mut self.layer_transform_dialog,
                &board,
                &self.config.units,
            )
        {
            self.handle_layer_transform_action(act, ctx.clone());
        }
        show_code_report_window(
            ctx,
            &mut self.code_report,
            self.board.as_deref(),
            &self.config.units,
        );
        if let Some(unload_idx) = self.pending_unload_layer {
            let layer_name = self
                .board
                .as_ref()
                .and_then(|b| b.layers.get(unload_idx))
                .map(|l| l.name.clone())
                .unwrap_or_else(|| "this layer".into());
            let mut confirm_unload = false;
            let mut cancel_unload = false;
            let modal = crate::widgets::app_modal(ctx, egui::Id::unique("unload_layer_modal"))
                .show(ctx, |ui| {
                    ui.set_min_width(320.0);
                    ui.strong("Unload Layer?");
                    ui.add_space(4.0);
                    ui.label(format!(
                    "Remove '{layer_name}' from the active board? Unsaved project changes exist."
                ));
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.button("Cancel").clicked() {
                            cancel_unload = true;
                        }
                        if crate::widgets::danger_outline_button(ui, "Unload Layer").clicked() {
                            confirm_unload = true;
                        }
                    });
                });
            if confirm_unload {
                self.pending_unload_layer = None;
                self.unload_layer_now(unload_idx);
            } else if cancel_unload || modal.should_close() {
                self.pending_unload_layer = None;
            }
        }
        self.show_welcome_modal(ctx);
        self.show_theme_prompt_modal(ctx);
        self.show_shortcuts_modal(ctx);
        self.show_about_modal(ctx);
        self.show_netlist_verify_modal(ctx);
        self.show_export_modal(ctx, ui.visuals().dark_mode);
        self.show_unsaved_changes_modal(ctx);

        // DRC Rules & Presets OS tool window
        let presets_dir = UserConfig::drc_presets_dir();
        let board_specs = self.board.as_ref().and_then(|b| b.specs.as_ref());
        let drc_action = self.drc_dialog.show(
            ctx,
            self.config.units.primary,
            presets_dir.as_deref(),
            board_specs,
            self.board.is_some(),
        );
        match drc_action {
            DrcDialogAction::None => {}
            DrcDialogAction::Saved {
                preset_id,
                deck,
                run_drc,
            } => {
                let (name, preset_deck) = self.resolve_drc_preset(&preset_id);
                let is_custom = *deck != preset_deck;
                self.drc_preset_id = preset_id;
                self.drc_preset_name = name;
                self.drc_deck = *deck;
                self.drc_deck_custom = is_custom;
                self.mark_drc_stale();
                self.mark_project_dirty();
                if run_drc && self.board.is_some() {
                    self.start_drc_run();
                }
            }
            DrcDialogAction::OpenPresetsFolder => {
                if let Some(dir) = UserConfig::drc_presets_dir() {
                    let _ = std::fs::create_dir_all(&dir);
                    if let Err(err) = crate::app::open_path_in_os(&dir) {
                        self.show_toast(format!("Could not open presets folder: {err}"));
                    }
                }
            }
            DrcDialogAction::PresetsChanged => {
                let (name, _deck) = self.resolve_drc_preset(&self.drc_preset_id);
                self.drc_preset_name = name;
            }
        }
    }
}
