use std::fmt::Write as _;

use pcb_ir::{
    ApertureDef, ApertureId, ApertureTransform, CapStyle, ContourSegment, Layer, MirrorMode,
    PointNm, Polarity, Primitive, PrimitiveKind,
};

use super::path_fmt::{append_arc_command, append_contour_path, push_num};
use super::{MAX_BLOCK_DEPTH, SvgViewport};

pub(super) fn stream_has_clear(
    layer: &Layer,
    primitives: &[Primitive],
    invert_polarity: bool,
    depth: usize,
) -> bool {
    if depth > MAX_BLOCK_DEPTH {
        return false;
    }
    for prim in primitives {
        match &prim.kind {
            PrimitiveKind::BlockInstance {
                block_id,
                invert_polarity: inst_invert,
                ..
            } => {
                if let Some(block) = layer.blocks.get(block_id.0 as usize)
                    && stream_has_clear(
                        layer,
                        &block.primitives,
                        invert_polarity ^ *inst_invert,
                        depth + 1,
                    )
                {
                    return true;
                }
            }
            _ => {
                let eff = if invert_polarity {
                    prim.polarity.toggled()
                } else {
                    prim.polarity
                };
                if eff == Polarity::Clear {
                    return true;
                }
            }
        }
    }
    false
}

