//! In-app Settings dialog backed by [`UserConfig`] (`config.toml`) with buffered Save & Apply / Cancel.

use std::collections::HashMap;

use egui::{Color32, CornerRadius, Key, Margin, Modifiers};

use crate::config::{
    AppearanceConfig, CanvasBackgroundMode, CanvasBgPreset, DefaultDiffPalette, DefaultMaskColor,
    DefaultRenderMode, DefaultSilkscreenColor, DefaultSurfaceFinish, DisplayUnit, FitMode,
    InputDeviceMode, KeybindingsConfig, LayerColorsConfig, PanMode, ThemeMode, UnitsConfig,
    UserConfig, ViewportConfig,
};
use crate::icons::{Icon, sidebar_icon_button};
use crate::viewport::paint_canvas_background;
use crate::widgets::{
    centered_tool_viewport_builder, danger_outline_button, paint_scroll_bottom_fade, primary_button,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum SettingsCategory {
    #[default]
    General,
    Navigation,
    Appearance,
    LayerColors,
    Keybindings,
}

impl SettingsCategory {
    const ALL: [Self; 5] = [
        Self::General,
        Self::Navigation,
        Self::Appearance,
        Self::LayerColors,
        Self::Keybindings,
    ];

    const fn label(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Navigation => "Navigation",
            Self::Appearance => "Appearance",
            Self::LayerColors => "Layer Colors",
            Self::Keybindings => "Keybindings",
        }
    }

    const fn icon(self) -> Icon {
        match self {
            Self::General => Icon::SlidersHorizontal,
            Self::Navigation => Icon::MousePointer2,
            Self::Appearance => Icon::Palette,
            Self::LayerColors => Icon::Layers,
            Self::Keybindings => Icon::Keyboard,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeybindingField {
    FitView,
    FlipView,
    ToggleGrid,
    ToggleRealistic,
    RoamHold,
    RulerToggle,
    RulerCycleMode,
    CycleOverlapNext,
    CycleOverlapPrev,
    CommandPalette,
    Search,
    Cancel,
}

impl KeybindingField {
    const ALL: [Self; 12] = [
        Self::FitView,
        Self::FlipView,
        Self::ToggleGrid,
        Self::ToggleRealistic,
        Self::RoamHold,
        Self::RulerToggle,
        Self::RulerCycleMode,
        Self::CycleOverlapNext,
        Self::CycleOverlapPrev,
        Self::CommandPalette,
        Self::Search,
        Self::Cancel,
    ];

    const fn label(self) -> &'static str {
        match self {
            Self::FitView => "Fit Board to View",
            Self::FlipView => "Flip View (Top / Bottom)",
            Self::ToggleGrid => "Toggle Grid",
            Self::ToggleRealistic => "Toggle Realistic 2D / X-Ray",
            Self::RoamHold => "Hold to Camera Roam",
            Self::RulerToggle => "Toggle Ruler (Point-to-Point)",
            Self::RulerCycleMode => "Cycle Ruler Mode (P2P / Edge Gap)",
            Self::CycleOverlapNext => "Cycle Overlapping Hits (Next)",
            Self::CycleOverlapPrev => "Cycle Overlapping Hits (Prev)",
            Self::CommandPalette => "Command Palette",
            Self::Search => "Find / Jump to...",
            Self::Cancel => "Cancel / Clear Selection",
        }
    }

    fn get(self, kb: &KeybindingsConfig) -> &str {
        match self {
            Self::FitView => &kb.fit_view,
            Self::FlipView => &kb.flip_view,
            Self::ToggleGrid => &kb.toggle_grid,
            Self::ToggleRealistic => &kb.toggle_realistic,
            Self::RoamHold => &kb.roam_hold,
            Self::RulerToggle => &kb.ruler_toggle,
            Self::RulerCycleMode => &kb.ruler_cycle_mode,
            Self::CycleOverlapNext => &kb.cycle_overlap_next,
            Self::CycleOverlapPrev => &kb.cycle_overlap_prev,
            Self::CommandPalette => &kb.command_palette,
            Self::Search => &kb.search,
            Self::Cancel => &kb.cancel,
        }
    }

    fn get_mut(self, kb: &mut KeybindingsConfig) -> &mut String {
        match self {
            Self::FitView => &mut kb.fit_view,
            Self::FlipView => &mut kb.flip_view,
            Self::ToggleGrid => &mut kb.toggle_grid,
            Self::ToggleRealistic => &mut kb.toggle_realistic,
            Self::RoamHold => &mut kb.roam_hold,
            Self::RulerToggle => &mut kb.ruler_toggle,
            Self::RulerCycleMode => &mut kb.ruler_cycle_mode,
            Self::CycleOverlapNext => &mut kb.cycle_overlap_next,
            Self::CycleOverlapPrev => &mut kb.cycle_overlap_prev,
            Self::CommandPalette => &mut kb.command_palette,
            Self::Search => &mut kb.search,
            Self::Cancel => &mut kb.cancel,
        }
    }

    fn default_value(self) -> String {
        let def = KeybindingsConfig::default();
        self.get(&def).to_owned()
    }
}

#[derive(Debug, Default)]
pub struct SettingsDialogState {
    pub open: bool,
    pub category: SettingsCategory,
    capturing_binding: Option<KeybindingField>,
    draft: Option<UserConfig>,
    apply_colors_on_save: bool,
    apply_opacity_on_save: bool,
}

impl SettingsDialogState {
    /// Returns `true` when actively waiting for a keypress to rebind a shortcut.
    pub fn is_capturing_key(&self) -> bool {
        self.open && self.capturing_binding.is_some()
    }

    /// Discard the in-memory draft and close the Settings dialog.
    pub fn cancel_and_close(&mut self) {
        self.open = false;
        self.capturing_binding = None;
        self.draft = None;
        self.apply_colors_on_save = false;
        self.apply_opacity_on_save = false;
    }

    /// Cancel an active key capture, or cancel & close the settings dialog. Returns `true` if handled.
    pub fn handle_escape(&mut self) -> bool {
        if !self.open {
            return false;
        }
        if self.capturing_binding.is_some() {
            self.capturing_binding = None;
        } else {
            self.cancel_and_close();
        }
        true
    }
}

#[derive(Debug, Default)]
pub struct SettingsDialogOutcome {
    pub saved: bool,
    pub theme_changed: Option<ThemeMode>,
    pub apply_layer_colors_to_board: bool,
    pub apply_opacity_to_board: bool,
    pub realistic_defaults_changed: bool,
    pub diff_defaults_changed: bool,
    pub open_config_file: bool,
}

/// Format an `egui::Key` + modifiers into canonical `config.toml` binding syntax
/// (compatible with `Key::from_name` in `shortcut_pressed`).
pub fn format_keybinding(key: Key, modifiers: Modifiers) -> String {
    let mut parts: Vec<&str> = Vec::with_capacity(4);
    if modifiers.command || modifiers.ctrl {
        parts.push("Ctrl");
    }
    if modifiers.shift {
        parts.push("Shift");
    }
    if modifiers.alt {
        parts.push("Alt");
    }
    parts.push(key.name());
    parts.join("+")
}

fn normalize_binding_key(binding: &str) -> String {
    binding
        .split('+')
        .map(|s| s.trim().to_ascii_lowercase())
        .collect::<Vec<_>>()
        .join("+")
}

/// Render the centered Settings window with buffered draft editing and Save & Apply / Cancel.
pub fn show_settings_dialog(
    ctx: &egui::Context,
    state: &mut SettingsDialogState,
    config: &mut UserConfig,
    has_board: bool,
) -> SettingsDialogOutcome {
    let mut outcome = SettingsDialogOutcome::default();
    if !state.open {
        state.draft = None;
        state.capturing_binding = None;
        state.apply_colors_on_save = false;
        state.apply_opacity_on_save = false;
        return outcome;
    }

    let draft = state.draft.get_or_insert_with(|| config.clone());

    // Handle active keybinding capture before rendering widgets
    if let Some(field) = state.capturing_binding {
        let captured: Option<Option<String>> = ctx.input(|i| {
            for ev in &i.events {
                if let egui::Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } = ev
                {
                    if *key == Key::Escape && modifiers.is_none() {
                        return Some(None); // cancel capture
                    }
                    return Some(Some(format_keybinding(*key, *modifiers)));
                }
            }
            None
        });
        if let Some(result) = captured {
            if let Some(binding) = result {
                *field.get_mut(&mut draft.keybindings) = binding;
            }
            state.capturing_binding = None;
        }
    }

    let mut open = state.open;
    let mut save_clicked = false;
    let mut cancel_clicked = false;

    let mut render_panels = |ui: &mut egui::Ui| {
        // Handle Escape inside the Settings child viewport as well
        if state.capturing_binding.is_none()
            && !ui.ctx().egui_wants_keyboard_input()
            && ui.ctx().input(|i| i.key_pressed(Key::Escape))
        {
            cancel_clicked = true;
        }

        // Pinned bottom footer
        egui::Panel::bottom("settings_footer")
            .frame(egui::Frame::side_top_panel(ui.style()).inner_margin(Margin::symmetric(12, 8)))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let hover_path = UserConfig::config_path()
                        .map(|p| p.display().to_string())
                        .unwrap_or_else(|| "config.toml".to_owned());
                    if ui
                        .button("Open config.toml")
                        .on_hover_text(hover_path)
                        .clicked()
                    {
                        outcome.open_config_file = true;
                    }
                    if ui.button("Reset Section").clicked() {
                        match state.category {
                            SettingsCategory::General => {
                                draft.show_welcome_on_startup = true;
                                draft.units = UnitsConfig::default();
                                draft.viewport.magnetic_snap =
                                    ViewportConfig::default().magnetic_snap;
                                draft.viewport.snap_radius_px =
                                    ViewportConfig::default().snap_radius_px;
                            }
                            SettingsCategory::Navigation => {
                                let snap = draft.viewport.magnetic_snap;
                                let radius = draft.viewport.snap_radius_px;
                                draft.viewport = ViewportConfig::default();
                                draft.viewport.magnetic_snap = snap;
                                draft.viewport.snap_radius_px = radius;
                            }
                            SettingsCategory::Appearance => {
                                draft.appearance = AppearanceConfig::default();
                            }
                            SettingsCategory::LayerColors => {
                                draft.layer_colors = LayerColorsConfig::default();
                            }
                            SettingsCategory::Keybindings => {
                                draft.keybindings = KeybindingsConfig::default();
                                state.capturing_binding = None;
                            }
                        }
                    }
                    ui.separator();
                    if danger_outline_button(ui, "Reset All").clicked() {
                        let recent = draft.recent_imports.clone();
                        *draft = UserConfig::default();
                        draft.recent_imports = recent;
                        state.capturing_binding = None;
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if primary_button(ui, "Save & Apply").clicked() {
                            save_clicked = true;
                        }
                        if ui.button("Cancel").clicked() {
                            cancel_clicked = true;
                        }
                    });
                });
            });

        // Full-height left category sidebar with true left-aligned peer rows
        egui::Panel::left("settings_sidebar")
            .resizable(false)
            .exact_size(172.0)
            .frame(
                egui::Frame::side_top_panel(ui.style())
                    .fill(ui.visuals().faint_bg_color)
                    .inner_margin(Margin::symmetric(8, 10)),
            )
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 3.0;
                let row_w = ui.available_width();
                for cat in SettingsCategory::ALL {
                    let selected = state.category == cat;
                    if sidebar_icon_button(ui, row_w, 30.0, cat.icon(), cat.label(), selected)
                        .clicked()
                    {
                        state.category = cat;
                        state.capturing_binding = None;
                    }
                }
            });

        // Full-height scrollable right content pane
        egui::CentralPanel::default()
            .frame(egui::Frame::central_panel(ui.style()).inner_margin(Margin::symmetric(16, 12)))
            .show(ui, |ui| {
                let panel_bg = ui.visuals().panel_fill;
                let scroll_out = egui::ScrollArea::vertical()
                    .id_salt(("settings_content_scroll", state.category))
                    .scroll_bar_visibility(
                        egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded,
                    )
                    .auto_shrink([false, false])
                    .show(ui, |ui| match state.category {
                        SettingsCategory::General => {
                            show_general_tab(
                                ui,
                                &mut draft.show_welcome_on_startup,
                                &mut draft.units,
                                &mut draft.viewport,
                            );
                        }
                        SettingsCategory::Navigation => {
                            show_navigation_tab(ui, &mut draft.viewport);
                        }
                        SettingsCategory::Appearance => {
                            show_appearance_tab(
                                ui,
                                &mut draft.appearance,
                                has_board,
                                &mut state.apply_opacity_on_save,
                            );
                        }
                        SettingsCategory::LayerColors => {
                            show_layer_colors_tab(
                                ui,
                                &mut draft.layer_colors,
                                has_board,
                                &mut state.apply_colors_on_save,
                            );
                        }
                        SettingsCategory::Keybindings => {
                            show_keybindings_tab(
                                ui,
                                &mut draft.keybindings,
                                &mut state.capturing_binding,
                            );
                        }
                    });
                paint_scroll_bottom_fade(ui, &scroll_out, panel_bg);
            });
    };

    let builder =
        centered_tool_viewport_builder(ctx, "Settings", [760.0, 660.0], Some([600.0, 420.0]), true);

    ctx.show_viewport_immediate(
        egui::ViewportId::from_hash_of("gerberkit_settings_viewport"),
        builder,
        |ui, _class| {
            if ui.ctx().input(|i| i.viewport().close_requested()) {
                open = false;
            }
            render_panels(ui);
        },
    );

    if save_clicked {
        if let Some(mut committed) = state.draft.take() {
            let prev_theme = config.appearance.theme;
            let realistic_changed = committed.appearance.realistic_mask
                != config.appearance.realistic_mask
                || committed.appearance.realistic_finish != config.appearance.realistic_finish
                || committed.appearance.realistic_silkscreen
                    != config.appearance.realistic_silkscreen;
            let diff_changed = committed.appearance.diff_palette != config.appearance.diff_palette
                || (committed.appearance.diff_unchanged_opacity
                    - config.appearance.diff_unchanged_opacity)
                    .abs()
                    > 1e-4;
            committed.recent_imports = config.recent_imports.clone();
            if committed.appearance.theme != prev_theme {
                outcome.theme_changed = Some(committed.appearance.theme);
            }
            *config = committed;
            outcome.saved = true;
            outcome.apply_layer_colors_to_board = has_board && state.apply_colors_on_save;
            outcome.apply_opacity_to_board = has_board && state.apply_opacity_on_save;
            outcome.realistic_defaults_changed = realistic_changed;
            outcome.diff_defaults_changed = diff_changed;
        }
        state.cancel_and_close();
    } else if cancel_clicked || !open {
        state.cancel_and_close();
    }

    outcome
}

