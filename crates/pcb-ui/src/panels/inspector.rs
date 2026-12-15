//! Feature Inspector panel with overlap pager, aligned property cards, right-click copy menus,
//! X2/X3 metadata, and spatial IPC-D-356 netlist cross-referencing.

use egui::{Color32, CornerRadius, Margin, RichText};
use pcb_drc::{PreflightReport, PreflightSeverity};
use pcb_geom::{NetlistSpatialIndex, center_to_center_distance, compute_primitive_bbox};
use pcb_ir::{
    ApertureShape, BBoxNm, Board, CapStyle, ContourSegment, LayerDisplay, LayerSpan, MountType,
    NetKind, NetRef, PhysicalNetId, PhysicalNetlist, PointNm, Polarity, PrimitiveKind,
    ResolvedLayer,
};

use crate::component::resolve_component_selection;
use crate::config::UnitsConfig;
use crate::icons::{Icon, tinted_icon_button};
use crate::import_dialog::role_short_label;
use crate::widgets::secondary_text_color;

/// Unified selection state synced across Canvas, Nets panel, Pre-Flight drawer, and Inspector (`CAM-11`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ActiveSelection {
    #[default]
    None,
    Primitive(usize, usize),
    Multi(Vec<(usize, usize)>),
    Net(u32),
    PreflightFinding(usize),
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
}

/// Draw the right-hand Feature Inspector dock with `1 / N` overlap pager, `Copy All`,
/// aligned property cards, right-click copy menus, X2/X3 metadata, multi-selection aggregate view,
/// center-to-center distance card, unified Net / Pre-Flight selection views, and IPC-D-356 netlist lookup.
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
    netlist_index: Option<&NetlistSpatialIndex>,
    physical_netlist: Option<&PhysicalNetlist>,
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
                show_preflight_finding_inspector(ui, finding, units, &mut action);
                return action;
            }
        }
        _ => {}
    }

    let Some(&(layer_idx, prim_idx)) = overlap_stack.get(overlap_index) else {
        ui.add_space(6.0);
        ui.label(
            "Click any feature on the canvas to inspect coordinates, aperture, and netlist metadata. Hold Shift+Drag to box-select multiple objects.",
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
                // ── Component Hero Card ───────────────────────────────────────────
                inspector_card(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        let title = comp.refdes.as_deref().unwrap_or(comp.part_kind.label());
                        ui.label(RichText::new(title).size(15.0).strong());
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

                ui.add_space(8.0);
                egui::CollapsingHeader::new("Raw Geometry Details")
                    .default_open(false)
                    .show(ui, |ui| {
                        show_raw_primitive_sections(ui, board, layer, prim, units, &mut action);
                    });
            } else {
                // ── Feature Hero Card ─────────────────────────────────────────────
                inspector_card(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new(primitive_kind_title(&prim.kind))
                                .size(15.0)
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
            ui.add_space(8.0);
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
            ui.add_space(4.0);
        });

    action
}

fn show_hero_badges(ui: &mut egui::Ui, prim: &pcb_ir::Primitive) {
    if prim.polarity == Polarity::Clear {
        badge_pill(ui, "Clear");
    }
    match &prim.kind {
        PrimitiveKind::DrillHit {
            plated,
            span,
            is_backdrill,
            ..
        } => {
            badge_pill(ui, if *plated { "PTH" } else { "NPTH" });
            badge_pill(ui, &format_layer_span(*span));
            if *is_backdrill {
                badge_pill(ui, "Backdrill");
            }
        }
        PrimitiveKind::DrillSlot { plated, span, .. } => {
            badge_pill(ui, if *plated { "PTH" } else { "NPTH" });
            badge_pill(ui, &format_layer_span(*span));
        }
        PrimitiveKind::TraceSegment { cap_style, .. } => {
            let cap = match cap_style {
                CapStyle::Round => "Round Cap",
                CapStyle::Square => "Square Cap",
            };
            badge_pill(ui, cap);
        }
        PrimitiveKind::TraceArc {
            clockwise,
            full_circle,
            ..
        } => {
            badge_pill(ui, if *clockwise { "CW" } else { "CCW" });
            if *full_circle {
                badge_pill(ui, "360°");
            }
        }
        _ => {}
    }
}

fn show_layer_chip(
    ui: &mut egui::Ui,
    layer: &pcb_ir::Layer,
    rgb: [u8; 3],
    action: &mut Option<InspectorAction>,
) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let (rect, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
        ui.painter()
            .rect_filled(rect, 2.0, Color32::from_rgb(rgb[0], rgb[1], rgb[2]));
        ui.painter().rect_stroke(
            rect,
            2.0,
            ui.visuals().widgets.noninteractive.bg_stroke,
            egui::StrokeKind::Inside,
        );
        let name_resp = ui
            .add(egui::Label::new(RichText::new(&layer.name).strong()).sense(egui::Sense::click()));
        name_resp.context_menu(|ui| {
            if ui.button(format!("Copy \"{}\"", layer.name)).clicked() {
                *action = Some(InspectorAction::CopyValue {
                    text: layer.name.clone(),
                    label: layer.name.clone(),
                });
                ui.close();
            }
        });
        ui.label(format!("· {}", role_short_label(layer.role)));
    });
}

