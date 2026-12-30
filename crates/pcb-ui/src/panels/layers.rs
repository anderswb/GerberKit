//! Layers panel: quick visibility presets, solo mode, color swatches, polarity/NC format badges, and reordering.

use std::collections::HashSet;

use egui::{Color32, CornerRadius, Margin, RichText};
use pcb_ir::{
    Board, CopperSide, DrawingKind, DrillLayerKind, FilePolarity, FormatOrigin, Layer,
    LayerDisplay, LayerId, LayerRole, LayerSpan, ProfileSource, Side,
};

use crate::config::UnitsConfig;
use crate::icons::{Icon, tinted_icon_button};
use crate::import_dialog::role_short_label;
use crate::panels::format_transform_tooltip;
use crate::widgets::{
    FONT_SIZE_BODY, FONT_SIZE_META, paint_crosshair_icon, secondary_text_color, warning_amber,
};

/// Logical PCB stackup group for the collapsible Layers panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LayerGroup {
    DrillsProfile,
    TopSide,
    Copper,
    BottomSide,
    OverlaysCompanions,
    Documentation,
}

impl LayerGroup {
    pub const fn from_role(role: LayerRole) -> Self {
        match role {
            LayerRole::Drill { .. }
            | LayerRole::Outline { .. }
            | LayerRole::Cutout
            | LayerRole::VScore { .. } => Self::DrillsProfile,
            LayerRole::Silkscreen {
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
            } => Self::BottomSide,
            LayerRole::Component { .. } => Self::OverlaysCompanions,
            LayerRole::Drawing(_) | LayerRole::KeepOut | LayerRole::Unknown => Self::Documentation,
        }
    }

    pub const fn title(self) -> &'static str {
        match self {
            Self::DrillsProfile => "DRILLS & OUTLINE",
            Self::TopSide => "TOP SIDE",
            Self::Copper => "COPPER",
            Self::BottomSide => "BOTTOM SIDE",
            Self::OverlaysCompanions => "OVERLAYS & COMPANIONS",
            Self::Documentation => "DOCUMENTATION",
        }
    }
}

