//! Hybrid Workbench UI panels: Layers, Drills, Apertures, Nets & Test Points, Inspector, and Command/Jump Palette.

use std::collections::BTreeMap;

use egui::Color32;
use pcb_geom::NetlistSpatialIndex;
use pcb_import::{ExcellonFormat, Units, ZeroSuppression};
use pcb_ir::coords::{nm_to_mil, nm_to_mm};
use pcb_ir::{
    ApertureId, ApertureShape, Board, CopperSide, DrawingKind, DrillLayerKind, FilePolarity,
    Layer, LayerDisplay, LayerRole, LayerSpan, MountType, NetKind, NetRef, NetlistSourceKind,
    PointNm, PrimitiveKind, ResolvedLayer, Side,
};

use crate::component::resolve_component_selection;
use crate::icons::{Icon, tinted_icon_button};
use crate::import_dialog::role_short_label;

/// Active highlight selection from the Drills & Apertures view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolHighlight {
    None,
    DrillDiameter {
        diameter_nm: i64,
        plated: bool,
    },
    Aperture {
        layer_idx: usize,
        aperture_id: ApertureId,
    },
}

/// Actions emitted by the Layers panel back to [`GerberKitApp`].
#[derive(Debug)]
pub enum LayerPanelAction {
    Reorder { from: usize, to: usize },
    OverrideExcellon { layer_idx: usize, format: ExcellonFormat },
    Solo(usize),
    Preset(LayerPreset),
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

/// Cached per-layer Excellon source metadata enabling live format re-parsing without full board reload.
#[derive(Debug, Clone)]
pub struct NcLayerSource {
    pub bytes: Vec<u8>,
    pub format: ExcellonFormat,
}

/// Draw the compact collapsible Layers panel with quick presets, solo, color swatch,
/// `NEG` / `Film` / NC format override badges, reorder controls, and click-to-expand details.
#[allow(clippy::too_many_arguments)]
pub fn show_layers_panel(
    ui: &mut egui::Ui,
    board: &Board,
    layer_displays: &mut [LayerDisplay],
    expanded_layers: &mut Vec<bool>,
    solo_layer: Option<usize>,
    nc_sources: &mut [Option<NcLayerSource>],
    format_popover_layer: &mut Option<usize>,
) -> Vec<LayerPanelAction> {
    let mut actions = Vec::new();
    expanded_layers.resize(board.layers.len(), false);

    ui.strong("Layers");
    ui.horizontal_wrapped(|ui| {
        for (label, preset) in [
            ("Top", LayerPreset::Top),
            ("Bot", LayerPreset::Bottom),
            ("Copper", LayerPreset::Copper),
            ("Drills", LayerPreset::Drills),
            ("All", LayerPreset::All),
            ("Off", LayerPreset::Off),
        ] {
            if ui.small_button(label).clicked() {
                actions.push(LayerPanelAction::Preset(preset));
            }
        }
    });
    ui.separator();

    let layer_count = board.layers.len();
    egui::ScrollArea::vertical().show(ui, |ui| {
        for idx in 0..layer_count {
            if idx > 0
                && layer_group_id(board.layers[idx].role)
                    != layer_group_id(board.layers[idx - 1].role)
            {
                ui.separator();
            }

            let layer = &board.layers[idx];
            let disp = &mut layer_displays[idx];
            let is_solo = solo_layer == Some(idx);
            let is_neg_copper = matches!(layer.role, LayerRole::Copper { .. })
                && layer.file_polarity == FilePolarity::Negative;
            let is_neg_mask = matches!(layer.role, LayerRole::SolderMask { .. })
                && layer.file_polarity == FilePolarity::Negative;
            let has_nc_src = nc_sources.get(idx).and_then(|s| s.as_ref()).is_some();

            ui.horizontal(|ui| {
                // Disclosure chevron icon
                let chev_icon = if expanded_layers[idx] {
                    Icon::ChevronDown
                } else {
                    Icon::ChevronRight
                };
                if tinted_icon_button(ui, chev_icon, 13.0, ui.visuals().weak_text_color(), false)
                    .on_hover_text("Expand layer details")
                    .clicked()
                {
                    expanded_layers[idx] = !expanded_layers[idx];
                }

                // Visibility eye toggle
                let (vis_icon, vis_tint) = if disp.visible {
                    (Icon::Eye, ui.visuals().text_color())
                } else {
                    (Icon::EyeOff, ui.visuals().weak_text_color().gamma_multiply(0.55))
                };
                if tinted_icon_button(ui, vis_icon, 14.0, vis_tint, false)
                    .on_hover_text(if disp.visible { "Hide layer" } else { "Show layer" })
                    .clicked()
                {
                    disp.visible = !disp.visible;
                }

                // Solo toggle ('S' button or Alt+Click on row)
                let solo_btn = ui
                    .selectable_label(is_solo, "S")
                    .on_hover_text("Solo layer (Alt+Click)");
                if solo_btn.clicked() {
                    actions.push(LayerPanelAction::Solo(idx));
                }

                // Color picker swatch: edit directly in Hsva with `Alpha::OnlyBlend` so dragging
                // opacity never premultiplies/quantizes RGB or causes the HSV handle to jump.
                let base_hsva = egui::ecolor::Hsva::from_srgb(disp.color_rgb);
                let mut hsva = egui::ecolor::Hsva {
                    a: disp.opacity.clamp(0.0, 1.0),
                    ..base_hsva
                };
                // Compact color swatch (~1/3 default egui width)
                ui.scope(|ui| {
                    ui.spacing_mut().interact_size.x = 14.0;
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
                    }
                });

                // Fixed-width layer type indicator badge (e.g. `GBR CU L1`, `NC PTH`, `GBR DRL`)
                let type_badge = layer_type_badge(layer);
                ui.label(
                    egui::RichText::new(format!("{type_badge:<9}"))
                        .monospace()
                        .small()
                        .color(Color32::from_rgb(175, 185, 200)),
                )
                .on_hover_text(role_short_label(layer.role));

                // Layer name (click expands, Alt+Click solos)
                let name_resp = ui
                    .add(
                        egui::Label::new(egui::RichText::new(&layer.name).strong())
                            .truncate()
                            .sense(egui::Sense::click()),
                    )
                    .on_hover_text(&layer.source_filename);
                if name_resp.clicked() {
                    if ui.input(|i| i.modifiers.alt) {
                        actions.push(LayerPanelAction::Solo(idx));
                    } else {
                        expanded_layers[idx] = !expanded_layers[idx];
                    }
                }

                // Compact badges
                if is_neg_copper {
                    ui.label(
                        egui::RichText::new("NEG")
                            .small()
                            .color(Color32::from_rgb(255, 170, 70)),
                    )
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
                if has_nc_src {
                    let active = *format_popover_layer == Some(idx);
                    if tinted_icon_button(
                        ui,
                        Icon::SlidersHorizontal,
                        13.0,
                        if active {
                            ui.visuals().strong_text_color()
                        } else {
                            ui.visuals().text_color()
                        },
                        active,
                    )
                    .on_hover_text("Live Excellon format override")
                    .clicked()
                    {
                        *format_popover_layer = if active { None } else { Some(idx) };
                    }
                }
            });

            // Live Excellon format override inline popover
            if *format_popover_layer == Some(idx)
                && let Some(Some(src)) = nc_sources.get_mut(idx)
            {
                egui::Frame::group(ui.style()).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.small("NC Format:");
                        let mut changed = false;
                        if ui
                            .small_button(match src.format.units {
                                Units::Millimeters => "MM",
                                Units::Inches => "IN",
                            })
                            .clicked()
                        {
                            src.format.units = match src.format.units {
                                Units::Millimeters => Units::Inches,
                                Units::Inches => Units::Millimeters,
                            };
                            changed = true;
                        }
                        changed |= ui
                            .add(
                                egui::DragValue::new(&mut src.format.integer_digits)
                                    .range(1..=6)
                                    .speed(0.1),
                            )
                            .changed();
                        ui.label(":");
                        changed |= ui
                            .add(
                                egui::DragValue::new(&mut src.format.decimal_digits)
                                    .range(1..=6)
                                    .speed(0.1),
                            )
                            .changed();
                        if ui
                            .small_button(match src.format.zero_suppression {
                                ZeroSuppression::None => "None",
                                ZeroSuppression::Leading => "LZ",
                                ZeroSuppression::Trailing => "TZ",
                            })
                            .clicked()
                        {
                            src.format.zero_suppression = match src.format.zero_suppression {
                                ZeroSuppression::None => ZeroSuppression::Leading,
                                ZeroSuppression::Leading => ZeroSuppression::Trailing,
                                ZeroSuppression::Trailing => ZeroSuppression::None,
                            };
                            changed = true;
                        }
                        if changed {
                            actions.push(LayerPanelAction::OverrideExcellon {
                                layer_idx: idx,
                                format: src.format,
                            });
                        }
                    });
                });
            }

