use pcb_geom::NetlistSpatialIndex;
use pcb_ir::{ApertureShape, Board, NetRef, PrimitiveKind};

use super::widgets::{format_layer_span, humanize_enum_debug};
use crate::component::resolve_component_selection;
use crate::config::UnitsConfig;
use crate::import_dialog::role_short_label;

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
            let _ = writeln!(out, "IPC-D-356 Net: {net_name}");
            if ps.is_via {
                let _ = writeln!(out, "IPC-D-356 Pin: VIA");
            } else if let Some(cs) = ps.component {
                let comp = board.interner.resolve(cs).unwrap_or("?");
                let pin = ps
                    .pin
                    .and_then(|p| board.interner.resolve(p))
                    .unwrap_or("—");
                let _ = writeln!(out, "IPC-D-356 Pin: {comp}.{pin}");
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