/// Actions emitted by the pure-view Layers panel back to `GerberKitApp`.
#[derive(Debug)]
pub enum LayerPanelAction {
    Solo(usize),
    SoloAdjacent(usize),
    ExitSolo,
    Preset(LayerPreset),
    Transform(usize),
    AutoAlignDrill(usize),
    ToggleInvert(usize),
    Reload(usize),
    Unload(usize),
    SetActive(usize),
    VisibilityToggled,
    DisplayChanged,
    BoardProfileVisibilityToggled,
    EditBoardProfile,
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

/// Format a drill [`LayerSpan`] for human-readable display (e.g. `L1–L8`, `L1–L2 Blind`).
pub fn format_drill_span_label(span: LayerSpan, copper_count: usize) -> String {
    let max_l = copper_count.max(2);
    match span {
        LayerSpan::ThroughHole => format!("L1–L{max_l}"),
        LayerSpan::Blind { from, to } => format!("L{from}–L{to} Blind"),
        LayerSpan::Buried { from, to } => format!("L{from}–L{to} Buried"),
        LayerSpan::Backdrill { from, to } => format!("Backdrill L{from}–L{to}"),
    }
}

/// Draw the pure-view collapsible Layers panel with quick presets, solo, color swatch,
/// `NEG` / `INV` / `TF` badges, and click-to-expand read-only details.
#[allow(clippy::too_many_arguments)]
pub fn show_layers_panel(
    ui: &mut egui::Ui,
    board: &Board,
    layer_displays: &mut [LayerDisplay],
    expanded_layers: &mut Vec<bool>,
    collapsed_groups: &mut HashSet<LayerGroup>,
    solo_layer: Option<usize>,
    compact_badges: &mut bool,
    show_refdes_labels: &mut bool,
    component_refdes_visible: &mut HashSet<LayerId>,
    show_board_profile: &mut bool,
    units: &UnitsConfig,
) -> Vec<LayerPanelAction> {
    let mut actions = Vec::new();
    expanded_layers.resize(board.layers.len(), false);
    let copper_count = board
        .layers
        .iter()
        .filter(|l| matches!(l.role, LayerRole::Copper { .. }))
        .count()
        .max(2);

    ui.horizontal(|ui| {
        ui.strong("Layers");
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.menu_button("?", |ui| {
                ui.set_min_width(240.0);
                ui.strong("Layers Legend");
                ui.separator();
                egui::Grid::new("layers_legend_grid")
                    .num_columns(2)
                    .spacing([10.0, 4.0])
                    .show(ui, |ui| {
                        ui.strong("Crosshair");
                        ui.label(
                            "Click crosshair (or Alt+Click name) to Solo · Shift+Click for Solo + Adjacent",
                        );
                        ui.end_row();
                        ui.strong("Film");
                        ui.label("Invert negative solder mask to show resist film.");
                        ui.end_row();
                        ui.strong("Refdes");
                        ui.label("Show/hide component reference designator labels.");
                        ui.end_row();
                        ui.strong("INV");
                        ui.label("Display polarity inverted (negative view).");
                        ui.end_row();
                        ui.strong("NEG");
                        ui.label("Semantic negative copper plane.");
                        ui.end_row();
                        ui.strong("TF");
                        ui.label("Per-layer offset/rotation/mirror transform applied.");
                        ui.end_row();
                        ui.strong("GBR / NC");
                        ui.label(
                            "Compact codes: Gerber (CU/SM/SS/SP/OL) & NC Drill (PTH/NPTH/ROU).",
                        );
                        ui.end_row();
                    });
            })
            .response
            .on_hover_text("Layers legend (Solo, Film, Invert & badge codes)");
            if ui
                .selectable_label(*compact_badges, "Badges")
                .on_hover_text(
                    "Toggle between human-readable role labels and compact GBR/NC badges",
                )
                .clicked()
            {
                *compact_badges = !*compact_badges;
            }
        });
    });
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 3.0;
        ui.spacing_mut().button_padding = egui::vec2(4.0, 2.0);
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
                .add_enabled(
                    enabled,
                    egui::Button::new(RichText::new(label).size(FONT_SIZE_BODY)).small(),
                )
                .clicked()
            {
                actions.push(LayerPanelAction::Preset(preset));
            }
        }
    });
    ui.separator();

    let solo_info = solo_layer.and_then(|idx| board.layers.get(idx));
    let solo_footer_h = if solo_info.is_some() { 36.0 } else { 0.0 };
    let scroll_max_h = (ui.available_height() - solo_footer_h).max(80.0);

    let layer_count = board.layers.len();
    // Partition physical stackup layers into contiguous runs of logical groups preserving
    // exact stackup order, and consolidate all `OverlaysCompanions` layers (e.g. Top & Bottom
    // component/PnP layers) into a single `OVERLAYS & COMPANIONS` section so it renders once.
    let mut runs: Vec<(LayerGroup, Vec<usize>)> = Vec::new();
    let mut overlays_indices: Vec<usize> = Vec::new();
    for (idx, layer) in board.layers.iter().enumerate() {
        let g = LayerGroup::from_role(layer.role);
        if g == LayerGroup::OverlaysCompanions {
            overlays_indices.push(idx);
        } else if let Some((last_g, last_indices)) = runs.last_mut()
            && *last_g == g
        {
            last_indices.push(idx);
        } else {
            runs.push((g, vec![idx]));
        }
    }
    let insert_pos = runs
        .iter()
        .position(|(g, _)| *g == LayerGroup::Documentation)
        .unwrap_or(runs.len());
    runs.insert(
        insert_pos,
        (LayerGroup::OverlaysCompanions, overlays_indices),
    );

    egui::ScrollArea::vertical()
        .max_height(scroll_max_h)
        .auto_shrink([false, false])
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
        .show(ui, |ui| {
            for (run_idx, (group, indices)) in runs.into_iter().enumerate() {
                if run_idx > 0 {
                    ui.add_space(6.0);
                }
                let is_collapsed = collapsed_groups.contains(&group);
                let any_visible = indices.iter().any(|&i| layer_displays[i].visible);
                let count_in_run = indices.len();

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
                    let header_title = if count_in_run > 0 {
                        format!("{} ({count_in_run})", group.title())
                    } else {
                        group.title().to_owned()
                    };
                    let title_resp = ui
                        .add(
                            egui::Label::new(
                                RichText::new(header_title)
                                    .size(FONT_SIZE_META)
                                    .strong()
                                    .color(header_col),
                            )
                            .sense(egui::Sense::click()),
                        )
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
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

                    if !indices.is_empty() {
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
                                for &i in &indices {
                                    layer_displays[i].visible = target;
                                }
                                actions.push(LayerPanelAction::VisibilityToggled);
                            }
                        });
                    }
                });

                if is_collapsed {
                    continue;
                }

                if group == LayerGroup::OverlaysCompanions {
                    show_board_profile_row(ui, board, show_board_profile, &mut actions);
                }

                for idx in indices {
                    show_layer_row(
                        ui,
                        board,
                        idx,
                        layer_count,
                        copper_count,
                        &mut layer_displays[idx],
                        &mut expanded_layers[idx],
                        solo_layer == Some(idx),
                        *compact_badges,
                        *show_refdes_labels,
                        component_refdes_visible,
                        units,
                        &mut actions,
                    );
                }
            }
        });

    if let Some(solo_l) = solo_info {
        ui.add_space(4.0);
        let sel_stroke = ui.visuals().selection.stroke.color;
        let banner_fill = ui.visuals().selection.bg_fill.gamma_multiply(0.35);
        egui::Frame::NONE
            .fill(banner_fill)
            .stroke(egui::Stroke::new(1.0, sel_stroke.gamma_multiply(0.7)))
            .corner_radius(CornerRadius::same(4))
            .inner_margin(Margin::symmetric(8, 4))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .small_button("Exit Solo")
                            .on_hover_text("Restore previous layer visibility")
                            .clicked()
                        {
                            actions.push(LayerPanelAction::ExitSolo);
                        }
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(format!("Solo: {}", solo_l.name))
                                        .size(crate::widgets::FONT_SIZE_BODY)
                                        .strong()
                                        .color(ui.visuals().strong_text_color()),
                                )
                                .truncate(),
                            )
                            .on_hover_text(&solo_l.name);
                        });
                    });
                });
            });
    }

    actions
}