            // Click-to-expand inline layer details
            if expanded_layers[idx] {
                egui::Frame::group(ui.style()).show(ui, |ui| {
                    ui.small(format!("Role: {}", role_short_label(layer.role)));
                    ui.small(format!("File: {}", layer.source_filename));
                    ui.small(format!(
                        "Primitives: {} | Polarity: {:?}",
                        layer.primitives.len(),
                        layer.file_polarity
                    ));
                    ui.horizontal(|ui| {
                        ui.small("Opacity:");
                        ui.add(egui::Slider::new(&mut disp.opacity, 0.0..=1.0).show_value(true));
                    });
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(idx > 0, egui::Button::new("Move Up").small())
                            .clicked()
                        {
                            actions.push(LayerPanelAction::Reorder {
                                from: idx,
                                to: idx - 1,
                            });
                        }
                        if ui
                            .add_enabled(idx + 1 < layer_count, egui::Button::new("Move Down").small())
                            .clicked()
                        {
                            actions.push(LayerPanelAction::Reorder {
                                from: idx,
                                to: idx + 1,
                            });
                        }
                    });
                });
            }
        }
    });

    actions
}

/// Apply a quick visibility preset to `layer_displays`.
pub fn apply_layer_preset(board: &Board, layer_displays: &mut [LayerDisplay], preset: LayerPreset) {
    for (layer, disp) in board.layers.iter().zip(layer_displays.iter_mut()) {
        disp.visible = match preset {
            LayerPreset::All => true,
            LayerPreset::Off => false,
            LayerPreset::Top => matches!(
                layer.role,
                LayerRole::Copper { side: CopperSide::Top, .. }
                    | LayerRole::SolderMask { side: Side::Top, .. }
                    | LayerRole::Silkscreen { side: Side::Top, .. }
                    | LayerRole::Paste { side: Side::Top }
                    | LayerRole::Component { side: Side::Top, .. }
                    | LayerRole::Outline { .. }
                    | LayerRole::Drill { .. }
            ),
            LayerPreset::Bottom => matches!(
                layer.role,
                LayerRole::Copper { side: CopperSide::Bottom, .. }
                    | LayerRole::SolderMask { side: Side::Bottom, .. }
                    | LayerRole::Silkscreen { side: Side::Bottom, .. }
                    | LayerRole::Paste { side: Side::Bottom }
                    | LayerRole::Component { side: Side::Bottom, .. }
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

/// Cached Drills & Apertures summary statistics computed once per `(board_gen, layer_revs)`.
#[derive(Debug, Default, Clone)]
pub struct DrillsAndAperturesStats {
    pub drill_stats: BTreeMap<(i64, bool), (usize, usize, Option<LayerSpan>)>,
    /// Per-layer aperture flash counts indexed by `[layer_idx][aperture_idx]`.
    pub aperture_flash_counts: Vec<Vec<usize>>,
}

impl DrillsAndAperturesStats {
    pub fn compute(board: &Board) -> Self {
        let mut drill_stats: BTreeMap<(i64, bool), (usize, usize, Option<LayerSpan>)> =
            BTreeMap::new();
        let mut aperture_flash_counts = Vec::with_capacity(board.layers.len());

        for layer in &board.layers {
            let mut counts = vec![0usize; layer.apertures.len()];
            for prim in &layer.primitives {
                match &prim.kind {
                    PrimitiveKind::DrillHit {
                        finished_diameter_nm,
                        plated,
                        span,
                        ..
                    } => {
                        let entry = drill_stats
                            .entry((*finished_diameter_nm, *plated))
                            .or_insert((0, 0, Some(*span)));
                        entry.0 += 1;
                    }
                    PrimitiveKind::DrillSlot {
                        width_nm,
                        plated,
                        span,
                        ..
                    } => {
                        let entry = drill_stats
                            .entry((*width_nm, *plated))
                            .or_insert((0, 0, Some(*span)));
                        entry.1 += 1;
                    }
                    PrimitiveKind::Flash { aperture_id, .. } => {
                        if let Some(c) = counts.get_mut(aperture_id.0 as usize) {
                            *c += 1;
                        }
                    }
                    _ => {}
                }
            }
            aperture_flash_counts.push(counts);
        }

        Self {
            drill_stats,
            aperture_flash_counts,
        }
    }
}

fn show_highlight_toolbar(
    ui: &mut egui::Ui,
    board: &Board,
    highlight: &mut ToolHighlight,
    highlighted_features: &[(usize, usize)],
    zoom_cursor: &mut usize,
) -> Option<PointNm> {
    let mut jump_to: Option<PointNm> = None;
    if *highlight != ToolHighlight::None {
        ui.horizontal(|ui| {
            ui.small(format!("{} highlighted", highlighted_features.len()));
            if !highlighted_features.is_empty() && ui.small_button("Zoom to Next").clicked() {
                let idx = *zoom_cursor % highlighted_features.len();
                *zoom_cursor = idx + 1;
                let (li, pi) = highlighted_features[idx];
                if let Some(layer) = board.layers.get(li)
                    && let Some(prim) = layer.primitives.get(pi)
                    && let Some(bb) = pcb_geom::compute_primitive_bbox(prim, layer)
                {
                    jump_to = Some(bb.center());
                }
            }
            if ui.small_button("Clear").clicked() {
                *highlight = ToolHighlight::None;
                *zoom_cursor = 0;
            }
        });
    }
    jump_to
}

/// Draw the Drills summary panel with "highlight all" and "Zoom to Next".
/// Returns `Some(point_nm)` if the user clicked "Zoom to Next" on a highlighted tool.
pub fn show_drills_panel(
    ui: &mut egui::Ui,
    board: &Board,
    stats: &DrillsAndAperturesStats,
    highlight: &mut ToolHighlight,
    highlighted_features: &[(usize, usize)],
    zoom_cursor: &mut usize,
) -> Option<PointNm> {
    ui.strong("Drills");
    let jump_to = show_highlight_toolbar(ui, board, highlight, highlighted_features, zoom_cursor);
    ui.separator();

    let drill_stats = &stats.drill_stats;

    egui::ScrollArea::vertical().show(ui, |ui| {
        if let Some((&(min_dia, _), _)) = drill_stats.iter().next() {
            ui.colored_label(
                Color32::from_rgb(130, 210, 255),
                format!(
                    "Smallest Drill: {:.3} mm ({:.1} mil)",
                    nm_to_mm(min_dia),
                    nm_to_mil(min_dia)
                ),
            );
            ui.add_space(4.0);
        }

        if drill_stats.is_empty() {
            ui.weak("No drill tools found.");
        } else {
            ui.small(format!("Drill Tools ({})", drill_stats.len()));
            ui.add_space(2.0);
            for (&(dia_nm, plated), &(hits, slots, span)) in drill_stats {
                let target = ToolHighlight::DrillDiameter {
                    diameter_nm: dia_nm,
                    plated,
                };
                let selected = *highlight == target;
                let badge = if plated { "PTH" } else { "NPTH" };
                let span_s = match span {
                    Some(LayerSpan::Blind { from, to }) => format!(" Bld {from}-{to}"),
                    Some(LayerSpan::Buried { from, to }) => format!(" Bur {from}-{to}"),
                    Some(LayerSpan::Backdrill { from, to }) => format!(" BD {from}-{to}"),
                    _ => String::new(),
                };
                let label = format!(
                    "{:.3} mm ({:.1} mil) [{badge}{span_s}] — {hits}h / {slots}s",
                    nm_to_mm(dia_nm),
                    nm_to_mil(dia_nm)
                );
                if ui.selectable_label(selected, label).clicked() {
                    *highlight = if selected { ToolHighlight::None } else { target };
                    *zoom_cursor = 0;
                }
            }
        }
    });

    jump_to
}

/// Draw the Gerber Apertures summary panel with "highlight all" and "Zoom to Next".
/// Returns `Some(point_nm)` if the user clicked "Zoom to Next" on a highlighted aperture.
pub fn show_apertures_panel(
    ui: &mut egui::Ui,
    board: &Board,
    stats: &DrillsAndAperturesStats,
    highlight: &mut ToolHighlight,
    highlighted_features: &[(usize, usize)],
    zoom_cursor: &mut usize,
) -> Option<PointNm> {
    ui.strong("Apertures");
    let jump_to = show_highlight_toolbar(ui, board, highlight, highlighted_features, zoom_cursor);
    ui.separator();

    egui::ScrollArea::vertical().show(ui, |ui| {
        let mut any_apertures = false;
        for (layer_idx, layer) in board.layers.iter().enumerate() {
            if layer.apertures.is_empty() {
                continue;
            }
            any_apertures = true;
            let counts = stats
                .aperture_flash_counts
                .get(layer_idx)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            ui.collapsing(format!("{} ({})", layer.name, layer.apertures.len()), |ui| {
                for (ap_idx, ap) in layer.apertures.iter().enumerate() {
                    let target = ToolHighlight::Aperture {
                        layer_idx,
                        aperture_id: ap.id,
                    };
                    let selected = *highlight == target;
                    let desc = aperture_summary(&ap.shape);
                    let cnt = counts.get(ap_idx).copied().unwrap_or(0);
                    let label = format!("D{}  {desc}  ({cnt}×)", ap.d_code);
                    if ui.selectable_label(selected, label).clicked() {
                        *highlight = if selected { ToolHighlight::None } else { target };
                        *zoom_cursor = 0;
                    }
                }
            });
        }
        if !any_apertures {
            ui.weak("No Gerber apertures found.");
        }
    });

    jump_to
}

/// Collect all `(layer_idx, prim_idx)` matching the active [`ToolHighlight`].
pub fn collect_highlighted_features(
    board: &Board,
    layer_displays: &[LayerDisplay],
    highlight: &ToolHighlight,
) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    match *highlight {
        ToolHighlight::None => {}
        ToolHighlight::DrillDiameter {
            diameter_nm,
            plated,
        } => {
            for (li, layer) in board.layers.iter().enumerate() {
                if !layer_displays.get(li).is_some_and(|d| d.visible) {
                    continue;
                }
                for (pi, prim) in layer.primitives.iter().enumerate() {
                    match prim.kind {
                        PrimitiveKind::DrillHit {
                            finished_diameter_nm,
                            plated: p,
                            ..
                        } if finished_diameter_nm == diameter_nm && p == plated => {
                            out.push((li, pi));
                        }
                        PrimitiveKind::DrillSlot {
                            width_nm,
                            plated: p,
                            ..
                        } if width_nm == diameter_nm && p == plated => {
                            out.push((li, pi));
                        }
                        _ => {}
                    }
                }
            }
        }
        ToolHighlight::Aperture {
            layer_idx,
            aperture_id,
        } => {
            if let Some(layer) = board.layers.get(layer_idx) {
                for (pi, prim) in layer.primitives.iter().enumerate() {
                    if let PrimitiveKind::Flash {
                        aperture_id: aid, ..
                    } = prim.kind
                        && aid == aperture_id
                    {
                        out.push((layer_idx, pi));
                    }
                }
            }
        }
    }
    out
}

/// Action returned by [`show_inspector_panel`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InspectorAction {
    CycleOverlap(isize),
    SelectNet(u32),
}

/// Draw the right-hand Feature Inspector dock with `Hit i/N` overlap pager, X2/X3 metadata,
/// and spatial IPC-D-356 netlist cross-referencing.
pub fn show_inspector_panel(
    ui: &mut egui::Ui,
    board: Option<&Board>,
    layer_displays: &[LayerDisplay],
    overlap_stack: &[(usize, usize)],
    overlap_index: usize,
    netlist_index: Option<&NetlistSpatialIndex>,
) -> Option<InspectorAction> {
    let mut action = None;

    ui.horizontal(|ui| {
        ui.strong("Inspector");
        if overlap_stack.len() > 1 {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if tinted_icon_button(
                    ui,
                    Icon::ChevronRight,
                    13.0,
                    ui.visuals().text_color(),
                    false,
                )
                .on_hover_text("Next overlapping hit (Tab)")
                .clicked()
                {
                    action = Some(InspectorAction::CycleOverlap(1));
                }
                ui.monospace(format!("Hit {}/{}", overlap_index + 1, overlap_stack.len()));
                if tinted_icon_button(
                    ui,
                    Icon::ChevronLeft,
                    13.0,
                    ui.visuals().text_color(),
                    false,
                )
                .on_hover_text("Prev overlapping hit (Shift+Tab)")
                .clicked()
                {
                    action = Some(InspectorAction::CycleOverlap(-1));
                }
            });
        }
    });
    ui.separator();

    let (Some(board), Some(&(layer_idx, prim_idx))) = (board, overlap_stack.get(overlap_index)) else {
        ui.weak("Click any feature on the canvas to inspect coordinates, aperture, and netlist metadata.");
        return action;
    };

    let Some(layer) = board.layers.get(layer_idx) else {
        return action;
    };
    let Some(prim) = layer.primitives.get(prim_idx) else {
        return action;
    };

    egui::ScrollArea::vertical().show(ui, |ui| {
        // Layer header
        ui.horizontal(|ui| {
            let [r, g, b] = layer_displays
                .get(layer_idx)
                .map_or(layer.display.color_rgb, |d| d.color_rgb);
            let (rect, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
            ui.painter().rect_filled(rect, 2.0, Color32::from_rgb(r, g, b));
            ui.strong(&layer.name);
        });
        ui.small(role_short_label(layer.role));
        ui.separator();

        // If this is a component / PNP origin feature, surface Component info prominently at the top
        // and tuck raw track/flash geometry under a collapsed details section.
        if let Some(comp) = resolve_component_selection(board, layer_idx, prim_idx) {
            if let Some(refdes) = &comp.refdes {
                ui.heading(refdes);
            } else {
                ui.heading(comp.part_kind.label());
            }
            ui.colored_label(
                Color32::from_rgb(120, 220, 255),
                comp.part_kind.label(),
            );
            ui.add_space(4.0);

            egui::Grid::new("inspector_component_grid")
                .num_columns(2)
                .spacing([12.0, 4.0])
                .show(ui, |ui| {
                    if let Some(pin) = &comp.pin_label {
                        ui.weak("Pin");
                        ui.strong(pin);
                        ui.end_row();
                    }
                    if let Some(val) = &comp.value {
                        ui.weak("Value");
                        ui.strong(val);
                        ui.end_row();
                    }
                    if let Some(ftp) = &comp.footprint {
                        ui.weak("Footprint");
                        ui.label(ftp);
                        ui.end_row();
                    }
                    if let Some(mpn) = &comp.mpn {
                        ui.weak("MPN");
                        ui.label(mpn);
                        ui.end_row();
                    }
                    if let Some(mount) = comp.mount {
                        let mount_s = match mount {
                            MountType::Smd => "SMD",
                            MountType::ThroughHole => "Through-Hole",
                            MountType::Pressfit => "Pressfit",
                            MountType::Other => "Other",
                        };
                        ui.weak("Mount");
                        ui.label(mount_s);
                        ui.end_row();
                    }
                    if let Some(rot) = comp.rotation_deg {
                        ui.weak("Rotation");
                        ui.monospace(format!("{rot:.2}°"));
                        ui.end_row();
                    }
                    if let Some(side) = comp.side_label {
                        ui.weak("Side");
                        ui.label(side);
                        ui.end_row();
                    }
                    if let Some(h) = comp.height_nm {
                        ui.weak("Height");
                        ui.monospace(format!("{:.3} mm ({:.1} mil)", nm_to_mm(h), nm_to_mil(h)));
                        ui.end_row();
                    }
                    if let Some(origin) = comp.origin_nm {
                        ui.weak("Origin");
                        ui.monospace(format!(
                            "({:.3}, {:.3}) mm",
                            nm_to_mm(origin.x),
                            nm_to_mm(origin.y)
                        ));
                        ui.end_row();
                        ui.weak("");
                        ui.small(format!(
                            "({:.2}, {:.2}) mil",
                            nm_to_mil(origin.x),
                            nm_to_mil(origin.y)
                        ));
                        ui.end_row();
                    }
                });

            ui.add_space(6.0);
            ui.separator();
            egui::CollapsingHeader::new("Raw Geometry Details")
                .default_open(false)
                .show(ui, |ui| {
                    show_raw_primitive_details(ui, board, layer, prim);
                });
        } else {
            show_raw_primitive_details(ui, board, layer, prim);
        }

        // IPC-D-356 Logical Netlist Cross-Reference (enriches RS-274X pads, vias & drills!)
        if let (Some(nl), Some(nl_idx)) = (&board.netlist, netlist_index) {
            let query_pt = match &prim.kind {
                PrimitiveKind::Flash { position, .. } => Some(*position),
                PrimitiveKind::DrillHit { center, .. } => Some(*center),
                _ => pcb_geom::compute_primitive_bbox(prim, layer).map(|b| b.center()),
            };
            if let Some(pt) = query_pt {
                let matches = nl_idx.find_matching_padstacks(nl, pt, layer.role, 50_000);
                if let Some(&ps_idx) = matches.first()
                    && let Some(ps) = nl.padstacks.get(ps_idx)
                    && let Some(net) = nl.nets.get(ps.net_idx as usize)
                {
                    ui.separator();
                    ui.strong("IPC-356 Netlist");
                    let net_name = board.interner.resolve(net.name).unwrap_or("?");
                    ui.horizontal(|ui| {
                        ui.label("Net:");
                        if net.kind == NetKind::Unconnected {
                            ui.weak("N/C (Unconnected)");
                        } else if ui
                            .link(egui::RichText::new(net_name).strong())
                            .on_hover_text("Click to highlight this net on canvas")
                            .clicked()
                        {
                            action = Some(InspectorAction::SelectNet(ps.net_idx));
                        }
                    });
                    if !prim.meta_id.is_none()
                        && let NetRef::Nets(syms) = &board.meta.get(prim.meta_id).nets
                        && net.kind != NetKind::Unconnected
                        && !syms.iter().any(|&s| {
                            board
                                .interner
                                .resolve(s)
                                .is_some_and(|x2| x2.eq_ignore_ascii_case(net_name))
                        })
                    {
                        ui.colored_label(
                            Color32::from_rgb(255, 190, 70),
                            "Warning: Gerber X2 net differs from IPC-356",
                        );
                    }
                    if ps.is_via {
                        ui.label("Pin: VIA");
                    } else if let Some(cs) = ps.component {
                        let comp = board.interner.resolve(cs).unwrap_or("?");
                        let pin = ps
                            .pin
                            .and_then(|p| board.interner.resolve(p))
                            .unwrap_or("—");
                        ui.label(format!("Pin: {comp}.{pin}"));
                    }
                    if let Some(first_pt) = ps.points.first() {
                        let mask_str = match first_pt.solder_mask_open {
                            Some(true) => "Mask Open",
                            Some(false) => "Tented / Masked",
                            None => "Mask Unknown",
                        };
                        let mid = if ps.is_midpoint { " · Midpoint" } else { "" };
                        ui.small(format!(
                            "Access: {:?} · {mask_str}{mid}",
                            first_pt.resolved_layer
                        ));
                    }
                    if let Some(h) = ps.hole {
                        ui.small(format!(
                            "IPC Drill: {:.3} mm ({})",
                            nm_to_mm(h.diameter_nm),
                            if h.plated { "PTH" } else { "NPTH" }
                        ));
                    }
                }
            }
        }
    });

    action
}

/// Filter chips for the left-drawer Nets & Test Points panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NetsPanelFilter {
    #[default]
    Named,
    All,
    Unconnected,
    Tooling,
}