fn show_raw_primitive_sections(
    ui: &mut egui::Ui,
    board: &Board,
    layer: &pcb_ir::Layer,
    prim: &pcb_ir::Primitive,
    units: &UnitsConfig,
    action: &mut Option<InspectorAction>,
) {
    let meta = if prim.meta_id.is_none() {
        None
    } else {
        Some(board.meta.get(prim.meta_id))
    };
    let is_drill_or_slot = matches!(
        prim.kind,
        PrimitiveKind::DrillHit { .. } | PrimitiveKind::DrillSlot { .. }
    );
    let folded_tolerance = if is_drill_or_slot {
        meta.and_then(|m| m.drill_tolerance)
    } else {
        None
    };

    // ── Geometry Card ─────────────────────────────────────────────────────────
    section_eyebrow(ui, "GEOMETRY");
    inspector_card(ui, |ui| {
        kv_grid(ui, "inspector_geom_grid", |ui| match &prim.kind {
            PrimitiveKind::Flash {
                aperture_id,
                position,
                transform,
            } => {
                kv_point_row(ui, "Center", *position, units, action);
                if let Some(ap) = layer.apertures.get(aperture_id.0 as usize) {
                    let d_code = format!("D{}", ap.d_code);
                    kv_text_row(ui, "Aperture", &d_code, action);
                    let shape_s = aperture_summary(&ap.shape, units);
                    kv_text_row(ui, "Shape", &shape_s, action);
                    if let ApertureShape::Macro(mac) = &ap.shape {
                        let tpl_name = board.interner.resolve(mac.template_name).unwrap_or("Macro");
                        kv_text_row(ui, "Template", tpl_name, action);
                        kv_text_row(ui, "Macro Polys", &mac.polygons.len().to_string(), action);
                    }
                }
                if !transform.is_identity() {
                    let t_str = format!(
                        "{:.3}× · {:?} · {:.2}°",
                        transform.scale_f64(),
                        transform.mirror,
                        transform.rotation_udeg as f64 / 1_000_000.0
                    );
                    kv_text_row(ui, "Transform", &t_str, action);
                }
            }
            PrimitiveKind::TraceSegment {
                start,
                end,
                width_nm,
                ..
            } => {
                kv_dim_row(ui, "Width", *width_nm, units, action);
                let len =
                    (((end.x - start.x) as f64).hypot((end.y - start.y) as f64)).round() as i64;
                kv_dim_row(ui, "Length", len, units, action);
                kv_point_row(ui, "Start", *start, units, action);
                kv_point_row(ui, "End", *end, units, action);
            }
            PrimitiveKind::TraceArc {
                start,
                end,
                center,
                clockwise,
                full_circle,
                width_nm,
            } => {
                kv_dim_row(ui, "Width", *width_nm, units, action);
                let r = (((start.x - center.x) as f64).hypot((start.y - center.y) as f64)).round()
                    as i64;
                kv_dim_row(ui, "Radius", r, units, action);
                let a0 = ((start.y - center.y) as f64)
                    .atan2((start.x - center.x) as f64)
                    .to_degrees();
                let a1 = ((end.y - center.y) as f64)
                    .atan2((end.x - center.x) as f64)
                    .to_degrees();
                let norm = |deg: f64| deg.rem_euclid(360.0);
                let start_deg = norm(a0);
                let end_deg = norm(a1);
                let sweep_deg = if *full_circle {
                    360.0
                } else {
                    let raw = if *clockwise {
                        start_deg - end_deg
                    } else {
                        end_deg - start_deg
                    };
                    let s = raw.rem_euclid(360.0);
                    if s < 1e-6 { 360.0 } else { s }
                };
                kv_text_row(
                    ui,
                    "Direction",
                    if *clockwise { "CW" } else { "CCW" },
                    action,
                );
                kv_text_row(ui, "Start Angle", &format!("{start_deg:.2}°"), action);
                kv_text_row(ui, "End Angle", &format!("{end_deg:.2}°"), action);
                kv_text_row(ui, "Sweep Angle", &format!("{sweep_deg:.2}°"), action);
                kv_point_row(ui, "Center", *center, units, action);
                kv_point_row(ui, "Start", *start, units, action);
                kv_point_row(ui, "End", *end, units, action);
            }
            PrimitiveKind::Region { contours } => {
                let total_verts: usize = contours.iter().map(|c| c.segments.len()).sum();
                kv_text_row(ui, "Contours", &contours.len().to_string(), action);
                kv_text_row(ui, "Vertices", &total_verts.to_string(), action);
                if let Some(bb) = pcb_geom::compute_primitive_bbox(prim, layer) {
                    kv_dim_row(ui, "Width", bb.width() as i64, units, action);
                    kv_dim_row(ui, "Height", bb.height() as i64, units, action);
                    kv_point_row(ui, "Center", bb.center(), units, action);
                }
            }
            PrimitiveKind::DrillHit {
                center,
                finished_diameter_nm,
                tool_number,
                ..
            } => {
                kv_point_row(ui, "Center", *center, units, action);
                kv_dim_row(ui, "Diameter", *finished_diameter_nm, units, action);
                if let Some(t) = tool_number {
                    let tool = format!("T{t:02}");
                    kv_text_row(ui, "Tool", &tool, action);
                }
                if let Some((plus, minus)) = folded_tolerance {
                    let tol = format!(
                        "+{} / -{} {}",
                        units.format_val(plus),
                        units.format_val(minus),
                        units.suffix()
                    );
                    let bare =
                        format!("+{} / -{}", units.format_val(plus), units.format_val(minus));
                    kv_value_row(
                        ui,
                        "Tolerance",
                        &tol,
                        &tol,
                        &[("Copy without unit", bare)],
                        action,
                    );
                }
            }
            PrimitiveKind::DrillSlot {
                path,
                width_nm,
                tool_number,
                ..
            } => {
                kv_dim_row(ui, "Slot Width", *width_nm, units, action);
                let c2c_nm = slot_path_length_nm(path);
                let overall_nm = c2c_nm.saturating_add(*width_nm);
                kv_dim_row(ui, "Length (C-to-C)", c2c_nm, units, action);
                kv_dim_row(ui, "Length (Overall)", overall_nm, units, action);
                kv_text_row(ui, "Segments", &path.len().to_string(), action);
                if let Some(t) = tool_number {
                    let tool = format!("T{t:02}");
                    kv_text_row(ui, "Tool", &tool, action);
                }
                if let Some((plus, minus)) = folded_tolerance {
                    let tol = format!(
                        "+{} / -{} {}",
                        units.format_val(plus),
                        units.format_val(minus),
                        units.suffix()
                    );
                    let bare =
                        format!("+{} / -{}", units.format_val(plus), units.format_val(minus));
                    kv_value_row(
                        ui,
                        "Tolerance",
                        &tol,
                        &tol,
                        &[("Copy without unit", bare)],
                        action,
                    );
                }
            }
            PrimitiveKind::BlockInstance {
                block_id,
                offset,
                transform,
                invert_polarity,
            } => {
                kv_text_row(ui, "Block", &format!("#{}", block_id.0), action);
                kv_point_row(ui, "Offset", *offset, units, action);
                let t_str = format!(
                    "{:.3}× · {:.1}°{}",
                    transform.scale_f64(),
                    transform.rotation_udeg as f64 / 1_000_000.0,
                    if *invert_polarity { " · Inverted" } else { "" }
                );
                kv_text_row(ui, "Transform", &t_str, action);
            }
        });

        // Polarity row inside Geometry card (UX-11) with explanatory tooltip
        kv_grid(ui, "inspector_geom_polarity_grid", |ui| {
            ui.label("Polarity")
                .on_hover_text("Dark adds material; Clear erases underlying material in the layer");
            let pol_str = match prim.polarity {
                Polarity::Dark => "Dark",
                Polarity::Clear => "Clear",
            };
            ui.label(pol_str)
                .on_hover_text("Dark adds material; Clear erases underlying material in the layer");
            ui.end_row();
            if let Some(leg) = &layer.legacy_meta
                && let Some(first_ln) = leg.level_names.first()
            {
                kv_text_row(ui, "Level (%LN)", first_ln, action);
            }
        });

        // Expandable Region vertex list (#100)
        if let PrimitiveKind::Region { contours } = &prim.kind {
            let verts: Vec<PointNm> = contours
                .iter()
                .flat_map(|c| {
                    c.segments.iter().map(|s| match *s {
                        ContourSegment::Line { start, .. } | ContourSegment::Arc { start, .. } => {
                            start
                        }
                    })
                })
                .collect();
            if !verts.is_empty() {
                ui.add_space(4.0);
                egui::CollapsingHeader::new(format!("Vertex Coordinates ({})", verts.len()))
                    .default_open(false)
                    .show(ui, |ui| {
                        egui::ScrollArea::vertical()
                            .max_height(140.0)
                            .scroll_bar_visibility(
                                egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded,
                            )
                            .show(ui, |ui| {
                                for (i, &pt) in verts.iter().take(128).enumerate() {
                                    ui.monospace(format!("#{i}: {}", units.format_point(pt)));
                                }
                                if verts.len() > 128 {
                                    ui.colored_label(
                                        secondary_text_color(ui.visuals().dark_mode),
                                        format!("... +{} more vertices", verts.len() - 128),
                                    );
                                }
                            });
                    });
            }
        }

        // Expandable Macro primitive breakdown (#100)
        if let PrimitiveKind::Flash { aperture_id, .. } = &prim.kind
            && let Some(ap) = layer.apertures.get(aperture_id.0 as usize)
            && let ApertureShape::Macro(mac) = &ap.shape
            && !mac.polygons.is_empty()
        {
            ui.add_space(4.0);
            egui::CollapsingHeader::new(format!("Macro Primitives ({})", mac.polygons.len()))
                .default_open(false)
                .show(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .max_height(120.0)
                        .scroll_bar_visibility(
                            egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded,
                        )
                        .show(ui, |ui| {
                            for (i, poly) in mac.polygons.iter().take(64).enumerate() {
                                ui.monospace(format!(
                                    "Poly #{i}: {} outer pts, {} hole(s)",
                                    poly.outer.len(),
                                    poly.holes.len()
                                ));
                            }
                        });
                });
        }
    });

    // ── Gerber X2 / X3 Metadata Card ──────────────────────────────────────────
    if let Some(meta) = meta {
        let has_nets = !matches!(meta.nets, NetRef::Unassigned);
        let has_unfolded_tol = meta.drill_tolerance.is_some() && folded_tolerance.is_none();
        let has_other_x2 = meta.aper_function.is_some()
            || has_unfolded_tol
            || has_nets
            || meta.component_ref.is_some()
            || meta.pin_ref.is_some()
            || meta.flash_text.is_some()
            || meta.component_meta.is_some();

        if has_other_x2 {
            section_eyebrow(ui, "GERBER X2 / X3");
            inspector_card(ui, |ui| {
                kv_grid(ui, "inspector_x2_grid", |ui| {
                    if let Some(af) = meta.aper_function {
                        let label = humanize_enum_debug(&format!("{af:?}"));
                        kv_text_row(ui, "Function", &label, action);
                    }
                    if has_unfolded_tol && let Some((plus, minus)) = meta.drill_tolerance {
                        let tol = format!(
                            "+{} / -{} {}",
                            units.format_val(plus),
                            units.format_val(minus),
                            units.suffix()
                        );
                        let bare =
                            format!("+{} / -{}", units.format_val(plus), units.format_val(minus));
                        kv_value_row(
                            ui,
                            "Tolerance",
                            &tol,
                            &tol,
                            &[("Copy without unit", bare)],
                            action,
                        );
                    }
                    match &meta.nets {
                        NetRef::Unassigned => {}
                        NetRef::Unconnected => {
                            kv_text_row(ui, "Net", "Unconnected", action);
                        }
                        NetRef::NoConnect => {
                            kv_text_row(ui, "Net", "N/C", action);
                        }
                        NetRef::Nets(syms) => {
                            let names: Vec<&str> = syms
                                .iter()
                                .filter_map(|&s| board.interner.resolve(s))
                                .collect();
                            if !names.is_empty() {
                                let joined = names.join(", ");
                                kv_text_row(ui, "Net", &joined, action);
                            }
                        }
                    }
                    if let Some(comp_sym) = meta.component_ref
                        && let Some(c) = board.interner.resolve(comp_sym)
                    {
                        kv_text_row(ui, "Component", c, action);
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
                        let val = format!("{comp}.{pin_s}{func}");
                        kv_text_row(ui, "Pin", &val, action);
                    }
                    if let Some(txt) = meta.flash_text.and_then(|s| board.interner.resolve(s)) {
                        kv_text_row(ui, "Text", txt, action);
                    }
                    if let Some(cm) = &meta.component_meta {
                        if let Some(val) = cm.value.and_then(|s| board.interner.resolve(s)) {
                            kv_text_row(ui, "Value", val, action);
                        }
                        if let Some(mpn) = cm.mpn.and_then(|s| board.interner.resolve(s)) {
                            kv_text_row(ui, "MPN", mpn, action);
                        }
                        if let Some(ftp) = cm.footprint.and_then(|s| board.interner.resolve(s)) {
                            kv_text_row(ui, "Footprint", ftp, action);
                        }
                        if let Some(rot) = cm.rotation_udeg {
                            let deg = format!("{:.2}°", rot as f64 / 1_000_000.0);
                            let bare = format!("{:.2}", rot as f64 / 1_000_000.0);
                            kv_value_row(
                                ui,
                                "Rotation",
                                &deg,
                                &deg,
                                &[("Copy number only", bare)],
                                action,
                            );
                        }
                    }
                });
            });
        }
    }
}