#[allow(clippy::too_many_arguments)]
fn show_layer_row(
    ui: &mut egui::Ui,
    board: &Board,
    idx: usize,
    layer_count: usize,
    copper_count: usize,
    disp: &mut LayerDisplay,
    expanded: &mut bool,
    is_solo: bool,
    compact_badges: bool,
    show_refdes_labels: bool,
    component_refdes_visible: &mut HashSet<LayerId>,
    units: &UnitsConfig,
    actions: &mut Vec<LayerPanelAction>,
) {
    let layer = &board.layers[idx];
    let is_neg_copper = matches!(layer.role, LayerRole::Copper { .. })
        && layer.file_polarity == FilePolarity::Negative;
    let is_component = matches!(layer.role, LayerRole::Component { .. });
    let dark = ui.visuals().dark_mode;
    let sec_col = secondary_text_color(dark);

    let row_h = ui.spacing().interact_size.y.max(20.0);
    let row_rect =
        egui::Rect::from_min_size(ui.cursor().min, egui::vec2(ui.available_width(), row_h));
    let row_hovered = ui.rect_contains_pointer(row_rect);
    if ui.is_rect_visible(row_rect) {
        if *expanded {
            let active_bg = if dark {
                Color32::from_rgba_unmultiplied(255, 255, 255, 10)
            } else {
                Color32::from_rgba_unmultiplied(0, 0, 0, 8)
            };
            ui.painter()
                .rect_filled(row_rect, CornerRadius::same(3), active_bg);
        } else if row_hovered {
            ui.painter().rect_filled(
                row_rect,
                CornerRadius::same(3),
                ui.visuals().widgets.hovered.weak_bg_fill,
            );
        }
    }

    ui.horizontal(|ui| {
        // Leaf layer rows omit a disclosure chevron; indent cleanly under group title
        ui.add_space(6.0);

        // Visibility eye toggle (for Component/PnP layers, toggles origin markers)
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
            actions.push(LayerPanelAction::VisibilityToggled);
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
                if (hsva.h, hsva.s, hsva.v) != (base_hsva.h, base_hsva.s, base_hsva.v) {
                    disp.color_rgb = hsva.to_srgb();
                }
                disp.opacity = hsva.a.clamp(0.0, 1.0);
                actions.push(LayerPanelAction::DisplayChanged);
            }
        });

        // Right-aligned trailing controls + left-aligned primary filename on a clean rail
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let solo_enabled = layer_count > 1 || is_solo;
            let show_solo_icon = is_solo || (row_hovered && solo_enabled);
            let solo_resp = ui
                .add_enabled_ui(solo_enabled, |ui| {
                    let (srect, sresp) =
                        ui.allocate_exact_size(egui::vec2(18.0, 18.0), egui::Sense::click());
                    if ui.is_rect_visible(srect) && show_solo_icon {
                        if is_solo {
                            ui.painter().rect_filled(
                                srect,
                                CornerRadius::same(4),
                                ui.visuals().selection.bg_fill.gamma_multiply(0.45),
                            );
                        } else if sresp.hovered() {
                            ui.painter().rect_filled(
                                srect,
                                CornerRadius::same(4),
                                ui.visuals().widgets.hovered.weak_bg_fill,
                            );
                        }
                        let col = if !solo_enabled {
                            ui.visuals().text_color().gamma_multiply(0.35)
                        } else if is_solo {
                            ui.visuals().selection.stroke.color
                        } else if sresp.hovered() {
                            ui.visuals().strong_text_color()
                        } else {
                            sec_col
                        };
                        paint_crosshair_icon(ui.painter(), srect.center(), 5.0, col);
                    }
                    if show_solo_icon {
                        sresp
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .on_hover_text("Solo layer (Alt+Click) · Shift+Click for adjacent")
                    } else {
                        sresp
                    }
                })
                .inner;
            if solo_resp.clicked() {
                if ui.input(|i| i.modifiers.shift) {
                    actions.push(LayerPanelAction::SoloAdjacent(idx));
                } else {
                    actions.push(LayerPanelAction::Solo(idx));
                }
            }

            if compact_badges {
                ui.label(
                    RichText::new(layer_type_badge(layer))
                        .monospace()
                        .size(FONT_SIZE_META)
                        .color(sec_col),
                )
                .on_hover_text(human_role_label(layer, copper_count));
            } else {
                ui.label(
                    RichText::new(short_role_tag(layer))
                        .size(FONT_SIZE_META)
                        .color(sec_col),
                )
                .on_hover_text(format!(
                    "{} ({})",
                    human_role_label(layer, copper_count),
                    layer_type_badge(layer),
                ));
            }

            if is_component {
                let refdes_on = show_refdes_labels && component_refdes_visible.contains(&layer.id);
                let refdes_tip = if !show_refdes_labels {
                    "Enable 'View → Show Refdes Labels' to display RefDes overlays"
                } else if refdes_on {
                    "Hide RefDes labels for this layer"
                } else {
                    "Show RefDes labels for this layer"
                };
                if refdes_ghost_toggle(ui, show_refdes_labels, refdes_on, refdes_tip).clicked() {
                    if component_refdes_visible.contains(&layer.id) {
                        component_refdes_visible.remove(&layer.id);
                    } else {
                        component_refdes_visible.insert(layer.id);
                    }
                }
            }

            if is_neg_copper {
                ui.label(
                    RichText::new("NEG")
                        .size(FONT_SIZE_META)
                        .strong()
                        .color(warning_amber(dark)),
                )
                .on_hover_text("Semantic negative copper plane");
            }
            if disp.inverted {
                ui.label(
                    RichText::new("INV")
                        .size(FONT_SIZE_META)
                        .strong()
                        .color(warning_amber(dark)),
                )
                .on_hover_text("Inverted display (negative polarity)");
            }
            if !layer.transform.is_identity() {
                let tf_col = if dark {
                    Color32::from_rgb(120, 210, 255)
                } else {
                    Color32::from_rgb(0, 102, 180)
                };
                ui.label(RichText::new("TF").size(FONT_SIZE_META).strong().color(tf_col))
                    .on_hover_text(format_transform_tooltip(&layer.transform, units));
            }

            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                let name_col = if disp.visible {
                    ui.visuals().strong_text_color()
                } else {
                    sec_col
                };
                let display_name = middle_truncate_to_width(
                    ui,
                    &layer.name,
                    &egui::FontId::proportional(FONT_SIZE_BODY),
                    ui.available_width(),
                );
                let name_resp = ui
                    .add(
                        egui::Label::new(
                            RichText::new(display_name)
                                .size(FONT_SIZE_BODY)
                                .color(name_col),
                        )
                        .truncate()
                        .sense(egui::Sense::click()),
                    )
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text(format!(
                        "{}\nClick to toggle details · Alt+Click to solo · Right-click for menu",
                        layer.source_filename
                    ));
                if name_resp.clicked() {
                    actions.push(LayerPanelAction::SetActive(idx));
                    let mods = ui.input(|i| i.modifiers);
                    if mods.shift {
                        actions.push(LayerPanelAction::SoloAdjacent(idx));
                    } else if mods.alt {
                        actions.push(LayerPanelAction::Solo(idx));
                    } else {
                        *expanded = !*expanded;
                    }
                }
                name_resp.context_menu(|ui| {
                    actions.push(LayerPanelAction::SetActive(idx));
                    if ui.button("Layer Transform...").clicked() {
                        actions.push(LayerPanelAction::Transform(idx));
                        ui.close();
                    }
                    if matches!(layer.role, LayerRole::Drill { .. })
                        && ui
                            .button("Auto-Align Drill to Copper")
                            .on_hover_text(
                                "Translate this drill layer (and any PTH/NPTH sibling) to match copper pads",
                            )
                            .clicked()
                    {
                        actions.push(LayerPanelAction::AutoAlignDrill(idx));
                        ui.close();
                    }
                    let inv_label = if disp.inverted {
                        "[x] Invert Display (Negative)"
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
                    if ui
                        .button("Unload Layer")
                        .on_hover_text(
                            "Remove this layer from the loaded board (does not delete the file on disk)",
                        )
                        .clicked()
                    {
                        actions.push(LayerPanelAction::Unload(idx));
                        ui.close();
                    }
                });
            });
        });
    });

    if *expanded {
        show_layer_detail_card(ui, layer, idx, disp, actions);
    }
}