/// Actions emitted by [`show_nets_panel`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetsPanelAction {
    SelectNet(u32),
    ClearNet,
    FitNet(u32),
    JumpToPoint(PointNm),
}

/// Draw the left-drawer Nets & Test Points browser for an imported IPC-D-356 / logical netlist.
pub fn show_nets_panel(
    ui: &mut egui::Ui,
    board: &Board,
    selected_net: Option<u32>,
    search_query: &mut String,
    filter: &mut NetsPanelFilter,
) -> Option<NetsPanelAction> {
    let mut action = None;

    ui.horizontal(|ui| {
        ui.strong("Nets & Test Points");
        if selected_net.is_some()
            && ui.small_button("Clear").clicked()
        {
            action = Some(NetsPanelAction::ClearNet);
        }
    });
    ui.separator();

    let Some(nl) = &board.netlist else {
        ui.weak("No logical netlist loaded.");
        ui.small("Import an IPC-D-356 / 356A / 356B (.ipc, .356, .d356) file alongside your Gerbers.");
        return action;
    };

    // Compact summary header
    let rev_str = match nl.source_kind {
        Some(NetlistSourceKind::IpcD356) => "IPC-D-356",
        Some(NetlistSourceKind::IpcD356A) => "IPC-D-356A",
        Some(NetlistSourceKind::IpcD356B) => "IPC-D-356B",
        Some(NetlistSourceKind::OdbPP) => "ODB++",
        Some(NetlistSourceKind::Ipc2581) => "IPC-2581",
        Some(NetlistSourceKind::GerberX2) => "Gerber X2",
        None => "Netlist",
    };
    let writer = nl
        .ipc356_extras()
        .and_then(|e| e.writer.as_deref())
        .unwrap_or("Unknown writer");
    let named_count = nl
        .nets
        .iter()
        .filter(|n| n.kind != NetKind::Unconnected)
        .count();
    ui.small(format!(
        "{rev_str} · {writer} · {named_count} nets · {} nodes",
        nl.padstacks.len()
    ));

    // Search + filter chips
    ui.add(
        egui::TextEdit::singleline(search_query)
            .hint_text("Filter nets or RefDes...")
            .desired_width(f32::INFINITY),
    );
    ui.horizontal_wrapped(|ui| {
        ui.selectable_value(filter, NetsPanelFilter::Named, "Named");
        ui.selectable_value(filter, NetsPanelFilter::All, "All");
        ui.selectable_value(filter, NetsPanelFilter::Unconnected, "N/C");
        ui.selectable_value(filter, NetsPanelFilter::Tooling, "Tooling");
    });
    ui.separator();

    let q_low = search_query.trim().to_ascii_lowercase();
    let matching_nets: Vec<u32> = nl
        .nets
        .iter()
        .enumerate()
        .filter_map(|(i, net)| {
            let pass_filter = match *filter {
                NetsPanelFilter::Named => net.kind != NetKind::Unconnected,
                NetsPanelFilter::All => true,
                NetsPanelFilter::Unconnected => net.kind == NetKind::Unconnected,
                NetsPanelFilter::Tooling => net.padstack_indices.iter().any(|&pi| {
                    nl.padstacks
                        .get(pi as usize)
                        .is_some_and(|ps| ps.hole.is_some_and(|h| !h.plated))
                }),
            };
            if !pass_filter {
                return None;
            }
            if !q_low.is_empty() {
                let name = board.interner.resolve(net.name).unwrap_or("");
                let name_hit = name.to_ascii_lowercase().contains(&q_low);
                let comp_hit = !name_hit
                    && net.padstack_indices.iter().any(|&pi| {
                        nl.padstacks
                            .get(pi as usize)
                            .and_then(|ps| ps.component)
                            .and_then(|c| board.interner.resolve(c))
                            .is_some_and(|cs| cs.to_ascii_lowercase().contains(&q_low))
                    });
                if !name_hit && !comp_hit {
                    return None;
                }
            }
            Some(i as u32)
        })
        .collect();

    egui::ScrollArea::vertical().show(ui, |ui| {
        for &net_idx in matching_nets.iter().take(400) {
            let net = &nl.nets[net_idx as usize];
            let name = board.interner.resolve(net.name).unwrap_or("?");
            let is_sel = selected_net == Some(net_idx);
            let vias = net
                .padstack_indices
                .iter()
                .filter(|&&pi| nl.padstacks.get(pi as usize).is_some_and(|p| p.is_via))
                .count();
            let pins = net.padstack_indices.len().saturating_sub(vias);

            ui.horizontal(|ui| {
                let label = format!("{name}  ({pins}p/{vias}v)");
                if ui.selectable_label(is_sel, label).clicked() {
                    action = Some(if is_sel {
                        NetsPanelAction::ClearNet
                    } else {
                        NetsPanelAction::SelectNet(net_idx)
                    });
                }
                if is_sel
                    && ui
                        .small_button("Fit")
                        .on_hover_text("Zoom viewport to fit all nodes on this net")
                        .clicked()
                {
                    action = Some(NetsPanelAction::FitNet(net_idx));
                }
            });

            // Expand pins/vias for the selected net
            if is_sel {
                ui.indent(("net_nodes", net_idx), |ui| {
                    for &pi in net.padstack_indices.iter().take(120) {
                        let Some(ps) = nl.padstacks.get(pi as usize) else {
                            continue;
                        };
                        let node_label = if ps.is_via {
                            "VIA".to_owned()
                        } else if let Some(cs) = ps.component {
                            let c = board.interner.resolve(cs).unwrap_or("?");
                            let p = ps
                                .pin
                                .and_then(|s| board.interner.resolve(s))
                                .unwrap_or("—");
                            format!("{c}.{p}")
                        } else if ps.hole.is_some_and(|h| !h.plated) {
                            "NPTH Tooling".to_owned()
                        } else {
                            "Test Point".to_owned()
                        };
                        let layer_tag = ps
                            .points
                            .first()
                            .map(|pt| match pt.resolved_layer {
                                ResolvedLayer::Top => "Top",
                                ResolvedLayer::Bottom => "Bot",
                                ResolvedLayer::Both => "Thru",
                                ResolvedLayer::Inner(_) => "Inr",
                                ResolvedLayer::Span { .. } => "Span",
                                ResolvedLayer::Unknown => "?",
                            })
                            .unwrap_or("?");
                        let pos = nl.registered_position(ps);
                        if ui
                            .small_button(format!(
                                "{node_label} [{layer_tag}] ({:.2}, {:.2})",
                                nm_to_mm(pos.x),
                                nm_to_mm(pos.y)
                            ))
                            .clicked()
                        {
                            action = Some(NetsPanelAction::JumpToPoint(pos));
                        }
                    }
                    if net.padstack_indices.len() > 120 {
                        ui.weak(format!("... +{} more nodes", net.padstack_indices.len() - 120));
                    }
                });
            }
        }
        if matching_nets.len() > 400 {
            ui.weak(format!(
                "Showing 400 of {} matching nets — narrow search to see more.",
                matching_nets.len()
            ));
        }
    });

    action
}

