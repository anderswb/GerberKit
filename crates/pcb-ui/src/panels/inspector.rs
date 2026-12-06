//! Feature Inspector panel with overlap pager, X2/X3 metadata, and spatial IPC-D-356 netlist cross-referencing.

use egui::Color32;
use pcb_geom::NetlistSpatialIndex;
use pcb_ir::coords::{nm_to_mil, nm_to_mm};
use pcb_ir::{ApertureShape, Board, LayerDisplay, MountType, NetKind, NetRef, PointNm, PrimitiveKind};

use crate::component::resolve_component_selection;
use crate::icons::{Icon, tinted_icon_button};
use crate::import_dialog::role_short_label;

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