/// Middle-truncate `text` to fit within `max_width` pixels, favoring the trailing portion
/// (~2/3 tail, ~1/3 head) so sibling filenames with shared prefixes (e.g. `2306704-12_sm_top.txt`
/// vs `2306704-12_th_top.txt`) stay distinguishable without hovering.
fn middle_truncate_to_width(
    ui: &egui::Ui,
    text: &str,
    font_id: &egui::FontId,
    max_width: f32,
) -> String {
    if max_width <= 0.0 {
        return text.to_owned();
    }
    let measure = |s: &str| {
        ui.painter()
            .layout_no_wrap(s.to_owned(), font_id.clone(), Color32::WHITE)
            .size()
            .x
    };
    if measure(text) <= max_width {
        return text.to_owned();
    }
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= 5 {
        return text.to_owned();
    }
    let build = |keep: usize| -> String {
        let tail = (keep * 2).div_ceil(3).max(1);
        let head = keep.saturating_sub(tail);
        let mut out = String::with_capacity(text.len());
        for &c in &chars[..head] {
            out.push(c);
        }
        out.push('…');
        for &c in &chars[chars.len() - tail..] {
            out.push(c);
        }
        out
    };
    let (mut lo, mut hi) = (2usize, chars.len() - 1);
    let mut best = build(lo);
    while lo <= hi {
        let mid = lo + (hi - lo) / 2;
        let cand = build(mid);
        if measure(&cand) <= max_width {
            best = cand;
            lo = mid + 1;
        } else if mid == 0 {
            break;
        } else {
            hi = mid - 1;
        }
    }
    best
}

