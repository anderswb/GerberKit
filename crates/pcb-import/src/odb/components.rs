//! ODB++ `steps/<step>/layers/comp_+_top/components` and `comp_+_bot/components` parser
//! and [`pcb_ir::Layer`] (`LayerRole::Component`) emitter.
//!
//! Parses `UNITS=`, `@`/`&` attribute tables, `CMP`, `PRP`, `TOP` toeprints, and optional
//! `BOM DATA` lines into [`OdbComponentsFile`], and lowers components + `eda/data` `PKG`
//! outlines into `ComponentMain`, `ComponentOutline`, and `ComponentPin` primitives with
//! full [`ComponentMeta`], [`PinRef`], and [`NetRef`] metadata.

use pcb_geom::compute_layer_bbox;
use pcb_ir::{
    AperFunction, CapStyle, ComponentMeta, ContourSegment, FeatureKind, FeatureMeta, FilePolarity,
    Layer, LayerId, LayerRole, MetaId, MetaTable, MountType, NetRef, PinRef, PointNm, Polarity,
    Primitive, PrimitiveKind, Side, SymbolInterner,
};
use smallvec::SmallVec;

use crate::lines::normalized_lines;
use crate::pnp::geometry::{compute_body_spec, emit_component_primitives};

use super::eda::{
    OdbEdaData, OdbEdaOutline, OdbPackage, decode_odb_mount_type_option, parse_prp_record,
    strip_refdes_prefix, try_parse_attr_table_line,
};
use super::features::{FeatureAttrTables, split_record_suffix};
use super::matrix::OdbUnits;

const FULL_CIRCLE_UDEG: i64 = 360_000_000;

/// One `TOP` toeprint (pin pad location) belonging to an [`OdbComponent`].
#[derive(Debug, Clone, PartialEq)]
pub struct OdbToeprint {
    /// 0-based pin index into `PKG.pins`.
    pub pin_num: u32,
    pub position_nm: PointNm,
    pub rotation_cw_deg: f64,
    pub mirrored: bool,
    /// 0-based index into `eda/data` `NET` list, or `-1` when unassigned.
    pub net_num: i32,
    pub subnet_num: i32,
    pub name: String,
}

/// One `CMP` component record from a `components` file.
#[derive(Debug, Clone, PartialEq)]
pub struct OdbComponent {
    /// 0-based index in the `components` file (referenced by `SNT TOP <side> <comp_num>`).
    pub index: u32,
    /// 0-based index into `eda/data` `PKG` list.
    pub pkg_ref: u32,
    pub position_nm: PointNm,
    /// Component rotation in degrees **clockwise** (ODB++ convention).
    pub rotation_cw_deg: f64,
    pub mirrored: bool,
    pub refdes: String,
    pub part_name: Option<String>,
    pub mount_type: Option<MountType>,
    pub height_nm: Option<i64>,
    pub package_name_attr: Option<String>,
    pub value: Option<String>,
    pub mpn: Option<String>,
    pub properties: Vec<(String, String)>,
    pub toeprints: Vec<OdbToeprint>,
}

/// Parsed `comp_+_top/components` or `comp_+_bot/components` file.
#[derive(Debug, Clone)]
pub struct OdbComponentsFile {
    pub side: Side,
    pub units: OdbUnits,
    pub components: Vec<OdbComponent>,
}

/// Convert ODB++ CW rotation in degrees to `pcb-ir` CCW microdegrees (`[0, 360_000_000)`).
#[inline]
pub fn odb_cw_deg_to_ccw_udeg(rot_cw_deg: f64) -> i32 {
    let ccw = (-rot_cw_deg).rem_euclid(360.0);
    ((ccw * 1_000_000.0).round() as i64).rem_euclid(FULL_CIRCLE_UDEG) as i32
}

