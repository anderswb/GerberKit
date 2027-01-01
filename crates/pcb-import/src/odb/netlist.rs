//! ODB++ `steps/<step>/netlists/cadnet/netlist` parser, unified [`pcb_ir::LogicalNetlist`]
//! builder (combining `eda/data`, `components`, and `cadnet/netlist`), and optional
//! `matrix/stackup.xml` / `steps/<step>/zones` metadata helpers.

use std::collections::{BTreeMap, HashMap};

use pcb_ir::{
    BBoxNm, LogicalNet, LogicalNetlist, MaterialStackupEntry, NetKind, NetlistHole,
    NetlistPadPoint, NetlistPadShape, NetlistPadstack, NetlistRegistration, NetlistSourceKind,
    PointNm, ResolvedLayer, Side, SymbolInterner,
};
use smallvec::smallvec;

use crate::lines::normalized_lines;

use super::components::OdbComponentsFile;
use super::eda::{OdbEdaData, OdbEdaOutline, OdbSubnetKind, strip_refdes_prefix};
use super::matrix::OdbUnits;

/// Spatial deduplication bucket size (`10 µm`) when merging `cadnet` points onto `eda/data` toeprints.
const DEDUP_GRID_NM: i64 = 10_000;

/// Side accessibility flag in a `cadnet/netlist` point record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OdbCadnetSide {
    /// `T` — accessible from Top.
    Top,
    /// `D` — accessible from Bottom (Down).
    Bottom,
    /// `B` — accessible from Both sides (plated through-hole).
    Both,
    /// `I` — buried Inner layer point.
    Inner,
}

impl OdbCadnetSide {
    fn parse(s: &str) -> Option<Self> {
        let first = s.chars().next()?.to_ascii_uppercase();
        match first {
            'T' => Some(Self::Top),
            'D' => Some(Self::Bottom),
            'B' => Some(Self::Both),
            'I' => Some(Self::Inner),
            _ => None,
        }
    }
}

/// One net point record from `steps/<step>/netlists/cadnet/netlist`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OdbCadnetPoint {
    /// Net serial number from `$<serial_num> <net_name>`, or `-1` for tooling holes.
    pub net_num: i32,
    pub radius_nm: i64,
    pub position_nm: PointNm,
    pub side: OdbCadnetSide,
    pub width_nm: Option<i64>,
    pub height_nm: Option<i64>,
    pub is_midpoint: bool,
    pub solder_mask_open: Option<bool>,
    pub is_comment: bool,
    pub is_via: bool,
    pub is_fiducial: bool,
    pub is_test_point: bool,
    pub layer_uid: Option<u64>,
}

/// Parsed `steps/<step>/netlists/cadnet/netlist` file.
#[derive(Debug, Clone, Default)]
pub struct OdbCadnetFile {
    pub units: OdbUnits,
    pub optimized: bool,
    pub staggered: bool,
    /// Ordered map from `$<serial_num>` -> net name.
    pub nets: BTreeMap<u32, String>,
    pub points: Vec<OdbCadnetPoint>,
}