fn show_layer_detail_card(
    ui: &mut egui::Ui,
    layer: &Layer,
    idx: usize,
    disp: &mut LayerDisplay,
    actions: &mut Vec<LayerPanelAction>,
) {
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
                    ui.label(RichText::new("Role").size(FONT_SIZE_BODY).color(muted));
                    ui.label(
                        RichText::new(role_short_label(layer.role))
                            .size(FONT_SIZE_BODY)
                            .color(strong),
                    );
                    ui.end_row();
                    if let Some((fmt, origin)) = layer.source_format {
                        ui.label(RichText::new("Format").size(FONT_SIZE_BODY).color(muted));
                        let dialect = match layer.role {
                            LayerRole::Drill { .. } => pcb_ir::FormatDialect::Excellon,
                            _ => pcb_ir::FormatDialect::Gerber,
                        };
                        let fmt_label = fmt.unambiguous_label(dialect);
                        let fmt_text = if origin == FormatOrigin::UserOverride {
                            format!("{fmt_label} (Override)")
                        } else {
                            fmt_label
                        };
                        ui.label(
                            RichText::new(fmt_text)
                                .monospace()
                                .size(FONT_SIZE_BODY)
                                .color(strong),
                        );
                        ui.end_row();
                    }
                    ui.label(
                        RichText::new("Primitives")
                            .size(FONT_SIZE_BODY)
                            .color(muted),
                    );
                    ui.label(
                        RichText::new(format!("{}", layer.primitives.len()))
                            .size(FONT_SIZE_BODY)
                            .color(strong),
                    );
                    ui.end_row();
                    ui.label(RichText::new("Polarity").size(FONT_SIZE_BODY).color(muted));
                    ui.label(
                        RichText::new(format!("{:?}", layer.file_polarity))
                            .size(FONT_SIZE_BODY)
                            .color(strong),
                    );
                    ui.end_row();
                });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("Opacity").size(FONT_SIZE_BODY).color(muted));
                let slider_w = (card_inner_w - 118.0).clamp(60.0, 180.0);
                ui.spacing_mut().slider_width = slider_w;
                if ui
                    .add(egui::Slider::new(&mut disp.opacity, 0.0..=1.0).show_value(true))
                    .changed()
                {
                    actions.push(LayerPanelAction::DisplayChanged);
                }
            });
        });
}