fn show_raw_primitive_details(
    ui: &mut egui::Ui,
    board: &Board,
    layer: &pcb_ir::Layer,
    prim: &pcb_ir::Primitive,
) {
        // Geometry details
        ui.strong(primitive_kind_title(&prim.kind));
        ui.small(format!(
            "Polarity: {:?} | Draw Order: #{}",
            prim.polarity, prim.draw_order
        ));

        match &prim.kind {
            PrimitiveKind::Flash {
                aperture_id,
                position,
                transform,
            } => {
                show_point_row(ui, "Center", *position);
                if let Some(ap) = layer.apertures.get(aperture_id.0 as usize) {
                    ui.label(format!("Aperture: D{} ({})", ap.d_code, aperture_summary(&ap.shape)));
                }
                if !transform.is_identity() {
                    ui.small(format!(
                        "Transform: scale={:.3}× mirror={:?} rot={:.2}°",
                        transform.scale_f64(),
                        transform.mirror,
                        transform.rotation_udeg as f64 / 1_000_000.0
                    ));
                }
            }
            PrimitiveKind::TraceSegment {
                start,
                end,
                width_nm,
                cap_style,
            } => {
                show_point_row(ui, "Start", *start);
                show_point_row(ui, "End", *end);
                let len = (((end.x - start.x) as f64).hypot((end.y - start.y) as f64)).round() as i64;
                show_dim_row(ui, "Length", len);
                show_dim_row(ui, "Width", *width_nm);
                ui.small(format!("Cap: {cap_style:?}"));
            }
            PrimitiveKind::TraceArc {
                start,
                end,
                center,
                clockwise,
                full_circle,
                width_nm,
            } => {
                show_point_row(ui, "Center", *center);
                show_point_row(ui, "Start", *start);
                show_point_row(ui, "End", *end);
                let r = (((start.x - center.x) as f64).hypot((start.y - center.y) as f64)).round() as i64;
                show_dim_row(ui, "Radius", r);
                show_dim_row(ui, "Width", *width_nm);
                ui.small(format!(
                    "Direction: {}{}",
                    if *clockwise { "CW" } else { "CCW" },
                    if *full_circle { " (360°)" } else { "" }
                ));
            }
            PrimitiveKind::Region { contours } => {
                ui.label(format!("Contours: {}", contours.len()));
                if let Some(bb) = pcb_geom::compute_primitive_bbox(prim, layer) {
                    show_dim_row(ui, "BBox W", bb.width() as i64);
                    show_dim_row(ui, "BBox H", bb.height() as i64);
                }
            }
            PrimitiveKind::DrillHit {
                center,
                finished_diameter_nm,
                plated,
                span,
                is_backdrill,
                tool_number,
            } => {
                show_point_row(ui, "Center", *center);
                show_dim_row(ui, "Finished Dia", *finished_diameter_nm);
                ui.label(format!(
                    "Plating: {} | Span: {span:?}{}",
                    if *plated { "Plated (PTH)" } else { "Non-Plated (NPTH)" },
                    if *is_backdrill { " (Backdrill)" } else { "" }
                ));
                if let Some(t) = tool_number {
                    ui.small(format!("Tool: T{t:02}"));
                }
            }
            PrimitiveKind::DrillSlot {
                path,
                width_nm,
                plated,
                span,
                tool_number,
            } => {
                show_dim_row(ui, "Slot Width", *width_nm);
                ui.label(format!(
                    "Segments: {} | {} | Span: {span:?}",
                    path.len(),
                    if *plated { "PTH" } else { "NPTH" }
                ));
                if let Some(t) = tool_number {
                    ui.small(format!("Tool: T{t:02}"));
                }
            }
            PrimitiveKind::BlockInstance {
                block_id,
                offset,
                transform,
                invert_polarity,
            } => {
                show_point_row(ui, "Offset", *offset);
                ui.small(format!(
                    "Block #{} | invert={invert_polarity} | scale={:.3}× rot={:.1}°",
                    block_id.0,
                    transform.scale_f64(),
                    transform.rotation_udeg as f64 / 1_000_000.0
                ));
            }
        }

        // X2 / X3 Metadata
        if !prim.meta_id.is_none() {
            let meta = board.meta.get(prim.meta_id);
            ui.separator();
            ui.strong("Gerber X2 / X3 Metadata");
            if let Some(af) = meta.aper_function {
                ui.label(format!("Function: {af:?}"));
            }
            if let Some((plus, minus)) = meta.drill_tolerance {
                ui.small(format!(
                    "Tolerance: +{:.3} / -{:.3} mm",
                    nm_to_mm(plus),
                    nm_to_mm(minus)
                ));
            }
            match &meta.nets {
                NetRef::Unassigned => {}
                NetRef::Unconnected => {
                    ui.label("Net: (Unconnected)");
                }
                NetRef::NoConnect => {
                    ui.label("Net: N/C");
                }
                NetRef::Nets(syms) => {
                    let names: Vec<&str> = syms
                        .iter()
                        .filter_map(|&s| board.interner.resolve(s))
                        .collect();
                    if !names.is_empty() {
                        ui.label(format!("Net: {}", names.join(", ")));
                    }
                }
            }
            if let Some(comp_sym) = meta.component_ref
                && let Some(c) = board.interner.resolve(comp_sym)
            {
                ui.label(format!("Component: {c}"));
            }
            if let Some(pin) = &meta.pin_ref {
                let comp = board.interner.resolve(pin.component).unwrap_or("?");
                let pin_s = pin
                    .pin
                    .and_then(|s| board.interner.resolve(s))
                    .unwrap_or("—");
                let func = pin
                    .function
                    .and_then(|s| board.interner.resolve(s))
                    .map(|f| format!(" ({f})"))
                    .unwrap_or_default();
                ui.label(format!("Pin: {comp}.{pin_s}{func}"));
            }
            if let Some(txt) = meta.flash_text.and_then(|s| board.interner.resolve(s)) {
                ui.small(format!("FlashText: {txt}"));
            }
            if let Some(cm) = &meta.component_meta {
                if let Some(val) = cm.value.and_then(|s| board.interner.resolve(s)) {
                    ui.small(format!("Value: {val}"));
                }
                if let Some(mpn) = cm.mpn.and_then(|s| board.interner.resolve(s)) {
                    ui.small(format!("MPN: {mpn}"));
                }
                if let Some(ftp) = cm.footprint.and_then(|s| board.interner.resolve(s)) {
                    ui.small(format!("Footprint: {ftp}"));
                }
                if let Some(rot) = cm.rotation_udeg {
                    ui.small(format!("Rotation: {:.2}°", rot as f64 / 1_000_000.0));
                }
            }
        }
}