fn show_ipc356_section(
    ui: &mut egui::Ui,
    board: &Board,
    layer: &pcb_ir::Layer,
    prim: &pcb_ir::Primitive,
    netlist_index: Option<&NetlistSpatialIndex>,
    units: &UnitsConfig,
    action: &mut Option<InspectorAction>,
) {
    let (Some(nl), Some(nl_idx)) = (&board.netlist, netlist_index) else {
        return;
    };
    let query_pt = match &prim.kind {
        PrimitiveKind::Flash { position, .. } => Some(*position),
        PrimitiveKind::DrillHit { center, .. } => Some(*center),
        _ => pcb_geom::compute_primitive_bbox(prim, layer).map(|b| b.center()),
    };
    let Some(pt) = query_pt else {
        return;
    };
    let matches = nl_idx.find_matching_padstacks(nl, pt, layer.role, 50_000);
    let Some(&ps_idx) = matches.first() else {
        return;
    };
    let Some(ps) = nl.padstacks.get(ps_idx) else {
        return;
    };
    let Some(net) = nl.nets.get(ps.net_idx as usize) else {
        return;
    };

    let net_name = board.interner.resolve(net.name).unwrap_or("?");

    section_eyebrow(ui, "IPC-356 NETLIST");
    inspector_card(ui, |ui| {
        kv_grid(ui, "inspector_ipc356_grid", |ui| {
            // Net row: left-click highlights on canvas, right-click copies net name
            ui.label("Net");
            if net.kind == NetKind::Unconnected {
                right_click_copy_label(ui, "N/C (Unconnected)", "N/C", &[], action);
            } else {
                let link_resp = ui
                    .link(
                        RichText::new(net_name)
                            .strong()
                            .color(ui.visuals().hyperlink_color),
                    )
                    .on_hover_text("Click to highlight net on canvas");
                if link_resp.clicked() {
                    *action = Some(InspectorAction::SelectNet(ps.net_idx));
                }
                link_resp.context_menu(|ui| {
                    if ui.button(format!("Copy \"{net_name}\"")).clicked() {
                        *action = Some(InspectorAction::CopyValue {
                            text: net_name.to_owned(),
                            label: net_name.to_owned(),
                        });
                        ui.close();
                    }
                });
            }
            ui.end_row();

            if ps.is_via {
                kv_text_row(ui, "Pin", "VIA", action);
            } else if let Some(cs) = ps.component {
                let comp = board.interner.resolve(cs).unwrap_or("?");
                let pin = ps
                    .pin
                    .and_then(|p| board.interner.resolve(p))
                    .unwrap_or("—");
                let pin_str = format!("{comp}.{pin}");
                kv_text_row(ui, "Pin", &pin_str, action);
            }

            if let Some(first_pt) = ps.points.first() {
                let access = format_resolved_layer(first_pt.resolved_layer);
                ui.label("Access")
                    .on_hover_text("Which side a bed-of-nails test probe can contact");
                ui.label(&access)
                    .on_hover_text("Which side a bed-of-nails test probe can contact");
                ui.end_row();

                let (mask_base, mask_tip) = match first_pt.solder_mask_open {
                    Some(true) => ("Mask Open", "Solder mask opening exposes copper/pad"),
                    Some(false) => ("Tented / Masked", "Via covered by solder mask"),
                    None => ("Unknown", "Solder mask state not specified in IPC-356"),
                };
                let mask_text = if ps.is_midpoint {
                    format!("{mask_base} · Midpoint")
                } else {
                    mask_base.to_owned()
                };
                ui.label("Mask").on_hover_text(mask_tip);
                ui.label(&mask_text).on_hover_text(mask_tip);
                ui.end_row();
            }

            if let Some(h) = ps.hole {
                let dia_str = units.format_len(h.diameter_nm);
                let bare = units.format_val(h.diameter_nm);
                let plating = if h.plated { "PTH" } else { "NPTH" };
                let display = format!("{dia_str} ({plating})");
                kv_value_row(
                    ui,
                    "IPC Drill",
                    &display,
                    &dia_str,
                    &[
                        ("Copy number only", bare),
                        ("Copy with plating", display.clone()),
                    ],
                    action,
                );
            }
        });

        // Gerber X2 vs IPC-356 net mismatch warning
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
            ui.add_space(6.0);
            let warn_col = crate::widgets::warning_amber(ui.visuals().dark_mode);
            ui.colored_label(warn_col, "Warning: Gerber X2 net differs from IPC-356");
        }
    });
}

