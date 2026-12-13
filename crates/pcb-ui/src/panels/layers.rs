//! Layers panel: quick visibility presets, solo mode, color swatches, polarity/NC format badges, and reordering.

use std::collections::HashSet;

use egui::{Color32, CornerRadius, Margin, RichText};
use pcb_ir::{
    Board, CopperSide, DrawingKind, DrillLayerKind, FilePolarity, FormatOrigin, Layer,
    LayerDisplay, LayerId, LayerRole, Side,
};

use crate::config::UnitsConfig;
use crate::icons::{Icon, icon_text_button, tinted_icon_button};
use crate::import_dialog::role_short_label;
use crate::panels::format_transform_tooltip;

/// Logical PCB stackup group for the collapsible Layers panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LayerGroup {
    DrillsProfile,
    TopSide,
    Copper,
    BottomSide,
    Documentation,
}

impl LayerGroup {
    pub const fn from_role(role: LayerRole) -> Self {
        match role {
            LayerRole::Drill { .. }
            | LayerRole::Outline { .. }
            | LayerRole::Cutout
            | LayerRole::VScore { .. } => Self::DrillsProfile,
            LayerRole::Component {
                side: Side::Top, ..
            }
            | LayerRole::Silkscreen {
                side: Side::Top, ..
            }
            | LayerRole::Paste { side: Side::Top }
            | LayerRole::SolderMask {
                side: Side::Top, ..
            } => Self::TopSide,
            LayerRole::Copper { .. } => Self::Copper,
            LayerRole::SolderMask {
                side: Side::Bottom, ..
            }
            | LayerRole::Paste { side: Side::Bottom }
            | LayerRole::Silkscreen {
                side: Side::Bottom, ..
            }
            | LayerRole::Component {
                side: Side::Bottom, ..
            } => Self::BottomSide,
            LayerRole::Drawing(_) | LayerRole::KeepOut | LayerRole::Unknown => Self::Documentation,
        }
    }

    pub const fn title(self) -> &'static str {
        match self {
            Self::DrillsProfile => "DRILLS & PROFILE",
            Self::TopSide => "TOP SIDE",
            Self::Copper => "COPPER",
            Self::BottomSide => "BOTTOM SIDE",
            Self::Documentation => "DOCUMENTATION",
        }
    }
}