fn show_board_profile_row(
    ui: &mut egui::Ui,
    board: &Board,
    show_board_profile: &mut bool,
    actions: &mut Vec<LayerPanelAction>,
) {
    let dark = ui.visuals().dark_mode;
    let amber = warning_amber(dark);
    let secondary = secondary_text_color(dark);
    let (badge_text, badge_col, tooltip) = match &board.profile {
        None => (
            "Missing",
            amber,
            "No board outline detected — click Edit to define one".to_owned(),
        ),
        Some(p) => match &p.source {
            ProfileSource::Auto { layer_name } => (
                "Auto",
                secondary,
                match layer_name {
                    Some(n) => format!("Auto-detected from {n}"),
                    None => "Auto-detected board outline".to_owned(),
                },
            ),
            ProfileSource::Guessed { layer_name } => (
                "Guessed",
                amber,
                format!(
                    "Heuristically guessed from {layer_name} — click Edit or Confirm in Pre-Flight"
                ),
            ),
            ProfileSource::UserPicked { .. }
            | ProfileSource::UserSelected
            | ProfileSource::UserDrawn => (
                "Custom",
                if dark {
                    Color32::from_rgb(34, 211, 238)
                } else {
                    Color32::from_rgb(2, 132, 199)
                },
                format!("User-defined outline: {}", p.source_label()),
            ),
        },
    };

    ui.horizontal(|ui| {
        ui.add_space(6.0);
        let (eye_icon, eye_col) = if *show_board_profile {
            (Icon::Eye, ui.visuals().text_color())
        } else {
            (
                Icon::EyeOff,
                ui.visuals().weak_text_color().gamma_multiply(0.8),
            )
        };
        if tinted_icon_button(ui, eye_icon, 14.0, eye_col, false)
            .on_hover_text(if *show_board_profile {
                "Hide Board Profile overlay"
            } else {
                "Show Board Profile overlay"
            })
            .clicked()
        {
            *show_board_profile = !*show_board_profile;
            actions.push(LayerPanelAction::BoardProfileVisibilityToggled);
        }
        let profile_col = if *show_board_profile {
            ui.visuals().strong_text_color()
        } else {
            secondary
        };
        ui.label(
            RichText::new("Board Profile")
                .size(FONT_SIZE_BODY)
                .color(profile_col),
        )
        .on_hover_text(tooltip);
        ui.label(
            RichText::new(badge_text)
                .size(crate::widgets::FONT_SIZE_META)
                .strong()
                .color(badge_col),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui
                .add(
                    egui::Button::new(RichText::new("Edit").size(crate::widgets::FONT_SIZE_META))
                        .small(),
                )
                .on_hover_text("Define or edit board outline")
                .clicked()
            {
                actions.push(LayerPanelAction::EditBoardProfile);
            }
        });
    });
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
                    | LayerRole::Cutout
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
                    | LayerRole::Cutout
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