/// Format a concise multi-line text summary of a selected feature for clipboard copy (`Ctrl+C`).
pub fn format_selected_feature_summary(
    board: &Board,
    layer_idx: usize,
    prim_idx: usize,
) -> Option<String> {
    use std::fmt::Write as _;

    let layer = board.layers.get(layer_idx)?;
    let prim = layer.primitives.get(prim_idx)?;
    let mut out = String::new();
    let _ = writeln!(out, "Layer: {} ({})", layer.name, role_short_label(layer.role));

    if let Some(comp) = resolve_component_selection(board, layer_idx, prim_idx) {
        if let Some(refdes) = &comp.refdes {
            let _ = writeln!(out, "Component: {refdes} ({})", comp.part_kind.label());
        } else {
            let _ = writeln!(out, "Feature: {}", comp.part_kind.label());
        }
        if let Some(pin) = &comp.pin_label {
            let _ = writeln!(out, "Pin: {pin}");
        }
        if let Some(val) = &comp.value {
            let _ = writeln!(out, "Value: {val}");
        }
        if let Some(ftp) = &comp.footprint {
            let _ = writeln!(out, "Footprint: {ftp}");
        }
        if let Some(mpn) = &comp.mpn {
            let _ = writeln!(out, "MPN: {mpn}");
        }
        if let Some(mount) = comp.mount {
            let _ = writeln!(out, "Mount: {mount:?}");
        }
        if let Some(rot) = comp.rotation_deg {
            let _ = writeln!(out, "Rotation: {rot:.2}°");
        }
        if let Some(h) = comp.height_nm {
            let _ = writeln!(
                out,
                "Height: {:.3} mm ({:.1} mil)",
                nm_to_mm(h),
                nm_to_mil(h)
            );
        }
        if let Some(origin) = comp.origin_nm {
            let _ = writeln!(
                out,
                "Origin: ({:.4}, {:.4}) mm ({:.2}, {:.2}) mil",
                nm_to_mm(origin.x),
                nm_to_mm(origin.y),
                nm_to_mil(origin.x),
                nm_to_mil(origin.y)
            );
        }
        return Some(out);
    }

    let _ = writeln!(
        out,
        "Feature: {} | Polarity: {:?} | Draw Order: #{}",
        primitive_kind_title(&prim.kind),
        prim.polarity,
        prim.draw_order
    );

    match &prim.kind {
        PrimitiveKind::Flash {
            aperture_id,
            position,
            ..
        } => {
            let _ = writeln!(
                out,
                "Center: ({:.4}, {:.4}) mm ({:.2}, {:.2}) mil",
                nm_to_mm(position.x),
                nm_to_mm(position.y),
                nm_to_mil(position.x),
                nm_to_mil(position.y)
            );
            if let Some(ap) = layer.apertures.get(aperture_id.0 as usize) {
                let _ = writeln!(
                    out,
                    "Aperture: D{} ({})",
                    ap.d_code,
                    aperture_summary(&ap.shape)
                );
            }
        }
        PrimitiveKind::TraceSegment {
            start,
            end,
            width_nm,
            ..
        } => {
            let _ = writeln!(
                out,
                "Start: ({:.4}, {:.4}) mm  End: ({:.4}, {:.4}) mm",
                nm_to_mm(start.x),
                nm_to_mm(start.y),
                nm_to_mm(end.x),
                nm_to_mm(end.y)
            );
            let _ = writeln!(
                out,
                "Width: {:.4} mm ({:.2} mil)",
                nm_to_mm(*width_nm),
                nm_to_mil(*width_nm)
            );
        }
        PrimitiveKind::TraceArc {
            start,
            end,
            center,
            width_nm,
            clockwise,
            ..
        } => {
            let _ = writeln!(
                out,
                "Arc ({}): Start ({:.4}, {:.4}) -> End ({:.4}, {:.4}) Center ({:.4}, {:.4}) mm",
                if *clockwise { "CW" } else { "CCW" },
                nm_to_mm(start.x),
                nm_to_mm(start.y),
                nm_to_mm(end.x),
                nm_to_mm(end.y),
                nm_to_mm(center.x),
                nm_to_mm(center.y)
            );
            let _ = writeln!(
                out,
                "Width: {:.4} mm ({:.2} mil)",
                nm_to_mm(*width_nm),
                nm_to_mil(*width_nm)
            );
        }
        PrimitiveKind::Region { contours } => {
            let _ = writeln!(out, "Contours: {}", contours.len());
        }
        PrimitiveKind::DrillHit {
            center,
            finished_diameter_nm,
            plated,
            tool_number,
            ..
        } => {
            let _ = writeln!(
                out,
                "Center: ({:.4}, {:.4}) mm ({:.2}, {:.2}) mil",
                nm_to_mm(center.x),
                nm_to_mm(center.y),
                nm_to_mil(center.x),
                nm_to_mil(center.y)
            );
            let _ = writeln!(
                out,
                "Finished Dia: {:.4} mm ({:.2} mil) | {}",
                nm_to_mm(*finished_diameter_nm),
                nm_to_mil(*finished_diameter_nm),
                if *plated { "PTH" } else { "NPTH" }
            );
            if let Some(t) = tool_number {
                let _ = writeln!(out, "Tool: T{t:02}");
            }
        }
        PrimitiveKind::DrillSlot {
            path,
            width_nm,
            plated,
            tool_number,
            ..
        } => {
            let _ = writeln!(
                out,
                "Slot Width: {:.4} mm ({:.2} mil) | Segments: {} | {}",
                nm_to_mm(*width_nm),
                nm_to_mil(*width_nm),
                path.len(),
                if *plated { "PTH" } else { "NPTH" }
            );
            if let Some(t) = tool_number {
                let _ = writeln!(out, "Tool: T{t:02}");
            }
        }
        PrimitiveKind::BlockInstance {
            block_id, offset, ..
        } => {
            let _ = writeln!(
                out,
                "Block #{} @ ({:.4}, {:.4}) mm",
                block_id.0,
                nm_to_mm(offset.x),
                nm_to_mm(offset.y)
            );
        }
    }

    if !prim.meta_id.is_none() {
        let meta = board.meta.get(prim.meta_id);
        if let Some(af) = meta.aper_function {
            let _ = writeln!(out, "Function: {af:?}");
        }
        match &meta.nets {
            NetRef::Unassigned => {}
            NetRef::Unconnected => {
                let _ = writeln!(out, "Net: (Unconnected)");
            }
            NetRef::NoConnect => {
                let _ = writeln!(out, "Net: N/C");
            }
            NetRef::Nets(syms) => {
                let names: Vec<&str> = syms
                    .iter()
                    .filter_map(|&s| board.interner.resolve(s))
                    .collect();
                if !names.is_empty() {
                    let _ = writeln!(out, "Net: {}", names.join(", "));
                }
            }
        }
        if let Some(comp) = meta.component_ref.and_then(|s| board.interner.resolve(s)) {
            let _ = writeln!(out, "Component: {comp}");
        }
        if let Some(pin) = &meta.pin_ref {
            let comp = board.interner.resolve(pin.component).unwrap_or("?");
            let pin_s = pin
                .pin
                .and_then(|s| board.interner.resolve(s))
                .unwrap_or("—");
            let _ = writeln!(out, "Pin: {comp}.{pin_s}");
        }
    }

    Some(out.trim_end().to_string())
}