/// Actions emitted by the pure-view Layers panel back to `GerberKitApp`.
#[derive(Debug)]
pub enum LayerPanelAction {
    Solo(usize),
    Preset(LayerPreset),
    OpenStackupEditor,
    Transform(usize),
    ToggleInvert(usize),
    Reload(usize),
    Unload(usize),
    SetActive(usize),
    DisplayChanged,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayerPreset {
    Top,
    Bottom,
    Copper,
    Drills,
    All,
    Off,
}

/// Draw the pure-view collapsible Layers panel with quick presets, solo, color swatch,
/// `NEG` / `Film` badges, `Edit Stackup…` shortcut, and click-to-expand read-only details.
#[allow(clippy::too_many_arguments)]
pub fn show_layers_panel(
    ui: &mut egui::Ui,
    board: &Board,
    layer_displays: &mut [LayerDisplay],
    expanded_layers: &mut Vec<bool>,
    collapsed_groups: &mut HashSet<LayerGroup>,
    solo_layer: Option<usize>,
    component_refdes_visible: &mut HashSet<LayerId>,
    units: &UnitsConfig,
) -> Vec<LayerPanelAction> {
    let mut actions = Vec::new();
    expanded_layers.resize(board.layers.len(), false);

    ui.horizontal(|ui| {
        ui.strong("Layers");
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if icon_text_button(ui, Icon::SlidersHorizontal, 12.0, "Edit Stackup...", false)
                .on_hover_text("Edit stackup order, layer roles, polarity & formats (Ctrl+Shift+I)")
                .clicked()
            {
                actions.push(LayerPanelAction::OpenStackupEditor);
            }
        });
    });
    ui.horizontal_wrapped(|ui| {
        for (label, preset) in [
            ("Top", LayerPreset::Top),
            ("Bot", LayerPreset::Bottom),
            ("Copper", LayerPreset::Copper),
            ("Drills", LayerPreset::Drills),
            ("All", LayerPreset::All),
            ("Off", LayerPreset::Off),
        ] {
            let enabled = layer_preset_available(board, layer_displays, preset);
            if ui
                .add_enabled(enabled, egui::Button::new(label).small())
                .clicked()
            {
                actions.push(LayerPanelAction::Preset(preset));
            }
        }
    });
    ui.separator();

    let layer_count = board.layers.len();
    // Partition layers into contiguous runs of logical groups preserving exact stackup order
    // (Top PnP stays at the top in TOP SIDE, Bottom PnP stays at the bottom in BOTTOM SIDE).
    let mut runs: Vec<(LayerGroup, usize, usize)> = Vec::new();
    let mut run_start = 0usize;
    while run_start < layer_count {
        let g = LayerGroup::from_role(board.layers[run_start].role);
        let mut run_end = run_start + 1;
        while run_end < layer_count && LayerGroup::from_role(board.layers[run_end].role) == g {
            run_end += 1;
        }
        runs.push((g, run_start, run_end));
        run_start = run_end;
    }

    egui::ScrollArea::vertical()
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
        .show(ui, |ui| {
            for (run_idx, (group, start, end)) in runs.into_iter().enumerate() {
                if run_idx > 0 {
                    ui.add_space(6.0);
                }
                let is_collapsed = collapsed_groups.contains(&group);
                let any_visible = layer_displays[start..end].iter().any(|d| d.visible);
                let count_in_run = end - start;

                // Uppercase collapsible group header with group visibility eye toggle
                ui.horizontal(|ui| {
                    let g_chev = if is_collapsed {
                        Icon::ChevronRight
                    } else {
                        Icon::ChevronDown
                    };
                    let header_col = ui.visuals().text_color().gamma_multiply(0.82);
                    let mut toggle_collapse =
                        tinted_icon_button(ui, g_chev, 12.0, header_col, false)
                            .on_hover_text(if is_collapsed {
                                "Expand group"
                            } else {
                                "Collapse group"
                            })
                            .clicked();
                    let title_resp = ui
                        .add(
                            egui::Label::new(
                                RichText::new(format!("{} ({count_in_run})", group.title()))
                                    .size(11.0)
                                    .strong()
                                    .color(header_col),
                            )
                            .sense(egui::Sense::click()),
                        )
                        .on_hover_text("Toggle group collapse");
                    if title_resp.clicked() {
                        toggle_collapse = true;
                    }
                    if toggle_collapse {
                        if is_collapsed {
                            collapsed_groups.remove(&group);
                        } else {
                            collapsed_groups.insert(group);
                        }
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let (g_eye, g_tint) = if any_visible {
                            (Icon::Eye, header_col)
                        } else {
                            (
                                Icon::EyeOff,
                                ui.visuals().weak_text_color().gamma_multiply(0.8),
                            )
                        };
                        if tinted_icon_button(ui, g_eye, 13.0, g_tint, false)
                            .on_hover_text(if any_visible {
                                "Hide all layers in group"
                            } else {
                                "Show all layers in group"
                            })
                            .clicked()
                        {
                            let target = !any_visible;
                            for disp in &mut layer_displays[start..end] {
                                disp.visible = target;
                            }
                        }
                    });
                });

                if is_collapsed {
                    continue;
                }

                for idx in start..end {
                    let layer = &board.layers[idx];
                    let disp = &mut layer_displays[idx];
                    let is_solo = solo_layer == Some(idx);
                    let is_neg_copper = matches!(layer.role, LayerRole::Copper { .. })
                        && layer.file_polarity == FilePolarity::Negative;
                    let is_neg_mask = matches!(layer.role, LayerRole::SolderMask { .. })
                        && layer.file_polarity == FilePolarity::Negative;

                    ui.horizontal(|ui| {
                        // Disclosure chevron icon
                        let chev_icon = if expanded_layers[idx] {
                            Icon::ChevronDown
                        } else {
                            Icon::ChevronRight
                        };
                        if tinted_icon_button(
                            ui,
                            chev_icon,
                            13.0,
                            ui.visuals().weak_text_color(),
                            false,
                        )
                        .on_hover_text("Expand layer details")
                        .clicked()
                        {
                            expanded_layers[idx] = !expanded_layers[idx];
                        }

                        // Visibility eye toggle (for Component/PnP layers, toggles origin markers)
                        let is_component = matches!(layer.role, LayerRole::Component { .. });
                        let (vis_icon, vis_tint) = if disp.visible {
                            (Icon::Eye, ui.visuals().text_color())
                        } else {
                            (
                                Icon::EyeOff,
                                ui.visuals().weak_text_color().gamma_multiply(0.85),
                            )
                        };
                        let eye_tip = match (is_component, disp.visible) {
                            (true, true) => "Hide origin markers",
                            (true, false) => "Show origin markers",
                            (false, true) => "Hide layer",
                            (false, false) => "Show layer",
                        };
                        if tinted_icon_button(ui, vis_icon, 14.0, vis_tint, false)
                            .on_hover_text(eye_tip)
                            .clicked()
                        {
                            disp.visible = !disp.visible;
                            actions.push(LayerPanelAction::DisplayChanged);
                        }

                        // Calmer Solo toggle ('S' button or Alt+Click on row)
                        let solo_text = if is_solo {
                            RichText::new("S")
                                .size(11.0)
                                .strong()
                                .color(ui.visuals().selection.stroke.color)
                        } else {
                            RichText::new("S")
                                .size(11.0)
                                .color(ui.visuals().weak_text_color())
                        };
                        let solo_btn = ui
                            .add_enabled(
                                layer_count > 1 || is_solo,
                                egui::Button::selectable(is_solo, solo_text),
                            )
                            .on_hover_text("Solo layer (Alt+Click)");
                        if solo_btn.clicked() {
                            actions.push(LayerPanelAction::Solo(idx));
                        }

                        // Square 14x14 color picker swatch
                        let base_hsva = egui::ecolor::Hsva::from_srgb(disp.color_rgb);
                        let mut hsva = egui::ecolor::Hsva {
                            a: disp.opacity.clamp(0.0, 1.0),
                            ..base_hsva
                        };
                        ui.scope(|ui| {
                            ui.spacing_mut().interact_size = egui::vec2(14.0, 14.0);
                            if egui::color_picker::color_edit_button_hsva(
                                ui,
                                &mut hsva,
                                egui::color_picker::Alpha::OnlyBlend,
                            )
                            .changed()
                            {
                                if (hsva.h, hsva.s, hsva.v)
                                    != (base_hsva.h, base_hsva.s, base_hsva.v)
                                {
                                    disp.color_rgb = hsva.to_srgb();
                                }
                                disp.opacity = hsva.a.clamp(0.0, 1.0);
                                actions.push(LayerPanelAction::DisplayChanged);
                            }
                        });

                        // Fixed-width layer type indicator badge (e.g. `GBR CU L1`, `NC PTH`, `GBR DRL`)
                        let type_badge = layer_type_badge(layer);
                        ui.label(
                            RichText::new(format!("{type_badge:<9}"))
                                .monospace()
                                .color(ui.visuals().strong_text_color()),
                        )
                        .on_hover_text(role_short_label(layer.role));

                        // Layer name (click expands, Alt+Click solos, right-click opens layer menu)
                        let name_resp = ui
                            .add(
                                egui::Label::new(RichText::new(&layer.name).strong())
                                    .truncate()
                                    .sense(egui::Sense::click()),
                            )
                            .on_hover_text(&layer.source_filename);
                        if name_resp.clicked() {
                            actions.push(LayerPanelAction::SetActive(idx));
                            if ui.input(|i| i.modifiers.alt) {
                                actions.push(LayerPanelAction::Solo(idx));
                            } else {
                                expanded_layers[idx] = !expanded_layers[idx];
                            }
                        }
                        name_resp.context_menu(|ui| {
                            actions.push(LayerPanelAction::SetActive(idx));
                            if ui.button("Layer Transform...").clicked() {
                                actions.push(LayerPanelAction::Transform(idx));
                                ui.close();
                            }
                            let inv_label = if disp.inverted {
                                "✓ Invert Display (Negative)"
                            } else {
                                "Invert Display (Negative)"
                            };
                            if ui.button(inv_label).clicked() {
                                actions.push(LayerPanelAction::ToggleInvert(idx));
                                ui.close();
                            }
                            ui.separator();
                            if ui.button("Reload Layer from Disk (F5)").clicked() {
                                actions.push(LayerPanelAction::Reload(idx));
                                ui.close();
                            }
                            if ui.button("Unload / Remove Layer").clicked() {
                                actions.push(LayerPanelAction::Unload(idx));
                                ui.close();
                            }
                        });

                        // Compact badges
                        if !layer.transform.is_identity() {
                            let tf_col = if ui.visuals().dark_mode {
                                Color32::from_rgb(120, 210, 255)
                            } else {
                                Color32::from_rgb(0, 102, 180)
                            };
                            ui.label(RichText::new("TF").small().strong().color(tf_col))
                                .on_hover_text(format_transform_tooltip(&layer.transform, units));
                        }
                        if disp.inverted {
                            let inv_col = if ui.visuals().dark_mode {
                                Color32::from_rgb(255, 195, 80)
                            } else {
                                Color32::from_rgb(175, 90, 0)
                            };
                            ui.label(RichText::new("INV").small().strong().color(inv_col))
                                .on_hover_text("Inverted display (negative polarity)");
                        }
                        if is_neg_copper {
                            let neg_col = if ui.visuals().dark_mode {
                                Color32::from_rgb(255, 175, 75)
                            } else {
                                Color32::from_rgb(185, 95, 0)
                            };
                            ui.label(RichText::new("NEG").strong().color(neg_col))
                                .on_hover_text("Semantic negative copper plane");
                        }
                        if is_neg_mask
                            && ui
                                .selectable_label(disp.render_mask_film, "Film")
                                .on_hover_text("Toggle solder mask resist film inversion")
                                .clicked()
                        {
                            disp.render_mask_film = !disp.render_mask_film;
                        }
                        if is_component {
                            let refdes_on = component_refdes_visible.contains(&layer.id);
                            if ui
                                .selectable_label(refdes_on, "Refdes")
                                .on_hover_text(if refdes_on {
                                    "Hide RefDes labels for this layer"
                                } else {
                                    "Show RefDes labels for this layer"
                                })
                                .clicked()
                            {
                                if refdes_on {
                                    component_refdes_visible.remove(&layer.id);
                                } else {
                                    component_refdes_visible.insert(layer.id);
                                }
                            }
                        }
                    });

                    // Full-width Inspector-style expanded layer detail card (pure view)
                    if expanded_layers[idx] {
                        let card_inner_w = (ui.available_width() - 22.0).max(160.0);
                        egui::Frame::NONE
                            .fill(ui.visuals().faint_bg_color)
                            .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
                            .corner_radius(CornerRadius::same(5))
                            .inner_margin(Margin::symmetric(10, 8))
                            .show(ui, |ui| {
                                ui.set_width(card_inner_w);
                                let muted = ui.visuals().text_color().gamma_multiply(0.8);
                                let strong = ui.visuals().strong_text_color();
                                egui::Grid::new(("layer_detail_kv", idx))
                                    .num_columns(2)
                                    .min_col_width(66.0)
                                    .spacing([8.0, 3.0])
                                    .show(ui, |ui| {
                                        ui.label(RichText::new("Role").size(11.5).color(muted));
                                        ui.label(
                                            RichText::new(role_short_label(layer.role))
                                                .size(11.5)
                                                .color(strong),
                                        );
                                        ui.end_row();
                                        if let Some((fmt, origin)) = layer.source_format {
                                            ui.label(
                                                RichText::new("Format").size(11.5).color(muted),
                                            );
                                            let fmt_text = if origin == FormatOrigin::UserOverride {
                                                format!("{} (Override)", fmt.short_label())
                                            } else {
                                                fmt.short_label()
                                            };
                                            ui.label(
                                                RichText::new(fmt_text)
                                                    .monospace()
                                                    .size(11.5)
                                                    .color(strong),
                                            );
                                            ui.end_row();
                                        }
                                        ui.label(
                                            RichText::new("Primitives").size(11.5).color(muted),
                                        );
                                        ui.label(
                                            RichText::new(format!("{}", layer.primitives.len()))
                                                .size(11.5)
                                                .color(strong),
                                        );
                                        ui.end_row();
                                        ui.label(RichText::new("Polarity").size(11.5).color(muted));
                                        ui.label(
                                            RichText::new(format!("{:?}", layer.file_polarity))
                                                .size(11.5)
                                                .color(strong),
                                        );
                                        ui.end_row();
                                    });
                                ui.add_space(4.0);
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new("Opacity").size(11.5).color(muted));
                                    let slider_w = (card_inner_w - 118.0).clamp(60.0, 180.0);
                                    ui.spacing_mut().slider_width = slider_w;
                                    ui.add(
                                        egui::Slider::new(&mut disp.opacity, 0.0..=1.0)
                                            .show_value(true),
                                    );
                                });
                            });
                    }
                }
            }
        });

    actions
}

