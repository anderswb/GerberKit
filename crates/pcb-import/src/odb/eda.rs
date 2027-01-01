//! ODB++ `steps/<step>/eda/data` parser.
//!
//! Parses `HDR`, `UNITS=`, `LYR`, `PRP`, `@`/`&` (and legacy `#@`/`#&`) attribute
//! lookup tables, `NET`, `SNT` (`TOP`/`VIA`/`TRC`/`PLN`), `FID`, `FGR`, `PKG`,
//! `PIN`, and package/pin outline records (`RC`, `CR`, `SQ`, `CT`/`OB`/`OS`/`OC`/`OE`/`CE`).

use std::collections::HashMap;

use pcb_ir::{BBoxNm, Contour, ContourSegment, MountType, PointNm, Side};

use crate::lines::normalized_lines;

use super::components::OdbComponentsFile;
use super::features::{FeatureAttrTables, OdbSurfaceContour, split_record_suffix};
use super::matrix::OdbUnits;

/// Feature type tag in an ODB++ `FID <type> <lyr_num> <f_num>` record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OdbFidType {
    /// `C` — Copper.
    Copper,
    /// `L` — Laminate / mask / paste / silk.
    Laminate,
    /// `H` — Hole / drill.
    Hole,
    /// Unknown/other character.
    Other(char),
}

impl OdbFidType {
    fn parse(s: &str) -> Self {
        match s.chars().next().map(|c| c.to_ascii_uppercase()) {
            Some('C') => Self::Copper,
            Some('L') => Self::Laminate,
            Some('H') => Self::Hole,
            Some(c) => Self::Other(c),
            None => Self::Other('?'),
        }
    }
}

/// Feature ID reference (`FID <type> <lyr_num> <f_num>`) linking a subnet to a
/// 0-based feature record in `LYR[lyr_num]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct OdbFid {
    pub fid_type: OdbFidType,
    pub lyr_num: u32,
    pub f_num: u32,
}

/// Classification of an ODB++ `SNT` subnet record inside a `NET`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OdbSubnetKind {
    /// `SNT TOP <T|B> <comp_num> <toep_num>` — component pin toeprint connection.
    Toeprint {
        side: Side,
        comp_num: u32,
        toep_num: u32,
    },
    /// `SNT VIA` — via connectivity padstack.
    Via,
    /// `SNT TRC` — trace subnet.
    Trace,
    /// `SNT PLN ...` — plane/pour subnet.
    Plane,
}

/// One `SNT` subnet record and its associated `FID` feature references.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OdbEdaSubnet {
    pub kind: OdbSubnetKind,
    pub fids: Vec<OdbFid>,
}

/// One `NET` electrical net record from `eda/data`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OdbEdaNet {
    /// 0-based sequential index in `eda/data`.
    pub index: u32,
    pub name: String,
    /// `true` when `name == "$NONE$"` (ODB++ unassigned/unconnected sentinel).
    pub is_none: bool,
    pub net_class: Option<String>,
    pub properties: Vec<(String, String)>,
    pub subnets: Vec<OdbEdaSubnet>,
    /// Any `FID` records appearing directly under `NET` without a preceding `SNT`.
    pub direct_fids: Vec<OdbFid>,
}

/// Package or pin outline geometry record (`RC`, `CR`, `SQ`, `CT`...`CE`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OdbEdaOutline {
    /// `RC <lower_left_x> <lower_left_y> <width> <height>`
    Rect {
        x_nm: i64,
        y_nm: i64,
        width_nm: i64,
        height_nm: i64,
    },
    /// `CR <xc> <yc> <radius>`
    Circle { center_nm: PointNm, radius_nm: i64 },
    /// `SQ <xc> <yc> <half_side>`
    Square {
        center_nm: PointNm,
        half_side_nm: i64,
    },
    /// `CT` ... `OB`/`OS`/`OC`/`OE` ... `CE`
    Contour(Vec<OdbSurfaceContour>),
}

/// One `PIN` definition inside an `eda/data` `PKG` record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OdbPackagePin {
    pub name: String,
    /// `'T'` through-hole, `'B'` blind, `'S'` surface.
    pub pin_type: char,
    pub center_nm: PointNm,
    /// Electrical type (`'E'`, `'M'`, `'U'`).
    pub etype: char,
    /// Mount type (`'S'`, `'D'`, `'T'`, `'R'`, `'P'`, `'N'`, `'H'`, `'U'`).
    pub mtype: char,
    pub outlines: Vec<OdbEdaOutline>,
}

