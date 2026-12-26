//! Component body sizing (`Pad X/Y`, imperial/metric chip codes, nominal fallback)
//! and rotated outline + pin-1 marker + center crosshair primitive emission.

use pcb_ir::{
    AperFunction, CapStyle, ComponentMeta, FeatureKind, FeatureMeta, Layer, MetaTable, PointNm,
    Polarity, Primitive, PrimitiveKind, SymbolId,
};

/// Default fallback component body `(1.2 mm, 0.8 mm)` when neither `Pad X/Y` nor a chip code matches.
pub const DEFAULT_BODY_WIDTH_NM: i64 = 1_200_000;
pub const DEFAULT_BODY_HEIGHT_NM: i64 = 800_000;

/// Minimum `|pad - mid|` distance (`0.05 mm`) required to treat `Pad X/Y` as distinct from `Mid X/Y`.
const MIN_DISTINCT_PAD_OFFSET_NM: i64 = 50_000;
/// Minimum per-axis half-span (`0.05 mm`) before treating `Pad X/Y` as collinear with an axis.
const MIN_AXIS_HALF_SPAN_NM: i64 = 50_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pin1Marker {
    /// Chamfer a corner `(sx, sy)` where `sx, sy ∈ {-1, 1}` in local frame.
    Corner { sx: i64, sy: i64 },
    /// Polarity bar near the `-X` or `+X` end (`sx ∈ {-1, 1}`).
    EndX { sx: i64 },
    /// Polarity bar near the `-Y` or `+Y` end (`sy ∈ {-1, 1}`).
    EndY { sy: i64 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BodySpec {
    pub width_nm: i64,
    pub height_nm: i64,
    pub is_round: bool,
    pub pin1: Pin1Marker,
    /// Pin-1 direction vector in local frame (used for round/polar footprints).
    pub pin1_dir_local: PointNm,
}

/// Rotate `local` CCW by `rotation_udeg` microdegrees around `(0, 0)`, then translate by `origin`.
pub fn rotate_local_to_world(local: PointNm, rotation_udeg: i32, origin: PointNm) -> PointNm {
    let norm = rotation_udeg.rem_euclid(360_000_000);
    let (rx, ry) = match norm {
        0 => (local.x, local.y),
        90_000_000 => (-local.y, local.x),
        180_000_000 => (-local.x, -local.y),
        270_000_000 => (local.y, -local.x),
        _ => {
            let rad = ((norm as f64) / 1_000_000.0).to_radians();
            let (sin, cos) = rad.sin_cos();
            let x = (local.x as f64) * cos - (local.y as f64) * sin;
            let y = (local.x as f64) * sin + (local.y as f64) * cos;
            (x.round() as i64, y.round() as i64)
        }
    };
    PointNm::new(origin.x.saturating_add(rx), origin.y.saturating_add(ry))
}

/// Unrotate a world-space delta `world - origin` by `-rotation_udeg` into the component's local frame.
pub fn world_delta_to_local(world: PointNm, origin: PointNm, rotation_udeg: i32) -> PointNm {
    let delta = PointNm::new(
        world.x.saturating_sub(origin.x),
        world.y.saturating_sub(origin.y),
    );
    let neg_rot = (-i64::from(rotation_udeg)).rem_euclid(360_000_000) as i32;
    rotate_local_to_world(delta, neg_rot, PointNm::ZERO)
}

/// Infer `(length_nm, width_nm)` from imperial or metric passive chip codes in `footprint`
/// (`0201`..`2512`, `C0805`/`R0603`, `Resistor_SMD:R_0603_1608Metric`, `RESC1608X55N`, etc.).
pub fn infer_chip_code_size_nm(footprint: &str) -> Option<(i64, i64)> {
    let lower = footprint.to_ascii_lowercase();

    // IPC-7351 metric prefixes (`RESC1608...`, `CAPC2012...`, `INDC1005...`, `LEDC1608...`)
    for ipc_pfx in ["resc", "capc", "indc", "ledc", "diom"] {
        if let Some(pos) = lower.find(ipc_pfx) {
            let rest = &lower[pos + ipc_pfx.len()..];
            if rest.len() >= 4
                && rest.as_bytes()[..4].iter().all(u8::is_ascii_digit)
                && !rest.as_bytes().get(4).is_some_and(u8::is_ascii_digit)
                && let Some(sz) = metric_code_to_nm(&rest[..4])
            {
                return Some(sz);
            }
        }
    }

    let mut metric_fallback: Option<(i64, i64)> = None;

    for raw_tok in lower.split(|c: char| !c.is_ascii_alphanumeric()) {
        if raw_tok.is_empty() {
            continue;
        }
        // Check `<4digits>metric` token (e.g. `1608metric` or `0603metric`)
        if let Some(code) = raw_tok.strip_suffix("metric")
            && let Some(sz) = metric_code_to_nm(code)
        {
            if metric_fallback.is_none() {
                metric_fallback = Some(sz);
            }
            continue;
        }

        // Strip common passive letter prefixes (`r0603`, `c0805`, `l0402`, `sm0805`, `cc0603`, `fb0603`)
        let stripped = strip_passive_prefix(raw_tok);
        if stripped == "01005" {
            return Some((400_000, 200_000));
        }
        if stripped.len() == 4 && stripped.bytes().all(|b| b.is_ascii_digit()) {
            if let Some(sz) = imperial_code_to_nm(stripped) {
                return Some(sz);
            }
            if metric_fallback.is_none() {
                metric_fallback = metric_code_to_nm(stripped);
            }
        }
    }

    metric_fallback
}

fn strip_passive_prefix(tok: &str) -> &str {
    for pfx in [
        "chip", "smd", "led", "ind", "res", "cap", "sm", "cc", "cr", "fb", "r", "c", "l", "d", "f",
    ] {
        if let Some(rest) = tok.strip_prefix(pfx)
            && !rest.is_empty()
            && rest.bytes().all(|b| b.is_ascii_digit())
        {
            return rest;
        }
    }
    tok
}

/// Exact imperial chip code `(L, W)` in nanometers (`1/100 inch = 254_000 nm`).
fn imperial_code_to_nm(code: &str) -> Option<(i64, i64)> {
    const HUNDREDTH_INCH_NM: i64 = 254_000;
    let (l, w) = match code {
        "0201" => (2, 1),
        "0402" => (4, 2),
        "0603" => (6, 3),
        "0805" => (8, 5),
        "1206" => (12, 6),
        "1210" => (12, 10),
        "1806" => (18, 6),
        "1812" => (18, 12),
        "2010" => (20, 10),
        "2220" => (22, 20),
        "2512" => (25, 12),
        _ => return None,
    };
    Some((l * HUNDREDTH_INCH_NM, w * HUNDREDTH_INCH_NM))
}

/// Exact metric chip code `(L, W)` in nanometers.
fn metric_code_to_nm(code: &str) -> Option<(i64, i64)> {
    match code {
        "0402" => Some((400_000, 200_000)),
        "0603" => Some((600_000, 300_000)),
        "1005" => Some((1_000_000, 500_000)),
        "1608" => Some((1_600_000, 800_000)),
        "2012" => Some((2_000_000, 1_250_000)),
        "3216" => Some((3_200_000, 1_600_000)),
        "3225" => Some((3_200_000, 2_500_000)),
        "4532" => Some((4_500_000, 3_200_000)),
        "5025" => Some((5_000_000, 2_500_000)),
        "6332" => Some((6_300_000, 3_200_000)),
        _ => None,
    }
}

fn is_round_footprint(footprint: Option<&str>) -> bool {
    let Some(fp) = footprint else {
        return false;
    };
    let low = fp.to_ascii_lowercase();
    low.contains("cp_elec")
        || low.contains("c_elec")
        || low.contains("electrolytic")
        || low.contains("radial_can")
        || low.starts_with("fiducial")
}

/// Resolve component body `(width_nm, height_nm)` in local unrotated frame and Pin-1 marker placement.
pub fn compute_body_spec(
    mid: PointNm,
    pad: Option<PointNm>,
    rotation_udeg: i32,
    footprint: Option<&str>,
) -> BodySpec {
    let is_round = is_round_footprint(footprint);
    let chip_dims = footprint.and_then(infer_chip_code_size_nm);

    if let Some(pad_pt) = pad {
        let local_pad = world_delta_to_local(pad_pt, mid, rotation_udeg);
        let ax = local_pad.x.unsigned_abs() as i64;
        let ay = local_pad.y.unsigned_abs() as i64;

        if ax >= MIN_DISTINCT_PAD_OFFSET_NM || ay >= MIN_DISTINCT_PAD_OFFSET_NM {
            if ax >= MIN_AXIS_HALF_SPAN_NM && ay >= MIN_AXIS_HALF_SPAN_NM {
                // Pin-1 is in a 2D corner quadrant -> exact `2 * |pad - mid|` box + corner chamfer
                let sx = if local_pad.x >= 0 { 1 } else { -1 };
                let sy = if local_pad.y >= 0 { 1 } else { -1 };
                return BodySpec {
                    width_nm: ax.saturating_mul(2),
                    height_nm: ay.saturating_mul(2),
                    is_round,
                    pin1: Pin1Marker::Corner { sx, sy },
                    pin1_dir_local: local_pad,
                };
            } else if ax >= MIN_AXIS_HALF_SPAN_NM {
                // 2-pin component along local X axis: `width = 2 * |lx|`, infer non-degenerate height
                let width_nm = ax.saturating_mul(2);
                let height_nm = chip_dims
                    .map(|(l, w)| l.min(w))
                    .unwrap_or_else(|| ((width_nm * 3) / 5).max(300_000));
                let sx = if local_pad.x >= 0 { 1 } else { -1 };
                return BodySpec {
                    width_nm,
                    height_nm,
                    is_round,
                    pin1: Pin1Marker::EndX { sx },
                    pin1_dir_local: local_pad,
                };
            } else {
                // 2-pin component along local Y axis: `height = 2 * |ly|`, infer non-degenerate width
                let height_nm = ay.saturating_mul(2);
                let width_nm = chip_dims
                    .map(|(l, w)| l.min(w))
                    .unwrap_or_else(|| ((height_nm * 3) / 5).max(300_000));
                let sy = if local_pad.y >= 0 { 1 } else { -1 };
                return BodySpec {
                    width_nm,
                    height_nm,
                    is_round,
                    pin1: Pin1Marker::EndY { sy },
                    pin1_dir_local: local_pad,
                };
            }
        }
    }

    let (width_nm, height_nm) =
        chip_dims.unwrap_or((DEFAULT_BODY_WIDTH_NM, DEFAULT_BODY_HEIGHT_NM));
    BodySpec {
        width_nm,
        height_nm,
        is_round,
        pin1: Pin1Marker::Corner { sx: -1, sy: 1 },
        pin1_dir_local: PointNm::new(-1, 0),
    }
}

/// Emit center crosshair (`ComponentMain`) followed by rotated body outline + Pin-1 marker (`ComponentOutline`).
#[allow(clippy::too_many_arguments)]
pub fn emit_component_primitives(
    layer: &mut Layer,
    meta_table: &mut MetaTable,
    next_draw_order: &mut u32,
    refdes_sym: SymbolId,
    comp_meta: ComponentMeta,
    center: PointNm,
    body: BodySpec,
) {
    let rotation_udeg = comp_meta.rotation_udeg.unwrap_or(0);

    let main_meta_id = meta_table.insert(FeatureMeta {
        kind: Some(FeatureKind::Component),
        aper_function: Some(AperFunction::ComponentMain),
        component_ref: Some(refdes_sym),
        component_meta: Some(Box::new(comp_meta.clone())),
        ..FeatureMeta::default()
    });
    let outline_meta_id = meta_table.insert(FeatureMeta {
        kind: Some(FeatureKind::Component),
        aper_function: Some(AperFunction::ComponentOutline),
        component_ref: Some(refdes_sym),
        component_meta: Some(Box::new(comp_meta)),
        ..FeatureMeta::default()
    });

    // 1. Center crosshair emitted FIRST (`ComponentMain`) so centroid lookup hits exact `center`.
    let arm = (body.width_nm.min(body.height_nm) / 3).clamp(150_000, 400_000);
    push_hairline(
        layer,
        next_draw_order,
        main_meta_id,
        PointNm::new(center.x - arm, center.y),
        PointNm::new(center.x + arm, center.y),
    );
    push_hairline(
        layer,
        next_draw_order,
        main_meta_id,
        PointNm::new(center.x, center.y - arm),
        PointNm::new(center.x, center.y + arm),
    );

    // 2. Rotated body outline + Pin-1 indicator (`ComponentOutline`)
    let hw = body.width_nm / 2;
    let hh = body.height_nm / 2;

    if body.is_round {
        let radius = hw.max(hh).max(100_000);
        let rim = rotate_local_to_world(PointNm::new(radius, 0), rotation_udeg, center);
        layer.primitives.push(Primitive {
            polarity: Polarity::Dark,
            draw_order: *next_draw_order,
            meta_id: outline_meta_id,
            kind: PrimitiveKind::TraceArc {
                start: rim,
                end: rim,
                center,
                clockwise: false,
                full_circle: true,
                width_nm: 0,
            },
        });
        *next_draw_order += 1;

        // Pin-1 radial ray from 55% radius to outer rim
        let angle = (body.pin1_dir_local.y as f64).atan2(body.pin1_dir_local.x as f64);
        let (sin, cos) = angle.sin_cos();
        let inner_local = PointNm::new(
            ((radius as f64) * 0.55 * cos).round() as i64,
            ((radius as f64) * 0.55 * sin).round() as i64,
        );
        let outer_local = PointNm::new(
            ((radius as f64) * cos).round() as i64,
            ((radius as f64) * sin).round() as i64,
        );
        push_hairline(
            layer,
            next_draw_order,
            outline_meta_id,
            rotate_local_to_world(inner_local, rotation_udeg, center),
            rotate_local_to_world(outer_local, rotation_udeg, center),
        );
        return;
    }

    let chamfer = (body.width_nm.min(body.height_nm) / 4).clamp(60_000, 350_000);

    match body.pin1 {
        Pin1Marker::Corner { sx, sy } => {
            // 5-vertex chamfered rectangle in local frame, chamfering corner `(sx * hw, sy * hh)`
            let pts_local: [PointNm; 5] = match (sx >= 0, sy >= 0) {
                // Top-left `(-hw, +hh)` chamfered
                (false, true) => [
                    PointNm::new(-hw, -hh),
                    PointNm::new(hw, -hh),
                    PointNm::new(hw, hh),
                    PointNm::new(-hw + chamfer, hh),
                    PointNm::new(-hw, hh - chamfer),
                ],
                // Bottom-left `(-hw, -hh)` chamfered
                (false, false) => [
                    PointNm::new(-hw + chamfer, -hh),
                    PointNm::new(hw, -hh),
                    PointNm::new(hw, hh),
                    PointNm::new(-hw, hh),
                    PointNm::new(-hw, -hh + chamfer),
                ],
                // Top-right `(+hw, +hh)` chamfered
                (true, true) => [
                    PointNm::new(-hw, -hh),
                    PointNm::new(hw, -hh),
                    PointNm::new(hw, hh - chamfer),
                    PointNm::new(hw - chamfer, hh),
                    PointNm::new(-hw, hh),
                ],
                // Bottom-right `(+hw, -hh)` chamfered
                (true, false) => [
                    PointNm::new(-hw, -hh),
                    PointNm::new(hw - chamfer, -hh),
                    PointNm::new(hw, -hh + chamfer),
                    PointNm::new(hw, hh),
                    PointNm::new(-hw, hh),
                ],
            };
            let world_pts: Vec<PointNm> = pts_local
                .into_iter()
                .map(|p| rotate_local_to_world(p, rotation_udeg, center))
                .collect();
            for i in 0..world_pts.len() {
                let a = world_pts[i];
                let b = world_pts[(i + 1) % world_pts.len()];
                push_hairline(layer, next_draw_order, outline_meta_id, a, b);
            }
        }
        Pin1Marker::EndX { sx } => {
            emit_rect_and_bar(
                layer,
                next_draw_order,
                outline_meta_id,
                hw,
                hh,
                rotation_udeg,
                center,
                PointNm::new(sx * (hw - chamfer), -hh),
                PointNm::new(sx * (hw - chamfer), hh),
            );
        }
        Pin1Marker::EndY { sy } => {
            emit_rect_and_bar(
                layer,
                next_draw_order,
                outline_meta_id,
                hw,
                hh,
                rotation_udeg,
                center,
                PointNm::new(-hw, sy * (hh - chamfer)),
                PointNm::new(hw, sy * (hh - chamfer)),
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_rect_and_bar(
    layer: &mut Layer,
    next_draw_order: &mut u32,
    meta_id: pcb_ir::MetaId,
    hw: i64,
    hh: i64,
    rotation_udeg: i32,
    center: PointNm,
    bar_a_local: PointNm,
    bar_b_local: PointNm,
) {
    let corners = [
        PointNm::new(-hw, -hh),
        PointNm::new(hw, -hh),
        PointNm::new(hw, hh),
        PointNm::new(-hw, hh),
    ]
    .map(|p| rotate_local_to_world(p, rotation_udeg, center));

    for i in 0..4 {
        push_hairline(
            layer,
            next_draw_order,
            meta_id,
            corners[i],
            corners[(i + 1) % 4],
        );
    }
    push_hairline(
        layer,
        next_draw_order,
        meta_id,
        rotate_local_to_world(bar_a_local, rotation_udeg, center),
        rotate_local_to_world(bar_b_local, rotation_udeg, center),
    );
}

fn push_hairline(
    layer: &mut Layer,
    next_draw_order: &mut u32,
    meta_id: pcb_ir::MetaId,
    start: PointNm,
    end: PointNm,
) {
    layer.primitives.push(Primitive {
        polarity: Polarity::Dark,
        draw_order: *next_draw_order,
        meta_id,
        kind: PrimitiveKind::TraceSegment {
            start,
            end,
            width_nm: 0,
            cap_style: CapStyle::Round,
        },
    });
    *next_draw_order += 1;
}
