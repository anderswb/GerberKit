use std::fmt::Write as _;

use pcb_ir::{
    ApertureTransform, Contour, ContourSegment, CopperSide, DrawingKind, DrillLayerKind, LayerRole,
    PointNm, Side,
};

use super::SvgViewport;
use super::primitives::apply_parent;

pub(super) fn append_contour_path(
    d: &mut String,
    contour: &Contour,
    parent_offset: PointNm,
    parent_xf: ApertureTransform,
    vp: &SvgViewport,
) {
    if contour.segments.is_empty() {
        return;
    }
    let odd_mirror = parent_xf.is_odd_mirror();
    let mut prev_end: Option<PointNm> = None;
    let mut emitted_any = false;
    for seg in &contour.segments {
        match *seg {
            ContourSegment::Line { start, end } => {
                let s = apply_parent(start, parent_offset, parent_xf);
                let e = apply_parent(end, parent_offset, parent_xf);
                if prev_end != Some(s) {
                    if !d.is_empty() {
                        d.push(' ');
                    }
                    d.push('M');
                    push_num(d, vp.x_mm(s.x as f64));
                    d.push(' ');
                    push_num(d, vp.y_mm(s.y as f64));
                }
                d.push('L');
                push_num(d, vp.x_mm(e.x as f64));
                d.push(' ');
                push_num(d, vp.y_mm(e.y as f64));
                prev_end = Some(e);
                emitted_any = true;
            }
            ContourSegment::Arc {
                start,
                end,
                center,
                clockwise,
                full_circle,
            } => {
                let s = apply_parent(start, parent_offset, parent_xf);
                let e = apply_parent(end, parent_offset, parent_xf);
                let c = apply_parent(center, parent_offset, parent_xf);
                let cw = clockwise ^ odd_mirror;
                let r_nm = (s.x as f64 - c.x as f64).hypot(s.y as f64 - c.y as f64);
                if r_nm < 1.0 {
                    continue;
                }
                if prev_end != Some(s) {
                    if !d.is_empty() {
                        d.push(' ');
                    }
                    d.push('M');
                    push_num(d, vp.x_mm(s.x as f64));
                    d.push(' ');
                    push_num(d, vp.y_mm(s.y as f64));
                }
                if full_circle || s != e {
                    append_arc_command(d, s, e, c, cw, full_circle, vp);
                    prev_end = Some(if full_circle { s } else { e });
                    emitted_any = true;
                }
            }
        }
    }
    if emitted_any {
        d.push('Z');
    }
}

/// Append SVG elliptical arc command(s) from current point `start` to `end` around `center`.
/// Full circles are split into two 180° `A` commands per SVG 1.1 specification.
pub(super) fn append_arc_command(
    d: &mut String,
    start: PointNm,
    end: PointNm,
    center: PointNm,
    clockwise: bool,
    full_circle: bool,
    vp: &SvgViewport,
) {
    let sx = start.x as f64;
    let sy = start.y as f64;
    let cx = center.x as f64;
    let cy = center.y as f64;
    let r_mm = (sx - cx).hypot(sy - cy) * 1e-6;
    // In SVG (+Y down), CW on screen is sweep-flag=1; flipping X reverses apparent winding.
    let sweep = if clockwise ^ vp.flipped_x { 1 } else { 0 };

    if full_circle {
        let opp_x = 2.0 * cx - sx;
        let opp_y = 2.0 * cy - sy;
        d.push('A');
        push_num(d, r_mm);
        d.push(' ');
        push_num(d, r_mm);
        let _ = write!(d, " 0 0 {sweep} ");
        push_num(d, vp.x_mm(opp_x));
        d.push(' ');
        push_num(d, vp.y_mm(opp_y));
        d.push('A');
        push_num(d, r_mm);
        d.push(' ');
        push_num(d, r_mm);
        let _ = write!(d, " 0 0 {sweep} ");
        push_num(d, vp.x_mm(sx));
        d.push(' ');
        push_num(d, vp.y_mm(sy));
        return;
    }

    let a0 = (sy - cy).atan2(sx - cx);
    let a1 = (end.y as f64 - cy).atan2(end.x as f64 - cx);
    let mut delta = a1 - a0;
    if clockwise {
        while delta >= 0.0 {
            delta -= std::f64::consts::TAU;
        }
    } else {
        while delta <= 0.0 {
            delta += std::f64::consts::TAU;
        }
    }
    let large_arc = if delta.abs() > std::f64::consts::PI {
        1
    } else {
        0
    };

    d.push('A');
    push_num(d, r_mm);
    d.push(' ');
    push_num(d, r_mm);
    let _ = write!(d, " 0 {large_arc} {sweep} ");
    push_num(d, vp.x_mm(end.x as f64));
    d.push(' ');
    push_num(d, vp.y_mm(end.y as f64));
}