impl OdbPackagePin {
    /// Infer [`MountType`] from ODB++ `PIN.mtype` / `PIN.pin_type`.
    pub fn inferred_mount_type(&self) -> Option<MountType> {
        match self.mtype {
            'S' | 'D' => Some(MountType::Smd),
            'T' | 'R' => Some(MountType::ThroughHole),
            'P' => Some(MountType::Pressfit),
            _ => match self.pin_type {
                'T' => Some(MountType::ThroughHole),
                'S' => Some(MountType::Smd),
                _ => None,
            },
        }
    }
}

/// One `PKG` package definition from `eda/data`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OdbPackage {
    /// 0-based sequential index referenced by `CMP <pkg_ref>`.
    pub index: u32,
    pub name: String,
    pub pitch_nm: i64,
    pub bbox_nm: Option<BBoxNm>,
    pub outlines: Vec<OdbEdaOutline>,
    pub properties: Vec<(String, String)>,
    pub pins: Vec<OdbPackagePin>,
    /// Optional 1-based pin index from `.polarity_marker` attribute.
    pub polarity_marker: Option<u32>,
    /// Optional mount type from `.comp_mount_type` attribute.
    pub mount_type: Option<MountType>,
}

/// Per-feature net and optional component-pin binding resolved from `eda/data` `FID` records.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OdbFeatureNetBinding {
    pub net_name: String,
    pub is_none: bool,
    /// `(refdes, pin_name)` when the `FID` belongs to a `SNT TOP` toeprint subnet.
    pub pin_ref: Option<(String, Option<String>)>,
}

/// Parsed `steps/<step>/eda/data` file.
#[derive(Debug, Clone, Default)]
pub struct OdbEdaData {
    pub header: Option<String>,
    pub units: OdbUnits,
    /// Layer names from `LYR` (indexed by `FID.lyr_num`).
    pub layers: Vec<String>,
    pub board_properties: Vec<(String, String)>,
    pub nets: Vec<OdbEdaNet>,
    pub packages: Vec<OdbPackage>,
}

impl OdbEdaData {
    /// Build a lookup table mapping `lowercased_layer_name -> (f_num -> OdbFeatureNetBinding)`
    /// for attaching per-primitive `MetaId`s during layer parsing.
    pub fn build_feature_net_index(
        &self,
        top_comps: Option<&OdbComponentsFile>,
        bot_comps: Option<&OdbComponentsFile>,
    ) -> HashMap<String, HashMap<u32, OdbFeatureNetBinding>> {
        let mut by_layer: HashMap<String, HashMap<u32, OdbFeatureNetBinding>> = HashMap::new();
        let lower_layers: Vec<String> =
            self.layers.iter().map(|l| l.to_ascii_lowercase()).collect();

        for net in &self.nets {
            for snt in &net.subnets {
                let pin_ref = match snt.kind {
                    OdbSubnetKind::Toeprint {
                        side,
                        comp_num,
                        toep_num,
                    } => resolve_toeprint_pin_ref(
                        self,
                        match side {
                            Side::Top => top_comps,
                            Side::Bottom => bot_comps,
                        },
                        comp_num,
                        toep_num,
                    ),
                    _ => None,
                };

                for fid in &snt.fids {
                    let Some(layer_key) = lower_layers.get(fid.lyr_num as usize) else {
                        continue;
                    };
                    insert_binding(
                        by_layer.entry(layer_key.clone()).or_default(),
                        fid.f_num,
                        OdbFeatureNetBinding {
                            net_name: net.name.clone(),
                            is_none: net.is_none,
                            pin_ref: pin_ref.clone(),
                        },
                    );
                }
            }

            for fid in &net.direct_fids {
                let Some(layer_key) = lower_layers.get(fid.lyr_num as usize) else {
                    continue;
                };
                insert_binding(
                    by_layer.entry(layer_key.clone()).or_default(),
                    fid.f_num,
                    OdbFeatureNetBinding {
                        net_name: net.name.clone(),
                        is_none: net.is_none,
                        pin_ref: None,
                    },
                );
            }
        }

        by_layer
    }
}