fn settings_card(ui: &mut egui::Ui, title: &str, add_contents: impl FnOnce(&mut egui::Ui)) {
    ui.add_space(6.0);
    egui::Frame::NONE
        .fill(ui.visuals().faint_bg_color)
        .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.strong(title);
            ui.add_space(6.0);
            add_contents(ui);
        });
}

fn show_general_tab(
    ui: &mut egui::Ui,
    show_welcome_on_startup: &mut bool,
    units: &mut UnitsConfig,
    vp: &mut ViewportConfig,
) {
    ui.heading("General");

    settings_card(ui, "Startup", |ui| {
        ui.checkbox(
            show_welcome_on_startup,
            "Show Welcome & Disclaimer screen on startup",
        );
    });

    settings_card(ui, "Units & Precision", |ui| {
        egui::Grid::new("settings_units_grid")
            .num_columns(2)
            .min_col_width(150.0)
            .spacing([16.0, 8.0])
            .show(ui, |ui| {
                ui.label("Primary Unit:");
                ui.horizontal(|ui| {
                    ui.radio_value(&mut units.primary, DisplayUnit::Mm, "Millimeters (mm)");
                    ui.radio_value(&mut units.primary, DisplayUnit::Mil, "Mils (mil)");
                    ui.radio_value(&mut units.primary, DisplayUnit::Inch, "Inches (in)");
                });
                ui.end_row();

                ui.label("Millimeter Decimals:");
                ui.add(egui::DragValue::new(&mut units.mm_decimals).range(1..=6));
                ui.end_row();

                ui.label("Mil Decimals:");
                ui.add(egui::DragValue::new(&mut units.mil_decimals).range(0..=4));
                ui.end_row();

                ui.label("Inch Decimals:");
                ui.add(egui::DragValue::new(&mut units.inch_decimals).range(1..=6));
                ui.end_row();
            });
    });

    settings_card(ui, "Measurement & Snapping", |ui| {
        egui::Grid::new("settings_snap_grid")
            .num_columns(2)
            .min_col_width(150.0)
            .spacing([16.0, 8.0])
            .show(ui, |ui| {
                ui.label("Magnetic Snap:");
                ui.checkbox(
                    &mut vp.magnetic_snap,
                    "Snap Point-to-Point ruler to pads, drills, and trace endpoints",
                );
                ui.end_row();

                ui.label("Snap Radius:");
                ui.add_enabled(
                    vp.magnetic_snap,
                    egui::Slider::new(&mut vp.snap_radius_px, 4.0..=32.0)
                        .fixed_decimals(0)
                        .suffix(" px"),
                );
                ui.end_row();
            });
    });
}