// ── Reusable Inspector Layout Primitives ──────────────────────────────────────

pub(super) fn inspector_card(ui: &mut egui::Ui, add_contents: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::NONE
        .fill(ui.visuals().faint_bg_color)
        .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
        .corner_radius(CornerRadius::same(5))
        .inner_margin(Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            add_contents(ui);
        });
}

pub(super) fn section_eyebrow(ui: &mut egui::Ui, title: &str) {
    ui.add_space(10.0);
    ui.label(RichText::new(title).size(11.0).strong());
    ui.add_space(3.0);
}

pub(super) fn kv_grid(ui: &mut egui::Ui, id: &str, add_rows: impl FnOnce(&mut egui::Ui)) {
    egui::Grid::new(id)
        .num_columns(2)
        .min_col_width(78.0)
        .spacing([10.0, 5.0])
        .show(ui, add_rows);
}

pub(super) fn kv_text_row(
    ui: &mut egui::Ui,
    key: &str,
    value: &str,
    action: &mut Option<InspectorAction>,
) {
    kv_value_row(ui, key, value, value, &[], action);
}

pub(super) fn kv_dim_row(
    ui: &mut egui::Ui,
    key: &str,
    nm: i64,
    units: &UnitsConfig,
    action: &mut Option<InspectorAction>,
) {
    let with_unit = units.format_len(nm);
    let bare = units.format_val(nm);
    kv_value_row(
        ui,
        key,
        &with_unit,
        &with_unit,
        &[("Copy number only", bare)],
        action,
    );
}