fn insert_binding(
    map: &mut HashMap<u32, OdbFeatureNetBinding>,
    f_num: u32,
    new_binding: OdbFeatureNetBinding,
) {
    match map.get_mut(&f_num) {
        None => {
            map.insert(f_num, new_binding);
        }
        Some(existing) => {
            // Prefer a named net over `$NONE$`, and enrich with `pin_ref` if missing.
            if existing.is_none && !new_binding.is_none {
                *existing = new_binding;
            } else if existing.pin_ref.is_none() && new_binding.pin_ref.is_some() {
                existing.pin_ref = new_binding.pin_ref;
            }
        }
    }
}

fn resolve_toeprint_pin_ref(
    eda: &OdbEdaData,
    comps: Option<&OdbComponentsFile>,
    comp_num: u32,
    toep_num: u32,
) -> Option<(String, Option<String>)> {
    let comp = comps?.components.get(comp_num as usize)?;
    let pin_name = if let Some(tp) = comp.toeprints.get(toep_num as usize) {
        if let Some(pkg) = eda.packages.get(comp.pkg_ref as usize)
            && let Some(pin) = pkg.pins.get(tp.pin_num as usize)
            && !pin.name.is_empty()
        {
            Some(pin.name.clone())
        } else if !tp.name.is_empty() {
            Some(strip_refdes_prefix(&tp.name, &comp.refdes))
        } else {
            Some((tp.pin_num + 1).to_string())
        }
    } else {
        None
    };
    Some((comp.refdes.clone(), pin_name))
}

/// Strip `<refdes>-` prefix from Altium-style toeprint names like `U1-1` -> `1`.
pub(crate) fn strip_refdes_prefix(toep_name: &str, refdes: &str) -> String {
    if let Some(rest) = toep_name.strip_prefix(refdes)
        && let Some(pin) = rest.strip_prefix('-')
        && !pin.is_empty()
    {
        return pin.to_string();
    }
    toep_name.to_string()
}

/// Parse an ODB++ `PRP <name> '<value>' [n1 n2 ...]` property record.
pub(crate) fn parse_prp_record(line: &str) -> Option<(String, String)> {
    let rest = line.strip_prefix("PRP")?.trim_start();
    let (name, after_name) = match rest.find(char::is_whitespace) {
        Some(pos) => (&rest[..pos], rest[pos..].trim_start()),
        None => return Some((rest.to_string(), String::new())),
    };
    if name.is_empty() {
        return None;
    }
    if let Some(after_q) = after_name.strip_prefix('\'') {
        if let Some(end_q) = after_q.find('\'') {
            return Some((name.to_string(), after_q[..end_q].to_string()));
        }
        return Some((name.to_string(), after_q.to_string()));
    }
    if let Some(after_q) = after_name.strip_prefix('"') {
        if let Some(end_q) = after_q.find('"') {
            return Some((name.to_string(), after_q[..end_q].to_string()));
        }
        return Some((name.to_string(), after_q.to_string()));
    }
    let val = after_name.split_whitespace().next().unwrap_or("");
    Some((name.to_string(), val.to_string()))
}

/// Decode ODB++ `.comp_mount_type` option integer (`0=Other, 1=SMT, 2=THMT, 3=PressFit`).
pub(crate) fn decode_odb_mount_type_option(raw: &str) -> Option<MountType> {
    match raw.trim().to_ascii_uppercase().as_str() {
        "0" | "OTHER" => Some(MountType::Other),
        "1" | "SMT" | "SMD" => Some(MountType::Smd),
        "2" | "THMT" | "THT" | "THROUGH_HOLE" | "THRU" => Some(MountType::ThroughHole),
        "3" | "PRESSFIT" | "PRESS_FIT" => Some(MountType::Pressfit),
        _ => None,
    }
}

/// Active parsing target for `PRP` and outline records in `eda/data`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EdaSection {
    Header,
    Net,
    Pkg,
    Pin,
    Fgr,
}