/// Parse an ODB++ `steps/<step>/netlists/cadnet/netlist` file.
pub fn parse_cadnet_netlist(text: &str, default_units: OdbUnits) -> OdbCadnetFile {
    let mut out = OdbCadnetFile {
        units: default_units,
        ..OdbCadnetFile::default()
    };

    for raw in normalized_lines(text) {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(u_val) = line.strip_prefix("UNITS=") {
            if let Some(u) = OdbUnits::parse(u_val) {
                out.units = u;
            }
            continue;
        }
        if let Some(h_rest) = line.strip_prefix("H ") {
            let toks: Vec<&str> = h_rest.split_whitespace().collect();
            for pair in toks.windows(2) {
                if pair[0].eq_ignore_ascii_case("optimize") {
                    out.optimized = pair[1].eq_ignore_ascii_case("y");
                } else if pair[0].eq_ignore_ascii_case("staggered") {
                    out.staggered = pair[1].eq_ignore_ascii_case("y");
                }
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix('$') {
            let mut parts = rest.split_whitespace();
            if let (Some(idx_s), Some(name)) = (parts.next(), parts.next())
                && let Ok(idx) = idx_s.parse::<u32>()
            {
                out.nets.insert(idx, name.to_string());
            }
            continue;
        }

        // Net point lines start with `<net_num>` (integer, possibly `-1`).
        if let Some(pt) = parse_cadnet_point_line(line, out.units) {
            out.points.push(pt);
        }
    }

    out
}

fn parse_cadnet_point_line(line: &str, units: OdbUnits) -> Option<OdbCadnetPoint> {
    let toks: Vec<&str> = line.split_whitespace().collect();
    if toks.len() < 5 {
        return None;
    }
    let net_num: i32 = toks[0].parse().ok()?;
    // Extension records have syntax `<net_num> e [by=...] [ld=...]` — skip here.
    if toks[1].eq_ignore_ascii_case("e") {
        return None;
    }
    let radius_f: f64 = toks[1].parse().ok()?;
    let x_f: f64 = toks[2].parse().ok()?;
    let y_f: f64 = toks[3].parse().ok()?;
    if !(radius_f.is_finite() && x_f.is_finite() && y_f.is_finite()) {
        return None;
    }
    let side = OdbCadnetSide::parse(toks[4])?;
    let mut cursor = 5usize;

    // Optional `<w> <h>` when `radius == 0` (detect numerically so malformed `radius > 0`
    // files with/without `w h` still parse cleanly).
    let mut width_nm = None;
    let mut height_nm = None;
    if cursor + 1 < toks.len()
        && let (Ok(w), Ok(h)) = (toks[cursor].parse::<f64>(), toks[cursor + 1].parse::<f64>())
        && w.is_finite()
        && h.is_finite()
    {
        width_nm = Some(units.coord_to_nm(w).abs());
        height_nm = Some(units.coord_to_nm(h).abs());
        cursor += 2;
    }

    // `<epoint>` (`e` or `m`)
    let mut is_midpoint = false;
    if let Some(&ep) = toks.get(cursor)
        && (ep.eq_ignore_ascii_case("e") || ep.eq_ignore_ascii_case("m"))
    {
        is_midpoint = ep.eq_ignore_ascii_case("m");
        cursor += 1;
    }

    // `<exp>` (`e`, `c`, `p`, `s`)
    let mut solder_mask_open = None;
    if let Some(&exp) = toks.get(cursor) {
        let matched = match exp.to_ascii_lowercase().as_str() {
            "e" => {
                solder_mask_open = Some(true);
                true
            }
            "c" => {
                solder_mask_open = Some(false);
                true
            }
            "p" => {
                // Covered on top side
                solder_mask_open = Some(!matches!(side, OdbCadnetSide::Top));
                true
            }
            "s" => {
                // Covered on bottom side
                solder_mask_open = Some(!matches!(side, OdbCadnetSide::Bottom));
                true
            }
            _ => false,
        };
        if matched {
            cursor += 1;
        }
    }

    let mut is_comment = false;
    let mut is_via = false;
    let mut is_fiducial = false;
    let mut is_test_point = false;
    let mut layer_uid = None;

    while cursor < toks.len() {
        let tok = toks[cursor];
        if tok.eq_ignore_ascii_case("staggered") {
            // Skip `staggered <sx> <sy> <sr>`
            cursor += 4;
            continue;
        }
        if let Some((k, v)) = tok.split_once('=') {
            if k.eq_ignore_ascii_case("ld") {
                layer_uid = v.parse::<u64>().ok();
            }
            cursor += 1;
            continue;
        }
        match tok.to_ascii_lowercase().as_str() {
            "c" => is_comment = true,
            "v" => is_via = true,
            "f" => is_fiducial = true,
            "t" | "m" => is_test_point = true,
            _ => {}
        }
        cursor += 1;
    }

    Some(OdbCadnetPoint {
        net_num,
        radius_nm: units.coord_to_nm(radius_f).abs(),
        position_nm: PointNm::new(units.coord_to_nm(x_f), units.coord_to_nm(y_f)),
        side,
        width_nm,
        height_nm,
        is_midpoint,
        solder_mask_open,
        is_comment,
        is_via,
        is_fiducial,
        is_test_point,
        layer_uid,
    })
}

/// Build a canonical [`LogicalNetlist`] from ODB++ `eda/data`, component layers, and/or
/// `netlists/cadnet/netlist`.
///
/// Returns `None` if neither `eda/data` nor `cadnet/netlist` contains any nets or padstacks.
pub fn build_odb_logical_netlist(
    source_filename: String,
    copper_layer_count: u16,
    eda: Option<&OdbEdaData>,
    cadnet: Option<&OdbCadnetFile>,
    top_comps: Option<&OdbComponentsFile>,
    bot_comps: Option<&OdbComponentsFile>,
    interner: &mut SymbolInterner,
) -> Option<LogicalNetlist> {
    let mut nets: Vec<LogicalNet> = Vec::new();
    let mut net_name_to_idx: HashMap<String, u32> = HashMap::new();
    let mut padstacks: Vec<NetlistPadstack> = Vec::new();
    // Spatial dedup map: `(net_idx, gx, gy)` -> `padstack_idx`
    let mut dedup: HashMap<(u32, i64, i64), usize> = HashMap::new();

    // 1. Seed nets and component-pin toeprint padstacks from `eda/data` when available.
    if let Some(eda) = eda {
        for eda_net in &eda.nets {
            let net_idx = nets.len() as u32;
            let name_sym = interner.intern(&eda_net.name);
            let net_class = eda_net.net_class.as_deref().map(|c| interner.intern(c));
            let kind = if eda_net.is_none {
                NetKind::Unconnected
            } else {
                NetKind::Named
            };
            if !eda_net.is_none {
                net_name_to_idx
                    .entry(eda_net.name.clone())
                    .or_insert(net_idx);
            }
            nets.push(LogicalNet {
                name: name_sym,
                file_name: None,
                alias_key: None,
                net_class,
                kind,
                padstack_indices: Vec::new(),
                possibly_truncated: false,
                tail_truncated: false,
            });
        }

        // Emit padstacks for every `SNT TOP` toeprint subnet.
        for (net_idx_usize, eda_net) in eda.nets.iter().enumerate() {
            let net_idx = net_idx_usize as u32;
            for snt in &eda_net.subnets {
                let OdbSubnetKind::Toeprint {
                    side,
                    comp_num,
                    toep_num,
                } = snt.kind
                else {
                    continue;
                };
                let comps = match side {
                    Side::Top => top_comps,
                    Side::Bottom => bot_comps,
                };
                let Some(comp) = comps.and_then(|c| c.components.get(comp_num as usize)) else {
                    continue;
                };
                let Some(tp) = comp.toeprints.get(toep_num as usize) else {
                    continue;
                };

                let pkg = eda.packages.get(comp.pkg_ref as usize);
                let pin_def = pkg.and_then(|p| p.pins.get(tp.pin_num as usize));

                let pin_label = pin_def
                    .map(|p| p.name.as_str())
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| {
                        if !tp.name.is_empty() {
                            strip_refdes_prefix(&tp.name, &comp.refdes)
                        } else {
                            (tp.pin_num + 1).to_string()
                        }
                    });

                let is_pth =
                    pin_def.is_some_and(|p| p.pin_type == 'T' || p.mtype == 'T' || p.mtype == 'R');
                let resolved_layer = if is_pth {
                    ResolvedLayer::Both
                } else {
                    match side {
                        Side::Top => ResolvedLayer::Top,
                        Side::Bottom => ResolvedLayer::Bottom,
                    }
                };
                let span = if is_pth && copper_layer_count >= 2 {
                    Some((1, copper_layer_count))
                } else {
                    None
                };
                let pad_shape = pin_def
                    .and_then(|p| p.outlines.first())
                    .map(outline_to_pad_shape)
                    .unwrap_or(NetlistPadShape::Unknown);

                let comp_sym = interner.intern(&comp.refdes);
                let pin_sym = interner.intern(&pin_label);
                let ps_idx = padstacks.len();

                let key = (
                    net_idx,
                    tp.position_nm.x.div_euclid(DEDUP_GRID_NM),
                    tp.position_nm.y.div_euclid(DEDUP_GRID_NM),
                );
                dedup.entry(key).or_insert(ps_idx);

                padstacks.push(NetlistPadstack {
                    net_idx,
                    component: Some(comp_sym),
                    pin: Some(pin_sym),
                    is_via: false,
                    is_midpoint: false,
                    position_nm: tp.position_nm,
                    hole: None,
                    span,
                    points: smallvec![NetlistPadPoint {
                        resolved_layer,
                        pad_shape,
                        rotation_udeg: None,
                        rotation_sense_known: false,
                        solder_mask_open: None,
                        format_meta_idx: None,
                    }],
                    feature_refs: smallvec![],
                });
                nets[net_idx_usize].padstack_indices.push(ps_idx as u32);
            }
        }
    }

    // 2. Merge `cadnet/netlist` points (fills in vias, test points, hole diameters, mask status,
    //    and serves as sole source when `eda/data` is absent).
    if let Some(cad) = cadnet {
        let mut cad_to_net_idx: HashMap<u32, u32> = HashMap::new();
        for (&cad_num, name) in &cad.nets {
            let is_none = name.is_empty() || name.eq_ignore_ascii_case("$NONE$");
            if is_none {
                if let Some(existing_none) =
                    nets.iter().position(|n| n.kind == NetKind::Unconnected)
                {
                    cad_to_net_idx.insert(cad_num, existing_none as u32);
                    continue;
                }
            } else if let Some(&existing) = net_name_to_idx.get(name) {
                cad_to_net_idx.insert(cad_num, existing);
                continue;
            }

            let net_idx = nets.len() as u32;
            let name_sym = interner.intern(name);
            if !is_none {
                net_name_to_idx.insert(name.clone(), net_idx);
            }
            nets.push(LogicalNet {
                name: name_sym,
                file_name: None,
                alias_key: None,
                net_class: None,
                kind: if is_none {
                    NetKind::Unconnected
                } else {
                    NetKind::Named
                },
                padstack_indices: Vec::new(),
                possibly_truncated: false,
                tail_truncated: false,
            });
            cad_to_net_idx.insert(cad_num, net_idx);
        }

        for pt in &cad.points {
            if pt.is_comment || pt.net_num < 0 {
                continue;
            }
            let Some(&net_idx) = cad_to_net_idx.get(&(pt.net_num as u32)) else {
                continue;
            };

            let (resolved_layer, span, hole, pad_shape) =
                cadnet_point_to_ir(pt, copper_layer_count);

            let key = (
                net_idx,
                pt.position_nm.x.div_euclid(DEDUP_GRID_NM),
                pt.position_nm.y.div_euclid(DEDUP_GRID_NM),
            );
            if let Some(&existing_idx) = dedup.get(&key) {
                // Enrich existing toeprint padstack with hole/mask/via/shape info from cadnet.
                let ps = &mut padstacks[existing_idx];
                if ps.hole.is_none() && hole.is_some() {
                    ps.hole = hole;
                }
                if ps.span.is_none() && span.is_some() {
                    ps.span = span;
                }
                if pt.is_via {
                    ps.is_via = true;
                }
                if let Some(first_pt) = ps.points.first_mut() {
                    if first_pt.solder_mask_open.is_none() {
                        first_pt.solder_mask_open = pt.solder_mask_open;
                    }
                    if first_pt.pad_shape == NetlistPadShape::Unknown
                        && pad_shape != NetlistPadShape::Unknown
                    {
                        first_pt.pad_shape = pad_shape;
                    }
                }
                continue;
            }

            let ps_idx = padstacks.len();
            dedup.insert(key, ps_idx);
            padstacks.push(NetlistPadstack {
                net_idx,
                component: None,
                pin: None,
                is_via: pt.is_via,
                is_midpoint: pt.is_midpoint,
                position_nm: pt.position_nm,
                hole,
                span,
                points: smallvec![NetlistPadPoint {
                    resolved_layer,
                    pad_shape,
                    rotation_udeg: None,
                    rotation_sense_known: false,
                    solder_mask_open: pt.solder_mask_open,
                    format_meta_idx: None,
                }],
                feature_refs: smallvec![],
            });
            nets[net_idx as usize].padstack_indices.push(ps_idx as u32);
        }
    }

    if nets.is_empty() && padstacks.is_empty() {
        return None;
    }

    let mut bbox: Option<BBoxNm> = None;
    for ps in &padstacks {
        bbox = Some(match bbox {
            Some(b) => b.expand_point(ps.position_nm),
            None => BBoxNm::from_point(ps.position_nm),
        });
    }

    Some(LogicalNetlist {
        source_filename,
        source_kind: Some(NetlistSourceKind::OdbPP),
        copper_layer_count: (copper_layer_count > 0).then_some(copper_layer_count),
        registration: NetlistRegistration::identity(),
        nets,
        padstacks,
        adjacencies: Vec::new(),
        passives: Vec::new(),
        bbox,
        extras: None,
    })
}

fn outline_to_pad_shape(ol: &OdbEdaOutline) -> NetlistPadShape {
    match ol {
        OdbEdaOutline::Rect {
            width_nm,
            height_nm,
            ..
        } if *width_nm > 0 && *height_nm > 0 => NetlistPadShape::Rectangle {
            width_nm: *width_nm,
            height_nm: *height_nm,
        },
        OdbEdaOutline::Square { half_side_nm, .. } if *half_side_nm > 0 => {
            let side = half_side_nm.saturating_mul(2);
            NetlistPadShape::Rectangle {
                width_nm: side,
                height_nm: side,
            }
        }
        OdbEdaOutline::Circle { radius_nm, .. } if *radius_nm > 0 => NetlistPadShape::Circle {
            diameter_nm: radius_nm.saturating_mul(2),
        },
        _ => NetlistPadShape::Unknown,
    }
}

fn cadnet_point_to_ir(
    pt: &OdbCadnetPoint,
    copper_layer_count: u16,
) -> (
    ResolvedLayer,
    Option<(u16, u16)>,
    Option<NetlistHole>,
    NetlistPadShape,
) {
    let resolved_layer = match pt.side {
        OdbCadnetSide::Top => ResolvedLayer::Top,
        OdbCadnetSide::Bottom => ResolvedLayer::Bottom,
        OdbCadnetSide::Both => ResolvedLayer::Both,
        OdbCadnetSide::Inner => ResolvedLayer::Unknown,
    };

    let span = if pt.side == OdbCadnetSide::Both && copper_layer_count >= 2 {
        Some((1, copper_layer_count))
    } else {
        None
    };

    let hole = if pt.side == OdbCadnetSide::Both && pt.radius_nm > 0 {
        Some(NetlistHole {
            diameter_nm: pt.radius_nm.saturating_mul(2),
            plated: true,
            clamped_max: false,
        })
    } else {
        None
    };

    let pad_shape = match (pt.width_nm, pt.height_nm) {
        (Some(w), Some(h)) if w > 0 && h > 0 => {
            if w == h {
                NetlistPadShape::RoundOrSquare { size_nm: w }
            } else {
                NetlistPadShape::Rectangle {
                    width_nm: w,
                    height_nm: h,
                }
            }
        }
        _ if pt.radius_nm > 0 => NetlistPadShape::Circle {
            diameter_nm: pt.radius_nm.saturating_mul(2),
        },
        _ => NetlistPadShape::Unknown,
    };

    (resolved_layer, span, hole, pad_shape)
}

/// Summary of an ODB++ rigid-flex zone parsed from `steps/<step>/zones`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OdbZoneInfo {
    pub name: String,
    pub layer_rows: Vec<u32>,
}