fn human_role_label(layer: &Layer, copper_count: usize) -> String {
    match layer.role {
        LayerRole::Copper { index, .. } => format!("Copper · L{index}"),
        LayerRole::Outline { .. } => "Outline".into(),
        LayerRole::Cutout => "Cutout".into(),
        LayerRole::KeepOut => "Keep-Out".into(),
        LayerRole::Silkscreen {
            side: Side::Top, ..
        } => "Silkscreen · Top".into(),
        LayerRole::Silkscreen {
            side: Side::Bottom, ..
        } => "Silkscreen · Bot".into(),
        LayerRole::SolderMask {
            side: Side::Top, ..
        } => "Solder Mask · Top".into(),
        LayerRole::SolderMask {
            side: Side::Bottom, ..
        } => "Solder Mask · Bot".into(),
        LayerRole::Paste { side: Side::Top } => "Paste · Top".into(),
        LayerRole::Paste { side: Side::Bottom } => "Paste · Bot".into(),
        LayerRole::VScore { .. } => "V-Score".into(),
        LayerRole::Drawing(DrawingKind::DrillMap) => "Drill Map".into(),
        LayerRole::Drawing(DrawingKind::Assembly) => "Assembly".into(),
        LayerRole::Drawing(DrawingKind::Fabrication) => "Fabrication".into(),
        LayerRole::Drawing(DrawingKind::Mechanical) => "Mechanical".into(),
        LayerRole::Drawing(_) => "Drawing".into(),
        LayerRole::Component {
            side: Side::Top, ..
        } => "Components · Top".into(),
        LayerRole::Component {
            side: Side::Bottom, ..
        } => "Components · Bot".into(),
        LayerRole::Drill {
            plated,
            mixed_plating,
            span,
            kind,
            ..
        } => {
            let span_str = format_drill_span_label(span, copper_count);
            let kind_str = match kind {
                DrillLayerKind::Rout => "Rout",
                _ if mixed_plating => "Drill · Mixed",
                _ if plated => "Drill · PTH",
                _ => "Drill · NPTH",
            };
            format!("{kind_str} ({span_str})")
        }
        LayerRole::Unknown => "Other".into(),
    }
}

