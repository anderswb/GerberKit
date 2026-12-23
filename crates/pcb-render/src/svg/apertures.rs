use std::fmt::Write as _;

use pcb_geom::regular_polygon_ring;
use pcb_ir::{ApertureShape, Layer, PointNm};

use super::path_fmt::push_num;

/// Emit reusable SVG shape definitions for a layer's aperture table centered at `(0, 0)`.
/// Shapes intentionally omit `fill` and `stroke` so `<use>` elements inherit polarity colors.
pub(super) fn emit_layer_aperture_defs(defs: &mut String, layer_idx: usize, layer: &Layer) {
    for ap in &layer.apertures {
        if ap.shape.is_zero_size() {
            continue;
        }
        let id = format!("l{layer_idx}-ap{}", ap.id.0);
        match &ap.shape {
            ApertureShape::Circle {
                diameter_nm,
                hole_diameter_nm,
            } => {
                let r = (*diameter_nm as f64) * 0.5e-6;
                if let Some(hr) = valid_hole_radius(*hole_diameter_nm, r) {
                    let mut d = String::new();
                    append_local_circle_subpath(&mut d, r);
                    append_local_circle_subpath(&mut d, hr);
                    let _ = writeln!(
                        defs,
                        "    <path id=\"{id}\" fill-rule=\"evenodd\" d=\"{d}\"/>"
                    );
                } else {
                    defs.push_str("    <circle id=\"");
                    defs.push_str(&id);
                    defs.push_str("\" cx=\"0\" cy=\"0\" r=\"");
                    push_num(defs, r);
                    defs.push_str("\"/>\n");
                }
            }
            ApertureShape::Rectangle {
                width_nm,
                height_nm,
                hole_diameter_nm,
            } => {
                let w = (*width_nm as f64) * 1e-6;
                let h = (*height_nm as f64) * 1e-6;
                let hw = w * 0.5;
                let hh = h * 0.5;
                if let Some(hr) = valid_hole_radius(*hole_diameter_nm, hw.min(hh)) {
                    let mut d = String::new();
                    d.push('M');
                    push_num(&mut d, -hw);
                    d.push(' ');
                    push_num(&mut d, -hh);
                    d.push('L');
                    push_num(&mut d, hw);
                    d.push(' ');
                    push_num(&mut d, -hh);
                    d.push('L');
                    push_num(&mut d, hw);
                    d.push(' ');
                    push_num(&mut d, hh);
                    d.push('L');
                    push_num(&mut d, -hw);
                    d.push(' ');
                    push_num(&mut d, hh);
                    d.push('Z');
                    append_local_circle_subpath(&mut d, hr);
                    let _ = writeln!(
                        defs,
                        "    <path id=\"{id}\" fill-rule=\"evenodd\" d=\"{d}\"/>"
                    );
                } else {
                    defs.push_str("    <rect id=\"");
                    defs.push_str(&id);
                    defs.push_str("\" x=\"");
                    push_num(defs, -hw);
                    defs.push_str("\" y=\"");
                    push_num(defs, -hh);
                    defs.push_str("\" width=\"");
                    push_num(defs, w);
                    defs.push_str("\" height=\"");
                    push_num(defs, h);
                    defs.push_str("\"/>\n");
                }
            }
            ApertureShape::Obround {
                width_nm,
                height_nm,
                hole_diameter_nm,
            } => {
                let w = (*width_nm as f64) * 1e-6;
                let h = (*height_nm as f64) * 1e-6;
                let hw = w * 0.5;
                let hh = h * 0.5;
                let r = hw.min(hh);
                if let Some(hr) = valid_hole_radius(*hole_diameter_nm, r) {
                    let mut d = String::new();
                    append_local_obround_subpath(&mut d, w, h);
                    append_local_circle_subpath(&mut d, hr);
                    let _ = writeln!(
                        defs,
                        "    <path id=\"{id}\" fill-rule=\"evenodd\" d=\"{d}\"/>"
                    );
                } else {
                    defs.push_str("    <rect id=\"");
                    defs.push_str(&id);
                    defs.push_str("\" x=\"");
                    push_num(defs, -hw);
                    defs.push_str("\" y=\"");
                    push_num(defs, -hh);
                    defs.push_str("\" width=\"");
                    push_num(defs, w);
                    defs.push_str("\" height=\"");
                    push_num(defs, h);
                    defs.push_str("\" rx=\"");
                    push_num(defs, r);
                    defs.push_str("\" ry=\"");
                    push_num(defs, r);
                    defs.push_str("\"/>\n");
                }
            }
            ApertureShape::Polygon {
                outer_diameter_nm,
                vertices,
                rotation_udeg,
                hole_diameter_nm,
            } => {
                let ring = regular_polygon_ring(*outer_diameter_nm, *vertices, *rotation_udeg);
                let max_r = (*outer_diameter_nm as f64) * 0.5e-6;
                if let Some(hr) = valid_hole_radius(*hole_diameter_nm, max_r) {
                    let mut d = String::new();
                    append_local_ring_subpath(&mut d, &ring);
                    append_local_circle_subpath(&mut d, hr);
                    let _ = writeln!(
                        defs,
                        "    <path id=\"{id}\" fill-rule=\"evenodd\" d=\"{d}\"/>"
                    );
                } else {
                    defs.push_str("    <polygon id=\"");
                    defs.push_str(&id);
                    defs.push_str("\" points=\"");
                    for (i, pt) in ring.iter().enumerate() {
                        if i > 0 {
                            defs.push(' ');
                        }
                        push_num(defs, pt.x as f64 * 1e-6);
                        defs.push(',');
                        push_num(defs, -(pt.y as f64) * 1e-6);
                    }
                    defs.push_str("\"/>\n");
                }
            }
            ApertureShape::Macro(mac) => {
                let mut d = String::new();
                for poly in &mac.polygons {
                    append_local_ring_subpath(&mut d, &poly.outer);
                    for hole in &poly.holes {
                        append_local_ring_subpath(&mut d, hole);
                    }
                }
                if !d.is_empty() {
                    let _ = writeln!(
                        defs,
                        "    <path id=\"{id}\" fill-rule=\"evenodd\" d=\"{d}\"/>"
                    );
                }
            }
        }
    }
}