/// Transform a package-local point into board-world coordinates using the ODB++ `CMP` transform:
/// **CW rotation by `rot_cw_deg`, then X-mirror (`x -> -x`) if `mirrored`, then translate by `origin`**.
pub fn odb_component_local_to_world(
    local: PointNm,
    rot_cw_deg: f64,
    mirrored: bool,
    origin: PointNm,
) -> PointNm {
    let cw_norm = rot_cw_deg.rem_euclid(360.0);
    let (mut rx, ry) = if (cw_norm - 0.0).abs() < 1e-6 || (cw_norm - 360.0).abs() < 1e-6 {
        (local.x, local.y)
    } else if (cw_norm - 90.0).abs() < 1e-6 {
        (local.y, -local.x)
    } else if (cw_norm - 180.0).abs() < 1e-6 {
        (-local.x, -local.y)
    } else if (cw_norm - 270.0).abs() < 1e-6 {
        (-local.y, local.x)
    } else {
        let rad = (-cw_norm).to_radians();
        let (sin, cos) = rad.sin_cos();
        let x = (local.x as f64) * cos - (local.y as f64) * sin;
        let y = (local.x as f64) * sin + (local.y as f64) * cos;
        (x.round() as i64, y.round() as i64)
    };
    if mirrored {
        rx = -rx;
    }
    PointNm::new(origin.x.saturating_add(rx), origin.y.saturating_add(ry))
}

/// Parse a `steps/<step>/layers/comp_+_{top,bot}/components` file.
pub fn parse_components_file(text: &str, side: Side, default_units: OdbUnits) -> OdbComponentsFile {
    let mut out = OdbComponentsFile {
        side,
        units: default_units,
        components: Vec::new(),
    };
    let mut attrs = FeatureAttrTables::default();

    for raw in normalized_lines(text) {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(after_hash) = line.strip_prefix('#') {
            try_parse_attr_table_line(after_hash.trim_start(), &mut attrs);
            continue;
        }
        if try_parse_attr_table_line(line, &mut attrs) {
            continue;
        }
        if let Some(u_val) = line.strip_prefix("UNITS=") {
            if let Some(u) = OdbUnits::parse(u_val) {
                out.units = u;
            }
            continue;
        }

        if line.starts_with("CMP ") {
            if let Some(cmp) =
                parse_cmp_record(line, out.components.len() as u32, out.units, &attrs)
            {
                out.components.push(cmp);
            }
            continue;
        }

        if line.starts_with("PRP ") {
            if let Some(cmp) = out.components.last_mut()
                && let Some((k, v)) = parse_prp_record(line)
            {
                apply_component_property(cmp, &k, &v);
                cmp.properties.push((k, v));
            }
            continue;
        }

        if line.starts_with("TOP ") {
            if let Some(cmp) = out.components.last_mut()
                && let Some(tp) = parse_top_record(line, out.units)
            {
                cmp.toeprints.push(tp);
            }
            continue;
        }

        // Optional BOM DATA lines (`VPL_MPN <val>`, `MPN <qual> <chosen> <val>`)
        if let Some(cmp) = out.components.last_mut()
            && cmp.mpn.is_none()
        {
            if let Some(rest) = line.strip_prefix("VPL_MPN ") {
                let v = rest.trim();
                if !v.is_empty() {
                    cmp.mpn = Some(v.to_string());
                }
            } else if let Some(rest) = line.strip_prefix("MPN ") {
                let tokens: Vec<&str> = rest.split_whitespace().collect();
                if tokens.len() >= 3 {
                    cmp.mpn = Some(tokens[2].to_string());
                } else if tokens.len() == 1 && !tokens[0].is_empty() {
                    cmp.mpn = Some(tokens[0].to_string());
                }
            }
        }
    }

    out
}

fn parse_cmp_record(
    line: &str,
    index: u32,
    units: OdbUnits,
    attrs: &FeatureAttrTables,
) -> Option<OdbComponent> {
    let (body, attr_seg, _) = split_record_suffix(line);
    let mut parts = body.split_whitespace();
    let _tag = parts.next()?; // "CMP"
    let pkg_ref: u32 = parts.next()?.parse().ok()?;
    let x: f64 = parts.next()?.parse().ok()?;
    let y: f64 = parts.next()?.parse().ok()?;
    let rotation_cw_deg: f64 = parts.next()?.parse().ok()?;
    if !(x.is_finite() && y.is_finite() && rotation_cw_deg.is_finite()) {
        return None;
    }
    let mirror_tok = parts.next()?;
    let mirrored = mirror_tok.eq_ignore_ascii_case("M");
    let refdes = parts.next()?.to_string();
    let part_name = parts
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "???")
        .map(ToOwned::to_owned);

    let mut mount_type = None;
    let mut height_nm = None;
    let mut package_name_attr = None;

    for (aname, aval) in attrs.decode_attrs(attr_seg) {
        match aname {
            ".comp_mount_type" => {
                if let Some(raw) = aval {
                    let resolved = attrs.resolve_text(raw).unwrap_or(raw);
                    mount_type = decode_odb_mount_type_option(resolved);
                }
            }
            ".comp_height" => {
                if let Some(raw) = aval
                    && let Ok(h) = raw.parse::<f64>()
                    && h.is_finite()
                    && h > 0.0
                {
                    height_nm = Some(units.coord_to_nm(h));
                }
            }
            "_package_name" | ".package_name" => {
                if let Some(raw) = aval {
                    let resolved = attrs.resolve_text(raw).unwrap_or(raw).trim();
                    if !resolved.is_empty() {
                        package_name_attr = Some(resolved.to_string());
                    }
                }
            }
            _ => {}
        }
    }

    Some(OdbComponent {
        index,
        pkg_ref,
        position_nm: PointNm::new(units.coord_to_nm(x), units.coord_to_nm(y)),
        rotation_cw_deg,
        mirrored,
        refdes,
        part_name,
        mount_type,
        height_nm,
        package_name_attr,
        value: None,
        mpn: None,
        properties: Vec::new(),
        toeprints: Vec::new(),
    })
}