fn show_navigation_tab(ui: &mut egui::Ui, vp: &mut ViewportConfig) {
    ui.heading("Navigation");

    settings_card(ui, "Input Device & Trackpad", |ui| {
        ui.radio_value(
            &mut vp.input_device,
            InputDeviceMode::Mouse,
            "Mouse (Default)",
        );
        ui.indent("input_mouse_desc", |ui| {
            ui.weak(
                "Scroll wheel zooms at cursor; middle mouse button pans. Pinch or Ctrl+Scroll also zooms at cursor.",
            );
        });
        ui.add_space(4.0);

        ui.radio_value(&mut vp.input_device, InputDeviceMode::Trackpad, "Trackpad");
        ui.indent("input_trackpad_desc", |ui| {
            ui.weak(
                "Two-finger scroll pans smoothly in 2D; two-finger pinch or Ctrl+Scroll zooms at cursor.",
            );
        });
        ui.add_space(6.0);

        ui.checkbox(
            &mut vp.right_drag_pan,
            "Right-drag to pan canvas (short right-click remains free for context menus)",
        );
        ui.weak(
            "Tip: Hold Space (configurable in Keybindings) over the canvas for Camera Roam without a middle button, or use Arrow keys (Shift+Arrow for fast pan).",
        );
    });

    settings_card(ui, "Middle-Button Pan Mode", |ui| {
        ui.radio_value(
            &mut vp.pan_mode,
            PanMode::CameraRoam,
            "Camera Roam (Default)",
        );
        ui.indent("roam_desc", |ui| {
            ui.weak(
                "Hold middle button to hide & lock cursor. Moving up moves the view up without hitting screen edges; releasing restores the cursor to where you pressed.",
            );
        });
        ui.add_space(4.0);

        ui.radio_value(&mut vp.pan_mode, PanMode::CanvasDrag, "Canvas Drag");
        ui.indent("drag_desc", |ui| {
            ui.weak(
                "Hold middle button to grab and drag the board directly at 1:1 while keeping the cursor visible.",
            );
        });
    });

    settings_card(ui, "Sensitivity & Viewport Defaults", |ui| {
        egui::Grid::new("settings_nav_grid")
            .num_columns(2)
            .min_col_width(150.0)
            .spacing([16.0, 8.0])
            .show(ui, |ui| {
                ui.label("Roam Sensitivity:");
                ui.add(
                    egui::Slider::new(&mut vp.roam_sensitivity, 0.5..=10.0)
                        .fixed_decimals(2)
                        .suffix("×"),
                )
                .on_hover_text(
                    "Applies to Middle-Button Camera Roam and Hold-Key Camera Roam (Canvas Drag and Right-Drag always move 1:1).",
                );
                ui.end_row();

                ui.label("Zoom Sensitivity:");
                ui.add(egui::Slider::new(&mut vp.zoom_sensitivity, 1.02..=2.0).fixed_decimals(2));
                ui.end_row();

                ui.label("Scroll Wheel:");
                ui.checkbox(&mut vp.invert_scroll_zoom, "Invert scroll zoom direction");
                ui.end_row();

                ui.label("Grid:");
                ui.checkbox(&mut vp.show_grid, "Show CAD grid by default");
                ui.end_row();

                ui.label("Fit View (F):");
                ui.horizontal(|ui| {
                    ui.radio_value(&mut vp.fit_mode, FitMode::VisibleLayers, "Visible layers");
                    ui.radio_value(&mut vp.fit_mode, FitMode::AllLayers, "All layers");
                });
                ui.end_row();
            });
    });
}