/// Return `true` if applying `preset` is meaningful for `board` and `layer_displays`.
pub fn layer_preset_available(
    board: &Board,
    layer_displays: &[LayerDisplay],
    preset: LayerPreset,
) -> bool {
    if board.layers.is_empty() {
        return false;
    }
    match preset {
        LayerPreset::All => layer_displays.iter().any(|d| !d.visible),
        LayerPreset::Off => layer_displays.iter().any(|d| d.visible),
        LayerPreset::Top => board.layers.iter().any(|l| {
            matches!(
                l.role,
                LayerRole::Copper {
                    side: CopperSide::Top,
                    ..
                } | LayerRole::SolderMask {
                    side: Side::Top,
                    ..
                } | LayerRole::Silkscreen {
                    side: Side::Top,
                    ..
                } | LayerRole::Paste { side: Side::Top }
                    | LayerRole::Component {
                        side: Side::Top,
                        ..
                    }
            )
        }),
        LayerPreset::Bottom => board.layers.iter().any(|l| {
            matches!(
                l.role,
                LayerRole::Copper {
                    side: CopperSide::Bottom,
                    ..
                } | LayerRole::SolderMask {
                    side: Side::Bottom,
                    ..
                } | LayerRole::Silkscreen {
                    side: Side::Bottom,
                    ..
                } | LayerRole::Paste { side: Side::Bottom }
                    | LayerRole::Component {
                        side: Side::Bottom,
                        ..
                    }
            )
        }),
        LayerPreset::Copper => board
            .layers
            .iter()
            .any(|l| matches!(l.role, LayerRole::Copper { .. })),
        LayerPreset::Drills => board
            .layers
            .iter()
            .any(|l| matches!(l.role, LayerRole::Drill { .. })),
    }
}