/// Parse `steps/<step>/eda/data` text into [`OdbEdaData`].
pub fn parse_eda_data(text: &str, default_units: OdbUnits) -> OdbEdaData {
    let mut data = OdbEdaData {
        units: default_units,
        ..OdbEdaData::default()
    };
    let mut attrs = FeatureAttrTables::default();
    let mut section = EdaSection::Header;

    let mut lines = normalized_lines(text).map(str::trim);
    while let Some(line) = lines.next() {
        if line.is_empty() {
            continue;
        }

        // Legacy comment-prefixed attribute tables (`#@0 ...`, `#&0 ...`)
        if let Some(after_hash) = line.strip_prefix('#') {
            let trimmed = after_hash.trim_start();
            if try_parse_attr_table_line(trimmed, &mut attrs) {
                continue;
            }
            continue;
        }

        if try_parse_attr_table_line(line, &mut attrs) {
            continue;
        }

        if let Some(u_val) = line.strip_prefix("UNITS=") {
            if let Some(u) = OdbUnits::parse(u_val) {
                data.units = u;
            }
            continue;
        }

        if let Some(hdr) = line.strip_prefix("HDR ") {
            let h = hdr.trim();
            if !h.is_empty() {
                data.header = Some(h.to_string());
            }
            continue;
        }

        if let Some(lyr_rest) = line.strip_prefix("LYR ") {
            data.layers
                .extend(lyr_rest.split_whitespace().map(ToOwned::to_owned));
            continue;
        }

        if line.starts_with("PRP ") {
            if let Some(prp) = parse_prp_record(line) {
                match section {
                    EdaSection::Header => data.board_properties.push(prp),
                    EdaSection::Net => {
                        if let Some(net) = data.nets.last_mut() {
                            if net.net_class.is_none()
                                && (prp.0.eq_ignore_ascii_case("NET_CLASS")
                                    || prp.0.eq_ignore_ascii_case("ELECTRICAL_CLASS"))
                                && !prp.1.is_empty()
                            {
                                net.net_class = Some(prp.1.clone());
                            }
                            net.properties.push(prp);
                        }
                    }
                    EdaSection::Pkg | EdaSection::Pin => {
                        if let Some(pkg) = data.packages.last_mut() {
                            pkg.properties.push(prp);
                        }
                    }
                    EdaSection::Fgr => {}
                }
            }
            continue;
        }

        if line.starts_with("NET ") {
            let (body, attr_seg, _) = split_record_suffix(line);
            let name = body.strip_prefix("NET ").unwrap_or("").trim().to_string();
            let is_none = name.is_empty() || name.eq_ignore_ascii_case("$NONE$");
            let mut net_class = None;
            for (aname, aval) in attrs.decode_attrs(attr_seg) {
                if (aname == ".electrical_class" || aname == ".net_type" || aname == ".net_class")
                    && let Some(raw) = aval
                {
                    let resolved = attrs.resolve_text(raw).unwrap_or(raw).trim();
                    if !resolved.is_empty() && !resolved.eq_ignore_ascii_case("DEFAULT") {
                        net_class = Some(resolved.to_string());
                        break;
                    }
                }
            }
            let index = data.nets.len() as u32;
            data.nets.push(OdbEdaNet {
                index,
                name,
                is_none,
                net_class,
                properties: Vec::new(),
                subnets: Vec::new(),
                direct_fids: Vec::new(),
            });
            section = EdaSection::Net;
            continue;
        }

        if line.starts_with("SNT ") {
            if section == EdaSection::Net
                && let Some(net) = data.nets.last_mut()
                && let Some(kind) = parse_snt_record(line)
            {
                net.subnets.push(OdbEdaSubnet {
                    kind,
                    fids: Vec::new(),
                });
            }
            continue;
        }

        if line.starts_with("FID ") {
            if section == EdaSection::Net
                && let Some(net) = data.nets.last_mut()
                && let Some(fid) = parse_fid_record(line)
            {
                if let Some(snt) = net.subnets.last_mut() {
                    snt.fids.push(fid);
                } else {
                    net.direct_fids.push(fid);
                }
            }
            continue;
        }

        if line.starts_with("FGR ") || line == "FGR" {
            section = EdaSection::Fgr;
            continue;
        }

        if line.starts_with("PKG ") {
            if let Some(pkg) =
                parse_pkg_record(line, data.packages.len() as u32, data.units, &attrs)
            {
                data.packages.push(pkg);
                section = EdaSection::Pkg;
            }
            continue;
        }

        if line.starts_with("PIN ") {
            if matches!(section, EdaSection::Pkg | EdaSection::Pin)
                && let Some(pkg) = data.packages.last_mut()
                && let Some(pin) = parse_pin_record(line, data.units)
            {
                pkg.pins.push(pin);
                section = EdaSection::Pin;
            }
            continue;
        }

        // Outline records (`RC`, `CR`, `SQ`, `CT`...`CE`) attached to current `PKG` or `PIN`.
        if matches!(section, EdaSection::Pkg | EdaSection::Pin) {
            let outline = if line.starts_with("RC ") {
                parse_rc_outline(line, data.units)
            } else if line.starts_with("CR ") {
                parse_cr_outline(line, data.units)
            } else if line.starts_with("SQ ") {
                parse_sq_outline(line, data.units)
            } else if line == "CT" || line.starts_with("CT ") {
                let contours = parse_ct_contours(&mut lines, data.units);
                (!contours.is_empty()).then_some(OdbEdaOutline::Contour(contours))
            } else {
                None
            };

            if let Some(ol) = outline
                && let Some(pkg) = data.packages.last_mut()
            {
                match section {
                    EdaSection::Pin => {
                        if let Some(pin) = pkg.pins.last_mut() {
                            pin.outlines.push(ol);
                        }
                    }
                    EdaSection::Pkg => {
                        pkg.outlines.push(ol);
                    }
                    _ => {}
                }
            }
        }
    }

    data
}