/// Command & Jump Palette (`Ctrl+K` / `/` / `Ctrl+F`) action result.
#[derive(Debug)]
pub enum PaletteAction {
    JumpToPoint(PointNm),
    FocusLayer(usize),
    SelectFeature(usize, usize, PointNm),
    OpenSettings,
    SelectNet(u32),
}

/// Draw the Command & Jump Palette modal for jumping to `(x, y)`, layers, components, or nets.
pub fn show_command_palette(
    ctx: &egui::Context,
    open: &mut bool,
    query: &mut String,
    board: Option<&Board>,
) -> Option<PaletteAction> {
    if !*open {
        return None;
    }
    let mut action = None;
    let mut keep_open = *open;

    egui::Window::new("Command & Jump Palette (Ctrl+K)")
        .collapsible(false)
        .resizable(true)
        .default_width(480.0)
        .anchor(egui::Align2::CENTER_TOP, egui::vec2(0.0, 64.0))
        .open(&mut keep_open)
        .show(ctx, |ui| {
            let resp = ui.add(
                egui::TextEdit::singleline(query)
                    .hint_text("Jump to x,y (mm), layer name, component refdes, or net...")
                    .desired_width(f32::INFINITY),
            );
            resp.request_focus();

            let q = query.trim();
            let q_low = q.to_ascii_lowercase();
            ui.separator();

            // 0. Quick app actions
            if (q_low.is_empty()
                || "settings".contains(&q_low)
                || "preferences".contains(&q_low)
                || "config".contains(&q_low))
                && ui
                    .selectable_label(false, "[Action] Open Settings (Ctrl+,)")
                    .clicked()
            {
                action = Some(PaletteAction::OpenSettings);
            }

            // 1. Parse coordinate jump like "12.5, 8.0" or "12.5 8.0"
            if let Some(pt) = parse_coord_query(q) {
                let label = format!(
                    "Jump to ({:.3} mm, {:.3} mm)",
                    nm_to_mm(pt.x),
                    nm_to_mm(pt.y)
                );
                if ui.button(label).clicked() || ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    action = Some(PaletteAction::JumpToPoint(pt));
                }
            }

            // 2. Search layers, components, and nets
            if let Some(board) = board {
                egui::ScrollArea::vertical().max_height(280.0).show(ui, |ui| {
                    let mut shown = 0usize;

                    // Matching layers
                    for (li, layer) in board.layers.iter().enumerate() {
                        if q_low.is_empty()
                            || layer.name.to_ascii_lowercase().contains(&q_low)
                            || layer.source_filename.to_ascii_lowercase().contains(&q_low)
                        {
                            if ui
                                .selectable_label(false, format!("[Layer] {}", layer.name))
                                .clicked()
                            {
                                action = Some(PaletteAction::FocusLayer(li));
                            }
                            shown += 1;
                            if shown >= 30 {
                                break;
                            }
                        }
                    }

                    // Matching IPC-356 logical nets & pins (when query is non-empty)
                    if !q_low.is_empty()
                        && shown < 40
                        && let Some(nl) = &board.netlist
                    {
                        for (ni, net) in nl.nets.iter().enumerate() {
                            if net.kind == NetKind::Unconnected {
                                continue;
                            }
                            if let Some(name) = board.interner.resolve(net.name)
                                && name.to_ascii_lowercase().contains(&q_low)
                            {
                                let label = format!(
                                    "[IPC Net] {name} ({} nodes)",
                                    net.padstack_indices.len()
                                );
                                if ui.selectable_label(false, label).clicked() {
                                    action = Some(PaletteAction::SelectNet(ni as u32));
                                }
                                shown += 1;
                                if shown >= 40 {
                                    break;
                                }
                            }
                        }
                        if shown < 40 {
                            for ps in &nl.padstacks {
                                let Some(cs) = ps.component else {
                                    continue;
                                };
                                let Some(comp) = board.interner.resolve(cs) else {
                                    continue;
                                };
                                let pin = ps
                                    .pin
                                    .and_then(|s| board.interner.resolve(s))
                                    .unwrap_or("");
                                let full_pin = if pin.is_empty() {
                                    comp.to_owned()
                                } else {
                                    format!("{comp}.{pin}")
                                };
                                if full_pin.to_ascii_lowercase().contains(&q_low) {
                                    let net_s = nl
                                        .nets
                                        .get(ps.net_idx as usize)
                                        .and_then(|n| board.interner.resolve(n.name))
                                        .unwrap_or("?");
                                    let label = format!("[IPC Pin] {full_pin} ({net_s})");
                                    if ui.selectable_label(false, label).clicked() {
                                        action = Some(PaletteAction::JumpToPoint(
                                            nl.registered_position(ps),
                                        ));
                                    }
                                    shown += 1;
                                    if shown >= 40 {
                                        break;
                                    }
                                }
                            }
                        }
                    }

                    // Matching components / nets (only when query is non-empty)
                    if !q_low.is_empty() && shown < 40 {
                        for (li, layer) in board.layers.iter().enumerate() {
                            for (pi, prim) in layer.primitives.iter().enumerate() {
                                if prim.meta_id.is_none() {
                                    continue;
                                }
                                let meta = board.meta.get(prim.meta_id);
                                let mut matched_label: Option<String> = None;
                                if let Some(cs) = meta.component_ref
                                    && let Some(c) = board.interner.resolve(cs)
                                    && c.to_ascii_lowercase().contains(&q_low)
                                {
                                    matched_label = Some(format!("[Comp] {c} ({})", layer.name));
                                } else if let NetRef::Nets(syms) = &meta.nets {
                                    for &s in syms {
                                        if let Some(n) = board.interner.resolve(s)
                                            && n.to_ascii_lowercase().contains(&q_low)
                                        {
                                            matched_label =
                                                Some(format!("[Net] {n} ({})", layer.name));
                                            break;
                                        }
                                    }
                                }

                                if let Some(label) = matched_label
                                    && let Some(bb) = pcb_geom::compute_primitive_bbox(prim, layer)
                                {
                                    if ui.selectable_label(false, label).clicked() {
                                        action =
                                            Some(PaletteAction::SelectFeature(li, pi, bb.center()));
                                    }
                                    shown += 1;
                                    if shown >= 40 {
                                        break;
                                    }
                                }
                            }
                            if shown >= 40 {
                                break;
                            }
                        }
                    }
                });
            }
        });

    if action.is_some() || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        *open = false;
    } else {
        *open = keep_open;
    }
    action
}

