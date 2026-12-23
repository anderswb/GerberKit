use std::fmt::Write as _;
use std::sync::atomic::AtomicBool;

use pcb_geom::flatten_layer;
use pcb_ir::{
    ApertureTransform, BBoxNm, BoardProfile, FilePolarity, Layer, LayerDisplay, LayerRole, PointNm,
    Polarity, PolygonNm,
};

use super::apertures::emit_layer_aperture_defs;
use super::path_fmt::{append_contour_path, push_num};
use super::primitives::{emit_primitive_stream, stream_has_clear};
use super::{SvgViewport, layer_invert_state};

#[allow(clippy::too_many_arguments)]
pub(super) fn emit_native_layer(
    defs: &mut String,
    body: &mut String,
    layer_idx: usize,
    layer: &Layer,
    disp: LayerDisplay,
    profile: Option<&BoardProfile>,
    vp: &SvgViewport,
    w_str: &str,
    h_str: &str,
    color_hex: &str,
    hairline_mm: f64,
) {
    emit_layer_aperture_defs(defs, layer_idx, layer);

    let (effective_invert, clip_to_profile) = layer_invert_state(layer, disp);
    let has_clear = stream_has_clear(layer, &layer.primitives, false, 0);
    let use_mask = has_clear || effective_invert;
    let cosmetic_zero = layer.role.uses_cosmetic_zero_width();

    if !use_mask {
        emit_primitive_stream(
            body,
            "      ",
            layer_idx,
            layer,
            &layer.primitives,
            PointNm::ZERO,
            ApertureTransform::IDENTITY,
            false,
            false,
            color_hex,
            vp,
            cosmetic_zero,
            hairline_mm,
            0,
        );
        return;
    }

    let _ = writeln!(
        defs,
        "    <mask id=\"mask-layer-{layer_idx}\" maskUnits=\"userSpaceOnUse\" x=\"0\" y=\"0\" width=\"{w_str}\" height=\"{h_str}\">"
    );

    if effective_invert {
        emit_mask_base_white(defs, profile, layer.bbox, clip_to_profile, vp, w_str, h_str);
    }

    emit_primitive_stream(
        defs,
        "      ",
        layer_idx,
        layer,
        &layer.primitives,
        PointNm::ZERO,
        ApertureTransform::IDENTITY,
        false,
        true,
        if effective_invert { "black" } else { "white" },
        vp,
        cosmetic_zero,
        hairline_mm,
        0,
    );

    defs.push_str("    </mask>\n");
    let _ = writeln!(
        body,
        "      <rect width=\"{w_str}\" height=\"{h_str}\" fill=\"{color_hex}\" mask=\"url(#mask-layer-{layer_idx})\"/>"
    );
}

pub(super) fn emit_mask_base_white(
    out: &mut String,
    profile: Option<&BoardProfile>,
    layer_bbox: Option<BBoxNm>,
    clip_to_profile: bool,
    vp: &SvgViewport,
    w_str: &str,
    h_str: &str,
) {
    if clip_to_profile
        && let Some(prof) = profile
        && prof.is_closed
        && !prof.outer.segments.is_empty()
    {
        let mut d = String::new();
        append_contour_path(
            &mut d,
            &prof.outer,
            PointNm::ZERO,
            ApertureTransform::IDENTITY,
            vp,
        );
        for cutout in &prof.cutouts {
            if !cutout.segments.is_empty() {
                append_contour_path(
                    &mut d,
                    cutout,
                    PointNm::ZERO,
                    ApertureTransform::IDENTITY,
                    vp,
                );
            }
        }
        if !d.is_empty() {
            let _ = writeln!(
                out,
                "      <path fill=\"white\" fill-rule=\"evenodd\" d=\"{d}\"/>"
            );
            return;
        }
    }

    if let Some(b) = layer_bbox {
        let x0 = vp.x_mm(b.min.x as f64);
        let x1 = vp.x_mm(b.max.x as f64);
        let y0 = vp.y_mm(b.min.y as f64);
        let y1 = vp.y_mm(b.max.y as f64);
        let rx = x0.min(x1);
        let ry = y0.min(y1);
        let rw = (x1 - x0).abs();
        let rh = (y1 - y0).abs();
        out.push_str("      <rect x=\"");
        push_num(out, rx);
        out.push_str("\" y=\"");
        push_num(out, ry);
        out.push_str("\" width=\"");
        push_num(out, rw);
        out.push_str("\" height=\"");
        push_num(out, rh);
        out.push_str("\" fill=\"white\"/>\n");
        return;
    }

    let _ = writeln!(
        out,
        "      <rect x=\"0\" y=\"0\" width=\"{w_str}\" height=\"{h_str}\" fill=\"white\"/>"
    );
}

pub(super) fn emit_flattened_layer(
    body: &mut String,
    layer: &Layer,
    disp: LayerDisplay,
    profile: Option<&BoardProfile>,
    vp: &SvgViewport,
    color_hex: &str,
    arc_tolerance_nm: i64,
) {
    let cancel = AtomicBool::new(false);
    let fallback_bbox = layer.bbox.or_else(|| Some(vp.region_bbox_nm()));

    let (effective_invert, _clip_to_profile) = layer_invert_state(layer, disp);
    let flatten_default_invert = layer.image_polarity == Polarity::Clear
        || (matches!(layer.role, LayerRole::Copper { .. })
            && layer.file_polarity == FilePolarity::Negative);

    let polys: Vec<PolygonNm> = if effective_invert == flatten_default_invert {
        flatten_layer(layer, profile, fallback_bbox, arc_tolerance_nm, &cancel).unwrap_or_default()
    } else {
        let mut adjusted = layer.clone();
        adjusted.image_polarity = if effective_invert {
            Polarity::Clear
        } else {
            Polarity::Dark
        };
        adjusted.file_polarity = FilePolarity::Positive;
        flatten_layer(&adjusted, profile, fallback_bbox, arc_tolerance_nm, &cancel)
            .unwrap_or_default()
    };

    let mut d = String::new();
    for poly in &polys {
        append_polygon_ring(&mut d, &poly.outer, vp);
        for hole in &poly.holes {
            append_polygon_ring(&mut d, hole, vp);
        }
    }
    if !d.is_empty() {
        let _ = writeln!(
            body,
            "      <path fill=\"{color_hex}\" fill-rule=\"evenodd\" d=\"{d}\"/>"
        );
    }
}

fn append_polygon_ring(d: &mut String, ring: &[PointNm], vp: &SvgViewport) {
    let Some((first, rest)) = ring.split_first() else {
        return;
    };
    if !d.is_empty() {
        d.push(' ');
    }
    d.push('M');
    push_num(d, vp.x_mm(first.x as f64));
    d.push(' ');
    push_num(d, vp.y_mm(first.y as f64));
    for pt in rest {
        d.push('L');
        push_num(d, vp.x_mm(pt.x as f64));
        d.push(' ');
        push_num(d, vp.y_mm(pt.y as f64));
    }
    d.push('Z');
}