pub(crate) fn try_parse_attr_table_line(line: &str, attrs: &mut FeatureAttrTables) -> bool {
    if let Some(rest) = line.strip_prefix('@') {
        let mut parts = rest.split_whitespace();
        if let (Some(idx_s), Some(name)) = (parts.next(), parts.next())
            && let Ok(idx) = idx_s.parse::<u32>()
        {
            attrs.names.insert(idx, name.to_string());
            return true;
        }
    } else if let Some(rest) = line.strip_prefix('&')
        && let Some((idx_s, text)) = rest.split_once(char::is_whitespace)
        && let Ok(idx) = idx_s.parse::<u32>()
    {
        attrs.texts.insert(idx, text.trim().to_string());
        return true;
    }
    false
}

fn parse_snt_record(line: &str) -> Option<OdbSubnetKind> {
    let (body, _, _) = split_record_suffix(line);
    let mut parts = body.split_whitespace();
    let _tag = parts.next()?; // "SNT"
    match parts.next()?.to_ascii_uppercase().as_str() {
        "TOP" => {
            let side = match parts.next()?.to_ascii_uppercase().as_str() {
                "B" => Side::Bottom,
                _ => Side::Top,
            };
            let comp_num: u32 = parts.next()?.parse().ok()?;
            let toep_num: u32 = parts.next()?.parse().ok()?;
            Some(OdbSubnetKind::Toeprint {
                side,
                comp_num,
                toep_num,
            })
        }
        "VIA" => Some(OdbSubnetKind::Via),
        "TRC" => Some(OdbSubnetKind::Trace),
        "PLN" => Some(OdbSubnetKind::Plane),
        _ => None,
    }
}

fn parse_fid_record(line: &str) -> Option<OdbFid> {
    let (body, _, _) = split_record_suffix(line);
    let mut parts = body.split_whitespace();
    let _tag = parts.next()?; // "FID"
    let fid_type = OdbFidType::parse(parts.next()?);
    let lyr_num: u32 = parts.next()?.parse().ok()?;
    let f_num: u32 = parts.next()?.parse().ok()?;
    Some(OdbFid {
        fid_type,
        lyr_num,
        f_num,
    })
}