pub(super) fn kv_point_row(
    ui: &mut egui::Ui,
    key: &str,
    pt: PointNm,
    units: &UnitsConfig,
    action: &mut Option<InspectorAction>,
) {
    let x_s = units.format_val(pt.x);
    let y_s = units.format_val(pt.y);
    let suffix = units.suffix();
    let display = format!("{x_s}, {y_s} {suffix}");
    let bare = format!("{x_s}, {y_s}");
    let x_unit = format!("{x_s} {suffix}");
    let y_unit = format!("{y_s} {suffix}");
    kv_value_row(
        ui,
        key,
        &display,
        &display,
        &[
            ("Copy without unit", bare),
            ("Copy X", x_unit),
            ("Copy X number only", x_s),
            ("Copy Y", y_unit),
            ("Copy Y number only", y_s),
        ],
        action,
    );
}

fn kv_value_row(
    ui: &mut egui::Ui,
    key: &str,
    display: &str,
    primary_copy: &str,
    alt_copies: &[(&str, String)],
    action: &mut Option<InspectorAction>,
) {
    ui.label(key);
    right_click_copy_label(ui, display, primary_copy, alt_copies, action);
    ui.end_row();
}

/// Plain readable value label with right-click context menu for copying with/without unit.
fn right_click_copy_label(
    ui: &mut egui::Ui,
    display: &str,
    primary_copy: &str,
    alt_copies: &[(&str, String)],
    action: &mut Option<InspectorAction>,
) {
    let resp = ui.add(
        egui::Label::new(display)
            .truncate()
            .sense(egui::Sense::click()),
    );
    resp.context_menu(|ui| {
        if ui.button(format!("Copy \"{primary_copy}\"")).clicked() {
            *action = Some(InspectorAction::CopyValue {
                text: primary_copy.to_owned(),
                label: primary_copy.to_owned(),
            });
            ui.close();
        }
        for (menu_label, val) in alt_copies {
            if ui.button(format!("{menu_label} ({val})")).clicked() {
                *action = Some(InspectorAction::CopyValue {
                    text: val.clone(),
                    label: val.clone(),
                });
                ui.close();
            }
        }
    });
}

pub(super) fn badge_pill(ui: &mut egui::Ui, text: &str) {
    egui::Frame::NONE
        .fill(ui.visuals().widgets.inactive.weak_bg_fill)
        .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::symmetric(6, 1))
        .show(ui, |ui| {
            ui.label(RichText::new(text).size(11.5).strong());
        });
}

fn format_layer_span(span: LayerSpan) -> String {
    match span {
        LayerSpan::ThroughHole => "Thru-Hole".into(),
        LayerSpan::Blind { from, to } => format!("Blind L{from}–L{to}"),
        LayerSpan::Buried { from, to } => format!("Buried L{from}–L{to}"),
        LayerSpan::Backdrill { from, to } => format!("Backdrill L{from}–L{to}"),
    }
}

fn format_resolved_layer(rl: ResolvedLayer) -> String {
    match rl {
        ResolvedLayer::Top => "Top".into(),
        ResolvedLayer::Bottom => "Bottom".into(),
        ResolvedLayer::Inner(n) => format!("Inner L{n}"),
        ResolvedLayer::Both => "Both Sides".into(),
        ResolvedLayer::Span { from, to } => format!("L{from}–L{to}"),
        ResolvedLayer::Unknown => "Unknown".into(),
    }
}

/// Insert spaces into PascalCase enum debug names (e.g. `"ViaPad"` -> `"Via Pad"`).
fn humanize_enum_debug(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 4);
    let mut prev_lower = false;
    for ch in raw.chars() {
        if ch.is_uppercase() && prev_lower {
            out.push(' ');
        }
        out.push(ch);
        prev_lower = ch.is_lowercase();
    }
    out
}