#[allow(clippy::too_many_arguments)]
pub(super) fn emit_primitive_stream(
    out: &mut String,
    indent: &str,
    layer_idx: usize,
    layer: &Layer,
    primitives: &[Primitive],
    parent_offset: PointNm,
    parent_xf: ApertureTransform,
    invert_polarity: bool,
    in_mask: bool,
    color_or_mask_dark: &str,
    vp: &SvgViewport,
    cosmetic_zero: bool,
    hairline_mm: f64,
    depth: usize,
) {
    if depth > MAX_BLOCK_DEPTH {
        return;
    }

    let mask_clear_color = if color_or_mask_dark == "white" {
        "black"
    } else {
        "white"
    };

    for prim in primitives {
        let eff_pol = if invert_polarity {
            prim.polarity.toggled()
        } else {
            prim.polarity
        };
        let color = if in_mask {
            match eff_pol {
                Polarity::Dark => color_or_mask_dark,
                Polarity::Clear => mask_clear_color,
            }
        } else {
            color_or_mask_dark
        };

        match &prim.kind {
            PrimitiveKind::BlockInstance {
                block_id,
                offset,
                transform,
                invert_polarity: inst_invert,
            } => {
                if let Some(block) = layer.blocks.get(block_id.0 as usize) {
                    let composed_xf = parent_xf.compose(*transform);
                    let transformed_off = parent_xf.apply_point(*offset);
                    let composed_off = PointNm::new(
                        parent_offset.x.saturating_add(transformed_off.x),
                        parent_offset.y.saturating_add(transformed_off.y),
                    );
                    emit_primitive_stream(
                        out,
                        indent,
                        layer_idx,
                        layer,
                        &block.primitives,
                        composed_off,
                        composed_xf,
                        invert_polarity ^ *inst_invert,
                        in_mask,
                        color_or_mask_dark,
                        vp,
                        cosmetic_zero,
                        hairline_mm,
                        depth + 1,
                    );
                }
            }
            PrimitiveKind::Flash {
                aperture_id,
                position,
                transform,
            } => {
                let Some(ap) = find_aperture(layer, *aperture_id) else {
                    continue;
                };
                let pos = apply_parent(*position, parent_offset, parent_xf);
                if ap.shape.is_zero_size() {
                    if cosmetic_zero && hairline_mm > 0.0 {
                        out.push_str(indent);
                        out.push_str("<circle cx=\"");
                        push_num(out, vp.x_mm(pos.x as f64));
                        out.push_str("\" cy=\"");
                        push_num(out, vp.y_mm(pos.y as f64));
                        out.push_str("\" r=\"");
                        push_num(out, hairline_mm * 0.5);
                        let _ = writeln!(out, "\" fill=\"{color}\"/>");
                    }
                    continue;
                }
                let total_xf = parent_xf.compose(*transform);
                let _ = write!(
                    out,
                    "{indent}<use href=\"#l{layer_idx}-ap{}\" fill=\"{color}\" transform=\"",
                    ap.id.0
                );
                append_flash_transform(out, pos, total_xf, vp);
                out.push_str("\"/>\n");
            }
            PrimitiveKind::TraceSegment {
                start,
                end,
                width_nm,
                cap_style,
            } => {
                let w_mm =
                    effective_stroke_width_mm(*width_nm, parent_xf, cosmetic_zero, hairline_mm);
                if w_mm <= 0.0 {
                    continue;
                }
                let s = apply_parent(*start, parent_offset, parent_xf);
                let e = apply_parent(*end, parent_offset, parent_xf);
                let cap = match cap_style {
                    CapStyle::Round => "round",
                    CapStyle::Square => "square",
                };
                out.push_str(indent);
                out.push_str("<line x1=\"");
                push_num(out, vp.x_mm(s.x as f64));
                out.push_str("\" y1=\"");
                push_num(out, vp.y_mm(s.y as f64));
                out.push_str("\" x2=\"");
                push_num(out, vp.x_mm(e.x as f64));
                out.push_str("\" y2=\"");
                push_num(out, vp.y_mm(e.y as f64));
                out.push_str("\" stroke=\"");
                out.push_str(color);
                out.push_str("\" stroke-width=\"");
                push_num(out, w_mm);
                let _ = writeln!(out, "\" stroke-linecap=\"{cap}\"/>");
            }
            PrimitiveKind::TraceArc {
                start,
                end,
                center,
                clockwise,
                full_circle,
                width_nm,
            } => {
                let w_mm =
                    effective_stroke_width_mm(*width_nm, parent_xf, cosmetic_zero, hairline_mm);
                if w_mm <= 0.0 {
                    continue;
                }
                let s = apply_parent(*start, parent_offset, parent_xf);
                let e = apply_parent(*end, parent_offset, parent_xf);
                let c = apply_parent(*center, parent_offset, parent_xf);
                let cw = *clockwise ^ parent_xf.is_odd_mirror();
                let r_nm = ((s.x as f64 - c.x as f64).hypot(s.y as f64 - c.y as f64)).max(0.0);
                if r_nm < 1.0 || (!*full_circle && s == e) {
                    out.push_str(indent);
                    out.push_str("<circle cx=\"");
                    push_num(out, vp.x_mm(s.x as f64));
                    out.push_str("\" cy=\"");
                    push_num(out, vp.y_mm(s.y as f64));
                    out.push_str("\" r=\"");
                    push_num(out, w_mm * 0.5);
                    let _ = writeln!(out, "\" fill=\"{color}\"/>");
                    continue;
                }
                let mut d = String::new();
                d.push('M');
                push_num(&mut d, vp.x_mm(s.x as f64));
                d.push(' ');
                push_num(&mut d, vp.y_mm(s.y as f64));
                append_arc_command(&mut d, s, e, c, cw, *full_circle, vp);
                out.push_str(indent);
                out.push_str("<path d=\"");
                out.push_str(&d);
                out.push_str("\" fill=\"none\" stroke=\"");
                out.push_str(color);
                out.push_str("\" stroke-width=\"");
                push_num(out, w_mm);
                out.push_str("\" stroke-linecap=\"round\"/>\n");
            }
            PrimitiveKind::Region { contours } => {
                let mut d = String::new();
                for contour in contours {
                    append_contour_path(&mut d, contour, parent_offset, parent_xf, vp);
                }
                if !d.is_empty() {
                    let _ = writeln!(
                        out,
                        "{indent}<path fill=\"{color}\" fill-rule=\"evenodd\" d=\"{d}\"/>"
                    );
                }
            }
            PrimitiveKind::DrillHit {
                center,
                finished_diameter_nm,
                ..
            } => {
                let d_mm =
                    effective_stroke_width_mm(*finished_diameter_nm, parent_xf, false, hairline_mm);
                if d_mm <= 0.0 {
                    continue;
                }
                let c = apply_parent(*center, parent_offset, parent_xf);
                out.push_str(indent);
                out.push_str("<circle cx=\"");
                push_num(out, vp.x_mm(c.x as f64));
                out.push_str("\" cy=\"");
                push_num(out, vp.y_mm(c.y as f64));
                out.push_str("\" r=\"");
                push_num(out, d_mm * 0.5);
                let _ = writeln!(out, "\" fill=\"{color}\"/>");
            }
            PrimitiveKind::DrillSlot { path, width_nm, .. } => {
                let w_mm = effective_stroke_width_mm(*width_nm, parent_xf, false, hairline_mm);
                if w_mm <= 0.0 || path.is_empty() {
                    continue;
                }
                let mut d = String::new();
                let mut prev_end: Option<PointNm> = None;
                let mut fallback_dot: Option<PointNm> = None;
                let odd_mirror = parent_xf.is_odd_mirror();
                for seg in path {
                    match *seg {
                        ContourSegment::Line { start, end } => {
                            let s = apply_parent(start, parent_offset, parent_xf);
                            let e = apply_parent(end, parent_offset, parent_xf);
                            if prev_end != Some(s) {
                                if !d.is_empty() {
                                    d.push(' ');
                                }
                                d.push('M');
                                push_num(&mut d, vp.x_mm(s.x as f64));
                                d.push(' ');
                                push_num(&mut d, vp.y_mm(s.y as f64));
                            }
                            d.push('L');
                            push_num(&mut d, vp.x_mm(e.x as f64));
                            d.push(' ');
                            push_num(&mut d, vp.y_mm(e.y as f64));
                            prev_end = Some(e);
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
                            if r_nm < 1.0 || (!full_circle && s == e) {
                                fallback_dot = Some(s);
                                continue;
                            }
                            if prev_end != Some(s) {
                                if !d.is_empty() {
                                    d.push(' ');
                                }
                                d.push('M');
                                push_num(&mut d, vp.x_mm(s.x as f64));
                                d.push(' ');
                                push_num(&mut d, vp.y_mm(s.y as f64));
                            }
                            append_arc_command(&mut d, s, e, c, cw, full_circle, vp);
                            prev_end = Some(if full_circle { s } else { e });
                        }
                    }
                }
                if !d.is_empty() {
                    out.push_str(indent);
                    out.push_str("<path d=\"");
                    out.push_str(&d);
                    out.push_str("\" fill=\"none\" stroke=\"");
                    out.push_str(color);
                    out.push_str("\" stroke-width=\"");
                    push_num(out, w_mm);
                    out.push_str("\" stroke-linecap=\"round\"/>\n");
                } else if let Some(pt) = fallback_dot {
                    out.push_str(indent);
                    out.push_str("<circle cx=\"");
                    push_num(out, vp.x_mm(pt.x as f64));
                    out.push_str("\" cy=\"");
                    push_num(out, vp.y_mm(pt.y as f64));
                    out.push_str("\" r=\"");
                    push_num(out, w_mm * 0.5);
                    let _ = writeln!(out, "\" fill=\"{color}\"/>");
                }
            }
        }
    }
}