fn parse_pkg_record(
    line: &str,
    index: u32,
    units: OdbUnits,
    attrs: &FeatureAttrTables,
) -> Option<OdbPackage> {
    let (body, attr_seg, _) = split_record_suffix(line);
    let mut parts = body.split_whitespace();
    let _tag = parts.next()?; // "PKG"
    let name = parts.next()?.to_string();
    let pitch_nm = parts
        .next()
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|v| v.is_finite())
        .map(|v| units.coord_to_nm(v))
        .unwrap_or(0);

    let bbox_nm = match (
        parts.next().and_then(|s| s.parse::<f64>().ok()),
        parts.next().and_then(|s| s.parse::<f64>().ok()),
        parts.next().and_then(|s| s.parse::<f64>().ok()),
        parts.next().and_then(|s| s.parse::<f64>().ok()),
    ) {
        (Some(xmin), Some(ymin), Some(xmax), Some(ymax))
            if xmin.is_finite() && ymin.is_finite() && xmax.is_finite() && ymax.is_finite() =>
        {
            let x0 = units.coord_to_nm(xmin.min(xmax));
            let y0 = units.coord_to_nm(ymin.min(ymax));
            let x1 = units.coord_to_nm(xmin.max(xmax));
            let y1 = units.coord_to_nm(ymin.max(ymax));
            Some(BBoxNm::new(PointNm::new(x0, y0), PointNm::new(x1, y1)))
        }
        _ => None,
    };

    let mut polarity_marker = None;
    let mut mount_type = None;
    for (aname, aval) in attrs.decode_attrs(attr_seg) {
        match aname {
            ".polarity_marker" => {
                if let Some(raw) = aval
                    && let Ok(v) = raw.parse::<u32>()
                {
                    polarity_marker = Some(v);
                }
            }
            ".comp_mount_type" => {
                if let Some(raw) = aval {
                    let resolved = attrs.resolve_text(raw).unwrap_or(raw);
                    mount_type = decode_odb_mount_type_option(resolved);
                }
            }
            _ => {}
        }
    }

    Some(OdbPackage {
        index,
        name,
        pitch_nm,
        bbox_nm,
        outlines: Vec::new(),
        properties: Vec::new(),
        pins: Vec::new(),
        polarity_marker,
        mount_type,
    })
}

fn parse_pin_record(line: &str, units: OdbUnits) -> Option<OdbPackagePin> {
    let (body, _, _) = split_record_suffix(line);
    let mut parts = body.split_whitespace();
    let _tag = parts.next()?; // "PIN"
    let name = parts.next()?.to_string();
    let pin_type = parts
        .next()
        .and_then(|s| s.chars().next())
        .map(|c| c.to_ascii_uppercase())
        .unwrap_or('S');
    let xc: f64 = parts.next()?.parse().ok()?;
    let yc: f64 = parts.next()?.parse().ok()?;
    if !xc.is_finite() || !yc.is_finite() {
        return None;
    }
    let _fhs = parts.next();
    let etype = parts
        .next()
        .and_then(|s| s.chars().next())
        .map(|c| c.to_ascii_uppercase())
        .unwrap_or('U');
    let mtype = parts
        .next()
        .and_then(|s| s.chars().next())
        .map(|c| c.to_ascii_uppercase())
        .unwrap_or('U');

    Some(OdbPackagePin {
        name,
        pin_type,
        center_nm: PointNm::new(units.coord_to_nm(xc), units.coord_to_nm(yc)),
        etype,
        mtype,
        outlines: Vec::new(),
    })
}

fn parse_rc_outline(line: &str, units: OdbUnits) -> Option<OdbEdaOutline> {
    let mut parts = line.split_whitespace();
    let _tag = parts.next()?; // "RC"
    let x: f64 = parts.next()?.parse().ok()?;
    let y: f64 = parts.next()?.parse().ok()?;
    let w: f64 = parts.next()?.parse().ok()?;
    let h: f64 = parts.next()?.parse().ok()?;
    if !(x.is_finite() && y.is_finite() && w.is_finite() && h.is_finite()) {
        return None;
    }
    Some(OdbEdaOutline::Rect {
        x_nm: units.coord_to_nm(x),
        y_nm: units.coord_to_nm(y),
        width_nm: units.coord_to_nm(w),
        height_nm: units.coord_to_nm(h),
    })
}

fn parse_cr_outline(line: &str, units: OdbUnits) -> Option<OdbEdaOutline> {
    let mut parts = line.split_whitespace();
    let _tag = parts.next()?; // "CR"
    let xc: f64 = parts.next()?.parse().ok()?;
    let yc: f64 = parts.next()?.parse().ok()?;
    let r: f64 = parts.next()?.parse().ok()?;
    if !(xc.is_finite() && yc.is_finite() && r.is_finite()) {
        return None;
    }
    Some(OdbEdaOutline::Circle {
        center_nm: PointNm::new(units.coord_to_nm(xc), units.coord_to_nm(yc)),
        radius_nm: units.coord_to_nm(r).abs(),
    })
}

