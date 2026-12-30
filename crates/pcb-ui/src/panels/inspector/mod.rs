//! Feature Inspector panel with overlap pager, aligned property cards, right-click copy menus,
//! X2/X3 metadata, and spatial IPC-D-356 netlist cross-referencing.

use egui::RichText;
use pcb_drc::{DrcReport, PreflightReport};
use pcb_geom::NetlistSpatialIndex;
use pcb_ir::{Board, LayerDisplay, MountType, PhysicalNetId, PhysicalNetlist, PointNm};

use crate::component::resolve_component_selection;
use crate::config::UnitsConfig;
use crate::icons::{Icon, tinted_icon_button};
use crate::widgets::{FONT_SIZE_HERO, secondary_text_color};

mod primitive;
mod selections;
mod summary;
mod widgets;

use primitive::{
    show_hero_badges, show_ipc356_section, show_layer_chip, show_raw_primitive_sections,
};
use selections::{
    show_drc_violation_section, show_multi_selection_inspector, show_net_selection_inspector,
    show_preflight_finding_inspector,
};
pub(super) use summary::aperture_summary;
pub use summary::{format_selected_feature_summary, primitive_kind_title};
pub(super) use widgets::{
    badge_pill, inspector_card, inspector_hero, kv_dim_row, kv_grid, kv_point_row, kv_text_row,
    section_eyebrow,
};
use widgets::{kv_value_row, section_divider};

/// Unified selection state synced across Canvas, Nets panel, Pre-Flight/DRC drawers, and Inspector (`CAM-11`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ActiveSelection {
    #[default]
    None,
    Primitive(usize, usize),
    Multi(Vec<(usize, usize)>),
    Net(u32),
    PreflightFinding(usize),
    /// Geometric DRC violation index into [`DrcReport::violations`].
    DrcViolation(usize),
    /// Extracted physical (copper-connectivity) net.
    PhysicalNet(PhysicalNetId),
}

/// Action returned by [`show_inspector_panel`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InspectorAction {
    CycleOverlap(isize),
    SelectNet(u32),
    JumpToPoint(PointNm),
    CopyAll,
    CopyValue { text: String, label: String },
    AlignToSelection,
    HighlightPhysicalNet(PhysicalNetId),
    FitPhysicalNet(PhysicalNetId),
    ToggleDrcWaiver(usize),
    OpenExcellonFormatOverride(usize),
    AutoAlignDrillLayer(usize),
    OpenDefineOutline,
    ConfirmGuessedOutline,
    SoloLayer(usize),
}