fn layer_type_badge(layer: &Layer) -> String {
    match layer.role {
        LayerRole::Copper { index, .. } => format!("GBR CU L{index}"),
        LayerRole::Outline { .. } => "GBR OL".into(),
        LayerRole::Silkscreen { side: Side::Top, .. } => "GBR SS T".into(),
        LayerRole::Silkscreen {
            side: Side::Bottom, ..
        } => "GBR SS B".into(),
        LayerRole::SolderMask { side: Side::Top, .. } => "GBR SM T".into(),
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
        LayerRole::Component { side: Side::Top, .. } => "PNP T".into(),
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
        LayerRole::Unknown => "?".into(),
    }
}

fn layer_group_id(role: LayerRole) -> u8 {
    match role {
        LayerRole::Drill { .. } => 0,
        LayerRole::Outline { .. } => 1,
        LayerRole::Component { side: Side::Top, .. } => 2,
        LayerRole::Silkscreen { side: Side::Top, .. } => 3,
        LayerRole::Paste { side: Side::Top } => 4,
        LayerRole::SolderMask { side: Side::Top, .. } => 5,
        LayerRole::Copper { .. } => 6,
        LayerRole::SolderMask {
            side: Side::Bottom, ..
        } => 7,
        LayerRole::Paste { side: Side::Bottom } => 8,
        LayerRole::Silkscreen {
            side: Side::Bottom, ..
        } => 9,
        LayerRole::Component {
            side: Side::Bottom, ..
        } => 10,
        LayerRole::VScore { .. } => 11,
        LayerRole::Drawing(DrawingKind::Assembly) => 12,
        LayerRole::Drawing(DrawingKind::DrillMap) => 13,
        LayerRole::Drawing(_) => 14,
        LayerRole::Unknown => 15,
    }
}