/// Concise right-aligned role tag for layer rows (the group header already conveys stackup side/section).
fn short_role_tag(layer: &Layer) -> String {
    match layer.role {
        LayerRole::Copper { index, .. } => format!("L{index}"),
        LayerRole::Outline { .. } => "Outline".into(),
        LayerRole::Cutout => "Cutout".into(),
        LayerRole::KeepOut => "Keep-Out".into(),
        LayerRole::Silkscreen { .. } => "Silk".into(),
        LayerRole::SolderMask { .. } => "Mask".into(),
        LayerRole::Paste { .. } => "Paste".into(),
        LayerRole::VScore { .. } => "V-Score".into(),
        LayerRole::Drawing(DrawingKind::DrillMap) => "Drill Map".into(),
        LayerRole::Drawing(DrawingKind::Assembly) => "Asm".into(),
        LayerRole::Drawing(DrawingKind::Fabrication) => "Fab".into(),
        LayerRole::Drawing(DrawingKind::Mechanical) => "Mech".into(),
        LayerRole::Drawing(_) => "Draw".into(),
        LayerRole::Component {
            side: Side::Top, ..
        } => "Top".into(),
        LayerRole::Component {
            side: Side::Bottom, ..
        } => "Bot".into(),
        LayerRole::Drill {
            plated,
            mixed_plating,
            kind,
            ..
        } => match kind {
            DrillLayerKind::Rout => "Rout".into(),
            _ if mixed_plating => "Mix".into(),
            _ if plated => "PTH".into(),
            _ => "NPTH".into(),
        },
        LayerRole::Unknown => "Other".into(),
    }
}

/// Compact frameless `Ref` toggle for per-layer RefDes labels.
fn refdes_ghost_toggle(
    ui: &mut egui::Ui,
    enabled: bool,
    on: bool,
    tooltip: &str,
) -> egui::Response {
    let dark = ui.visuals().dark_mode;
    let sec_col = secondary_text_color(dark);
    let accent = if dark {
        Color32::from_rgb(125, 195, 255)
    } else {
        Color32::from_rgb(24, 96, 178)
    };
    let (base_fill, hover_fill, txt_col) = if !enabled {
        (Color32::TRANSPARENT, Color32::TRANSPARENT, sec_col)
    } else if on {
        let fill = accent.gamma_multiply(if dark { 0.14 } else { 0.10 });
        let h_fill = accent.gamma_multiply(if dark { 0.24 } else { 0.18 });
        (fill, h_fill, accent)
    } else {
        let h_fill = if dark {
            Color32::from_rgba_unmultiplied(255, 255, 255, 14)
        } else {
            Color32::from_rgba_unmultiplied(0, 0, 0, 10)
        };
        (Color32::TRANSPARENT, h_fill, sec_col)
    };

    ui.add_enabled_ui(enabled, |ui| {
        ui.scope(|ui| {
            let w = &mut ui.style_mut().visuals.widgets;
            w.inactive.weak_bg_fill = base_fill;
            w.inactive.bg_fill = base_fill;
            w.inactive.bg_stroke = egui::Stroke::NONE;
            w.inactive.fg_stroke = egui::Stroke::new(1.0, txt_col);
            w.hovered.weak_bg_fill = hover_fill;
            w.hovered.bg_fill = hover_fill;
            w.hovered.bg_stroke = egui::Stroke::NONE;
            w.hovered.fg_stroke = egui::Stroke::new(1.0, txt_col);
            w.hovered.expansion = 0.0;
            w.active.weak_bg_fill = hover_fill;
            w.active.bg_fill = hover_fill;
            w.active.bg_stroke = egui::Stroke::NONE;
            w.active.fg_stroke = egui::Stroke::new(1.0, txt_col);
            w.active.expansion = 0.0;

            let resp = ui
                .add(
                    egui::Button::new(
                        RichText::new("Ref")
                            .size(crate::widgets::FONT_SIZE_META)
                            .color(txt_col),
                    )
                    .corner_radius(CornerRadius::same(3))
                    .small(),
                )
                .on_hover_text(tooltip);
            if enabled {
                resp.on_hover_cursor(egui::CursorIcon::PointingHand)
            } else {
                resp
            }
        })
        .inner
    })
    .inner
}