/// Draw the right-hand Feature Inspector dock with `1 / N` overlap pager, `Copy All`,
/// aligned property cards, right-click copy menus, X2/X3 metadata, multi-selection aggregate view,
/// center-to-center distance card, unified Net / Pre-Flight / DRC selection views, and IPC-D-356 netlist lookup.
#[allow(clippy::too_many_arguments)]
pub fn show_inspector_panel(
    ui: &mut egui::Ui,
    board: Option<&Board>,
    layer_displays: &[LayerDisplay],
    overlap_stack: &[(usize, usize)],
    overlap_index: usize,
    multi_selection: &[(usize, usize)],
    active_selection: &ActiveSelection,
    preflight_report: Option<&PreflightReport>,
    drc_report: Option<&DrcReport>,
    netlist_index: Option<&NetlistSpatialIndex>,
    physical_netlist: Option<&PhysicalNetlist>,
    solo_layer: Option<usize>,
    units: &UnitsConfig,
) -> Option<InspectorAction> {
    let mut action = None;
    let has_selection = board.is_some() && overlap_stack.get(overlap_index).is_some();
    // Use crisp high-contrast foreground (white in Dark theme, black in Light theme) matching Layers panel
    ui.visuals_mut().override_text_color = Some(ui.visuals().strong_text_color());

    ui.horizontal(|ui| {
        ui.strong("Inspector");
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if overlap_stack.len() > 1 {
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
                ui.label(format!("{} / {}", overlap_index + 1, overlap_stack.len()));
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
            }
            if has_selection
                && tinted_icon_button(ui, Icon::Copy, 13.0, ui.visuals().text_color(), false)
                    .on_hover_text("Copy all feature details (Ctrl+C)")
                    .clicked()
            {
                action = Some(InspectorAction::CopyAll);
            }
        });
    });
    ui.separator();

    let Some(board) = board else {
        ui.add_space(6.0);
        ui.colored_label(
            secondary_text_color(ui.visuals().dark_mode),
            "No board loaded.",
        );
        return action;
    };

    if multi_selection.len() > 1 {
        show_multi_selection_inspector(ui, board, multi_selection, units, &mut action);
        return action;
    }

    // Unified Net or Pre-Flight Finding inspector views when no primitive is overriding
    match *active_selection {
        ActiveSelection::Net(net_idx) if overlap_stack.is_empty() => {
            show_net_selection_inspector(ui, board, net_idx, units, &mut action);
            return action;
        }
        ActiveSelection::PhysicalNet(id) if overlap_stack.is_empty() => {
            if let Some(pnl) = physical_netlist {
                super::net_stackup::show_physical_net_inspector(
                    ui,
                    board,
                    pnl,
                    id,
                    layer_displays,
                    units,
                    &mut action,
                );
                return action;
            }
        }
        ActiveSelection::PreflightFinding(row_idx) if overlap_stack.is_empty() => {
            if let Some(report) = preflight_report
                && let Some(finding) = report.findings.get(row_idx)
            {
                show_preflight_finding_inspector(ui, finding, solo_layer, units, &mut action);
                return action;
            }
        }
        ActiveSelection::DrcViolation(row_idx) if overlap_stack.is_empty() => {
            if let Some(report) = drc_report
                && let Some(violation) = report.violations.get(row_idx)
            {
                show_drc_violation_section(
                    ui,
                    board,
                    layer_displays,
                    row_idx,
                    violation,
                    physical_netlist,
                    units,
                    &mut action,
                );
                return action;
            }
        }
        _ => {}
    }

    let Some(&(layer_idx, prim_idx)) = overlap_stack.get(overlap_index) else {
        ui.add_space(6.0);
        ui.label(
            "Click any feature on the canvas to inspect coordinates, aperture, and netlist metadata. Shift+Click 2 pads/drills for Center-to-Center distance, or Shift+Drag to box-select.",
        );
        return action;
    };

    let Some(layer) = board.layers.get(layer_idx) else {
        return action;
    };
    let Some(prim) = layer.primitives.get(prim_idx) else {
        return action;
    };

    let layer_rgb = layer_displays
        .get(layer_idx)
        .map_or(layer.display.color_rgb, |d| d.color_rgb);

    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.add_space(2.0);
            if ui
                .small_button("Align Another Layer to Selection")
                .on_hover_text("Lock this feature as reference and align another layer to it")
                .clicked()
            {
                action = Some(InspectorAction::AlignToSelection);
            }
            ui.add_space(4.0);

            if let Some(comp) = resolve_component_selection(board, layer_idx, prim_idx) {
                // ── Component Hero Header ─────────────────────────────────────────
                inspector_hero(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        let title = comp.refdes.as_deref().unwrap_or(comp.part_kind.label());
                        ui.label(RichText::new(title).size(FONT_SIZE_HERO).strong());
                        if let Some(mount) = comp.mount {
                            let label = match mount {
                                MountType::Smd => "SMD",
                                MountType::ThroughHole => "THT",
                                MountType::Pressfit => "Pressfit",
                                MountType::Other => "Other",
                            };
                            badge_pill(ui, label);
                        }
                        if let Some(side) = comp.side_label {
                            badge_pill(ui, side);
                        }
                    });
                    if let Some(val) = &comp.value {
                        ui.label(format!("{} · {val}", comp.part_kind.label()));
                    } else {
                        ui.label(comp.part_kind.label());
                    }
                    ui.add_space(4.0);
                    show_layer_chip(ui, layer, layer_rgb, &mut action);
                });

                // ── Component Properties Card ─────────────────────────────────────
                section_eyebrow(ui, "COMPONENT");
                inspector_card(ui, |ui| {
                    kv_grid(ui, "inspector_component_grid", |ui| {
                        if let Some(pin) = &comp.pin_label {
                            kv_text_row(ui, "Pin", pin, &mut action);
                        }
                        if let Some(val) = &comp.value {
                            kv_text_row(ui, "Value", val, &mut action);
                        }
                        if let Some(ftp) = &comp.footprint {
                            kv_text_row(ui, "Footprint", ftp, &mut action);
                        }
                        if let Some(mpn) = &comp.mpn {
                            kv_text_row(ui, "MPN", mpn, &mut action);
                        }
                        if let Some(origin) = comp.origin_nm {
                            kv_point_row(ui, "Origin", origin, units, &mut action);
                        }
                        if let Some(rot) = comp.rotation_deg {
                            let deg = format!("{rot:.2}°");
                            let bare = format!("{rot:.2}");
                            kv_value_row(
                                ui,
                                "Rotation",
                                &deg,
                                &deg,
                                &[("Copy number only", bare)],
                                &mut action,
                            );
                        }
                        if let Some(h) = comp.height_nm {
                            kv_dim_row(ui, "Height", h, units, &mut action);
                        }
                    });
                });

                ui.add_space(10.0);
                section_divider(ui);
                ui.add_space(6.0);
                egui::CollapsingHeader::new("Raw Geometry Details")
                    .default_open(false)
                    .show(ui, |ui| {
                        show_raw_primitive_sections(ui, board, layer, prim, units, &mut action);
                    });
            } else {
                // ── Feature Hero Header ───────────────────────────────────────────
                inspector_hero(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new(primitive_kind_title(&prim.kind))
                                .size(FONT_SIZE_HERO)
                                .strong(),
                        );
                        show_hero_badges(ui, prim);
                    });
                    ui.add_space(4.0);
                    show_layer_chip(ui, layer, layer_rgb, &mut action);
                });

                show_raw_primitive_sections(ui, board, layer, prim, units, &mut action);
            }

            // ── IPC-D-356 Logical Netlist Cross-Reference ─────────────────────────
            show_ipc356_section(ui, board, layer, prim, netlist_index, units, &mut action);
            if let Some(pnl) = physical_netlist {
                super::net_stackup::show_primitive_physical_net_card(
                    ui,
                    pnl,
                    layer,
                    layer_idx,
                    prim_idx,
                    &mut action,
                );
            }

            // ── Collapsible Advanced Row (Draw order, Layer ID, Legacy %LN) ───────
            ui.add_space(10.0);
            section_divider(ui);
            ui.add_space(6.0);
            egui::CollapsingHeader::new("Advanced")
                .default_open(false)
                .show(ui, |ui| {
                    kv_grid(ui, "inspector_advanced_grid", |ui| {
                        kv_text_row(
                            ui,
                            "Draw Order",
                            &format!("#{}", prim.draw_order),
                            &mut action,
                        );
                        if let Some(leg) = &layer.legacy_meta
                            && !leg.level_names.is_empty()
                        {
                            let joined = leg.level_names.join(", ");
                            kv_text_row(ui, "Level (%LN)", &joined, &mut action);
                        }
                    });
                });
            ui.add_space(12.0);
        });

    action
}