/// Format a concise multi-line text summary of a selected feature for clipboard copy (`Ctrl+C`).
pub fn format_selected_feature_summary(
    board: &Board,
    layer_idx: usize,
    prim_idx: usize,
    netlist_index: Option<&NetlistSpatialIndex>,
    units: &UnitsConfig,
) -> Option<String> {
    use std::fmt::Write as _;

    let layer = board.layers.get(layer_idx)?;
    let prim = layer.primitives.get(prim_idx)?;
    let mut out = String::new();
    let _ = writeln!(
        out,
        "Layer: {} ({})",
        layer.name,
        role_short_label(layer.role)
    );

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
            let _ = writeln!(out, "Height: {}", units.format_len(h));
        }
        if let Some(origin) = comp.origin_nm {
            let _ = writeln!(out, "Origin: {}", units.format_point(origin));
        }
        return Some(out.trim_end().to_string());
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
            let _ = writeln!(out, "Center: {}", units.format_point(*position));
            if let Some(ap) = layer.apertures.get(aperture_id.0 as usize) {
                let _ = writeln!(
                    out,
                    "Aperture: D{} ({})",
                    ap.d_code,
                    aperture_summary(&ap.shape, units)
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
                "Start: {}  End: {}",
                units.format_point(*start),
                units.format_point(*end)
            );
            let _ = writeln!(out, "Width: {}", units.format_len(*width_nm));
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
                "Arc ({}): Start {} -> End {} Center {}",
                if *clockwise { "CW" } else { "CCW" },
                units.format_point(*start),
                units.format_point(*end),
                units.format_point(*center)
            );
            let _ = writeln!(out, "Width: {}", units.format_len(*width_nm));
        }
        PrimitiveKind::Region { contours } => {
            let _ = writeln!(out, "Contours: {}", contours.len());
        }
        PrimitiveKind::DrillHit {
            center,
            finished_diameter_nm,
            plated,
            span,
            tool_number,
            ..
        } => {
            let _ = writeln!(out, "Center: {}", units.format_point(*center));
            let _ = writeln!(
                out,
                "Diameter: {} | {} | {}",
                units.format_len(*finished_diameter_nm),
                if *plated { "PTH" } else { "NPTH" },
                format_layer_span(*span)
            );
            if let Some(t) = tool_number {
                let _ = writeln!(out, "Tool: T{t:02}");
            }
        }
        PrimitiveKind::DrillSlot {
            path,
            width_nm,
            plated,
            span,
            tool_number,
            ..
        } => {
            let _ = writeln!(
                out,
                "Slot Width: {} | Segments: {} | {} | {}",
                units.format_len(*width_nm),
                path.len(),
                if *plated { "PTH" } else { "NPTH" },
                format_layer_span(*span)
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
                "Block #{} @ {}",
                block_id.0,
                units.format_point(*offset)
            );
        }
    }

    if !prim.meta_id.is_none() {
        let meta = board.meta.get(prim.meta_id);
        if let Some(af) = meta.aper_function {
            let _ = writeln!(out, "Function: {}", humanize_enum_debug(&format!("{af:?}")));
        }
        if let Some((plus, minus)) = meta.drill_tolerance {
            let _ = writeln!(
                out,
                "Tolerance: +{} / -{} {}",
                units.format_val(plus),
                units.format_val(minus),
                units.suffix()
            );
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

    if let (Some(nl), Some(nl_idx)) = (&board.netlist, netlist_index) {
        let query_pt = match &prim.kind {
            PrimitiveKind::Flash { position, .. } => Some(*position),
            PrimitiveKind::DrillHit { center, .. } => Some(*center),
            _ => pcb_geom::compute_primitive_bbox(prim, layer).map(|b| b.center()),
        };
        if let Some(pt) = query_pt
            && let Some(&ps_idx) = nl_idx
                .find_matching_padstacks(nl, pt, layer.role, 50_000)
                .first()
            && let Some(ps) = nl.padstacks.get(ps_idx)
            && let Some(net) = nl.nets.get(ps.net_idx as usize)
        {
            let net_name = board.interner.resolve(net.name).unwrap_or("?");
            let _ = writeln!(out, "IPC-356 Net: {net_name}");
            if ps.is_via {
                let _ = writeln!(out, "IPC-356 Pin: VIA");
            } else if let Some(cs) = ps.component {
                let comp = board.interner.resolve(cs).unwrap_or("?");
                let pin = ps
                    .pin
                    .and_then(|p| board.interner.resolve(p))
                    .unwrap_or("—");
                let _ = writeln!(out, "IPC-356 Pin: {comp}.{pin}");
            }
        }
    }

    Some(out.trim_end().to_string())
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

pub fn aperture_summary(shape: &ApertureShape, units: &UnitsConfig) -> String {
    match shape {
        ApertureShape::Circle {
            diameter_nm,
            hole_diameter_nm,
        } => match hole_diameter_nm {
            Some(h) => format!(
                "Circle Ø{} (hole {})",
                units.format_len(*diameter_nm),
                units.format_val(*h)
            ),
            None => format!("Circle Ø{}", units.format_len(*diameter_nm)),
        },
        ApertureShape::Rectangle {
            width_nm,
            height_nm,
            ..
        } => format!(
            "Rect {}×{} {}",
            units.format_val(*width_nm),
            units.format_val(*height_nm),
            units.suffix()
        ),
        ApertureShape::Obround {
            width_nm,
            height_nm,
            ..
        } => format!(
            "Obround {}×{} {}",
            units.format_val(*width_nm),
            units.format_val(*height_nm),
            units.suffix()
        ),
        ApertureShape::Polygon {
            outer_diameter_nm,
            vertices,
            ..
        } => format!(
            "Polygon {vertices}v Ø{}",
            units.format_len(*outer_diameter_nm)
        ),
        ApertureShape::Macro(m) => format!("Macro ({} polys)", m.polygons.len()),
    }
}

/// Aggregate Inspector view when `multi_selection.len() > 1` (§6.5, `#74`, `#75`).
fn show_multi_selection_inspector(
    ui: &mut egui::Ui,
    board: &Board,
    multi_selection: &[(usize, usize)],
    units: &UnitsConfig,
    action: &mut Option<InspectorAction>,
) {
    use std::collections::BTreeSet;

    let mut traces = 0usize;
    let mut arcs = 0usize;
    let mut flashes = 0usize;
    let mut regions = 0usize;
    let mut drills = 0usize;
    let mut slots = 0usize;
    let mut blocks = 0usize;
    let mut total_trace_len_nm: f64 = 0.0;
    let mut combined_bbox: Option<BBoxNm> = None;
    let mut distinct_layers: BTreeSet<usize> = BTreeSet::new();
    let mut distinct_nets: BTreeSet<String> = BTreeSet::new();

    for &(li, pi) in multi_selection {
        let Some(layer) = board.layers.get(li) else {
            continue;
        };
        let Some(prim) = layer.primitives.get(pi) else {
            continue;
        };
        distinct_layers.insert(li);
        if !prim.meta_id.is_none()
            && let NetRef::Nets(syms) = &board.meta.get(prim.meta_id).nets
        {
            for &sym in syms {
                if let Some(name) = board.interner.resolve(sym) {
                    distinct_nets.insert(name.to_owned());
                }
            }
        }
        if let Some(bb) = compute_primitive_bbox(prim, layer) {
            combined_bbox = Some(match combined_bbox {
                Some(acc) => acc.union(bb),
                None => bb,
            });
        }
        match &prim.kind {
            PrimitiveKind::TraceSegment { start, end, .. } => {
                traces += 1;
                let dx = (end.x - start.x) as f64;
                let dy = (end.y - start.y) as f64;
                total_trace_len_nm += dx.hypot(dy);
            }
            PrimitiveKind::TraceArc {
                start,
                end,
                center,
                clockwise,
                full_circle,
                ..
            } => {
                arcs += 1;
                let r = ((start.x - center.x) as f64).hypot((start.y - center.y) as f64);
                let sweep = if *full_circle {
                    std::f64::consts::TAU
                } else {
                    let a0 = ((start.y - center.y) as f64).atan2((start.x - center.x) as f64);
                    let a1 = ((end.y - center.y) as f64).atan2((end.x - center.x) as f64);
                    let mut d = if *clockwise { a0 - a1 } else { a1 - a0 };
                    while d <= 0.0 {
                        d += std::f64::consts::TAU;
                    }
                    d
                };
                total_trace_len_nm += r * sweep;
            }
            PrimitiveKind::Flash { .. } => flashes += 1,
            PrimitiveKind::Region { .. } => regions += 1,
            PrimitiveKind::DrillHit { .. } => drills += 1,
            PrimitiveKind::DrillSlot { .. } => slots += 1,
            PrimitiveKind::BlockInstance { .. } => blocks += 1,
        }
    }

    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.add_space(2.0);
            inspector_card(ui, |ui| {
                ui.label(
                    RichText::new(format!("{} Objects Selected", multi_selection.len()))
                        .size(15.0)
                        .strong(),
                );
                let mut breakdown = Vec::new();
                if traces > 0 {
                    breakdown.push(format!("{traces} Traces"));
                }
                if arcs > 0 {
                    breakdown.push(format!("{arcs} Arcs"));
                }
                if flashes > 0 {
                    breakdown.push(format!("{flashes} Flashes"));
                }
                if regions > 0 {
                    breakdown.push(format!("{regions} Regions"));
                }
                if drills > 0 {
                    breakdown.push(format!("{drills} Drills"));
                }
                if slots > 0 {
                    breakdown.push(format!("{slots} Slots"));
                }
                if blocks > 0 {
                    breakdown.push(format!("{blocks} Blocks"));
                }
                if !breakdown.is_empty() {
                    ui.label(breakdown.join(", "));
                }
            });

            // Center-to-Center Flash / Drill Distance card when exactly 2 flashes/drills selected (§6.5)
            if multi_selection.len() == 2 {
                let (la, pa) = multi_selection[0];
                let (lb, pb) = multi_selection[1];
                if let (Some(layer_a), Some(layer_b)) = (board.layers.get(la), board.layers.get(lb))
                    && let Some(c2c) = center_to_center_distance(layer_a, pa, layer_b, pb)
                {
                    section_eyebrow(ui, "SELECTION DISTANCE");
                    inspector_card(ui, |ui| {
                        kv_grid(ui, "inspector_c2c_grid", |ui| {
                            let d_str = units.format_len(c2c.distance_nm.round() as i64);
                            kv_text_row(ui, "Center-to-Center D", &d_str, action);
                            let dx_str = units.format_len(c2c.dx_nm);
                            kv_text_row(ui, "ΔX", &dx_str, action);
                            let dy_str = units.format_len(c2c.dy_nm);
                            kv_text_row(ui, "ΔY", &dy_str, action);
                            let ang_str = format!("{:.2}°", c2c.angle_deg);
                            kv_text_row(ui, "Angle", &ang_str, action);
                            if let Some(gap) = c2c.edge_gap {
                                let gap_str = if gap.overlapping {
                                    "Overlapping (0)".to_owned()
                                } else {
                                    units.format_len(gap.gap_nm.round() as i64)
                                };
                                kv_text_row(ui, "Edge-to-Edge Gap", &gap_str, action);
                            }
                        });
                    });
                }
            }

            section_eyebrow(ui, "AGGREGATE METRICS");
            inspector_card(ui, |ui| {
                kv_grid(ui, "inspector_multi_metrics_grid", |ui| {
                    if total_trace_len_nm > 0.0 {
                        let len_str = units.format_len(total_trace_len_nm.round() as i64);
                        kv_text_row(ui, "Total Trace/Arc Len", &len_str, action);
                    }
                    if let Some(bb) = combined_bbox {
                        let w = bb.width().clamp(0, i128::from(i64::MAX)) as i64;
                        let h = bb.height().clamp(0, i128::from(i64::MAX)) as i64;
                        let wh = format!(
                            "{} × {} {}",
                            units.format_val(w),
                            units.format_val(h),
                            units.suffix()
                        );
                        kv_text_row(ui, "Combined W × H", &wh, action);
                        kv_point_row(ui, "Min X/Y", bb.min, units, action);
                        kv_point_row(ui, "Max X/Y", bb.max, units, action);
                    }
                    let layers_str = format!("{}", distinct_layers.len());
                    kv_text_row(ui, "Distinct Layers", &layers_str, action);
                    let nets_str = if distinct_nets.is_empty() {
                        "—".to_owned()
                    } else {
                        let list: Vec<&str> =
                            distinct_nets.iter().take(6).map(String::as_str).collect();
                        if distinct_nets.len() > 6 {
                            format!("{} (+{} more)", list.join(", "), distinct_nets.len() - 6)
                        } else {
                            list.join(", ")
                        }
                    };
                    kv_text_row(ui, "Distinct Nets", &nets_str, action);
                });
            });
        });
}