#[inline]
fn valid_hole_radius(hole_diameter_nm: Option<i64>, outer_r_mm: f64) -> Option<f64> {
    let hd = hole_diameter_nm?;
    if hd <= 0 {
        return None;
    }
    let hr = (hd as f64) * 0.5e-6;
    (hr > 0.0 && hr < outer_r_mm).then_some(hr)
}

fn append_local_circle_subpath(d: &mut String, r: f64) {
    if !d.is_empty() {
        d.push(' ');
    }
    d.push('M');
    push_num(d, -r);
    d.push_str(" 0A");
    push_num(d, r);
    d.push(' ');
    push_num(d, r);
    d.push_str(" 0 1 0 ");
    push_num(d, r);
    d.push_str(" 0A");
    push_num(d, r);
    d.push(' ');
    push_num(d, r);
    d.push_str(" 0 1 0 ");
    push_num(d, -r);
    d.push_str(" 0Z");
}

fn append_local_obround_subpath(d: &mut String, w: f64, h: f64) {
    if (w - h).abs() < 1e-9 {
        append_local_circle_subpath(d, w * 0.5);
        return;
    }
    if !d.is_empty() {
        d.push(' ');
    }
    if w > h {
        let r = h * 0.5;
        let dx = (w - h) * 0.5;
        d.push('M');
        push_num(d, -dx);
        d.push(' ');
        push_num(d, -r);
        d.push('L');
        push_num(d, dx);
        d.push(' ');
        push_num(d, -r);
        d.push('A');
        push_num(d, r);
        d.push(' ');
        push_num(d, r);
        d.push_str(" 0 0 1 ");
        push_num(d, dx);
        d.push(' ');
        push_num(d, r);
        d.push('L');
        push_num(d, -dx);
        d.push(' ');
        push_num(d, r);
        d.push('A');
        push_num(d, r);
        d.push(' ');
        push_num(d, r);
        d.push_str(" 0 0 1 ");
        push_num(d, -dx);
        d.push(' ');
        push_num(d, -r);
        d.push('Z');
    } else {
        let r = w * 0.5;
        let dy = (h - w) * 0.5;
        d.push('M');
        push_num(d, -r);
        d.push(' ');
        push_num(d, -dy);
        d.push('A');
        push_num(d, r);
        d.push(' ');
        push_num(d, r);
        d.push_str(" 0 0 1 ");
        push_num(d, r);
        d.push(' ');
        push_num(d, -dy);
        d.push('L');
        push_num(d, r);
        d.push(' ');
        push_num(d, dy);
        d.push('A');
        push_num(d, r);
        d.push(' ');
        push_num(d, r);
        d.push_str(" 0 0 1 ");
        push_num(d, -r);
        d.push(' ');
        push_num(d, dy);
        d.push('Z');
    }
}

fn append_local_ring_subpath(d: &mut String, ring: &[PointNm]) {
    let Some((first, rest)) = ring.split_first() else {
        return;
    };
    if !d.is_empty() {
        d.push(' ');
    }
    d.push('M');
    push_num(d, first.x as f64 * 1e-6);
    d.push(' ');
    push_num(d, -(first.y as f64) * 1e-6);
    for pt in rest {
        d.push('L');
        push_num(d, pt.x as f64 * 1e-6);
        d.push(' ');
        push_num(d, -(pt.y as f64) * 1e-6);
    }
    d.push('Z');
}