pub fn primitive_kind_title(kind: &PrimitiveKind) -> &'static str {
    match kind {
        PrimitiveKind::Flash { .. } => "Pad / Flash",
        PrimitiveKind::TraceSegment { .. } => "Trace Segment",
        PrimitiveKind::TraceArc { .. } => "Trace Arc",
        PrimitiveKind::Region { .. } => "Region / Pour",
        PrimitiveKind::DrillHit { .. } => "Drill Hit",
        PrimitiveKind::DrillSlot { .. } => "Routed Slot",
        PrimitiveKind::BlockInstance { .. } => "Block Instance",
    }
}

pub fn aperture_summary(shape: &ApertureShape) -> String {
    match shape {
        ApertureShape::Circle {
            diameter_nm,
            hole_diameter_nm,
        } => match hole_diameter_nm {
            Some(h) => format!("Circle Ø{:.3} mm (hole {:.3})", nm_to_mm(*diameter_nm), nm_to_mm(*h)),
            None => format!("Circle Ø{:.3} mm", nm_to_mm(*diameter_nm)),
        },
        ApertureShape::Rectangle {
            width_nm,
            height_nm,
            ..
        } => format!("Rect {:.3}×{:.3} mm", nm_to_mm(*width_nm), nm_to_mm(*height_nm)),
        ApertureShape::Obround {
            width_nm,
            height_nm,
            ..
        } => format!("Obround {:.3}×{:.3} mm", nm_to_mm(*width_nm), nm_to_mm(*height_nm)),
        ApertureShape::Polygon {
            outer_diameter_nm,
            vertices,
            ..
        } => format!("Polygon {vertices}v Ø{:.3} mm", nm_to_mm(*outer_diameter_nm)),
        ApertureShape::Macro(m) => format!("Macro ({} polys)", m.polygons.len()),
    }
}

fn show_point_row(ui: &mut egui::Ui, label: &str, pt: PointNm) {
    ui.monospace(format!(
        "{label}: ({:.3}, {:.3}) mm ({:.1}, {:.1} mil)",
        nm_to_mm(pt.x),
        nm_to_mm(pt.y),
        nm_to_mil(pt.x),
        nm_to_mil(pt.y)
    ));
}

fn show_dim_row(ui: &mut egui::Ui, label: &str, nm: i64) {
    ui.monospace(format!(
        "{label}: {:.3} mm ({:.2} mil)",
        nm_to_mm(nm),
        nm_to_mil(nm)
    ));
}

fn parse_coord_query(q: &str) -> Option<PointNm> {
    let parts: Vec<&str> = q
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|s| !s.is_empty())
        .collect();
    if parts.len() != 2 {
        return None;
    }
    let parse_val = |s: &str| -> Option<i64> {
        let lower = s.to_ascii_lowercase();
        if let Some(v) = lower.strip_suffix("mil") {
            let n: f64 = v.parse().ok()?;
            Some((n * 25_400.0).round() as i64)
        } else {
            let v = lower.strip_suffix("mm").unwrap_or(&lower);
            let n: f64 = v.parse().ok()?;
            Some((n * 1_000_000.0).round() as i64)
        }
    };
    Some(PointNm::new(parse_val(parts[0])?, parse_val(parts[1])?))
}