/// Parse `steps/<step>/zones` zone names and matrix row lists for provenance metadata.
pub fn parse_odb_zones(text: &str) -> Vec<OdbZoneInfo> {
    let mut zones: Vec<OdbZoneInfo> = Vec::new();
    for raw in normalized_lines(text) {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(rest) = line.strip_prefix("ZONE ") {
            let name = rest.split(';').next().unwrap_or("").trim();
            if !name.is_empty() {
                zones.push(OdbZoneInfo {
                    name: name.to_string(),
                    layer_rows: Vec::new(),
                });
            }
        } else if let Some(rest) = line.strip_prefix("LYR ")
            && let Some(z) = zones.last_mut()
        {
            z.layer_rows.extend(
                rest.split_whitespace()
                    .filter_map(|s| s.parse::<u32>().ok()),
            );
        }
    }
    zones
}

/// Lightweight parser for optional `matrix/stackup.xml` layer thickness/material entries.
///
/// Extracts `<LAYER ...>` attributes (`NAME`, `TYPE`, `MATERIAL`, `THICKNESS`, `DIELECTRIC_CONSTANT`,
/// `LOSS_TANGENT`, `COLOR`) when present, returning `(entries, total_thickness_nm)`.
pub fn parse_odb_stackup_xml(text: &str) -> (Vec<MaterialStackupEntry>, Option<i64>) {
    let mut entries = Vec::new();
    let units = if text.contains("UNITS=\"MM\"") || text.contains("units=\"mm\"") {
        OdbUnits::Mm
    } else {
        OdbUnits::Inch
    };

    let mut rest = text;
    while let Some(pos) = rest.find("<LAYER") {
        rest = &rest[pos + 6..];
        let Some(end) = rest.find('>') else {
            break;
        };
        let tag_body = &rest[..end];
        rest = &rest[end + 1..];

        let layer_type = xml_attr(tag_body, "TYPE")
            .or_else(|| xml_attr(tag_body, "type"))
            .unwrap_or_else(|| "Unknown".to_string());
        let name = xml_attr(tag_body, "NAME").or_else(|| xml_attr(tag_body, "name"));
        let material = xml_attr(tag_body, "MATERIAL").or_else(|| xml_attr(tag_body, "material"));
        let color = xml_attr(tag_body, "COLOR").or_else(|| xml_attr(tag_body, "color"));
        let thickness_nm = xml_attr(tag_body, "THICKNESS")
            .or_else(|| xml_attr(tag_body, "thickness"))
            .and_then(|s| s.parse::<f64>().ok())
            .filter(|v| v.is_finite() && *v > 0.0)
            .map(|v| units.coord_to_nm(v));
        let dielectric_constant = xml_attr(tag_body, "DIELECTRIC_CONSTANT")
            .or_else(|| xml_attr(tag_body, "ER"))
            .and_then(|s| s.parse::<f64>().ok())
            .filter(|v| v.is_finite() && *v > 0.0);
        let loss_tangent = xml_attr(tag_body, "LOSS_TANGENT")
            .or_else(|| xml_attr(tag_body, "DF"))
            .and_then(|s| s.parse::<f64>().ok())
            .filter(|v| v.is_finite() && *v >= 0.0);

        if name.is_some() || thickness_nm.is_some() || material.is_some() {
            entries.push(MaterialStackupEntry {
                layer_type,
                name,
                material,
                color,
                thickness_nm,
                dielectric_constant,
                loss_tangent,
            });
        }
    }

    let total_sum: i64 = entries.iter().filter_map(|e| e.thickness_nm).sum();
    let total_thickness_nm = (total_sum > 0).then_some(total_sum);
    (entries, total_thickness_nm)
}