/// Apply a quick visibility preset to `layer_displays`.
pub fn apply_layer_preset(board: &Board, layer_displays: &mut [LayerDisplay], preset: LayerPreset) {
    for (layer, disp) in board.layers.iter().zip(layer_displays.iter_mut()) {
        disp.visible = match preset {
            LayerPreset::All => true,
            LayerPreset::Off => false,
            LayerPreset::Top => matches!(
                layer.role,
                LayerRole::Copper {
                    side: CopperSide::Top,
                    ..
                } | LayerRole::SolderMask {
                    side: Side::Top,
                    ..
                } | LayerRole::Silkscreen {
                    side: Side::Top,
                    ..
                } | LayerRole::Paste { side: Side::Top }
                    | LayerRole::Component {
                        side: Side::Top,
                        ..
                    }
                    | LayerRole::Outline { .. }
                    | LayerRole::Drill { .. }
            ),
            LayerPreset::Bottom => matches!(
                layer.role,
                LayerRole::Copper {
                    side: CopperSide::Bottom,
                    ..
                } | LayerRole::SolderMask {
                    side: Side::Bottom,
                    ..
                } | LayerRole::Silkscreen {
                    side: Side::Bottom,
                    ..
                } | LayerRole::Paste { side: Side::Bottom }
                    | LayerRole::Component {
                        side: Side::Bottom,
                        ..
                    }
                    | LayerRole::Outline { .. }
                    | LayerRole::Drill { .. }
            ),
            LayerPreset::Copper => matches!(
                layer.role,
                LayerRole::Copper { .. } | LayerRole::Outline { .. }
            ),
            LayerPreset::Drills => matches!(
                layer.role,
                LayerRole::Drill { .. } | LayerRole::Outline { .. }
            ),
        };
    }
}

