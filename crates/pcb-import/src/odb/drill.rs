//! ODB++ `DRILL` and `ROUT` layer parser (`steps/<step>/layers/<layer>/tools` + `features`).
//!
//! Lowers `P` records to [`PrimitiveKind::DrillHit`] and `L`/`A` records to
//! [`PrimitiveKind::DrillSlot`], resolving plating from `.rout_plated`, `.drill`,
//! `hole<d>x<p>` symbols, and the `tools` file, and detecting mixed PTH/NPTH layers
//! for clean splitting.

use std::collections::{BTreeSet, HashMap};

use pcb_geom::compute_layer_bbox;
use pcb_ir::{
    AperFunction, ContourSegment, DrillLayerKind, FeatureKind, FeatureMeta, FilePolarity, Layer,
    LayerId, LayerRole, LayerSpan, MetaId, MetaTable, NetRef, ParseWarning, PinRef, PointNm,
    Polarity, Primitive, PrimitiveKind, SymbolInterner, WarningCategory, WarningSeverity,
};
use smallvec::SmallVec;

use crate::lines::normalized_lines;

use super::eda::OdbFeatureNetBinding;
use super::features::{
    FeatureAttrTables, SymbolTableEntry, parse_symbol_table_line, split_record_suffix,
};
use super::matrix::OdbUnits;
use super::structured::parse_structured;
use super::symbols::{OdbHolePlating, ResolvedStandardSymbol, parse_standard_symbol};

/// Tolerance (`2 µm`) when matching a drill symbol diameter against `tools` entries
/// when `dcode == 0`.
const TOOL_DIAMETER_MATCH_TOL_NM: i64 = 2_000;

/// Plating type of a tool entry in an ODB++ `tools` file (`TYPE=PLATED|NON_PLATED|VIA`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OdbDrillToolType {
    Plated,
    NonPlated,
    Via,
}

impl OdbDrillToolType {
    fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_uppercase().as_str() {
            "PLATED" => Some(Self::Plated),
            "NON_PLATED" | "NON-PLATED" | "NONPLATED" => Some(Self::NonPlated),
            "VIA" => Some(Self::Via),
            _ => None,
        }
    }

    #[inline]
    pub const fn is_plated(self) -> bool {
        matches!(self, Self::Plated | Self::Via)
    }
}

/// A single `TOOLS { ... }` entry in `steps/<step>/layers/<layer>/tools`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OdbDrillTool {
    pub num: u32,
    pub tool_type: OdbDrillToolType,
    pub type2: Option<String>,
    pub finish_size_nm: Option<i64>,
    pub drill_size_nm: Option<i64>,
    pub min_tol_nm: Option<i64>,
    pub max_tol_nm: Option<i64>,
    pub bit: Option<String>,
}

impl OdbDrillTool {
    /// Preferred diameter in nm (`FINISH_SIZE` when positive, else `DRILL_SIZE`).
    #[inline]
    pub fn effective_diameter_nm(&self) -> Option<i64> {
        self.finish_size_nm.or(self.drill_size_nm)
    }
}

/// Parsed `steps/<step>/layers/<layer>/tools` table.
#[derive(Debug, Clone, Default)]
pub struct OdbToolsTable {
    pub units: OdbUnits,
    pub tools: Vec<OdbDrillTool>,
}

impl OdbToolsTable {
    /// Look up a tool by its `NUM`.
    pub fn by_num(&self, num: u32) -> Option<&OdbDrillTool> {
        self.tools.iter().find(|t| t.num == num)
    }

    /// Look up a tool whose `FINISH_SIZE` or `DRILL_SIZE` matches `diameter_nm` within tolerance.
    pub fn by_diameter_nm(&self, diameter_nm: i64) -> Option<&OdbDrillTool> {
        if diameter_nm <= 0 {
            return None;
        }
        self.tools.iter().find(|t| {
            t.finish_size_nm
                .is_some_and(|d| (d - diameter_nm).abs() <= TOOL_DIAMETER_MATCH_TOL_NM)
                || t.drill_size_nm
                    .is_some_and(|d| (d - diameter_nm).abs() <= TOOL_DIAMETER_MATCH_TOL_NM)
        })
    }
}

