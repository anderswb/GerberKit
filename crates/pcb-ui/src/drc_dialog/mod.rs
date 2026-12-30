//! In-app DRC Rules & Presets OS tool window (`show_viewport_immediate`).
//!
//! All edits are buffered in [`DrcRulesDraft`] until the user clicks `Save` or
//! `Save & Run DRC`. Closing the window (`×`), clicking `Cancel`, or pressing
//! `Escape` discards unsaved draft changes.

mod categories;

#[cfg(test)]
mod tests;

use std::path::Path;

use egui::{Color32, CornerRadius, Key, Margin, Rect, Sense, Stroke, Vec2};
use pcb_drc::{
    DrcCategory, DrcPreset, DrcPresetMeta, DrcRuleDeck, PresetSource, PresetUnit, builtin_presets,
    delete_custom_preset, discover_presets, export_preset_file, import_preset_file,
    rename_custom_preset, save_custom_preset, seed_deck_from_gbrjob, slugify_preset_id,
};
use pcb_ir::board::BoardSpecs;

use crate::config::DisplayUnit;
use crate::icons::Icon;
use crate::widgets::{
    centered_tool_viewport_builder, danger_outline_button, paint_scroll_bottom_fade,
    primary_button, secondary_text_color, warning_amber,
};

/// Navigation categories in the DRC Rules & Presets left sidebar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum DrcDialogCategory {
    #[default]
    Copper,
    Drills,
    SolderMask,
    Silkscreen,
    Board,
    Options,
}

impl DrcDialogCategory {
    pub const ALL: [Self; 6] = [
        Self::Copper,
        Self::Drills,
        Self::SolderMask,
        Self::Silkscreen,
        Self::Board,
        Self::Options,
    ];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Copper => "Copper",
            Self::Drills => "Drills",
            Self::SolderMask => "Mask",
            Self::Silkscreen => "Silk",
            Self::Board => "Board",
            Self::Options => "Options",
        }
    }

    const fn icon(self) -> Icon {
        match self {
            Self::Copper => Icon::Route,
            Self::Drills => Icon::CircleDot,
            Self::SolderMask => Icon::PaintRoller,
            Self::Silkscreen => Icon::Type,
            Self::Board => Icon::Frame,
            Self::Options => Icon::Settings,
        }
    }

    #[must_use]
    pub const fn to_drc_category(self) -> Option<DrcCategory> {
        match self {
            Self::Copper => Some(DrcCategory::Copper),
            Self::Drills => Some(DrcCategory::Drills),
            Self::SolderMask => Some(DrcCategory::SolderMask),
            Self::Silkscreen => Some(DrcCategory::Silkscreen),
            Self::Board => Some(DrcCategory::Board),
            Self::Options => None,
        }
    }
}

/// Action returned by [`DrcRulesDialog::show`] to the host application.
#[derive(Debug, Clone)]
pub enum DrcDialogAction {
    None,
    Saved {
        preset_id: String,
        deck: Box<DrcRuleDeck>,
        run_drc: bool,
    },
    OpenPresetsFolder,
    PresetsChanged,
}

/// Buffered editing state for the currently selected preset and rule deck.
#[derive(Debug, Clone, PartialEq)]
pub struct DrcRulesDraft {
    pub preset_id: String,
    pub preset_name: String,
    pub preset_description: String,
    pub is_builtin: bool,
    pub deck: DrcRuleDeck,
    pub base_deck: DrcRuleDeck,
}

impl Default for DrcRulesDraft {
    fn default() -> Self {
        let deck = DrcRuleDeck::default();
        Self {
            preset_id: String::from("default"),
            preset_name: String::from("Default (Standard Fab)"),
            preset_description: String::from(
                "Balanced rules for standard 2-to-6 layer FR-4 fabrication",
            ),
            is_builtin: true,
            base_deck: deck.clone(),
            deck,
        }
    }
}