fn xml_attr(tag: &str, key: &str) -> Option<String> {
    let needle = format!("{key}=\"");
    let start = tag.find(&needle)? + needle.len();
    let rest = &tag[start..];
    let end = rest.find('"')?;
    let val = rest[..end].trim();
    (!val.is_empty()).then(|| val.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::odb::components::parse_components_file;
    use crate::odb::eda::parse_eda_data;

    #[test]
    fn parses_cadnet_and_merges_with_eda_and_components() {
        let eda_text = "\
UNITS=MM
LYR top bot drill
NET $NONE$
NET VCC
SNT TOP T 0 0
FID C 0 0
SNT VIA
FID H 2 0
PKG R_0603 1.6 -1.0 -0.5 1.0 0.5
RC -1.0 -0.5 2.0 1.0
PIN 1 S -0.8 0.0 0 E S
RC -1.0 -0.4 0.5 0.8
";
        let comp_text = "\
UNITS=MM
CMP 0 10.0 20.0 0.0 N R1 RES_10K
TOP 0 9.2 20.0 0.0 N 1 0 1
";
        let cadnet_text = "\
UNITS=MM
H optimize n staggered n
$0 $NONE$
$1 VCC
1 0 9.2 20.0 T 0.5 0.8 e e
1 0.15 12.0 20.0 B m c v
1 e by=c ld=42
-1 1.6 0.0 0.0 B e e
";
        let eda = parse_eda_data(eda_text, OdbUnits::Mm);
        let top = parse_components_file(comp_text, Side::Top, OdbUnits::Mm);
        let cad = parse_cadnet_netlist(cadnet_text, OdbUnits::Inch);

        assert_eq!(cad.units, OdbUnits::Mm);
        assert_eq!(cad.nets.len(), 2);
        // Extension line `1 e by=c ld=42` skipped; 3 real point lines parsed
        assert_eq!(cad.points.len(), 3);
        assert!(cad.points[1].is_via);
        assert!(cad.points[1].is_midpoint);
        assert_eq!(cad.points[1].solder_mask_open, Some(false));

        let mut interner = SymbolInterner::new();
        let nl = build_odb_logical_netlist(
            "steps/pcb/eda/data".into(),
            2,
            Some(&eda),
            Some(&cad),
            Some(&top),
            None,
            &mut interner,
        )
        .expect("LogicalNetlist should be built");

        assert_eq!(nl.source_kind, Some(NetlistSourceKind::OdbPP));
        assert_eq!(nl.nets.len(), 2);
        assert_eq!(nl.nets[0].kind, NetKind::Unconnected);
        assert_eq!(nl.nets[1].kind, NetKind::Named);
        assert_eq!(interner.resolve(nl.nets[1].name), Some("VCC"));

        // Toeprint at (9.2, 20.0) deduplicated with cadnet point (enriched with solder_mask_open=Some(true))
        // + via at (12.0, 20.0) => 2 padstacks total!
        assert_eq!(nl.padstacks.len(), 2);
        assert_eq!(
            nl.padstacks[0].component.and_then(|s| interner.resolve(s)),
            Some("R1")
        );
        assert_eq!(nl.padstacks[0].points[0].solder_mask_open, Some(true));
        assert!(nl.padstacks[1].is_via);
        assert_eq!(nl.padstacks[1].hole.map(|h| h.diameter_nm), Some(300_000));
        assert!(nl.bbox.is_some());
    }

    #[test]
    fn parses_zones_and_stackup_xml() {
        let zones_text = "\
UNITS=INCH
ZONE rigid;UID=100
LYR 4 5 6
S P 0
OB 0 0 I
OE
SE
ZONE flex;UID=101
LYR 7 8
";
        let zones = parse_odb_zones(zones_text);
        assert_eq!(zones.len(), 2);
        assert_eq!(zones[0].name, "rigid");
        assert_eq!(zones[0].layer_rows, vec![4, 5, 6]);
        assert_eq!(zones[1].name, "flex");

        let xml = r#"<STACKUP UNITS="MM">
            <LAYER NAME="top" TYPE="CONDUCTOR" MATERIAL="Copper" THICKNESS="0.035"/>
            <LAYER NAME="core" TYPE="DIELECTRIC" MATERIAL="FR4" THICKNESS="1.5" DIELECTRIC_CONSTANT="4.5"/>
        </STACKUP>"#;
        let (entries, total) = parse_odb_stackup_xml(xml);
        assert_eq!(entries.len(), 2);
        assert_eq!(total, Some(1_535_000));
        assert_eq!(entries[1].dielectric_constant, Some(4.5));
    }
}