/// Parse an ODB++ `steps/<step>/layers/<layer>/tools` file.
pub fn parse_drill_tools(text: &str, default_units: OdbUnits) -> OdbToolsTable {
    let doc = parse_structured(text);
    let units = doc
        .get_non_empty("UNITS")
        .and_then(OdbUnits::parse)
        .unwrap_or(default_units);
    let sym_scale = units.nm_per_symbol();

    let mut tools = Vec::new();
    for (idx, sec) in doc.sections_named("TOOLS").enumerate() {
        let num = sec
            .get_non_empty("NUM")
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or((idx + 1) as u32);
        let tool_type = sec
            .get_non_empty("TYPE")
            .and_then(OdbDrillToolType::parse)
            .unwrap_or(OdbDrillToolType::Plated);
        let parse_pos_size = |key: &str| -> Option<i64> {
            let v: f64 = sec.get_non_empty(key)?.parse().ok()?;
            (v.is_finite() && v > 0.0).then(|| (v * sym_scale).round() as i64)
        };
        let parse_tol = |key: &str| -> Option<i64> {
            let v: f64 = sec.get_non_empty(key)?.parse().ok()?;
            (v.is_finite() && v >= 0.0).then(|| (v * sym_scale).round() as i64)
        };

        tools.push(OdbDrillTool {
            num,
            tool_type,
            type2: sec.get_non_empty("TYPE2").map(ToOwned::to_owned),
            finish_size_nm: parse_pos_size("FINISH_SIZE"),
            drill_size_nm: parse_pos_size("DRILL_SIZE"),
            min_tol_nm: parse_tol("MIN_TOL"),
            max_tol_nm: parse_tol("MAX_TOL"),
            bit: sec.get_non_empty("BIT").map(ToOwned::to_owned),
        });
    }

    OdbToolsTable { units, tools }
}

/// Output of parsing an ODB++ `DRILL` or `ROUT` layer.
#[derive(Debug, Clone)]
pub struct OdbDrillOutput {
    pub layer: Layer,
    pub warnings: Vec<ParseWarning>,
    pub units: OdbUnits,
    pub hit_count: usize,
    pub slot_count: usize,
    pub has_plated: bool,
    pub has_non_plated: bool,
    pub unresolved_symbols: Vec<String>,
}

/// Parse an ODB++ `DRILL` or `ROUT` layer's `features` file (optionally enriched with `tools`).
#[allow(clippy::too_many_arguments)]
pub fn parse_drill_layer(
    features_text: &str,
    tools: Option<&OdbToolsTable>,
    layer_id: LayerId,
    name: String,
    source_filename: String,
    role: LayerRole,
    default_units: OdbUnits,
    interner: &mut SymbolInterner,
    meta_table: &mut MetaTable,
) -> OdbDrillOutput {
    parse_drill_layer_with_nets(
        features_text,
        tools,
        layer_id,
        name,
        source_filename,
        role,
        default_units,
        None,
        interner,
        meta_table,
    )
}