impl DrcRulesDraft {
    /// Create a draft anchored to `preset` while displaying `active_deck`.
    #[must_use]
    pub fn from_preset(preset: &DrcPreset, active_deck: &DrcRuleDeck) -> Self {
        Self {
            preset_id: preset.meta.id.clone(),
            preset_name: preset.meta.name.clone(),
            preset_description: preset.meta.description.clone(),
            is_builtin: matches!(preset.source, PresetSource::BuiltIn),
            deck: active_deck.clone(),
            base_deck: preset.deck.clone(),
        }
    }

    /// Replace the draft with the contents of `preset`, clearing any modified state.
    pub fn set_preset(&mut self, preset: &DrcPreset) {
        self.preset_id = preset.meta.id.clone();
        self.preset_name = preset.meta.name.clone();
        self.preset_description = preset.meta.description.clone();
        self.is_builtin = matches!(preset.source, PresetSource::BuiltIn);
        self.deck = preset.deck.clone();
        self.base_deck = preset.deck.clone();
    }

    /// Returns `true` if `deck` differs from the underlying preset deck.
    #[must_use]
    pub fn is_modified(&self) -> bool {
        self.deck != self.base_deck
    }

    /// Reset only the rules in `cat` back to the underlying preset (`base_deck`).
    pub fn reset_category(&mut self, cat: DrcDialogCategory) {
        match cat {
            DrcDialogCategory::Copper => self.deck.copper = self.base_deck.copper.clone(),
            DrcDialogCategory::Drills => self.deck.drills = self.base_deck.drills.clone(),
            DrcDialogCategory::SolderMask => {
                self.deck.solder_mask = self.base_deck.solder_mask.clone();
            }
            DrcDialogCategory::Silkscreen => {
                self.deck.silkscreen = self.base_deck.silkscreen.clone();
            }
            DrcDialogCategory::Board => self.deck.board = self.base_deck.board.clone(),
            DrcDialogCategory::Options => self.deck.options = self.base_deck.options.clone(),
        }
    }
}

/// Resizable OS tool window for editing DRC rules and managing presets.
#[derive(Debug, Clone)]
pub struct DrcRulesDialog {
    open: bool,
    selected_category: DrcDialogCategory,
    presets: Vec<DrcPreset>,
    draft: DrcRulesDraft,
    save_as_open: bool,
    save_as_name: String,
    save_as_desc: String,
    rename_open: bool,
    rename_text: String,
    confirm_delete: bool,
    /// Brief inline feedback message: `(text, is_error)`.
    status_note: Option<(String, bool)>,
    preset_warnings: Vec<String>,
}

impl Default for DrcRulesDialog {
    fn default() -> Self {
        Self::new()
    }
}

impl DrcRulesDialog {
    /// Construct a closed dialog pre-populated with built-in presets.
    #[must_use]
    pub fn new() -> Self {
        let presets = builtin_presets();
        let default_preset = &presets[0];
        let draft = DrcRulesDraft::from_preset(default_preset, &default_preset.deck);
        Self {
            open: false,
            selected_category: DrcDialogCategory::Copper,
            presets,
            draft,
            save_as_open: false,
            save_as_name: String::new(),
            save_as_desc: String::new(),
            rename_open: false,
            rename_text: String::new(),
            confirm_delete: false,
            status_note: None,
            preset_warnings: Vec::new(),
        }
    }

    /// Returns `true` while the DRC Rules & Presets window is open.
    #[must_use]
    pub const fn is_open(&self) -> bool {
        self.open
    }

    /// Open the window, discovering presets from `presets_dir` (if provided and present).
    pub fn open(
        &mut self,
        presets_dir: Option<&Path>,
        active_preset_id: &str,
        active_deck: &DrcRuleDeck,
    ) {
        self.reload_presets(presets_dir);

        let selected = self
            .presets
            .iter()
            .find(|p| p.meta.id.eq_ignore_ascii_case(active_preset_id))
            .unwrap_or(&self.presets[0]);
        self.draft = DrcRulesDraft::from_preset(selected, active_deck);
        self.clear_inline_prompts();
        self.status_note = None;
        self.open = true;
    }

    /// Close the window and discard any unsaved draft edits.
    pub fn close(&mut self) {
        self.open = false;
        self.clear_inline_prompts();
        self.status_note = None;
    }