fn apply_component_property(cmp: &mut OdbComponent, key: &str, val: &str) {
    let v = val.trim();
    if v.is_empty() {
        return;
    }
    let k = key.to_ascii_uppercase();
    match k.as_str() {
        "VALUE" | "VAL" | "COMP_VALUE" | "PART_VALUE" if cmp.value.is_none() => {
            cmp.value = Some(v.to_string());
        }
        "PART_NUMBER" | "MPN" | "MANUFACTURER_PART_NUMBER" | "MFR_PART_NUMBER" | "MANF_PN"
            if cmp.mpn.is_none() =>
        {
            cmp.mpn = Some(v.to_string());
        }
        _ => {}
    }
}

fn parse_top_record(line: &str, units: OdbUnits) -> Option<OdbToeprint> {
    let (body, _, _) = split_record_suffix(line);
    let mut parts = body.split_whitespace();
    let _tag = parts.next()?; // "TOP"
    let pin_num: u32 = parts.next()?.parse().ok()?;
    let x: f64 = parts.next()?.parse().ok()?;
    let y: f64 = parts.next()?.parse().ok()?;
    let rotation_cw_deg: f64 = parts.next()?.parse().ok()?;
    if !(x.is_finite() && y.is_finite() && rotation_cw_deg.is_finite()) {
        return None;
    }
    let mirrored = parts.next()?.eq_ignore_ascii_case("M");
    let net_num: i32 = parts.next()?.parse().ok()?;
    let subnet_num: i32 = parts.next()?.parse().ok()?;
    let name = parts.next().unwrap_or("").to_string();

    Some(OdbToeprint {
        pin_num,
        position_nm: PointNm::new(units.coord_to_nm(x), units.coord_to_nm(y)),
        rotation_cw_deg,
        mirrored,
        net_num,
        subnet_num,
        name,
    })
}