/// Format a floating-point number with at most 4 decimal places, stripping trailing zeros and
/// decimal point, and normalizing `-0` to `0`.
pub(super) fn push_num(out: &mut String, val: f64) {
    if !val.is_finite() {
        out.push('0');
        return;
    }
    let scaled = (val * 10_000.0).round();
    if scaled == 0.0 {
        out.push('0');
        return;
    }
    if scaled.abs() < 1e15 {
        let n = scaled as i64;
        if n < 0 {
            out.push('-');
        }
        let abs = n.unsigned_abs();
        let whole = abs / 10_000;
        let frac = abs % 10_000;
        let _ = write!(out, "{whole}");
        if frac != 0 {
            let mut f = frac;
            let mut digits = [b'0'; 4];
            for i in (0..4).rev() {
                digits[i] = b'0' + (f % 10) as u8;
                f /= 10;
            }
            let mut len = 4;
            while len > 0 && digits[len - 1] == b'0' {
                len -= 1;
            }
            out.push('.');
            for &b in &digits[..len] {
                out.push(b as char);
            }
        }
        return;
    }
    let s = format!("{:.4}", scaled / 10_000.0);
    let trimmed = s.trim_end_matches('0').trim_end_matches('.');
    if trimmed == "-0" || trimmed.is_empty() {
        out.push('0');
    } else {
        out.push_str(trimmed);
    }
}

#[inline]
pub(super) fn push_hex_color(out: &mut String, [r, g, b]: [u8; 3]) {
    let _ = write!(out, "#{r:02x}{g:02x}{b:02x}");
}

pub(super) fn escape_xml(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

pub(super) fn slugify(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut prev_dash = true;
    for ch in input.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash {
            out.push('-');
            prev_dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() {
        "layer".to_string()
    } else {
        out
    }
}

pub(super) fn role_label(role: LayerRole) -> String {
    match role {
        LayerRole::Copper { index, side, .. } => {
            let s = match side {
                CopperSide::Top => "top",
                CopperSide::Inner => "inner",
                CopperSide::Bottom => "bottom",
            };
            format!("copper-{s}-{index}")
        }
        LayerRole::SolderMask { side, .. } => match side {
            Side::Top => "soldermask-top".to_string(),
            Side::Bottom => "soldermask-bottom".to_string(),
        },
        LayerRole::Silkscreen { side, .. } => match side {
            Side::Top => "silkscreen-top".to_string(),
            Side::Bottom => "silkscreen-bottom".to_string(),
        },
        LayerRole::Paste { side } => match side {
            Side::Top => "paste-top".to_string(),
            Side::Bottom => "paste-bottom".to_string(),
        },
        LayerRole::Component { side, .. } => match side {
            Side::Top => "component-top".to_string(),
            Side::Bottom => "component-bottom".to_string(),
        },
        LayerRole::Outline { .. } => "outline".to_string(),
        LayerRole::Cutout => "cutout".to_string(),
        LayerRole::KeepOut => "keepout".to_string(),
        LayerRole::VScore { .. } => "vscore".to_string(),
        LayerRole::Drill {
            plated,
            mixed_plating,
            kind,
            ..
        } => {
            let k = match kind {
                DrillLayerKind::Drill => "drill",
                DrillLayerKind::Rout => "rout",
                DrillLayerKind::Mixed => "drill-rout",
            };
            let p = if mixed_plating {
                "mixed"
            } else if plated {
                "pth"
            } else {
                "npth"
            };
            format!("{k}-{p}")
        }
        LayerRole::Drawing(dk) => match dk {
            DrawingKind::DrillMap => "drawing-drill-map".to_string(),
            DrawingKind::Fabrication => "drawing-fabrication".to_string(),
            DrawingKind::Assembly => "drawing-assembly".to_string(),
            DrawingKind::Mechanical => "drawing-mechanical".to_string(),
            DrawingKind::Array => "drawing-array".to_string(),
            DrawingKind::Other => "drawing-other".to_string(),
        },
        LayerRole::Unknown => "unknown".to_string(),
    }
}