fn show_appearance_tab(
    ui: &mut egui::Ui,
    app: &mut AppearanceConfig,
    has_board: bool,
    apply_opacity_on_save: &mut bool,
) {
    ui.heading("Appearance");

    settings_card(ui, "Theme & Canvas", |ui| {
        egui::Grid::new("settings_appearance_canvas_grid")
            .num_columns(2)
            .min_col_width(150.0)
            .spacing([16.0, 8.0])
            .show(ui, |ui| {
                ui.label("Theme:");
                ui.horizontal(|ui| {
                    for (mode, label) in [
                        (ThemeMode::Dark, "Dark"),
                        (ThemeMode::Light, "Light"),
                        (ThemeMode::System, "System"),
                    ] {
                        ui.radio_value(&mut app.theme, mode, label);
                    }
                });
                ui.end_row();

                ui.label("Canvas Background:");
                ui.horizontal(|ui| {
                    ui.radio_value(
                        &mut app.canvas_bg_preset,
                        CanvasBgPreset::AutoTheme,
                        "Auto (follow theme)",
                    );
                    ui.radio_value(&mut app.canvas_bg_preset, CanvasBgPreset::Custom, "Custom");
                });
                ui.end_row();

                if app.canvas_bg_preset == CanvasBgPreset::Custom {
                    ui.label("Custom Style:");
                    ui.horizontal(|ui| {
                        ui.radio_value(
                            &mut app.canvas_bg_mode,
                            CanvasBackgroundMode::VerticalGradient,
                            "Vertical Gradient",
                        );
                        ui.radio_value(
                            &mut app.canvas_bg_mode,
                            CanvasBackgroundMode::Solid,
                            "Solid",
                        );
                    });
                    ui.end_row();

                    match app.canvas_bg_mode {
                        CanvasBackgroundMode::VerticalGradient => {
                            ui.label("Gradient Colors:");
                            ui.horizontal(|ui| {
                                ui.label("Top");
                                ui.color_edit_button_srgb(&mut app.canvas_bg_top);
                                ui.add_space(8.0);
                                ui.label("Bottom");
                                ui.color_edit_button_srgb(&mut app.canvas_bg_bottom);
                            });
                            ui.end_row();
                        }
                        CanvasBackgroundMode::Solid => {
                            ui.label("Background Color:");
                            ui.color_edit_button_srgb(&mut app.canvas_bg_solid);
                            ui.end_row();
                        }
                    }
                }

                ui.label("Preview:");
                let (preview_rect, _) =
                    ui.allocate_exact_size(egui::vec2(180.0, 40.0), egui::Sense::hover());
                let preview_dark = match app.theme {
                    ThemeMode::Dark => true,
                    ThemeMode::Light => false,
                    ThemeMode::System => ui.visuals().dark_mode,
                };
                paint_canvas_background(ui.painter(), preview_rect, app, preview_dark);
                ui.painter().rect_stroke(
                    preview_rect,
                    2.0,
                    ui.visuals().widgets.noninteractive.bg_stroke,
                    egui::StrokeKind::Inside,
                );
                ui.end_row();
            });
    });

    settings_card(ui, "Render Mode & CAM Opacity", |ui| {
        egui::Grid::new("settings_appearance_render_grid")
            .num_columns(2)
            .min_col_width(150.0)
            .spacing([16.0, 8.0])
            .show(ui, |ui| {
                ui.label("Default Render Mode:");
                ui.horizontal(|ui| {
                    ui.radio_value(
                        &mut app.default_render_mode,
                        DefaultRenderMode::CamXRay,
                        "CAM X-Ray",
                    );
                    ui.radio_value(
                        &mut app.default_render_mode,
                        DefaultRenderMode::Realistic2D,
                        "Realistic 2D PCB",
                    );
                });
                ui.end_row();

                ui.label("Default Layer Opacity:");
                ui.vertical(|ui| {
                    let mut pct = (app.default_layer_opacity * 100.0).round() as u32;
                    if ui
                        .add(egui::Slider::new(&mut pct, 5..=100).suffix("%"))
                        .changed()
                    {
                        app.default_layer_opacity = (pct as f32) / 100.0;
                    }
                    ui.add_enabled(
                        has_board,
                        egui::Checkbox::new(
                            apply_opacity_on_save,
                            "Apply opacity to currently loaded board on Save",
                        ),
                    );
                });
                ui.end_row();
            });
    });

    settings_card(ui, "Realistic 2D PCB Defaults", |ui| {
        egui::Grid::new("settings_realistic_defaults_grid")
            .num_columns(2)
            .min_col_width(150.0)
            .spacing([16.0, 8.0])
            .show(ui, |ui| {
                ui.label("Solder Mask:");
                egui::ComboBox::from_id_salt("settings_realistic_mask")
                    .selected_text(app.realistic_mask.label())
                    .width(180.0)
                    .show_ui(ui, |ui| {
                        for &c in DefaultMaskColor::ALL {
                            ui.selectable_value(&mut app.realistic_mask, c, c.label());
                        }
                    });
                ui.end_row();

                ui.label("Surface Finish:");
                egui::ComboBox::from_id_salt("settings_realistic_finish")
                    .selected_text(app.realistic_finish.label())
                    .width(180.0)
                    .show_ui(ui, |ui| {
                        for &f in DefaultSurfaceFinish::ALL {
                            ui.selectable_value(&mut app.realistic_finish, f, f.label());
                        }
                    });
                ui.end_row();

                ui.label("Silkscreen Ink:");
                egui::ComboBox::from_id_salt("settings_realistic_silk")
                    .selected_text(app.realistic_silkscreen.label())
                    .width(180.0)
                    .show_ui(ui, |ui| {
                        for &s in DefaultSilkscreenColor::ALL {
                            ui.selectable_value(&mut app.realistic_silkscreen, s, s.label());
                        }
                    });
                ui.end_row();
            });
    });

    settings_card(ui, "Revision Diff Defaults", |ui| {
        egui::Grid::new("settings_diff_defaults_grid")
            .num_columns(2)
            .min_col_width(150.0)
            .spacing([16.0, 8.0])
            .show(ui, |ui| {
                ui.label("Diff Color Palette:");
                ui.horizontal(|ui| {
                    for &p in DefaultDiffPalette::ALL {
                        ui.radio_value(&mut app.diff_palette, p, p.label());
                    }
                });
                ui.end_row();

                ui.label("Unchanged Opacity:");
                let mut pct = (app.diff_unchanged_opacity * 100.0).round() as u32;
                if ui
                    .add(egui::Slider::new(&mut pct, 5..=85).suffix("%"))
                    .changed()
                {
                    app.diff_unchanged_opacity = (pct as f32) / 100.0;
                }
                ui.end_row();
            });
    });
}