/// Lower a parsed [`OdbComponentsFile`] (and optional [`OdbEdaData`] for `PKG` outlines and net
/// names) into a [`pcb_ir::Layer`] with `LayerRole::Component`.
#[allow(clippy::too_many_arguments)]
pub fn build_odb_component_layer(
    comps: &OdbComponentsFile,
    eda: Option<&OdbEdaData>,
    layer_id: LayerId,
    layer_name: String,
    source_filename: String,
    interner: &mut SymbolInterner,
    meta_table: &mut MetaTable,
) -> Layer {
    let role = LayerRole::Component {
        side: comps.side,
        layer_index: 1,
    };
    let mut layer = Layer::new(layer_id, layer_name, source_filename, role);
    layer.file_polarity = FilePolarity::Positive;

    let mut next_draw_order = 0u32;

    for cmp in &comps.components {
        let pkg = eda.and_then(|e| e.packages.get(cmp.pkg_ref as usize));
        let refdes_sym = interner.intern(&cmp.refdes);

        let footprint_str = pkg
            .map(|p| p.name.as_str())
            .or(cmp.package_name_attr.as_deref())
            .or(cmp.part_name.as_deref());
        let footprint_sym = footprint_str.map(|s| interner.intern(s));
        let value_sym = cmp.value.as_deref().map(|s| interner.intern(s));
        let mpn_str = cmp.mpn.as_deref().or(cmp.part_name.as_deref());
        let mpn_sym = mpn_str.map(|s| interner.intern(s));

        let mount = cmp
            .mount_type
            .or_else(|| pkg.and_then(|p| p.mount_type))
            .or_else(|| pkg.and_then(|p| p.pins.first().and_then(|pin| pin.inferred_mount_type())));

        let pin1_pos_nm = resolve_pin1_world_pos(cmp, pkg);
        let body_size_nm = pkg
            .and_then(|p| p.bbox_nm)
            .filter(|b| b.width() > 0 && b.height() > 0)
            .map(|b| (b.width() as i64, b.height() as i64));

        let rotation_udeg = odb_cw_deg_to_ccw_udeg(cmp.rotation_cw_deg);
        let comp_meta = ComponentMeta {
            rotation_udeg: Some(rotation_udeg),
            mount,
            mpn: mpn_sym,
            value: value_sym,
            footprint: footprint_sym,
            height_nm: cmp.height_nm,
            ref_pos_nm: Some(cmp.position_nm),
            pad_pos_nm: pin1_pos_nm,
            body_size_nm,
        };

        let has_pkg_outlines = pkg.is_some_and(|p| !p.outlines.is_empty());
        if has_pkg_outlines {
            let pkg = pkg.unwrap();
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

            // 1. Center crosshair FIRST (`ComponentMain`)
            let arm = body_size_nm
                .map(|(w, h)| (w.min(h) / 4).clamp(100_000, 350_000))
                .unwrap_or(200_000);
            push_hairline(
                &mut layer,
                &mut next_draw_order,
                main_meta_id,
                PointNm::new(cmp.position_nm.x - arm, cmp.position_nm.y),
                PointNm::new(cmp.position_nm.x + arm, cmp.position_nm.y),
            );
            push_hairline(
                &mut layer,
                &mut next_draw_order,
                main_meta_id,
                PointNm::new(cmp.position_nm.x, cmp.position_nm.y - arm),
                PointNm::new(cmp.position_nm.x, cmp.position_nm.y + arm),
            );

            // 2. Package body outlines (`ComponentOutline`)
            for outline in &pkg.outlines {
                emit_pkg_outline(
                    &mut layer,
                    &mut next_draw_order,
                    outline_meta_id,
                    outline,
                    cmp.rotation_cw_deg,
                    cmp.mirrored,
                    cmp.position_nm,
                );
            }
        } else {
            // Fallback when `eda/data` or `PKG` outlines are absent: use PnP body heuristic.
            let body =
                compute_body_spec(cmp.position_nm, pin1_pos_nm, rotation_udeg, footprint_str);
            let mut cm = comp_meta;
            if cm.body_size_nm.is_none() {
                cm.body_size_nm = Some((body.width_nm, body.height_nm));
            }
            emit_component_primitives(
                &mut layer,
                meta_table,
                &mut next_draw_order,
                refdes_sym,
                cm,
                cmp.position_nm,
                body,
            );
        }

        // 3. Toeprint / pin markers (`ComponentPin`) with PinRef + NetRef
        for tp in &cmp.toeprints {
            let pin_label = pkg
                .and_then(|p| p.pins.get(tp.pin_num as usize))
                .map(|pin| pin.name.as_str())
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| {
                    if !tp.name.is_empty() {
                        strip_refdes_prefix(&tp.name, &cmp.refdes)
                    } else {
                        (tp.pin_num + 1).to_string()
                    }
                });
            let pin_sym = interner.intern(&pin_label);

            let nets = match eda
                .and_then(|e| usize::try_from(tp.net_num).ok().and_then(|i| e.nets.get(i)))
            {
                Some(net) if !net.is_none => {
                    let mut syms = SmallVec::new();
                    syms.push(interner.intern(&net.name));
                    NetRef::Nets(syms)
                }
                Some(_) => NetRef::Unconnected,
                None => NetRef::Unassigned,
            };

            let pin_meta_id = meta_table.insert(FeatureMeta {
                kind: Some(FeatureKind::Component),
                aper_function: Some(AperFunction::ComponentPin),
                nets,
                component_ref: Some(refdes_sym),
                pin_ref: Some(PinRef {
                    component: refdes_sym,
                    pin: Some(pin_sym),
                    function: None,
                }),
                ..FeatureMeta::default()
            });

            let pin_arm = 75_000i64;
            push_hairline(
                &mut layer,
                &mut next_draw_order,
                pin_meta_id,
                PointNm::new(tp.position_nm.x - pin_arm, tp.position_nm.y),
                PointNm::new(tp.position_nm.x + pin_arm, tp.position_nm.y),
            );
            push_hairline(
                &mut layer,
                &mut next_draw_order,
                pin_meta_id,
                PointNm::new(tp.position_nm.x, tp.position_nm.y - pin_arm),
                PointNm::new(tp.position_nm.x, tp.position_nm.y + pin_arm),
            );
        }
    }

    layer.bbox = compute_layer_bbox(&layer);
    layer
}

