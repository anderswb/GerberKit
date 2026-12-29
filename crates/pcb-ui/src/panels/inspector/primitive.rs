use egui::{Color32, RichText};
use pcb_geom::NetlistSpatialIndex;
use pcb_ir::{
    ApertureShape, Board, CapStyle, ContourSegment, NetKind, NetRef, PointNm, Polarity,
    PrimitiveKind,
};

use crate::config::UnitsConfig;
use crate::import_dialog::role_short_label;
use crate::widgets::secondary_text_color;

use super::InspectorAction;
use super::selections::slot_path_length_nm;
use super::summary::aperture_summary;
use super::widgets::{
    badge_pill, format_layer_span, format_resolved_layer, humanize_enum_debug, inspector_card,
    kv_dim_row, kv_grid, kv_point_row, kv_text_row, kv_value_row, right_click_copy_label,
    section_eyebrow,
};

pub(super) fn show_hero_badges(ui: &mut egui::Ui, prim: &pcb_ir::Primitive) {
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

pub(super) fn show_layer_chip(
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

pub(super) fn show_raw_primitive_sections(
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

        // Polarity row inside Geometry section (UX-11) with explanatory tooltip
        kv_grid(ui, "inspector_geom_polarity_grid", |ui| {
            ui.label(RichText::new("Polarity").color(secondary_text_color(ui.visuals().dark_mode)))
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

pub(super) fn show_ipc356_section(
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

    section_eyebrow(ui, "IPC-D-356 NETLIST");
    inspector_card(ui, |ui| {
        kv_grid(ui, "inspector_ipc356_grid", |ui| {
            // Net row: left-click highlights on canvas, right-click copies net name
            ui.label(RichText::new("Net").color(secondary_text_color(ui.visuals().dark_mode)));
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
                let key_col = secondary_text_color(ui.visuals().dark_mode);
                let access = format_resolved_layer(first_pt.resolved_layer);
                ui.label(RichText::new("Access").color(key_col))
                    .on_hover_text("Which side a bed-of-nails test probe can contact");
                ui.label(&access)
                    .on_hover_text("Which side a bed-of-nails test probe can contact");
                ui.end_row();

                let (mask_base, mask_tip) = match first_pt.solder_mask_open {
                    Some(true) => ("Mask Open", "Solder mask opening exposes copper/pad"),
                    Some(false) => ("Tented / Masked", "Via covered by solder mask"),
                    None => ("Unknown", "Solder mask state not specified in IPC-D-356"),
                };
                let mask_text = if ps.is_midpoint {
                    format!("{mask_base} · Midpoint")
                } else {
                    mask_base.to_owned()
                };
                ui.label(RichText::new("Mask").color(key_col))
                    .on_hover_text(mask_tip);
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
                    "IPC-D-356 Drill",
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
            ui.colored_label(warn_col, "Warning: Gerber X2 net differs from IPC-D-356");
        }
    });
}

// ── Reusable Inspector Layout Primitives ──────────────────────────────────────