fn slot_path_length_nm(path: &[ContourSegment]) -> i64 {
    let mut total = 0.0f64;
    for seg in path {
        match *seg {
            ContourSegment::Line { start, end } => {
                total += ((end.x - start.x) as f64).hypot((end.y - start.y) as f64);
            }
            ContourSegment::Arc {
                start,
                end,
                center,
                clockwise,
                full_circle,
            } => {
                let r = ((start.x - center.x) as f64).hypot((start.y - center.y) as f64);
                if full_circle {
                    total += std::f64::consts::TAU * r;
                } else {
                    let a0 = ((start.y - center.y) as f64).atan2((start.x - center.x) as f64);
                    let a1 = ((end.y - center.y) as f64).atan2((end.x - center.x) as f64);
                    let mut sweep = if clockwise { a0 - a1 } else { a1 - a0 };
                    if sweep <= 0.0 {
                        sweep += std::f64::consts::TAU;
                    }
                    total += sweep * r;
                }
            }
        }
    }
    total.round() as i64
}

fn show_net_selection_inspector(
    ui: &mut egui::Ui,
    board: &Board,
    net_idx: u32,
    units: &UnitsConfig,
    action: &mut Option<InspectorAction>,
) {
    let Some(nl) = &board.netlist else {
        return;
    };
    let Some(net) = nl.nets.get(net_idx as usize) else {
        return;
    };
    let net_name = board.interner.resolve(net.name).unwrap_or("?");
    let vias = net
        .padstack_indices
        .iter()
        .filter(|&&pi| nl.padstacks.get(pi as usize).is_some_and(|p| p.is_via))
        .count();
    let pins = net.padstack_indices.len().saturating_sub(vias);

    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
        .show(ui, |ui| {
            inspector_card(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(net_name).size(15.0).strong());
                    badge_pill(ui, "Net");
                });
                ui.add_space(2.0);
                ui.label(format!("{pins} pins · {vias} vias"));
            });

            section_eyebrow(ui, "NET SUMMARY");
            inspector_card(ui, |ui| {
                kv_grid(ui, "inspector_net_summary_grid", |ui| {
                    kv_text_row(ui, "Name", net_name, action);
                    kv_text_row(ui, "Pins", &pins.to_string(), action);
                    kv_text_row(ui, "Vias", &vias.to_string(), action);
                    kv_text_row(
                        ui,
                        "Total Nodes",
                        &net.padstack_indices.len().to_string(),
                        action,
                    );
                });
            });

            if !net.padstack_indices.is_empty() {
                section_eyebrow(ui, "CONNECTED NODES");
                inspector_card(ui, |ui| {
                    for &pi in net.padstack_indices.iter().take(40) {
                        let Some(ps) = nl.padstacks.get(pi as usize) else {
                            continue;
                        };
                        let node_lbl = if ps.is_via {
                            "VIA".to_owned()
                        } else if let Some(cs) = ps.component {
                            let c = board.interner.resolve(cs).unwrap_or("?");
                            let p = ps
                                .pin
                                .and_then(|s| board.interner.resolve(s))
                                .unwrap_or("—");
                            format!("{c}.{p}")
                        } else {
                            "Node".to_owned()
                        };
                        let pos = nl.registered_position(ps);
                        if ui
                            .link(format!("{node_lbl}  {}", units.format_point(pos)))
                            .on_hover_text("Click to jump to node")
                            .clicked()
                        {
                            *action = Some(InspectorAction::JumpToPoint(pos));
                        }
                    }
                    if net.padstack_indices.len() > 40 {
                        ui.colored_label(
                            secondary_text_color(ui.visuals().dark_mode),
                            format!("... +{} more nodes", net.padstack_indices.len() - 40),
                        );
                    }
                });
            }
        });
}