fn show_layer_colors_tab(
    ui: &mut egui::Ui,
    colors: &mut LayerColorsConfig,
    has_board: bool,
    apply_colors_on_save: &mut bool,
) {
    ui.heading("Layer Colors");

    settings_card(ui, "Default CAM X-Ray Palette", |ui| {
        ui.weak("Used as initial colors when importing new boards.");
        ui.add_enabled(
            has_board,
            egui::Checkbox::new(
                apply_colors_on_save,
                "Apply palette to currently loaded board on Save",
            ),
        );
        ui.add_space(6.0);

        let color_row = |ui: &mut egui::Ui, label: &str, rgb: &mut [u8; 3]| {
            ui.label(label);
            ui.color_edit_button_srgb(rgb);
            ui.end_row();
        };

        egui::Grid::new("settings_layer_colors_grid")
            .num_columns(2)
            .spacing([20.0, 6.0])
            .striped(true)
            .show(ui, |ui| {
                color_row(ui, "Top Copper", &mut colors.copper_top);
                color_row(ui, "Bottom Copper", &mut colors.copper_bottom);
                for idx in 0..colors.copper_inner.len() {
                    color_row(
                        ui,
                        &format!("Inner Copper {}", idx + 1),
                        &mut colors.copper_inner[idx],
                    );
                }
                color_row(ui, "Top Solder Mask", &mut colors.solder_mask_top);
                color_row(ui, "Bottom Solder Mask", &mut colors.solder_mask_bottom);
                color_row(ui, "Top Silkscreen", &mut colors.silkscreen_top);
                color_row(ui, "Bottom Silkscreen", &mut colors.silkscreen_bottom);
                color_row(ui, "Top Paste", &mut colors.paste_top);
                color_row(ui, "Bottom Paste", &mut colors.paste_bottom);
                color_row(ui, "Board Outline", &mut colors.outline);
                color_row(ui, "Plated Drills (PTH)", &mut colors.drill_plated);
                color_row(ui, "Non-Plated Drills (NPTH)", &mut colors.drill_non_plated);
                color_row(ui, "Component / Assembly", &mut colors.component);
                color_row(ui, "V-Score", &mut colors.v_score);
                color_row(ui, "Drawing / Mechanical", &mut colors.drawing);
                color_row(ui, "Unknown Layer", &mut colors.unknown);
            });
    });
}

