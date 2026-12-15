//! Exact painter's-order layer flattening to canonical `Vec<PolygonNm>` via `i_overlay`.

use std::f64::consts::{PI, TAU};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::{
    NormalizeError, boolean_diff_polygons, boolean_union_polygons, normalize_region_contours,
    regular_polygon_ring,
};
use pcb_ir::{
    ApertureShape, ApertureTransform, BBoxNm, BoardProfile, CapStyle, ContourSegment, FilePolarity,
    Layer, LayerRole, PointNm, Polarity, PolygonNm, Primitive, PrimitiveKind,
};
use thiserror::Error;

/// Nominal hairline width (`10 µm`) used for cosmetic `C,0` outline/vscore/drawing strokes
/// so outline changes are still detectable in vector XOR.
const COSMETIC_HAIRLINE_WIDTH_NM: i64 = 10_000;

/// Maximum `%AB%` / `%SR%` recursion depth to guard against cyclic inputs.
const MAX_BLOCK_DEPTH: usize = 16;

#[derive(Debug, Error)]
pub enum FlattenError {
    #[error("geometry normalization failed: {0}")]
    Normalize(#[from] NormalizeError),
    #[error("diff cancelled")]
    Cancelled,
}

/// Flatten `layer` into canonical physical coverage polygons (`Vec<PolygonNm>`),
/// resolving `%SR%`/`%AB%` blocks, Dark/Clear painter's order, `%IPNEG*%`, and
/// negative copper planes.
pub fn flatten_layer(
    layer: &Layer,
    profile: Option<&BoardProfile>,
    fallback_bbox: Option<BBoxNm>,
    arc_tol_nm: i64,
    cancel: &AtomicBool,
) -> Result<Vec<PolygonNm>, FlattenError> {
    let tol = arc_tol_nm.max(50);
    let cosmetic_zero = matches!(
        layer.role,
        LayerRole::Outline { .. } | LayerRole::VScore { .. } | LayerRole::Drawing(_)
    );

    // Collect flattened (polarity, polygons) batches in forward painter's order.
    let mut batches: Vec<(Polarity, Vec<PolygonNm>)> = Vec::new();
    let mut has_clear = false;

    flatten_primitive_stream(
        layer,
        &layer.primitives,
        PointNm::ZERO,
        ApertureTransform::IDENTITY,
        false,
        0,
        tol,
        cosmetic_zero,
        cancel,
        &mut batches,
        &mut has_clear,
    )?;

    if cancel.load(Ordering::Relaxed) {
        return Err(FlattenError::Cancelled);
    }

    // Painter's-order boolean evaluation
    let mut coverage: Vec<PolygonNm> = if !has_clear {
        // Fast path: all-Dark layer (most signal copper, silkscreen, paste, drill layers)
        let all_dark: Vec<PolygonNm> = batches.into_iter().flat_map(|(_, ps)| ps).collect();
        if all_dark.is_empty() {
            Vec::new()
        } else {
            boolean_union_polygons(&all_dark, &[])?
        }
    } else {
        let mut acc: Vec<PolygonNm> = Vec::new();
        for (pol, polys) in batches {
            if cancel.load(Ordering::Relaxed) {
                return Err(FlattenError::Cancelled);
            }
            if polys.is_empty() {
                continue;
            }
            match pol {
                Polarity::Dark => {
                    if acc.is_empty() {
                        acc = boolean_union_polygons(&polys, &[])?;
                    } else {
                        acc = boolean_union_polygons(&acc, &polys)?;
                    }
                }
                Polarity::Clear => {
                    if !acc.is_empty() {
                        acc = boolean_diff_polygons(&acc, &polys)?;
                    }
                }
            }
        }
        acc
    };

    // Image & semantic negative polarity resolution
    let is_negative_physical = layer.image_polarity == Polarity::Clear
        || (matches!(layer.role, LayerRole::Copper { .. })
            && layer.file_polarity == FilePolarity::Negative);

    if is_negative_physical
        && let Some(substrate) =
            build_substrate_polygon(profile, fallback_bbox.or(layer.bbox), tol)?
    {
        if coverage.is_empty() {
            coverage = substrate;
        } else {
            coverage = boolean_diff_polygons(&substrate, &coverage)?;
        }
    }

    Ok(coverage)
}

#[allow(clippy::too_many_arguments)]
fn flatten_primitive_stream(
    layer: &Layer,
    primitives: &[Primitive],
    parent_offset: PointNm,
    parent_xf: ApertureTransform,
    invert_polarity: bool,
    depth: usize,
    arc_tol_nm: i64,
    cosmetic_zero: bool,
    cancel: &AtomicBool,
    batches: &mut Vec<(Polarity, Vec<PolygonNm>)>,
    has_clear: &mut bool,
) -> Result<(), FlattenError> {
    if depth > MAX_BLOCK_DEPTH {
        return Ok(());
    }

    for (idx, prim) in primitives.iter().enumerate() {
        if idx & 0xFF == 0 && cancel.load(Ordering::Relaxed) {
            return Err(FlattenError::Cancelled);
        }

        let eff_pol = if invert_polarity {
            prim.polarity.toggled()
        } else {
            prim.polarity
        };

        if let PrimitiveKind::BlockInstance {
            block_id,
            offset,
            transform,
            invert_polarity: inst_invert,
        } = &prim.kind
        {
            if let Some(block) = layer.blocks.get(block_id.0 as usize) {
                let composed_xf = parent_xf.compose(*transform);
                let transformed_off = parent_xf.apply_point(*offset);
                let composed_off = PointNm::new(
                    parent_offset.x.saturating_add(transformed_off.x),
                    parent_offset.y.saturating_add(transformed_off.y),
                );
                flatten_primitive_stream(
                    layer,
                    &block.primitives,
                    composed_off,
                    composed_xf,
                    invert_polarity ^ *inst_invert,
                    depth + 1,
                    arc_tol_nm,
                    cosmetic_zero,
                    cancel,
                    batches,
                    has_clear,
                )?;
            }
            continue;
        }

        let polys = primitive_to_polygons(
            layer,
            &prim.kind,
            parent_offset,
            parent_xf,
            arc_tol_nm,
            cosmetic_zero,
        )?;
        if polys.is_empty() {
            continue;
        }

        if eff_pol == Polarity::Clear {
            *has_clear = true;
        }
        if let Some((last_pol, last_vec)) = batches.last_mut()
            && *last_pol == eff_pol
        {
            last_vec.extend(polys);
        } else {
            batches.push((eff_pol, polys));
        }
    }

    Ok(())
}

fn primitive_to_polygons(
    layer: &Layer,
    kind: &PrimitiveKind,
    parent_offset: PointNm,
    parent_xf: ApertureTransform,
    arc_tol_nm: i64,
    cosmetic_zero: bool,
) -> Result<Vec<PolygonNm>, FlattenError> {
    match kind {
        PrimitiveKind::Flash {
            aperture_id,
            position,
            transform,
        } => {
            let Some(ap) = layer.apertures.get(aperture_id.0 as usize) else {
                return Ok(Vec::new());
            };
            if ap.shape.is_zero_size() {
                if cosmetic_zero {
                    let pos = apply_parent(*position, parent_offset, parent_xf);
                    return Ok(vec![circle_polygon(
                        pos,
                        COSMETIC_HAIRLINE_WIDTH_NM / 2,
                        arc_tol_nm,
                    )]);
                }
                return Ok(Vec::new());
            }
            let total_xf = parent_xf.compose(*transform);
            let pos = apply_parent(*position, parent_offset, parent_xf);
            Ok(aperture_to_polygons(&ap.shape, pos, total_xf, arc_tol_nm))
        }
        PrimitiveKind::TraceSegment {
            start,
            end,
            width_nm,
            cap_style,
        } => {
            let w = effective_stroke_width(*width_nm, parent_xf, cosmetic_zero);
            if w <= 0 {
                return Ok(Vec::new());
            }
            let s = apply_parent(*start, parent_offset, parent_xf);
            let e = apply_parent(*end, parent_offset, parent_xf);
            Ok(vec![stroke_segment_polygon(
                s, e, w, *cap_style, arc_tol_nm,
            )])
        }
        PrimitiveKind::TraceArc {
            start,
            end,
            center,
            clockwise,
            full_circle,
            width_nm,
        } => {
            let w = effective_stroke_width(*width_nm, parent_xf, cosmetic_zero);
            if w <= 0 {
                return Ok(Vec::new());
            }
            let s = apply_parent(*start, parent_offset, parent_xf);
            let e = apply_parent(*end, parent_offset, parent_xf);
            let c = apply_parent(*center, parent_offset, parent_xf);
            let cw = if parent_xf.is_odd_mirror() {
                !*clockwise
            } else {
                *clockwise
            };
            if !*full_circle && s == e {
                return Ok(vec![circle_polygon(s, w / 2, arc_tol_nm)]);
            }
            let pts = sample_arc_points(s, e, c, cw, *full_circle, arc_tol_nm);
            let mut out = Vec::with_capacity(pts.len());
            for seg in pts.windows(2) {
                out.push(stroke_segment_polygon(
                    seg[0],
                    seg[1],
                    w,
                    CapStyle::Round,
                    arc_tol_nm,
                ));
            }
            Ok(out)
        }
        PrimitiveKind::Region { contours } => {
            let polys = normalize_region_contours(contours, arc_tol_nm)?;
            if parent_xf.is_identity() && parent_offset == PointNm::ZERO {
                Ok(polys)
            } else {
                Ok(polys
                    .into_iter()
                    .map(|p| transform_polygon(&p, parent_offset, parent_xf))
                    .collect())
            }
        }
        PrimitiveKind::DrillHit {
            center,
            finished_diameter_nm,
            ..
        } => {
            let d = effective_stroke_width(*finished_diameter_nm, parent_xf, false);
            if d <= 0 {
                return Ok(Vec::new());
            }
            let c = apply_parent(*center, parent_offset, parent_xf);
            Ok(vec![circle_polygon(c, d / 2, arc_tol_nm)])
        }
        PrimitiveKind::DrillSlot { path, width_nm, .. } => {
            let w = effective_stroke_width(*width_nm, parent_xf, false);
            if w <= 0 {
                return Ok(Vec::new());
            }
            let mut out = Vec::new();
            for seg in path {
                match seg {
                    ContourSegment::Line { start, end } => {
                        let s = apply_parent(*start, parent_offset, parent_xf);
                        let e = apply_parent(*end, parent_offset, parent_xf);
                        out.push(stroke_segment_polygon(s, e, w, CapStyle::Round, arc_tol_nm));
                    }
                    ContourSegment::Arc {
                        start,
                        end,
                        center,
                        clockwise,
                        full_circle,
                    } => {
                        let s = apply_parent(*start, parent_offset, parent_xf);
                        let e = apply_parent(*end, parent_offset, parent_xf);
                        let c = apply_parent(*center, parent_offset, parent_xf);
                        let cw = if parent_xf.is_odd_mirror() {
                            !*clockwise
                        } else {
                            *clockwise
                        };
                        if !*full_circle && s == e {
                            out.push(circle_polygon(s, w / 2, arc_tol_nm));
                        } else {
                            let pts = sample_arc_points(s, e, c, cw, *full_circle, arc_tol_nm);
                            for w_seg in pts.windows(2) {
                                out.push(stroke_segment_polygon(
                                    w_seg[0],
                                    w_seg[1],
                                    w,
                                    CapStyle::Round,
                                    arc_tol_nm,
                                ));
                            }
                        }
                    }
                }
            }
            Ok(out)
        }
        PrimitiveKind::BlockInstance { .. } => Ok(Vec::new()),
    }
}

#[inline]
fn apply_parent(pt: PointNm, offset: PointNm, xf: ApertureTransform) -> PointNm {
    let t = xf.apply_point(pt);
    PointNm::new(offset.x.saturating_add(t.x), offset.y.saturating_add(t.y))
}

#[inline]
fn effective_stroke_width(width_nm: i64, xf: ApertureTransform, cosmetic_zero: bool) -> i64 {
    if width_nm <= 0 {
        return if cosmetic_zero {
            COSMETIC_HAIRLINE_WIDTH_NM
        } else {
            0
        };
    }
    ((width_nm as f64) * xf.scale_f64()).round() as i64
}

fn aperture_to_polygons(
    shape: &ApertureShape,
    pos: PointNm,
    xf: ApertureTransform,
    arc_tol_nm: i64,
) -> Vec<PolygonNm> {
    match shape {
        ApertureShape::Circle {
            diameter_nm,
            hole_diameter_nm,
        } => {
            let r = ((*diameter_nm as f64) * 0.5 * xf.scale_f64()).round() as i64;
            if r <= 0 {
                return Vec::new();
            }
            let outer = circle_ring(pos, r, arc_tol_nm, false);
            let mut holes = Vec::new();
            if let Some(hd) = hole_diameter_nm {
                let hr = ((*hd as f64) * 0.5 * xf.scale_f64()).round() as i64;
                if hr > 0 && hr < r {
                    holes.push(circle_ring(pos, hr, arc_tol_nm, true));
                }
            }
            vec![PolygonNm { outer, holes }]
        }
        ApertureShape::Rectangle {
            width_nm,
            height_nm,
            hole_diameter_nm,
        } => {
            let hw = *width_nm / 2;
            let hh = *height_nm / 2;
            let local_outer = vec![
                PointNm::new(-hw, -hh),
                PointNm::new(hw, -hh),
                PointNm::new(hw, hh),
                PointNm::new(-hw, hh),
            ];
            let local_holes = hole_ring_opt(*hole_diameter_nm, arc_tol_nm);
            vec![transform_polygon(
                &PolygonNm {
                    outer: local_outer,
                    holes: local_holes,
                },
                pos,
                xf,
            )]
        }
        ApertureShape::Obround {
            width_nm,
            height_nm,
            hole_diameter_nm,
        } => {
            let local_outer = obround_ring(*width_nm, *height_nm, arc_tol_nm);
            let local_holes = hole_ring_opt(*hole_diameter_nm, arc_tol_nm);
            vec![transform_polygon(
                &PolygonNm {
                    outer: local_outer,
                    holes: local_holes,
                },
                pos,
                xf,
            )]
        }
        ApertureShape::Polygon {
            outer_diameter_nm,
            vertices,
            rotation_udeg,
            hole_diameter_nm,
        } => {
            let local_outer = regular_polygon_ring(*outer_diameter_nm, *vertices, *rotation_udeg);
            let local_holes = hole_ring_opt(*hole_diameter_nm, arc_tol_nm);
            vec![transform_polygon(
                &PolygonNm {
                    outer: local_outer,
                    holes: local_holes,
                },
                pos,
                xf,
            )]
        }
        ApertureShape::Macro(mac) => mac
            .polygons
            .iter()
            .map(|p| transform_polygon(p, pos, xf))
            .collect(),
    }
}

fn hole_ring_opt(hole_diameter_nm: Option<i64>, arc_tol_nm: i64) -> Vec<Vec<PointNm>> {
    match hole_diameter_nm {
        Some(hd) if hd > 0 => vec![circle_ring(PointNm::ZERO, hd / 2, arc_tol_nm, true)],
        _ => Vec::new(),
    }
}

fn transform_polygon(poly: &PolygonNm, offset: PointNm, xf: ApertureTransform) -> PolygonNm {
    let flip = xf.is_odd_mirror();
    let mut outer: Vec<PointNm> = poly
        .outer
        .iter()
        .map(|&p| apply_parent(p, offset, xf))
        .collect();
    if flip {
        outer.reverse();
    }
    let holes = poly
        .holes
        .iter()
        .map(|h| {
            let mut ring: Vec<PointNm> = h.iter().map(|&p| apply_parent(p, offset, xf)).collect();
            if flip {
                ring.reverse();
            }
            ring
        })
        .collect();
    PolygonNm { outer, holes }
}

fn arc_step_count(radius_nm: f64, sweep_rad: f64, arc_tol_nm: i64) -> usize {
    if radius_nm <= 1.0 {
        return 8;
    }
    let tol = (arc_tol_nm.max(50) as f64).min(radius_nm * 0.5);
    let cos_half = (1.0 - tol / radius_nm).clamp(-1.0, 1.0);
    let max_step = 2.0 * cos_half.acos();
    if !max_step.is_finite() || max_step <= 1e-6 {
        return 64;
    }
    let n = (sweep_rad.abs() / max_step).ceil() as usize;
    n.clamp(4, 256)
}

fn circle_ring(center: PointNm, radius_nm: i64, arc_tol_nm: i64, clockwise: bool) -> Vec<PointNm> {
    let r = radius_nm.max(1) as f64;
    let steps = arc_step_count(r, TAU, arc_tol_nm).max(12);
    let mut ring = Vec::with_capacity(steps);
    for i in 0..steps {
        let frac = (i as f64) / (steps as f64);
        let ang = if clockwise { -frac * TAU } else { frac * TAU };
        let x = center.x.saturating_add((r * ang.cos()).round() as i64);
        let y = center.y.saturating_add((r * ang.sin()).round() as i64);
        ring.push(PointNm::new(x, y));
    }
    ring
}

fn circle_polygon(center: PointNm, radius_nm: i64, arc_tol_nm: i64) -> PolygonNm {
    PolygonNm {
        outer: circle_ring(center, radius_nm, arc_tol_nm, false),
        holes: Vec::new(),
    }
}

fn obround_ring(width_nm: i64, height_nm: i64, arc_tol_nm: i64) -> Vec<PointNm> {
    if width_nm == height_nm {
        return circle_ring(PointNm::ZERO, width_nm / 2, arc_tol_nm, false);
    }
    if width_nm > height_nm {
        let r = height_nm / 2;
        let dx = (width_nm - height_nm) / 2;
        stroke_segment_ring(
            PointNm::new(-dx, 0),
            PointNm::new(dx, 0),
            r,
            CapStyle::Round,
            arc_tol_nm,
        )
    } else {
        let r = width_nm / 2;
        let dy = (height_nm - width_nm) / 2;
        stroke_segment_ring(
            PointNm::new(0, -dy),
            PointNm::new(0, dy),
            r,
            CapStyle::Round,
            arc_tol_nm,
        )
    }
}

fn stroke_segment_polygon(
    start: PointNm,
    end: PointNm,
    width_nm: i64,
    cap: CapStyle,
    arc_tol_nm: i64,
) -> PolygonNm {
    PolygonNm {
        outer: stroke_segment_ring(start, end, width_nm / 2, cap, arc_tol_nm),
        holes: Vec::new(),
    }
}

fn stroke_segment_ring(
    start: PointNm,
    end: PointNm,
    radius_nm: i64,
    cap: CapStyle,
    arc_tol_nm: i64,
) -> Vec<PointNm> {
    let r = radius_nm.max(1) as f64;
    let dx = (end.x - start.x) as f64;
    let dy = (end.y - start.y) as f64;
    let len = dx.hypot(dy);
    if len < 1.0 {
        return match cap {
            CapStyle::Round => circle_ring(start, radius_nm, arc_tol_nm, false),
            CapStyle::Square => {
                let ri = radius_nm.max(1);
                vec![
                    PointNm::new(start.x - ri, start.y - ri),
                    PointNm::new(start.x + ri, start.y - ri),
                    PointNm::new(start.x + ri, start.y + ri),
                    PointNm::new(start.x - ri, start.y + ri),
                ]
            }
        };
    }

    let ux = dx / len;
    let uy = dy / len;
    let nx = -uy;
    let ny = ux;

    match cap {
        CapStyle::Square => {
            let ex = ux * r;
            let ey = uy * r;
            let px = nx * r;
            let py = ny * r;
            vec![
                PointNm::new(
                    start.x + (-ex - px).round() as i64,
                    start.y + (-ey - py).round() as i64,
                ),
                PointNm::new(
                    end.x + (ex - px).round() as i64,
                    end.y + (ey - py).round() as i64,
                ),
                PointNm::new(
                    end.x + (ex + px).round() as i64,
                    end.y + (ey + py).round() as i64,
                ),
                PointNm::new(
                    start.x + (-ex + px).round() as i64,
                    start.y + (-ey + py).round() as i64,
                ),
            ]
        }
        CapStyle::Round => {
            let cap_steps = arc_step_count(r, PI, arc_tol_nm).max(6);
            let base_ang = uy.atan2(ux);
            let mut ring = Vec::with_capacity((cap_steps + 1) * 2);
            // Semicircle around `end`: from base_ang - PI/2 to base_ang + PI/2
            for i in 0..=cap_steps {
                let t = (i as f64) / (cap_steps as f64);
                let ang = base_ang - PI * 0.5 + t * PI;
                ring.push(PointNm::new(
                    end.x.saturating_add((r * ang.cos()).round() as i64),
                    end.y.saturating_add((r * ang.sin()).round() as i64),
                ));
            }
            // Semicircle around `start`: from base_ang + PI/2 to base_ang + 3*PI/2
            for i in 0..=cap_steps {
                let t = (i as f64) / (cap_steps as f64);
                let ang = base_ang + PI * 0.5 + t * PI;
                ring.push(PointNm::new(
                    start.x.saturating_add((r * ang.cos()).round() as i64),
                    start.y.saturating_add((r * ang.sin()).round() as i64),
                ));
            }
            ring
        }
    }
}

fn sample_arc_points(
    start: PointNm,
    end: PointNm,
    center: PointNm,
    clockwise: bool,
    full_circle: bool,
    arc_tol_nm: i64,
) -> Vec<PointNm> {
    let r = ((start.x - center.x) as f64).hypot((start.y - center.y) as f64);
    if r < 1.0 {
        return vec![start, end];
    }
    let a0 = ((start.y - center.y) as f64).atan2((start.x - center.x) as f64);
    let a1 = ((end.y - center.y) as f64).atan2((end.x - center.x) as f64);
    let sweep = if full_circle {
        if clockwise { -TAU } else { TAU }
    } else if clockwise {
        let mut d = a1 - a0;
        while d >= 0.0 {
            d -= TAU;
        }
        d
    } else {
        let mut d = a1 - a0;
        while d <= 0.0 {
            d += TAU;
        }
        d
    };

    let steps = arc_step_count(r, sweep, arc_tol_nm).max(4);
    let mut pts = Vec::with_capacity(steps + 1);
    pts.push(start);
    for i in 1..steps {
        let t = (i as f64) / (steps as f64);
        let ang = a0 + sweep * t;
        pts.push(PointNm::new(
            center.x.saturating_add((r * ang.cos()).round() as i64),
            center.y.saturating_add((r * ang.sin()).round() as i64),
        ));
    }
    pts.push(if full_circle { start } else { end });
    pts
}

fn build_substrate_polygon(
    profile: Option<&BoardProfile>,
    fallback_bbox: Option<BBoxNm>,
    arc_tol_nm: i64,
) -> Result<Option<Vec<PolygonNm>>, FlattenError> {
    if let Some(prof) = profile
        && prof.is_closed
        && !prof.outer.segments.is_empty()
    {
        let mut outer_polys =
            normalize_region_contours(std::slice::from_ref(&prof.outer), arc_tol_nm)?;
        if !prof.cutouts.is_empty() && !outer_polys.is_empty() {
            let cutout_polys = normalize_region_contours(&prof.cutouts, arc_tol_nm)?;
            if !cutout_polys.is_empty() {
                outer_polys = boolean_diff_polygons(&outer_polys, &cutout_polys)?;
            }
        }
        if !outer_polys.is_empty() {
            return Ok(Some(outer_polys));
        }
    }
    let Some(b) = fallback_bbox else {
        return Ok(None);
    };
    Ok(Some(vec![PolygonNm {
        outer: vec![
            PointNm::new(b.min.x, b.min.y),
            PointNm::new(b.max.x, b.min.y),
            PointNm::new(b.max.x, b.max.y),
            PointNm::new(b.min.x, b.max.y),
        ],
        holes: Vec::new(),
    }]))
}

/// Shift all vertices in `polys` by `(dx_nm, dy_nm)`.
pub fn translate_polygons(polys: &mut [PolygonNm], dx_nm: i64, dy_nm: i64) {
    if dx_nm == 0 && dy_nm == 0 {
        return;
    }
    for p in polys {
        for pt in &mut p.outer {
            pt.x = pt.x.saturating_add(dx_nm);
            pt.y = pt.y.saturating_add(dy_nm);
        }
        for h in &mut p.holes {
            for pt in h {
                pt.x = pt.x.saturating_add(dx_nm);
                pt.y = pt.y.saturating_add(dy_nm);
            }
        }
    }
}

/// Flatten a single `DrillHit` (circle) or `DrillSlot` (round-capped stroked path) into
/// canonical, unioned `PolygonNm`s. Returns an empty vector for any other primitive kind.
pub fn flatten_drill_primitive(prim: &Primitive, arc_tol_nm: i64) -> Vec<PolygonNm> {
    let tol = arc_tol_nm.max(50);
    match &prim.kind {
        PrimitiveKind::DrillHit { .. } | PrimitiveKind::DrillSlot { .. } => {}
        _ => return Vec::new(),
    }
    let dummy = Layer::new(
        pcb_ir::LayerId(0),
        String::new(),
        String::new(),
        LayerRole::Unknown,
    );
    let pieces = primitive_to_polygons(
        &dummy,
        &prim.kind,
        PointNm::ZERO,
        ApertureTransform::IDENTITY,
        tol,
        false,
    )
    .unwrap_or_default();
    if pieces.len() <= 1 {
        return pieces;
    }
    boolean_union_polygons(&pieces[..1], &pieces[1..]).unwrap_or(pieces)
}

/// Flatten a single non-block primitive of `layer` (at identity placement) into its raw,
/// un-unioned coverage polygons, ignoring polarity. `BlockInstance` yields an empty vector.
pub fn flatten_primitive(layer: &Layer, prim: &Primitive, arc_tol_nm: i64) -> Vec<PolygonNm> {
    primitive_to_polygons(
        layer,
        &prim.kind,
        PointNm::ZERO,
        ApertureTransform::IDENTITY,
        arc_tol_nm.max(50),
        layer.role.uses_cosmetic_zero_width(),
    )
    .unwrap_or_default()
}