fn parse_sq_outline(line: &str, units: OdbUnits) -> Option<OdbEdaOutline> {
    let mut parts = line.split_whitespace();
    let _tag = parts.next()?; // "SQ"
    let xc: f64 = parts.next()?.parse().ok()?;
    let yc: f64 = parts.next()?.parse().ok()?;
    let hs: f64 = parts.next()?.parse().ok()?;
    if !(xc.is_finite() && yc.is_finite() && hs.is_finite()) {
        return None;
    }
    Some(OdbEdaOutline::Square {
        center_nm: PointNm::new(units.coord_to_nm(xc), units.coord_to_nm(yc)),
        half_side_nm: units.coord_to_nm(hs).abs(),
    })
}

/// Parse `CT` ... `OB`/`OS`/`OC`/`OE` ... `CE` contour outlines.
fn parse_ct_contours<'a, I>(lines: &mut I, units: OdbUnits) -> Vec<OdbSurfaceContour>
where
    I: Iterator<Item = &'a str>,
{
    let mut out = Vec::new();
    let mut current_island: Option<bool> = None;
    let mut start_pt: Option<PointNm> = None;
    let mut cur_pt: Option<PointNm> = None;
    let mut segments: Vec<ContourSegment> = Vec::new();

    for line in lines.by_ref() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line == "CE" || line.starts_with("CE ") {
            if let Some(is_island) = current_island.take() {
                finish_ct_contour(is_island, start_pt, cur_pt, &mut segments, &mut out);
            }
            return out;
        }
        if line == "OE" || line.starts_with("OE ") {
            if let Some(is_island) = current_island.take() {
                finish_ct_contour(is_island, start_pt, cur_pt, &mut segments, &mut out);
            }
            start_pt = None;
            cur_pt = None;
            continue;
        }
        let mut parts = line.split_whitespace();
        match parts.next() {
            Some("OB") => {
                if let Some(prev_island) = current_island.take() {
                    finish_ct_contour(prev_island, start_pt, cur_pt, &mut segments, &mut out);
                }
                let (Some(xs), Some(ys)) = (parts.next(), parts.next()) else {
                    continue;
                };
                let (Ok(x), Ok(y)) = (xs.parse::<f64>(), ys.parse::<f64>()) else {
                    continue;
                };
                let is_island = !matches!(parts.next(), Some("H" | "h"));
                let p = PointNm::new(units.coord_to_nm(x), units.coord_to_nm(y));
                current_island = Some(is_island);
                start_pt = Some(p);
                cur_pt = Some(p);
                segments.clear();
            }
            Some("OS") => {
                let Some(prev) = cur_pt else {
                    continue;
                };
                let (Some(xs), Some(ys)) = (parts.next(), parts.next()) else {
                    continue;
                };
                let (Ok(x), Ok(y)) = (xs.parse::<f64>(), ys.parse::<f64>()) else {
                    continue;
                };
                let end = PointNm::new(units.coord_to_nm(x), units.coord_to_nm(y));
                if end != prev {
                    segments.push(ContourSegment::Line { start: prev, end });
                    cur_pt = Some(end);
                }
            }
            Some("OC") => {
                let Some(prev) = cur_pt else {
                    continue;
                };
                let (Some(xes), Some(yes), Some(xcs), Some(ycs), Some(cws)) = (
                    parts.next(),
                    parts.next(),
                    parts.next(),
                    parts.next(),
                    parts.next(),
                ) else {
                    continue;
                };
                let (Ok(xe), Ok(ye), Ok(xc), Ok(yc)) = (
                    xes.parse::<f64>(),
                    yes.parse::<f64>(),
                    xcs.parse::<f64>(),
                    ycs.parse::<f64>(),
                ) else {
                    continue;
                };
                let end = PointNm::new(units.coord_to_nm(xe), units.coord_to_nm(ye));
                let center = PointNm::new(units.coord_to_nm(xc), units.coord_to_nm(yc));
                let clockwise = cws.eq_ignore_ascii_case("Y");
                let full_circle = prev == end;
                segments.push(ContourSegment::Arc {
                    start: prev,
                    end,
                    center,
                    clockwise,
                    full_circle,
                });
                cur_pt = Some(end);
            }
            _ => {}
        }
    }

    if let Some(is_island) = current_island.take() {
        finish_ct_contour(is_island, start_pt, cur_pt, &mut segments, &mut out);
    }
    out
}