fn show_keybindings_tab(
    ui: &mut egui::Ui,
    kb: &mut KeybindingsConfig,
    capturing: &mut Option<KeybindingField>,
) {
    ui.heading("Keybindings");

    settings_card(ui, "Customizable Shortcuts", |ui| {
        ui.weak("Click any binding and press a key combination to rebind. Press Escape to cancel.");
        ui.add_space(6.0);

        // Count normalized bindings to flag conflicts
        let mut counts: HashMap<String, usize> = HashMap::new();
        for field in KeybindingField::ALL {
            let norm = normalize_binding_key(field.get(kb));
            if !norm.is_empty() {
                *counts.entry(norm).or_insert(0) += 1;
            }
        }

        egui::Grid::new("settings_keybindings_grid")
            .num_columns(3)
            .spacing([16.0, 6.0])
            .striped(true)
            .show(ui, |ui| {
                for field in KeybindingField::ALL {
                    let is_capturing = *capturing == Some(field);
                    let current = field.get(kb).to_owned();
                    let default_val = field.default_value();
                    let is_conflict = counts
                        .get(&normalize_binding_key(&current))
                        .copied()
                        .unwrap_or(0)
                        > 1;

                    ui.label(field.label());

                    let btn_text = if is_capturing {
                        "Press key... (Esc)".to_owned()
                    } else {
                        current.clone()
                    };
                    if ui
                        .add_sized(
                            [140.0, 22.0],
                            egui::Button::selectable(
                                is_capturing,
                                egui::RichText::new(btn_text).monospace(),
                            ),
                        )
                        .clicked()
                    {
                        *capturing = if is_capturing { None } else { Some(field) };
                    }

                    ui.horizontal(|ui| {
                        if current != default_val
                            && ui
                                .small_button("Reset")
                                .on_hover_text(format!("Reset to {default_val}"))
                                .clicked()
                        {
                            *field.get_mut(kb) = default_val;
                        }
                        if is_conflict {
                            ui.colored_label(Color32::from_rgb(255, 195, 70), "Conflict");
                        }
                    });

                    ui.end_row();
                }
            });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_keybinding_roundtrips_with_egui_key_from_name() {
        let s = format_keybinding(Key::M, Modifiers::SHIFT);
        assert_eq!(s, "Shift+M");
        assert_eq!(Key::from_name("M"), Some(Key::M));

        let s2 = format_keybinding(Key::K, Modifiers::COMMAND);
        assert_eq!(s2, "Ctrl+K");
        assert_eq!(Key::from_name("K"), Some(Key::K));

        let s3 = format_keybinding(Key::F, Modifiers::NONE);
        assert_eq!(s3, "F");
        assert_eq!(Key::from_name("F"), Some(Key::F));
    }
}