/// Parse an ODB++ `DRILL` or `ROUT` layer with optional per-feature (`f_num`) net/pin bindings.
#[allow(clippy::too_many_arguments)]
pub fn parse_drill_layer_with_nets(
    features_text: &str,
    tools: Option<&OdbToolsTable>,
    layer_id: LayerId,
    name: String,
    source_filename: String,
    role: LayerRole,
    default_units: OdbUnits,
    feature_nets: Option<&HashMap<u32, OdbFeatureNetBinding>>,
    interner: &mut SymbolInterner,
    meta_table: &mut MetaTable,
) -> OdbDrillOutput {
    let (default_plated, span, drill_kind) = match role {
        LayerRole::Drill {
            plated, span, kind, ..
        } => (plated, span, kind),
        _ => (true, LayerSpan::ThroughHole, DrillLayerKind::Drill),
    };
    let is_rout = matches!(drill_kind, DrillLayerKind::Rout);
    let is_backdrill = matches!(span, LayerSpan::Backdrill { .. });

    let mut layer = Layer::new(layer_id, name, source_filename.clone(), role);
    layer.file_polarity = FilePolarity::Positive;

    let mut units = default_units;
    let mut sym_table: HashMap<u32, SymbolTableEntry> = HashMap::new();
    let mut resolved_syms: HashMap<u32, Option<ResolvedStandardSymbol>> = HashMap::new();
    let mut attr_tables = FeatureAttrTables::default();
    let mut warnings = Vec::new();
    let mut unresolved_symbols: BTreeSet<String> = BTreeSet::new();
    let mut draw_order = 0u32;
    let mut feature_index = 0u32;
    let mut hit_count = 0usize;
    let mut slot_count = 0usize;
    let mut has_plated = false;
    let mut has_non_plated = false;

    for (idx, raw_line) in normalized_lines(features_text).enumerate() {
        let line_no = idx + 1;
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(u_val) = line
            .strip_prefix("UNITS=")
            .or_else(|| line.strip_prefix("units="))
        {
            if let Some(parsed) = OdbUnits::parse(u_val) {
                units = parsed;
            }
            continue;
        }
        if line.starts_with("ID=") || line.starts_with("F ") {
            continue;
        }
        if line.starts_with('$') {
            if let Some(entry) = parse_symbol_table_line(line) {
                sym_table.insert(entry.index, entry);
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix('@') {
            if let Some((idx_s, name_s)) = rest.split_once(char::is_whitespace)
                && let Ok(i) = idx_s.trim().parse::<u32>()
            {
                attr_tables.names.insert(i, name_s.trim().to_string());
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix('&') {
            if let Some((idx_s, val_s)) = rest.split_once(char::is_whitespace)
                && let Ok(i) = idx_s.trim().parse::<u32>()
            {
                attr_tables.texts.insert(i, val_s.trim().to_string());
            }
            continue;
        }

        let first_byte = line.as_bytes()[0];
        let is_record = line.len() == 1 || line.as_bytes()[1].is_ascii_whitespace();
        if !is_record || !matches!(first_byte, b'L' | b'P' | b'A' | b'S' | b'T' | b'B') {
            continue;
        }
        let f_num = feature_index;
        feature_index += 1;
        let net_binding = feature_nets.and_then(|m| m.get(&f_num));

        match first_byte {
            b'P' => {
                let (body, attr_str, _) = split_record_suffix(line);
                let toks: Vec<&str> = body.split_whitespace().collect();
                if toks.len() < 7 {
                    continue;
                }
                let (Ok(x), Ok(y)) = (toks[1].parse::<f64>(), toks[2].parse::<f64>()) else {
                    continue;
                };
                let (sym_idx, dcode_idx) = if toks[3] == "-1" {
                    if toks.len() < 9 {
                        continue;
                    }
                    let Ok(s) = toks[4].parse::<u32>() else {
                        continue;
                    };
                    (s, 7usize)
                } else {
                    let Ok(s) = toks[3].parse::<u32>() else {
                        continue;
                    };
                    (s, 5usize)
                };
                let dcode: i32 = toks
                    .get(dcode_idx)
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(0);

                let sym = resolve_drill_sym(
                    sym_idx,
                    units,
                    &sym_table,
                    &mut resolved_syms,
                    &mut unresolved_symbols,
                    interner,
                )
                .cloned();
                if sym.as_ref().is_some_and(|s| s.is_null) {
                    continue;
                }

                let raw_dia = sym
                    .as_ref()
                    .map(|s| {
                        s.hole_info
                            .map(|h| h.diameter_nm)
                            .unwrap_or(s.stroke_width_nm)
                    })
                    .unwrap_or(0);
                let tool = lookup_tool(tools, dcode, raw_dia);
                let finished_diameter_nm = if raw_dia > 0 {
                    raw_dia
                } else {
                    tool.and_then(OdbDrillTool::effective_diameter_nm)
                        .unwrap_or(0)
                };
                if finished_diameter_nm <= 0 {
                    push_warn(
                        &mut warnings,
                        &source_filename,
                        Some(line_no as u32),
                        WarningSeverity::Warning,
                        "Skipped drill hit with zero/unknown diameter",
                    );
                    continue;
                }

                let (plated, is_via) = resolve_plating(
                    is_rout,
                    is_backdrill,
                    default_plated,
                    attr_str,
                    &attr_tables,
                    sym.as_ref(),
                    tool,
                );
                if plated {
                    has_plated = true;
                } else {
                    has_non_plated = true;
                }

                let tool_number = if dcode > 0 {
                    Some(dcode as u32)
                } else {
                    tool.map(|t| t.num)
                };
                let drill_tol = sym
                    .as_ref()
                    .and_then(|s| s.hole_info)
                    .and_then(|h| Some((h.tol_pos_nm?, h.tol_neg_nm?)))
                    .or_else(|| tool.and_then(|t| Some((t.max_tol_nm?, t.min_tol_nm?))));

                let meta_id = build_drill_meta(
                    FeatureKind::Drill,
                    plated,
                    is_via,
                    is_backdrill,
                    drill_tol,
                    net_binding,
                    interner,
                    meta_table,
                );
                layer.primitives.push(Primitive {
                    polarity: Polarity::Dark,
                    draw_order,
                    meta_id,
                    kind: PrimitiveKind::DrillHit {
                        center: PointNm::new(units.coord_to_nm(x), units.coord_to_nm(y)),
                        finished_diameter_nm,
                        plated,
                        span,
                        is_backdrill,
                        tool_number,
                    },
                });
                draw_order += 1;
                hit_count += 1;
            }
            b'L' => {
                let (body, attr_str, _) = split_record_suffix(line);
                let toks: Vec<&str> = body.split_whitespace().collect();
                if toks.len() < 8 {
                    continue;
                }
                let (Ok(xs), Ok(ys), Ok(xe), Ok(ye), Ok(sym_idx)) = (
                    toks[1].parse::<f64>(),
                    toks[2].parse::<f64>(),
                    toks[3].parse::<f64>(),
                    toks[4].parse::<f64>(),
                    toks[5].parse::<u32>(),
                ) else {
                    continue;
                };
                let dcode: i32 = toks[7].parse().unwrap_or(0);
                let sym = resolve_drill_sym(
                    sym_idx,
                    units,
                    &sym_table,
                    &mut resolved_syms,
                    &mut unresolved_symbols,
                    interner,
                )
                .cloned();
                if sym.as_ref().is_some_and(|s| s.is_null) {
                    continue;
                }

                let raw_w = sym.as_ref().map(|s| s.stroke_width_nm).unwrap_or(0);
                let tool = lookup_tool(tools, dcode, raw_w);
                let width_nm = if raw_w > 0 {
                    raw_w
                } else {
                    tool.and_then(OdbDrillTool::effective_diameter_nm)
                        .unwrap_or(0)
                };
                let (plated, is_via) = resolve_plating(
                    is_rout,
                    is_backdrill,
                    default_plated,
                    attr_str,
                    &attr_tables,
                    sym.as_ref(),
                    tool,
                );
                if plated {
                    has_plated = true;
                } else {
                    has_non_plated = true;
                }

                let tool_number = if dcode > 0 {
                    Some(dcode as u32)
                } else {
                    tool.map(|t| t.num)
                };
                let start = PointNm::new(units.coord_to_nm(xs), units.coord_to_nm(ys));
                let end = PointNm::new(units.coord_to_nm(xe), units.coord_to_nm(ye));
                let meta_id = build_drill_meta(
                    FeatureKind::Slot,
                    plated,
                    is_via,
                    is_backdrill,
                    None,
                    net_binding,
                    interner,
                    meta_table,
                );
                layer.primitives.push(Primitive {
                    polarity: Polarity::Dark,
                    draw_order,
                    meta_id,
                    kind: PrimitiveKind::DrillSlot {
                        path: vec![ContourSegment::Line { start, end }],
                        width_nm,
                        plated,
                        span,
                        tool_number,
                    },
                });
                draw_order += 1;
                slot_count += 1;
            }
            b'A' => {
                let (body, attr_str, _) = split_record_suffix(line);
                let toks: Vec<&str> = body.split_whitespace().collect();
                if toks.len() < 11 {
                    continue;
                }
                let (Ok(xs), Ok(ys), Ok(xe), Ok(ye), Ok(xc), Ok(yc), Ok(sym_idx)) = (
                    toks[1].parse::<f64>(),
                    toks[2].parse::<f64>(),
                    toks[3].parse::<f64>(),
                    toks[4].parse::<f64>(),
                    toks[5].parse::<f64>(),
                    toks[6].parse::<f64>(),
                    toks[7].parse::<u32>(),
                ) else {
                    continue;
                };
                let dcode: i32 = toks[9].parse().unwrap_or(0);
                let clockwise = toks[10].eq_ignore_ascii_case("Y");
                let sym = resolve_drill_sym(
                    sym_idx,
                    units,
                    &sym_table,
                    &mut resolved_syms,
                    &mut unresolved_symbols,
                    interner,
                )
                .cloned();
                if sym.as_ref().is_some_and(|s| s.is_null) {
                    continue;
                }

                let raw_w = sym.as_ref().map(|s| s.stroke_width_nm).unwrap_or(0);
                let tool = lookup_tool(tools, dcode, raw_w);
                let width_nm = if raw_w > 0 {
                    raw_w
                } else {
                    tool.and_then(OdbDrillTool::effective_diameter_nm)
                        .unwrap_or(0)
                };
                let (plated, is_via) = resolve_plating(
                    is_rout,
                    is_backdrill,
                    default_plated,
                    attr_str,
                    &attr_tables,
                    sym.as_ref(),
                    tool,
                );
                if plated {
                    has_plated = true;
                } else {
                    has_non_plated = true;
                }

                let tool_number = if dcode > 0 {
                    Some(dcode as u32)
                } else {
                    tool.map(|t| t.num)
                };
                let start = PointNm::new(units.coord_to_nm(xs), units.coord_to_nm(ys));
                let end = PointNm::new(units.coord_to_nm(xe), units.coord_to_nm(ye));
                let center = PointNm::new(units.coord_to_nm(xc), units.coord_to_nm(yc));
                let full_circle = start == end;
                let meta_id = build_drill_meta(
                    FeatureKind::Slot,
                    plated,
                    is_via,
                    is_backdrill,
                    None,
                    net_binding,
                    interner,
                    meta_table,
                );
                layer.primitives.push(Primitive {
                    polarity: Polarity::Dark,
                    draw_order,
                    meta_id,
                    kind: PrimitiveKind::DrillSlot {
                        path: vec![ContourSegment::Arc {
                            start,
                            end,
                            center,
                            clockwise,
                            full_circle,
                        }],
                        width_nm,
                        plated,
                        span,
                        tool_number,
                    },
                });
                draw_order += 1;
                slot_count += 1;
            }
            _ => {}
        }
    }

    // Refine LayerRole::Drill plating & mixed_plating from observed features.
    if let LayerRole::Drill {
        ref mut plated,
        ref mut mixed_plating,
        ..
    } = layer.role
    {
        if has_plated && has_non_plated {
            *mixed_plating = true;
            *plated = true;
        } else if has_plated {
            *mixed_plating = false;
            *plated = true;
        } else if has_non_plated {
            *mixed_plating = false;
            *plated = false;
        }
    }

    layer.bbox = compute_layer_bbox(&layer);

    OdbDrillOutput {
        layer,
        warnings,
        units,
        hit_count,
        slot_count,
        has_plated,
        has_non_plated,
        unresolved_symbols: unresolved_symbols.into_iter().collect(),
    }
}

/// Split a mixed PTH/NPTH drill layer into two separate layers (`<name> (PTH)` and
/// `<name> (NPTH)`). Returns `[layer]` unchanged if it is not mixed.
pub fn split_mixed_drill_layer(layer: Layer, next_layer_id: LayerId) -> Vec<Layer> {
    let LayerRole::Drill {
        mixed_plating: true,
        span,
        kind,
        ..
    } = layer.role
    else {
        return vec![layer];
    };

    let mut pth = Layer::new(
        layer.id,
        format!("{} (PTH)", layer.name),
        layer.source_filename.clone(),
        LayerRole::Drill {
            plated: true,
            mixed_plating: false,
            span,
            kind,
        },
    );
    let mut npth = Layer::new(
        next_layer_id,
        format!("{} (NPTH)", layer.name),
        layer.source_filename.clone(),
        LayerRole::Drill {
            plated: false,
            mixed_plating: false,
            span,
            kind,
        },
    );

    for prim in layer.primitives {
        let is_plated = match &prim.kind {
            PrimitiveKind::DrillHit { plated, .. } | PrimitiveKind::DrillSlot { plated, .. } => {
                *plated
            }
            _ => true,
        };
        if is_plated {
            pth.primitives.push(prim);
        } else {
            npth.primitives.push(prim);
        }
    }

    pth.bbox = compute_layer_bbox(&pth);
    npth.bbox = compute_layer_bbox(&npth);

    let mut out = Vec::with_capacity(2);
    if !pth.primitives.is_empty() {
        out.push(pth);
    }
    if !npth.primitives.is_empty() {
        out.push(npth);
    }
    out
}

fn lookup_tool(
    tools: Option<&OdbToolsTable>,
    dcode: i32,
    diameter_nm: i64,
) -> Option<&OdbDrillTool> {
    let table = tools?;
    if dcode > 0
        && let Some(t) = table.by_num(dcode as u32)
    {
        return Some(t);
    }
    table.by_diameter_nm(diameter_nm)
}

/// Resolve `(plated, is_via)` following ODB++ Appendix B precedence.
fn resolve_plating(
    is_rout: bool,
    is_backdrill: bool,
    default_plated: bool,
    attr_str: &str,
    attr_tables: &FeatureAttrTables,
    sym: Option<&ResolvedStandardSymbol>,
    tool: Option<&OdbDrillTool>,
) -> (bool, bool) {
    if is_backdrill {
        return (false, false);
    }

    let mut rout_plated_attr: Option<bool> = None;
    let mut drill_attr: Option<(bool, bool)> = None;

    for (name, val) in attr_tables.decode_attrs(attr_str) {
        if name == ".rout_plated" {
            // Boolean attribute: presence means true unless explicitly false/0/no.
            let flag = !matches!(
                val.map(|v| v.to_ascii_lowercase()).as_deref(),
                Some("0" | "no" | "false" | "n")
            );
            rout_plated_attr = Some(flag);
        } else if name == ".drill" {
            // Option: 0=plated, 1=non_plated, 2=via (also tolerate string values)
            match val.map(|v| v.to_ascii_lowercase()).as_deref() {
                Some("0" | "plated") => drill_attr = Some((true, false)),
                Some("1" | "non_plated" | "non-plated") => drill_attr = Some((false, false)),
                Some("2" | "via") => drill_attr = Some((true, true)),
                _ => {}
            }
        }
    }

    // 1. On rout layers, `.rout_plated` takes precedence over `.drill`.
    if is_rout && let Some(rp) = rout_plated_attr {
        return (rp, false);
    }
    // 2. Per-feature `.drill` attribute.
    if let Some(da) = drill_attr {
        return da;
    }
    // 3. Explicit `hole<d>x<p>` standard symbol plating.
    if let Some(plating) = sym.and_then(|s| s.hole_info).and_then(|h| h.plating) {
        return match plating {
            OdbHolePlating::Plated => (true, false),
            OdbHolePlating::NonPlated => (false, false),
            OdbHolePlating::Via => (true, true),
        };
    }
    // 4. `tools` table `TYPE=PLATED|NON_PLATED|VIA`.
    if let Some(t) = tool {
        return (
            t.tool_type.is_plated(),
            matches!(t.tool_type, OdbDrillToolType::Via),
        );
    }
    // 5. Matrix layer default.
    (default_plated, false)
}

fn resolve_drill_sym<'a>(
    sym_idx: u32,
    file_units: OdbUnits,
    sym_table: &HashMap<u32, SymbolTableEntry>,
    resolved: &'a mut HashMap<u32, Option<ResolvedStandardSymbol>>,
    unresolved: &mut BTreeSet<String>,
    interner: &mut SymbolInterner,
) -> Option<&'a ResolvedStandardSymbol> {
    resolved
        .entry(sym_idx)
        .or_insert_with(|| {
            sym_table.get(&sym_idx).and_then(|entry| {
                let eff_units = entry.unit_override.unwrap_or(file_units);
                let sym = parse_standard_symbol(&entry.name, eff_units, interner);
                if sym.is_none() {
                    unresolved.insert(entry.name.clone());
                }
                sym
            })
        })
        .as_ref()
}

#[allow(clippy::too_many_arguments)]
fn build_drill_meta(
    kind: FeatureKind,
    plated: bool,
    is_via: bool,
    is_backdrill: bool,
    drill_tolerance: Option<(i64, i64)>,
    net_binding: Option<&OdbFeatureNetBinding>,
    interner: &mut SymbolInterner,
    meta_table: &mut MetaTable,
) -> MetaId {
    let aper_function = if is_backdrill {
        Some(AperFunction::Backdrill)
    } else if is_via {
        Some(AperFunction::ViaDrill)
    } else if plated {
        Some(AperFunction::ComponentDrill)
    } else {
        Some(AperFunction::MechanicalDrill)
    };
    let (nets, component_ref, pin_ref) = match net_binding {
        Some(binding) => {
            let nets = if binding.is_none {
                NetRef::Unconnected
            } else {
                let mut syms = SmallVec::new();
                syms.push(interner.intern(&binding.net_name));
                NetRef::Nets(syms)
            };
            let (comp_ref, p_ref) = match &binding.pin_ref {
                Some((refdes, pin_opt)) => {
                    let comp_sym = interner.intern(refdes);
                    let pin_sym = pin_opt.as_deref().map(|p| interner.intern(p));
                    (
                        Some(comp_sym),
                        Some(PinRef {
                            component: comp_sym,
                            pin: pin_sym,
                            function: None,
                        }),
                    )
                }
                None => (None, None),
            };
            (nets, comp_ref, p_ref)
        }
        None => (NetRef::Unassigned, None, None),
    };
    meta_table.insert(FeatureMeta {
        kind: Some(kind),
        aper_function,
        drill_tolerance,
        nets,
        component_ref,
        pin_ref,
        ..FeatureMeta::default()
    })
}

fn push_warn(
    warnings: &mut Vec<ParseWarning>,
    file: &str,
    line: Option<u32>,
    severity: WarningSeverity,
    message: impl Into<String>,
) {
    warnings.push(ParseWarning {
        file: file.to_string(),
        line,
        severity,
        category: WarningCategory::Syntax,
        message: message.into(),
        location_nm: None,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_tools_and_splits_mixed_pth_npth_drills_and_slots() {
        let tools_text = "\
UNITS=MM
TOOLS {
    NUM=1
    TYPE=VIA
    FINISH_SIZE=300
    DRILL_SIZE=350
}
TOOLS {
    NUM=2
    TYPE=NON_PLATED
    FINISH_SIZE=3200
    DRILL_SIZE=3200
}
";
        let tools = parse_drill_tools(tools_text, OdbUnits::Inch);
        assert_eq!(tools.units, OdbUnits::Mm);
        assert_eq!(tools.tools.len(), 2);
        assert_eq!(tools.by_num(1).unwrap().finish_size_nm, Some(300_000));
        assert_eq!(
            tools.by_num(2).unwrap().tool_type,
            OdbDrillToolType::NonPlated
        );

        let features_text = "\
UNITS=MM
$0 r300
$1 r3200
$2 r1000
@0 .drill
# Features
P 10 10 0 P 1 0;0=2
P 20 20 1 P 0 0;0=1
L 30 10 35 10 2 P 0;0=0
A 40 10 40 20 40 15 2 P 0 N;0=1
";
        let mut interner = SymbolInterner::new();
        let mut meta = MetaTable::new();
        let out = parse_drill_layer(
            features_text,
            Some(&tools),
            LayerId(5),
            "drill".into(),
            "steps/pcb/layers/drill/features".into(),
            LayerRole::Drill {
                plated: true,
                mixed_plating: false,
                span: LayerSpan::ThroughHole,
                kind: DrillLayerKind::Drill,
            },
            OdbUnits::Inch,
            &mut interner,
            &mut meta,
        );

        assert_eq!(out.hit_count, 2);
        assert_eq!(out.slot_count, 2);
        assert!(out.has_plated);
        assert!(out.has_non_plated);
        assert!(matches!(
            out.layer.role,
            LayerRole::Drill {
                mixed_plating: true,
                ..
            }
        ));

        let split = split_mixed_drill_layer(out.layer, LayerId(6));
        assert_eq!(split.len(), 2);
        assert_eq!(split[0].name, "drill (PTH)");
        assert_eq!(split[0].primitives.len(), 2);
        assert_eq!(split[1].name, "drill (NPTH)");
        assert_eq!(split[1].primitives.len(), 2);
    }
}