fn find_aperture(layer: &Layer, aperture_id: ApertureId) -> Option<&ApertureDef> {
    if let Some(ap) = layer.apertures.get(aperture_id.0 as usize)
        && ap.id == aperture_id
    {
        return Some(ap);
    }
    layer.apertures.iter().find(|ap| ap.id == aperture_id)
}

#[inline]
pub(super) fn apply_parent(pt: PointNm, offset: PointNm, xf: ApertureTransform) -> PointNm {
    let t = xf.apply_point(pt);
    PointNm::new(offset.x.saturating_add(t.x), offset.y.saturating_add(t.y))
}

#[inline]
fn effective_stroke_width_mm(
    width_nm: i64,
    xf: ApertureTransform,
    cosmetic_zero: bool,
    hairline_mm: f64,
) -> f64 {
    if width_nm <= 0 {
        return if cosmetic_zero { hairline_mm } else { 0.0 };
    }
    (width_nm as f64) * xf.scale_f64() * 1e-6
}

/// Emit SVG `transform` attribute for a `<use>` flash referencing a shape defined in unflipped
/// SVG local coords `(x_mm, -y_mm)`.
fn append_flash_transform(out: &mut String, pos: PointNm, xf: ApertureTransform, vp: &SvgViewport) {
    out.push_str("translate(");
    push_num(out, vp.x_mm(pos.x as f64));
    out.push(',');
    push_num(out, vp.y_mm(pos.y as f64));
    out.push(')');

    if vp.flipped_x {
        out.push_str(" scale(-1,1)");
    }

    let deg = -(xf.rotation_udeg as f64) / 1_000_000.0;
    if deg.abs() > 1e-6 {
        out.push_str(" rotate(");
        push_num(out, deg);
        out.push(')');
    }

    let s = xf.scale_f64();
    let (mx, my) = match xf.mirror {
        MirrorMode::None => (1.0, 1.0),
        MirrorMode::X => (-1.0, 1.0),
        MirrorMode::Y => (1.0, -1.0),
        MirrorMode::XY => (-1.0, -1.0),
    };
    let sx = s * mx;
    let sy = s * my;
    if (sx - 1.0).abs() > 1e-6 || (sy - 1.0).abs() > 1e-6 {
        out.push_str(" scale(");
        push_num(out, sx);
        out.push(',');
        push_num(out, sy);
        out.push(')');
    }
}