fn finish_ct_contour(
    is_island: bool,
    start_pt: Option<PointNm>,
    cur_pt: Option<PointNm>,
    segments: &mut Vec<ContourSegment>,
    out: &mut Vec<OdbSurfaceContour>,
) {
    if let (Some(start), Some(cur)) = (start_pt, cur_pt)
        && cur != start
        && !segments.is_empty()
    {
        segments.push(ContourSegment::Line {
            start: cur,
            end: start,
        });
    }
    if !segments.is_empty() {
        out.push(OdbSurfaceContour {
            is_island,
            contour: Contour {
                segments: std::mem::take(segments),
            },
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::odb::components::parse_components_file;

    #[test]
    fn parses_eda_data_nets_snts_fids_pkgs_pins_and_outlines() {
        let eda_text = "\
HDR KiCad EDA 8.0
UNITS=MM
LYR top bot drill
#@0 .electrical_class
#@1 .comp_mount_type
#&0 HIGH_SPEED
NET $NONE$
SNT TOP T 0 1
FID C 0 10
NET VCC ;0=0;ID=101
SNT TOP T 0 0
FID C 0 5
SNT VIA
FID H 2 0
SNT TRC
FID C 0 6
SNT PLN S C 0
FID C 1 2
FGR TEXT
FID C 0 99
PKG R_0603 1.6 -1.0 -0.5 1.0 0.5 ;1=1
RC -1.0 -0.5 2.0 1.0
PIN 1 S -0.8 0.0 0 E S
SQ -0.8 0.0 0.2
PIN 2 S 0.8 0.0 0 E S
CR 0.8 0.0 0.2
PKG CUSTOM 0.0 -1.0 -1.0 1.0 1.0
CT
OB -1.0 -1.0 I
OS 1.0 -1.0
OS 1.0 1.0
OS -1.0 1.0
OS -1.0 -1.0
OE
CE
";
        let eda = parse_eda_data(eda_text, OdbUnits::Inch);
        assert_eq!(eda.header.as_deref(), Some("KiCad EDA 8.0"));
        assert_eq!(eda.units, OdbUnits::Mm);
        assert_eq!(eda.layers, vec!["top", "bot", "drill"]);
        assert_eq!(eda.nets.len(), 2);
        assert!(eda.nets[0].is_none);
        assert_eq!(eda.nets[1].name, "VCC");
        assert_eq!(eda.nets[1].net_class.as_deref(), Some("HIGH_SPEED"));
        assert_eq!(eda.nets[1].subnets.len(), 4);
        assert_eq!(eda.packages.len(), 2);
        assert_eq!(eda.packages[0].name, "R_0603");
        assert_eq!(eda.packages[0].mount_type, Some(MountType::Smd));
        assert_eq!(eda.packages[0].pins.len(), 2);
        assert!(matches!(
            eda.packages[0].outlines[0],
            OdbEdaOutline::Rect {
                width_nm: 2_000_000,
                height_nm: 1_000_000,
                ..
            }
        ));
        assert!(matches!(
            eda.packages[1].outlines[0],
            OdbEdaOutline::Contour(ref cs) if cs.len() == 1 && cs[0].contour.segments.len() == 4
        ));

        let comp_text = "\
UNITS=MM
CMP 0 10.0 20.0 0.0 N R1 RES_10K
TOP 0 9.2 20.0 0.0 N 1 0 1
TOP 1 10.8 20.0 0.0 N 0 0 2
";
        let top_comps = parse_components_file(comp_text, Side::Top, OdbUnits::Mm);
        let idx = eda.build_feature_net_index(Some(&top_comps), None);

        // FGR FID 99 must not be bound to any net
        assert!(!idx["top"].contains_key(&99));

        let b5 = &idx["top"][&5];
        assert_eq!(b5.net_name, "VCC");
        assert!(!b5.is_none);
        assert_eq!(
            b5.pin_ref.as_ref(),
            Some(&("R1".to_string(), Some("1".to_string())))
        );

        let b6 = &idx["top"][&6];
        assert_eq!(b6.net_name, "VCC");
        assert_eq!(b6.pin_ref, None);

        let b_drill = &idx["drill"][&0];
        assert_eq!(b_drill.net_name, "VCC");
    }
}