fn show_preflight_finding_inspector(
    ui: &mut egui::Ui,
    finding: &pcb_drc::PreflightFinding,
    units: &UnitsConfig,
    action: &mut Option<InspectorAction>,
) {
    let sev_label = match finding.severity {
        PreflightSeverity::Error => "Error",
        PreflightSeverity::Warning => "Warning",
        PreflightSeverity::Info => "Info",
    };
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
        .show(ui, |ui| {
            inspector_card(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(finding.rule_id.code()).size(15.0).strong());
                    badge_pill(ui, sev_label);
                });
                ui.add_space(4.0);
                ui.label(RichText::new(&finding.title).strong());
            });

            section_eyebrow(ui, "PRE-FLIGHT FINDING");
            inspector_card(ui, |ui| {
                kv_grid(ui, "inspector_pf_finding_grid", |ui| {
                    kv_text_row(ui, "Rule", finding.rule_id.code(), action);
                    kv_text_row(ui, "Severity", sev_label, action);
                    if let Some(file) = &finding.file {
                        kv_text_row(ui, "File", file, action);
                    }
                    if let Some(loc) = finding.location_nm {
                        kv_point_row(ui, "Location", loc, units, action);
                    }
                });
                ui.add_space(6.0);
                ui.label(RichText::new(finding.plain_summary()).strong());
                if finding.detail != finding.plain_summary() {
                    ui.add_space(2.0);
                    ui.label(&finding.detail);
                }
                ui.add_space(4.0);
                let muted = crate::widgets::secondary_text_color(ui.visuals().dark_mode);
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new("Why it matters:")
                            .size(11.5)
                            .strong()
                            .color(muted),
                    );
                    ui.label(
                        RichText::new(finding.why_it_matters())
                            .size(11.5)
                            .color(muted),
                    );
                });
                if let Some(loc) = finding.location_nm {
                    ui.add_space(6.0);
                    if ui.small_button("Jump to Location").clicked() {
                        *action = Some(InspectorAction::JumpToPoint(loc));
                    }
                }
            });
        });
}