fn resolve_pin1_world_pos(cmp: &OdbComponent, pkg: Option<&OdbPackage>) -> Option<PointNm> {
    if let Some(p) = pkg
        && let Some(marker_1based) = p.polarity_marker
        && marker_1based >= 1
    {
        let pin_idx = marker_1based - 1;
        if let Some(tp) = cmp.toeprints.iter().find(|t| t.pin_num == pin_idx) {
            return Some(tp.position_nm);
        }
    }
    cmp.toeprints
        .iter()
        .find(|t| t.pin_num == 0)
        .or_else(|| cmp.toeprints.first())
        .map(|t| t.position_nm)
}

fn emit_pkg_outline(
    layer: &mut Layer,
    next_draw_order: &mut u32,
    meta_id: MetaId,
    outline: &OdbEdaOutline,
    rot_cw_deg: f64,
    mirrored: bool,
    origin: PointNm,
) {
    let xform = |p: PointNm| odb_component_local_to_world(p, rot_cw_deg, mirrored, origin);

    match outline {
        OdbEdaOutline::Rect {
            x_nm,
            y_nm,
            width_nm,
            height_nm,
        } => {
            let corners = [
                xform(PointNm::new(*x_nm, *y_nm)),
                xform(PointNm::new(x_nm.saturating_add(*width_nm), *y_nm)),
                xform(PointNm::new(
                    x_nm.saturating_add(*width_nm),
                    y_nm.saturating_add(*height_nm),
                )),
                xform(PointNm::new(*x_nm, y_nm.saturating_add(*height_nm))),
            ];
            for i in 0..4 {
                push_hairline(
                    layer,
                    next_draw_order,
                    meta_id,
                    corners[i],
                    corners[(i + 1) % 4],
                );
            }
        }
        OdbEdaOutline::Square {
            center_nm,
            half_side_nm,
        } => {
            let hs = *half_side_nm;
            let corners = [
                xform(PointNm::new(center_nm.x - hs, center_nm.y - hs)),
                xform(PointNm::new(center_nm.x + hs, center_nm.y - hs)),
                xform(PointNm::new(center_nm.x + hs, center_nm.y + hs)),
                xform(PointNm::new(center_nm.x - hs, center_nm.y + hs)),
            ];
            for i in 0..4 {
                push_hairline(
                    layer,
                    next_draw_order,
                    meta_id,
                    corners[i],
                    corners[(i + 1) % 4],
                );
            }
        }
        OdbEdaOutline::Circle {
            center_nm,
            radius_nm,
        } => {
            if *radius_nm <= 0 {
                return;
            }
            let c_world = xform(*center_nm);
            let rim = xform(PointNm::new(
                center_nm.x.saturating_add(*radius_nm),
                center_nm.y,
            ));
            layer.primitives.push(Primitive {
                polarity: Polarity::Dark,
                draw_order: *next_draw_order,
                meta_id,
                kind: PrimitiveKind::TraceArc {
                    start: rim,
                    end: rim,
                    center: c_world,
                    clockwise: false,
                    full_circle: true,
                    width_nm: 0,
                },
            });
            *next_draw_order += 1;
        }
        OdbEdaOutline::Contour(contours) => {
            for sc in contours {
                for seg in &sc.contour.segments {
                    match *seg {
                        ContourSegment::Line { start, end } => {
                            push_hairline(
                                layer,
                                next_draw_order,
                                meta_id,
                                xform(start),
                                xform(end),
                            );
                        }
                        ContourSegment::Arc {
                            start,
                            end,
                            center,
                            clockwise,
                            full_circle,
                        } => {
                            layer.primitives.push(Primitive {
                                polarity: Polarity::Dark,
                                draw_order: *next_draw_order,
                                meta_id,
                                kind: PrimitiveKind::TraceArc {
                                    start: xform(start),
                                    end: xform(end),
                                    center: xform(center),
                                    clockwise: if mirrored { !clockwise } else { clockwise },
                                    full_circle,
                                    width_nm: 0,
                                },
                            });
                            *next_draw_order += 1;
                        }
                    }
                }
            }
        }
    }
}