fn layer_type_badge(layer: &Layer) -> String {
    match layer.role {
        LayerRole::Copper { index, .. } => format!("GBR CU L{index}"),
        LayerRole::Outline { .. } => "GBR OL".into(),
        LayerRole::Silkscreen {
            side: Side::Top, ..
        } => "GBR SS T".into(),
        LayerRole::Silkscreen {
            side: Side::Bottom, ..
        } => "GBR SS B".into(),
        LayerRole::SolderMask {
            side: Side::Top, ..
        } => "GBR SM T".into(),
        LayerRole::SolderMask {
            side: Side::Bottom, ..
        } => "GBR SM B".into(),
        LayerRole::Paste { side: Side::Top } => "GBR SP T".into(),
        LayerRole::Paste { side: Side::Bottom } => "GBR SP B".into(),
        LayerRole::VScore { .. } => "GBR VS".into(),
        LayerRole::Drawing(DrawingKind::DrillMap) => "GBR DRL".into(),
        LayerRole::Drawing(DrawingKind::Assembly) => "GBR ASM".into(),
        LayerRole::Drawing(DrawingKind::Fabrication) => "GBR FAB".into(),
        LayerRole::Drawing(DrawingKind::Mechanical) => "GBR MECH".into(),
        LayerRole::Drawing(_) => "GBR DRW".into(),
        LayerRole::Component {
            side: Side::Top, ..
        } => "PNP T".into(),
        LayerRole::Component {
            side: Side::Bottom, ..
        } => "PNP B".into(),
        LayerRole::Drill {
            plated,
            mixed_plating,
            kind,
            ..
        } => {
            let lower = layer.source_filename.to_ascii_lowercase();
            let is_gerber_drill = lower.ends_with(".gbr") || lower.ends_with(".art");
            if is_gerber_drill {
                match kind {
                    DrillLayerKind::Rout => "GBR ROU".into(),
                    _ => "GBR DRL".into(),
                }
            } else {
                match kind {
                    DrillLayerKind::Rout => "NC ROU".into(),
                    _ if mixed_plating => "NC MIX".into(),
                    _ if plated => "NC PTH".into(),
                    _ => "NC NPTH".into(),
                }
            }
        }
        LayerRole::Cutout => "CUT".into(),
        LayerRole::KeepOut => "KO".into(),
        LayerRole::Unknown => "?".into(),
    }
}