    /// Select a category tab in the DRC Rules & Presets sidebar.
    pub fn set_category(&mut self, category: DrcDialogCategory) {
        self.selected_category = category;
    }

    /// Loaded presets available in the preset selector (built-ins followed by custom presets).
    #[cfg(test)]
    #[must_use]
    pub(crate) fn presets(&self) -> &[DrcPreset] {
        &self.presets
    }

    /// Current buffered draft state.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn draft(&self) -> &DrcRulesDraft {
        &self.draft
    }

    /// Mutable reference to the buffered draft state.
    #[cfg(test)]
    pub(crate) fn draft_mut(&mut self) -> &mut DrcRulesDraft {
        &mut self.draft
    }

    fn reload_presets(&mut self, presets_dir: Option<&Path>) {
        if let Some(dir) = presets_dir.filter(|d| d.exists()) {
            let (presets, warnings) = discover_presets(dir);
            self.presets = if presets.is_empty() {
                builtin_presets()
            } else {
                presets
            };
            self.preset_warnings = warnings;
        } else {
            self.presets = builtin_presets();
            self.preset_warnings.clear();
        }
    }

    fn clear_inline_prompts(&mut self) {
        self.save_as_open = false;
        self.save_as_name.clear();
        self.save_as_desc.clear();
        self.rename_open = false;
        self.rename_text.clear();
        self.confirm_delete = false;
    }

    fn current_preset(&self) -> Option<&DrcPreset> {
        self.presets
            .iter()
            .find(|p| p.meta.id.eq_ignore_ascii_case(&self.draft.preset_id))
    }

    fn has_inline_prompt(&self) -> bool {
        self.save_as_open || self.rename_open || self.confirm_delete
    }

    /// Render the DRC Rules & Presets viewport when open.
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        unit: DisplayUnit,
        presets_dir: Option<&Path>,
        board_specs: Option<&BoardSpecs>,
        has_board: bool,
    ) -> DrcDialogAction {
        if !self.open {
            return DrcDialogAction::None;
        }

        let mut action = DrcDialogAction::None;
        let mut close_requested = false;
        let mut save_requested: Option<bool> = None; // Some(run_drc)

        let mut render_contents = |ui: &mut egui::Ui, close_req: &mut bool| {
            // Escape closes an inline prompt first, otherwise discards & closes the dialog.
            if !ui.ctx().egui_wants_keyboard_input()
                && ui.ctx().input(|i| i.key_pressed(Key::Escape))
            {
                if self.has_inline_prompt() {
                    self.clear_inline_prompts();
                } else {
                    *close_req = true;
                }
            }

            // Top preset toolbar
            egui::Panel::top("drc_preset_bar")
                .frame(
                    egui::Frame::side_top_panel(ui.style()).inner_margin(Margin::symmetric(12, 8)),
                )
                .show(ui, |ui| {
                    let bar_action = self.show_preset_bar(ui, presets_dir, board_specs);
                    if !matches!(bar_action, DrcDialogAction::None) {
                        action = bar_action;
                    }
                });

            // Pinned bottom footer
            egui::Panel::bottom("drc_dialog_footer")
                .frame(
                    egui::Frame::side_top_panel(ui.style()).inner_margin(Margin::symmetric(12, 8)),
                )
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let folder_resp = ui.add_enabled(
                            presets_dir.is_some(),
                            egui::Button::new("Open Presets Folder"),
                        );
                        if folder_resp
                            .on_disabled_hover_text("Presets directory is unavailable")
                            .clicked()
                        {
                            action = DrcDialogAction::OpenPresetsFolder;
                        }

                        let reset_label = match self.selected_category {
                            DrcDialogCategory::Options => "Reset Options",
                            _ => "Reset Section",
                        };
                        if ui.button(reset_label).clicked() {
                            self.draft.reset_category(self.selected_category);
                            self.status_note = Some((
                                format!(
                                    "Reset {} to preset values",
                                    self.selected_category.label()
                                ),
                                false,
                            ));
                        }

                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let is_builtin = self.draft.is_builtin;
                            let run_label = if is_builtin {
                                "Apply & Run DRC"
                            } else {
                                "Save & Run DRC"
                            };
                            let commit_label = if is_builtin { "Apply" } else { "Save" };
                            let builtin_tip = "Applies edits to this session without modifying the read-only Built-in preset (use Save As… to save a copy)";

                            let run_resp = ui
                                .add_enabled_ui(has_board, |ui| primary_button(ui, run_label))
                                .inner
                                .on_disabled_hover_text("Load a board to run DRC");
                            let run_resp = if is_builtin {
                                run_resp.on_hover_text(builtin_tip)
                            } else {
                                run_resp
                            };
                            if has_board && run_resp.clicked() {
                                save_requested = Some(true);
                            }

                            let commit_resp = ui.button(commit_label);
                            let commit_resp = if is_builtin {
                                commit_resp.on_hover_text(builtin_tip)
                            } else {
                                commit_resp
                            };
                            if commit_resp.clicked() {
                                save_requested = Some(false);
                            }

                            if ui.button("Cancel").clicked() {
                                *close_req = true;
                            }

                            if is_builtin && self.draft.is_modified() {
                                ui.add_space(6.0);
                                ui.colored_label(
                                    secondary_text_color(ui.visuals().dark_mode),
                                    egui::RichText::new("Session override (Save As… to keep)")
                                        .size(crate::widgets::FONT_SIZE_META),
                                );
                            }
                        });
                    });
                });

            // Left category sidebar (~165 pt)
            egui::Panel::left("drc_category_sidebar")
                .resizable(false)
                .exact_size(165.0)
                .frame(
                    egui::Frame::side_top_panel(ui.style())
                        .fill(ui.visuals().faint_bg_color)
                        .inner_margin(Margin::symmetric(8, 10)),
                )
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 3.0;
                    let row_w = ui.available_width();
                    for cat in DrcDialogCategory::ALL {
                        let selected = self.selected_category == cat;
                        let count = cat
                            .to_drc_category()
                            .map(|c| self.draft.deck.category_rule_counts(c));
                        if sidebar_category_row(
                            ui,
                            row_w,
                            30.0,
                            cat.icon(),
                            cat.label(),
                            count,
                            selected,
                        )
                        .clicked()
                        {
                            self.selected_category = cat;
                        }
                    }
                });

            // Right scrollable rule editor pane
            egui::CentralPanel::default()
                .frame(
                    egui::Frame::central_panel(ui.style()).inner_margin(Margin::symmetric(16, 12)),
                )
                .show(ui, |ui| {
                    let panel_bg = ui.visuals().panel_fill;
                    let scroll_out = egui::ScrollArea::vertical()
                        .id_salt(("drc_category_scroll", self.selected_category))
                        .scroll_bar_visibility(
                            egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded,
                        )
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            categories::show_category_editor(
                                ui,
                                self.selected_category,
                                &mut self.draft.deck,
                                unit,
                            );
                            ui.add_space(12.0);
                        });
                    paint_scroll_bottom_fade(ui, &scroll_out, panel_bg);
                });
        };

        if ctx.embed_viewports() {
            let mut win_open = true;
            egui::Window::new("DRC Rules & Presets")
                .id(egui::Id::unique("gerberkit_drc_rules_embedded_window"))
                .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
                .fixed_size([780.0, 540.0])
                .collapsible(false)
                .resizable(false)
                .open(&mut win_open)
                .show(ctx, |ui| {
                    render_contents(ui, &mut close_requested);
                });
            if !win_open {
                close_requested = true;
            }
        } else {
            let builder = centered_tool_viewport_builder(
                ctx,
                "DRC Rules & Presets",
                [780.0, 540.0],
                Some([640.0, 440.0]),
                true,
            );

            ctx.show_viewport_immediate(
                egui::ViewportId::from_hash_of("gerberkit_drc_rules_viewport"),
                builder,
                |ui, _class| {
                    if ui.ctx().input(|i| i.viewport().close_requested()) {
                        close_requested = true;
                    }
                    render_contents(ui, &mut close_requested);
                },
            );
        }

        if let Some(run_drc) = save_requested {
            match self.commit_save(presets_dir) {
                Ok(()) => {
                    let saved_action = DrcDialogAction::Saved {
                        preset_id: self.draft.preset_id.clone(),
                        deck: Box::new(self.draft.deck.clone()),
                        run_drc,
                    };
                    self.close();
                    return saved_action;
                }
                Err(msg) => {
                    self.status_note = Some((msg, true));
                    return action;
                }
            }
        }

        if close_requested {
            self.close();
            return DrcDialogAction::None;
        }

        action
    }

    /// Persist edits when saving a modified custom preset. Built-ins are never mutated.
    fn commit_save(&mut self, presets_dir: Option<&Path>) -> Result<(), String> {
        if !self.draft.is_builtin
            && self.draft.is_modified()
            && let Some(dir) = presets_dir
            && let Some(existing) = self.current_preset().cloned()
        {
            let mut updated = existing;
            updated.deck = self.draft.deck.clone();
            updated.meta.name = self.draft.preset_name.clone();
            updated.meta.description = self.draft.preset_description.clone();
            save_custom_preset(dir, &updated)
                .map_err(|err| format!("Failed to save preset: {err}"))?;
            self.reload_presets(Some(dir));
        }
        Ok(())
    }

    fn show_preset_bar(
        &mut self,
        ui: &mut egui::Ui,
        presets_dir: Option<&Path>,
        board_specs: Option<&BoardSpecs>,
    ) -> DrcDialogAction {
        let mut action = DrcDialogAction::None;
        let dark = ui.visuals().dark_mode;
        let secondary = secondary_text_color(dark);

        // Row 1: Preset selector + status badge
        ui.horizontal(|ui| {
            ui.label("Preset:");
            let selected_name = self.draft.preset_name.clone();
            let selected_desc = self.draft.preset_description.clone();
            let mut switch_to: Option<usize> = None;
            let combo_resp = egui::ComboBox::from_id_salt("drc_preset_selector")
                .selected_text(selected_name)
                .width(290.0)
                .show_ui(ui, |ui| {
                    for (idx, preset) in self.presets.iter().enumerate() {
                        let is_selected =
                            preset.meta.id.eq_ignore_ascii_case(&self.draft.preset_id);
                        let suffix = if matches!(preset.source, PresetSource::BuiltIn) {
                            " [Built-in]"
                        } else {
                            ""
                        };
                        let label = format!("{}{}", preset.meta.name, suffix);
                        let item_resp = ui.selectable_label(is_selected, label);
                        let item_resp = if preset.meta.description.is_empty() {
                            item_resp
                        } else {
                            item_resp.on_hover_text(&preset.meta.description)
                        };
                        if item_resp.clicked() && !is_selected {
                            switch_to = Some(idx);
                        }
                    }
                });
            if !selected_desc.is_empty() {
                combo_resp.response.on_hover_text(selected_desc);
            }

            if let Some(idx) = switch_to {
                let preset = self.presets[idx].clone();
                self.draft.set_preset(&preset);
                self.clear_inline_prompts();
                self.status_note = None;
            }

            if self.draft.is_builtin {
                status_badge(ui, "Built-in", secondary, dark);
            }
            if self.draft.is_modified() {
                status_badge(ui, "Modified", warning_amber(dark), dark);
            }
        });

        ui.add_space(4.0);

        // Row 2: Preset CRUD + Import/Export + From .gbrjob
        ui.horizontal_wrapped(|ui| {
            let can_write_dir = presets_dir.is_some();
            let is_custom = !self.draft.is_builtin;

            if ui
                .add_enabled(can_write_dir, egui::Button::new("Save As…"))
                .on_disabled_hover_text("Presets directory is unavailable")
                .clicked()
            {
                let was_open = self.save_as_open;
                self.clear_inline_prompts();
                if !was_open {
                    self.save_as_open = true;
                    self.save_as_name = format!("{} Copy", self.draft.preset_name);
                    self.save_as_desc = self.draft.preset_description.clone();
                }
            }

            if ui
                .add_enabled(is_custom && can_write_dir, egui::Button::new("Rename"))
                .on_disabled_hover_text("Built-in presets are read-only")
                .clicked()
            {
                let was_open = self.rename_open;
                self.clear_inline_prompts();
                if !was_open {
                    self.rename_open = true;
                    self.rename_text = self.draft.preset_name.clone();
                }
            }

            let delete_resp = ui
                .add_enabled_ui(is_custom && can_write_dir, |ui| {
                    danger_outline_button(ui, "Delete")
                })
                .inner
                .on_disabled_hover_text("Built-in presets are read-only");
            if is_custom && can_write_dir && delete_resp.clicked() {
                let was_open = self.confirm_delete;
                self.clear_inline_prompts();
                self.confirm_delete = !was_open;
            }

            ui.separator();

            if ui
                .add_enabled(can_write_dir, egui::Button::new("Import…"))
                .on_disabled_hover_text("Presets directory is unavailable")
                .clicked()
                && let Some(dir) = presets_dir
                && let Some(src) = rfd::FileDialog::new()
                    .set_title("Import DRC Preset")
                    .add_filter("DRC Preset", &["toml"])
                    .pick_file()
            {
                match import_preset_file(&src, dir) {
                    Ok(imported) => {
                        self.reload_presets(Some(dir));
                        self.draft.set_preset(&imported);
                        self.clear_inline_prompts();
                        self.status_note =
                            Some((format!("Imported preset '{}'", imported.meta.name), false));
                        action = DrcDialogAction::PresetsChanged;
                    }
                    Err(err) => {
                        self.status_note = Some((format!("Import failed: {err}"), true));
                    }
                }
            }

            if ui.button("Export…").clicked() {
                let suggested = format!("{}.toml", self.draft.preset_id);
                if let Some(dest) = rfd::FileDialog::new()
                    .set_title("Export DRC Preset")
                    .add_filter("DRC Preset", &["toml"])
                    .set_file_name(suggested)
                    .save_file()
                {
                    let meta = DrcPresetMeta {
                        id: self.draft.preset_id.clone(),
                        name: self.draft.preset_name.clone(),
                        description: self.draft.preset_description.clone(),
                        based_on: None,
                        unit: PresetUnit::Mm,
                    };
                    match export_preset_file(&dest, &meta, &self.draft.deck) {
                        Ok(()) => {
                            self.status_note = Some((
                                format!(
                                    "Exported preset to {}",
                                    dest.file_name().and_then(|n| n.to_str()).unwrap_or("file")
                                ),
                                false,
                            ));
                        }
                        Err(err) => {
                            self.status_note = Some((format!("Export failed: {err}"), true));
                        }
                    }
                }
            }

            let has_gbrjob_rules = board_specs.is_some_and(|s| !s.design_rules.is_empty());
            if ui
                .add_enabled(has_gbrjob_rules, egui::Button::new("From .gbrjob"))
                .on_disabled_hover_text("No .gbrjob design rules available for this board")
                .clicked()
                && let Some(specs) = board_specs
            {
                let summary = seed_deck_from_gbrjob(&mut self.draft.deck, specs);
                if summary.is_empty() {
                    self.status_note = Some((
                        "No applicable rule values found in .gbrjob".to_owned(),
                        false,
                    ));
                } else {
                    self.status_note = Some((
                        format!("Seeded from .gbrjob — {}", summary.join("; ")),
                        false,
                    ));
                }
            }
        });

        // Inline prompts (Save As / Rename / Delete confirmation)
        if self.save_as_open {
            ui.add_space(6.0);
            inline_prompt_frame(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label("Name:");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.save_as_name)
                            .desired_width(180.0)
                            .hint_text("My Custom Fab"),
                    );
                    ui.label("Description:");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.save_as_desc)
                            .desired_width(220.0)
                            .hint_text("Optional note"),
                    );
                    let valid = !self.save_as_name.trim().is_empty() && presets_dir.is_some();
                    if ui.add_enabled(valid, egui::Button::new("Create")).clicked()
                        && let Some(dir) = presets_dir
                    {
                        let existing_ids: Vec<&str> =
                            self.presets.iter().map(|p| p.meta.id.as_str()).collect();
                        let new_id = slugify_preset_id(&self.save_as_name, &existing_ids);
                        let new_preset = DrcPreset {
                            source: PresetSource::Custom(dir.join(format!("{new_id}.toml"))),
                            meta: DrcPresetMeta {
                                id: new_id,
                                name: self.save_as_name.trim().to_owned(),
                                description: self.save_as_desc.trim().to_owned(),
                                based_on: Some(self.draft.preset_id.clone()),
                                unit: PresetUnit::Mm,
                            },
                            deck: self.draft.deck.clone(),
                        };
                        match save_custom_preset(dir, &new_preset) {
                            Ok(_) => {
                                self.reload_presets(Some(dir));
                                self.draft.set_preset(&new_preset);
                                self.clear_inline_prompts();
                                self.status_note = Some((
                                    format!("Saved preset '{}'", new_preset.meta.name),
                                    false,
                                ));
                                action = DrcDialogAction::PresetsChanged;
                            }
                            Err(err) => {
                                self.status_note = Some((format!("Save As failed: {err}"), true));
                            }
                        }
                    }
                    if ui.button("Cancel").clicked() {
                        self.clear_inline_prompts();
                    }
                });
            });
        } else if self.rename_open {
            ui.add_space(6.0);
            inline_prompt_frame(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label("New name:");
                    ui.add(egui::TextEdit::singleline(&mut self.rename_text).desired_width(220.0));
                    let valid = !self.rename_text.trim().is_empty() && presets_dir.is_some();
                    if ui.add_enabled(valid, egui::Button::new("Apply")).clicked()
                        && let Some(dir) = presets_dir
                        && let Some(existing) = self.current_preset().cloned()
                    {
                        match rename_custom_preset(dir, &existing, &self.rename_text) {
                            Ok(renamed) => {
                                self.reload_presets(Some(dir));
                                self.draft.preset_name = renamed.meta.name.clone();
                                self.clear_inline_prompts();
                                self.status_note = Some((
                                    format!("Renamed preset to '{}'", renamed.meta.name),
                                    false,
                                ));
                                action = DrcDialogAction::PresetsChanged;
                            }
                            Err(err) => {
                                self.status_note = Some((format!("Rename failed: {err}"), true));
                            }
                        }
                    }
                    if ui.button("Cancel").clicked() {
                        self.clear_inline_prompts();
                    }
                });
            });
        } else if self.confirm_delete {
            ui.add_space(6.0);
            inline_prompt_frame(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(format!(
                        "Delete custom preset '{}' from disk?",
                        self.draft.preset_name
                    ));
                    if danger_outline_button(ui, "Confirm Delete").clicked()
                        && let Some(existing) = self.current_preset().cloned()
                    {
                        match delete_custom_preset(&existing) {
                            Ok(()) => {
                                let deleted_name = existing.meta.name;
                                self.reload_presets(presets_dir);
                                let fallback = self.presets[0].clone();
                                self.draft.set_preset(&fallback);
                                self.clear_inline_prompts();
                                self.status_note =
                                    Some((format!("Deleted preset '{deleted_name}'"), false));
                                action = DrcDialogAction::PresetsChanged;
                            }
                            Err(err) => {
                                self.status_note = Some((format!("Delete failed: {err}"), true));
                            }
                        }
                    }
                    if ui.button("Cancel").clicked() {
                        self.clear_inline_prompts();
                    }
                });
            });
        }

        // Inline status note or discovery warnings
        if let Some((msg, is_error)) = self.status_note.clone() {
            ui.add_space(4.0);
            let color = if is_error {
                error_text_color(dark)
            } else {
                secondary
            };
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(msg).small().color(color));
                if ui.add(egui::Button::new("×").frame(false)).clicked() {
                    self.status_note = None;
                }
            });
        } else if !self.preset_warnings.is_empty() {
            ui.add_space(4.0);
            let first = &self.preset_warnings[0];
            let extra = self.preset_warnings.len().saturating_sub(1);
            let summary = if extra > 0 {
                format!("{first} (+{extra} more)")
            } else {
                first.clone()
            };
            ui.label(
                egui::RichText::new(summary)
                    .small()
                    .color(warning_amber(dark)),
            );
        }

        action
    }
}