fn push_hairline(
    layer: &mut Layer,
    next_draw_order: &mut u32,
    meta_id: MetaId,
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::odb::eda::parse_eda_data;

    #[test]
    fn bottom_mirrored_component_transform_matches_odb_spec() {
        // Verified against real KiCad ODB++ corpus: C22 mir=M rot=270 local=(-0.48, 0)
        // origin=(135.1, -87.7) -> actual=(135.1, -88.18)
        let origin = PointNm::new(135_100_000, -87_700_000);
        let local = PointNm::new(-480_000, 0);
        let world = odb_component_local_to_world(local, 270.0, true, origin);
        assert_eq!(world, PointNm::new(135_100_000, -88_180_000));
    }

    #[test]
    fn parses_components_and_emits_component_layer_with_pkg_outline_and_pins() {
        let eda_text = "\
UNITS=MM
LYR top
NET $NONE$
NET VCC
PKG R_0603 1.6 -1.0 -0.5 1.0 0.5
RC -1.0 -0.5 2.0 1.0
PIN 1 S -0.8 0.0 0 E S
PIN 2 S 0.8 0.0 0 E S
";
        let comp_text = "\
UNITS=MM
@0 .comp_mount_type
@1 .comp_height
CMP 0 10.0 20.0 90.0 N R1 RC0603FR-0710KL ;0=1,1=0.55
PRP Value '10k'
PRP Part_Number 'RC0603FR-0710KL'
TOP 0 10.0 20.8 90.0 N 1 0 1
TOP 1 10.0 19.2 90.0 N 0 0 2
";
        let eda = parse_eda_data(eda_text, OdbUnits::Mm);
        let comps = parse_components_file(comp_text, Side::Top, OdbUnits::Inch);
        assert_eq!(comps.units, OdbUnits::Mm);
        assert_eq!(comps.components.len(), 1);
        let c = &comps.components[0];
        assert_eq!(c.refdes, "R1");
        assert_eq!(c.value.as_deref(), Some("10k"));
        assert_eq!(c.mpn.as_deref(), Some("RC0603FR-0710KL"));
        assert_eq!(c.mount_type, Some(MountType::Smd));
        assert_eq!(c.height_nm, Some(550_000));
        assert_eq!(c.toeprints.len(), 2);

        let mut interner = SymbolInterner::new();
        let mut meta = MetaTable::new();
        let layer = build_odb_component_layer(
            &comps,
            Some(&eda),
            LayerId(0),
            "comp_+_top".into(),
            "steps/pcb/layers/comp_+_top/components".into(),
            &mut interner,
            &mut meta,
        );

        assert_eq!(
            layer.role,
            LayerRole::Component {
                side: Side::Top,
                layer_index: 1
            }
        );
        // 2 main crosshair + 4 RC outline + 4 pin crosshair (2 pins * 2) = 10 primitives
        assert_eq!(layer.primitives.len(), 10);
        assert!(layer.bbox.is_some());

        let main_meta = meta.get(layer.primitives[0].meta_id);
        assert_eq!(main_meta.aper_function, Some(AperFunction::ComponentMain));
        assert_eq!(
            main_meta.component_ref.and_then(|s| interner.resolve(s)),
            Some("R1")
        );
        let cm = main_meta.component_meta.as_deref().unwrap();
        assert_eq!(cm.rotation_udeg, Some(270_000_000)); // 90 CW = 270 CCW
        assert_eq!(cm.mount, Some(MountType::Smd));
        assert_eq!(cm.value.and_then(|s| interner.resolve(s)), Some("10k"));
        assert_eq!(
            cm.footprint.and_then(|s| interner.resolve(s)),
            Some("R_0603")
        );
        assert_eq!(cm.body_size_nm, Some((2_000_000, 1_000_000)));
        assert_eq!(cm.pad_pos_nm, Some(PointNm::new(10_000_000, 20_800_000)));

        // Pin 1 (index 6) has net VCC and PinRef(R1, 1)
        let pin1_meta = meta.get(layer.primitives[6].meta_id);
        assert_eq!(pin1_meta.aper_function, Some(AperFunction::ComponentPin));
        assert_eq!(
            pin1_meta
                .pin_ref
                .and_then(|p| p.pin)
                .and_then(|s| interner.resolve(s)),
            Some("1")
        );
        match &pin1_meta.nets {
            NetRef::Nets(syms) => {
                assert_eq!(syms.len(), 1);
                assert_eq!(interner.resolve(syms[0]), Some("VCC"));
            }
            other => panic!("expected NetRef::Nets([VCC]), got {other:?}"),
        }
    }
}