fn error_text_color(dark: bool) -> Color32 {
    if dark {
        Color32::from_rgb(245, 115, 115)
    } else {
        Color32::from_rgb(185, 28, 28)
    }
}

fn status_badge(ui: &mut egui::Ui, text: &str, fg: Color32, dark: bool) {
    let fill = if dark {
        Color32::from_rgba_unmultiplied(fg.r(), fg.g(), fg.b(), 28)
    } else {
        Color32::from_rgba_unmultiplied(fg.r(), fg.g(), fg.b(), 20)
    };
    egui::Frame::NONE
        .fill(fill)
        .stroke(Stroke::new(1.0, fg.gamma_multiply(0.55)))
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::symmetric(6, 2))
        .show(ui, |ui| {
            ui.label(egui::RichText::new(text).small().color(fg));
        });
}

fn inline_prompt_frame(ui: &mut egui::Ui, add_contents: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::NONE
        .fill(ui.visuals().faint_bg_color)
        .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
        .corner_radius(CornerRadius::same(5))
        .inner_margin(Margin::symmetric(8, 6))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            add_contents(ui);
        });
}

/// Full-width left-aligned sidebar navigation row with leading icon and optional right-aligned count badge.
fn sidebar_category_row(
    ui: &mut egui::Ui,
    width: f32,
    height: f32,
    icon: Icon,
    label: &str,
    count: Option<(usize, usize)>,
    selected: bool,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, height), Sense::click());
    if ui.is_rect_visible(rect) {
        let visuals = ui.visuals();
        if selected {
            ui.painter().rect_filled(
                rect,
                CornerRadius::same(5),
                visuals.selection.bg_fill.gamma_multiply(0.35),
            );
            let bar = Rect::from_min_size(
                egui::pos2(rect.left() + 2.0, rect.top() + 5.0),
                Vec2::new(3.0, (rect.height() - 10.0).max(4.0)),
            );
            ui.painter()
                .rect_filled(bar, CornerRadius::same(2), visuals.selection.stroke.color);
        } else if response.hovered() {
            ui.painter().rect_filled(
                rect,
                CornerRadius::same(5),
                visuals.widgets.hovered.weak_bg_fill,
            );
        }

        let tint = if selected {
            visuals.strong_text_color()
        } else {
            visuals.text_color()
        };
        let secondary = secondary_text_color(visuals.dark_mode);

        let icon_size = 15.0;
        let icon_rect = Rect::from_center_size(
            egui::pos2(rect.left() + 14.0 + icon_size * 0.5, rect.center().y),
            Vec2::new(icon_size, icon_size),
        );
        icon.image(ui.ctx(), icon_size, tint)
            .paint_at(ui, icon_rect);

        let badge_reserve = if count.is_some() { 34.0 } else { 8.0 };
        let label_galley = egui::WidgetText::from(label).into_galley(
            ui,
            Some(egui::TextWrapMode::Truncate),
            (rect.width() - 40.0 - badge_reserve).max(20.0),
            egui::TextStyle::Button,
        );
        let text_pos = egui::pos2(
            icon_rect.right() + 9.0,
            rect.center().y - label_galley.size().y * 0.5,
        );
        ui.painter().galley(text_pos, label_galley, tint);

        if let Some((enabled, total)) = count {
            let badge_text = format!("{enabled}/{total}");
            let badge_galley = egui::WidgetText::from(badge_text).into_galley(
                ui,
                Some(egui::TextWrapMode::Extend),
                40.0,
                egui::TextStyle::Small,
            );
            let badge_pos = egui::pos2(
                rect.right() - 8.0 - badge_galley.size().x,
                rect.center().y - badge_galley.size().y * 0.5,
            );
            ui.painter().galley(badge_pos, badge_galley, secondary);
        }
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}
