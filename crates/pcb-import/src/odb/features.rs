//! ODB++ graphic `features` file parser (`steps/<step>/layers/<layer>/features`).
//!
//! Parses `UNITS=`, `$n` symbol table (with per-symbol `I`/`M` overrides), `@n`/`&n`
//! attribute lookup tables, and `L`, `P` (including `-1 <sym> <resize>` and `orient_def`
//! 0–9), `A`, and `S` (`OB`/`OS`/`OC`/`OE`/`SE`) records into [`pcb_ir::Layer`].
//!
//! Also exposes shared low-level surface and feature-table parsers reused by
//! `odb::profile` and `odb::drill`.

use std::collections::{BTreeSet, HashMap};

use pcb_geom::{
    RENDER_ARC_TOL_NM, boolean_diff_polygons, boolean_union_polygons, compute_layer_bbox,
    linearize_contour, polygon_bbox, ring_signed_area2_i128,
};
use pcb_ir::{
    AperFunction, ApertureDef, ApertureId, ApertureShape, ApertureTransform, BBoxNm, BlockId,
    CapStyle, Contour, ContourSegment, FeatureKind, FeatureMeta, FilePolarity, Layer, LayerId,
    LayerRole, MacroGeometry, MetaId, MetaTable, MirrorMode, NetRef, ParseWarning, PinRef, PointNm,
    Polarity, PolygonNm, Primitive, PrimitiveKind, SymbolInterner, WarningCategory,
    WarningSeverity,
};
use smallvec::SmallVec;

use crate::lines::normalized_lines;

use super::eda::OdbFeatureNetBinding;
use super::matrix::OdbUnits;
use super::symbols::{ResolvedStandardSymbol, parse_standard_symbol, resize_aperture_shape};
use super::text::{
    OdbFontCache, TextExpandContext, lower_barcode_record, lower_text_record, parse_barcode_record,
    parse_text_record,
};
use super::user_symbols::{UserSymbolResolver, block_stroke_width_nm};
use super::vfs::OdbVfs;

/// Scale-one constant matching `pcb_ir::transform::SCALE_ONE_PPM`.
const SCALE_ONE_PPM: u32 = 1_000_000;
const FULL_CIRCLE_UDEG: i64 = 360_000_000;

/// Entry in a `features` file's `$n <name> [I|M]` symbol table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SymbolTableEntry {
    pub index: u32,
    pub name: String,
    /// Explicit per-symbol unit override (`I` = Inch, `M` = Mm), if present on the `$n` line.
    pub unit_override: Option<OdbUnits>,
}

/// Lookup tables for `@n` attribute names and `&n` attribute text strings.
#[derive(Debug, Clone, Default)]
pub struct FeatureAttrTables {
    pub names: HashMap<u32, String>,
    pub texts: HashMap<u32, String>,
}

impl FeatureAttrTables {
    /// Parse a feature's `;attr1,attr2=val;ID=...` suffix into `(name, Option<raw_val>)` pairs.
    pub fn decode_attrs<'a>(&'a self, attr_str: &'a str) -> Vec<(&'a str, Option<&'a str>)> {
        let mut out = Vec::new();
        let trimmed = attr_str.trim();
        if trimmed.is_empty() {
            return out;
        }
        for item in trimmed.split(',') {
            let item = item.trim();
            if item.is_empty() {
                continue;
            }
            if let Some((k_str, v_str)) = item.split_once('=') {
                if let Ok(idx) = k_str.trim().parse::<u32>()
                    && let Some(name) = self.names.get(&idx)
                {
                    out.push((name.as_str(), Some(v_str.trim())));
                }
            } else if let Ok(idx) = item.parse::<u32>()
                && let Some(name) = self.names.get(&idx)
            {
                out.push((name.as_str(), None));
            }
        }
        out
    }

    /// Resolve a text-typed attribute value (`&<idx>`) to its string in the `&` table.
    pub fn resolve_text(&self, raw_val: &str) -> Option<&str> {
        let idx = raw_val.trim().parse::<u32>().ok()?;
        self.texts.get(&idx).map(String::as_str)
    }
}

/// Single polygon contour inside an ODB++ `S ... SE` surface block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OdbSurfaceContour {
    /// `true` for `I` (island), `false` for `H` (hole).
    pub is_island: bool,
    pub contour: Contour,
}

/// Output of parsing an ODB++ `features` file into a [`pcb_ir::Layer`].
#[derive(Debug, Clone)]
pub struct OdbFeaturesOutput {
    pub layer: Layer,
    pub warnings: Vec<ParseWarning>,
    pub units: OdbUnits,
    /// Number of `T` (text) records that could not be parsed.
    pub skipped_text_count: usize,
    /// Number of `B` (barcode) records that could not be parsed.
    pub skipped_barcode_count: usize,
    /// Unrecognized symbol names that were neither standard symbols nor found in `symbols/<name>/features`.
    pub unresolved_symbols: Vec<String>,
}

/// Convert an ODB++ `orient_def` (`0..=7`, `8 <deg>`, or `9 <deg>`) into a
/// [`pcb_ir::ApertureTransform`].
///
/// ODB++ applies **CW rotation first, then X-mirror (`x -> -x`)**.
/// `pcb-ir` applies **Scale -> Mirror -> Rotate-CCW**.
/// Using $M_x \cdot R_{\text{cw}}(\theta) = R_{\text{ccw}}(\theta) \cdot M_x$:
/// - Unmirrored (`0..=3`, `8 <deg>`): `MirrorMode::None`, CCW angle = `(-deg).rem_euclid(360)`
/// - Mirrored (`4..=7`, `9 <deg>`): `MirrorMode::X`, CCW angle = `(+deg).rem_euclid(360)`
pub fn orient_def_to_transform(code: u8, angle_deg: Option<f64>) -> Option<ApertureTransform> {
    let (mirror, ccw_deg) = match code {
        0 => (MirrorMode::None, 0.0),
        1 => (MirrorMode::None, 270.0),
        2 => (MirrorMode::None, 180.0),
        3 => (MirrorMode::None, 90.0),
        4 => (MirrorMode::X, 0.0),
        5 => (MirrorMode::X, 90.0),
        6 => (MirrorMode::X, 180.0),
        7 => (MirrorMode::X, 270.0),
        8 => (MirrorMode::None, -angle_deg?),
        9 => (MirrorMode::X, angle_deg?),
        _ => return None,
    };

    let ccw_udeg = ((ccw_deg.rem_euclid(360.0) * 1_000_000.0).round() as i64)
        .rem_euclid(FULL_CIRCLE_UDEG) as i32;

    Some(ApertureTransform {
        scale_ppm: SCALE_ONE_PPM,
        mirror,
        rotation_udeg: ccw_udeg,
    })
}

/// Parse `orient_def` starting at `tokens[idx]`, advancing `idx` by 1 (for `0..=7`) or 2 (for `8`/`9`).
pub fn parse_orient_def(tokens: &[&str], idx: &mut usize) -> Option<ApertureTransform> {
    let code_tok = *tokens.get(*idx)?;
    let code: u8 = code_tok.parse().ok()?;
    *idx += 1;
    let angle = if code == 8 || code == 9 {
        let deg_tok = *tokens.get(*idx)?;
        let deg: f64 = deg_tok.parse().ok()?;
        if !deg.is_finite() {
            return None;
        }
        *idx += 1;
        Some(deg)
    } else {
        None
    };
    orient_def_to_transform(code, angle)
}

/// Split a feature record line into `(body, attrs_segment, id_segment)` around `;`.
pub fn split_record_suffix(line: &str) -> (&str, &str, Option<&str>) {
    let Some((body, rest)) = line.split_once(';') else {
        return (line, "", None);
    };
    if let Some((attrs, id_part)) = rest.split_once(';') {
        (body, attrs, Some(id_part))
    } else if rest.trim_start().starts_with("ID=") || rest.trim_start().starts_with("id=") {
        (body, "", Some(rest))
    } else {
        (body, rest, None)
    }
}

/// Parse a single `$<idx> <sym_name> [I|M]` symbol-table line.
pub fn parse_symbol_table_line(line: &str) -> Option<SymbolTableEntry> {
    let rest = line.strip_prefix('$')?;
    let mut parts = rest.split_whitespace();
    let idx: u32 = parts.next()?.parse().ok()?;
    let name = parts.next()?.to_string();
    let unit_override = parts.next().and_then(|u| match u {
        "I" | "i" => Some(OdbUnits::Inch),
        "M" | "m" => Some(OdbUnits::Mm),
        _ => None,
    });
    Some(SymbolTableEntry {
        index: idx,
        name,
        unit_override,
    })
}

/// Parse an ODB++ `S` surface's body lines (`OB`/`OS`/`OC`/`OE`/`SE`) from an iterator of
/// `(line_no, trimmed_line)`. Stops after consuming `SE` (or EOF).
pub fn parse_surface_contours<'a, I>(
    lines: &mut I,
    units: OdbUnits,
    source_name: &str,
    warnings: &mut Vec<ParseWarning>,
) -> Vec<OdbSurfaceContour>
where
    I: Iterator<Item = (usize, &'a str)>,
{
    let mut out = Vec::new();
    let mut current_island: Option<bool> = None;
    let mut start_pt: Option<PointNm> = None;
    let mut cur_pt: Option<PointNm> = None;
    let mut segments: Vec<ContourSegment> = Vec::new();

    for (line_no, line) in lines.by_ref() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line == "SE" || line.starts_with("SE ") || line.starts_with("SE;") {
            if let Some(is_island) = current_island.take() {
                finish_surface_contour(is_island, start_pt, cur_pt, &mut segments, &mut out);
            }
            return out;
        }
        if line == "OE" || line.starts_with("OE ") {
            if let Some(is_island) = current_island.take() {
                finish_surface_contour(is_island, start_pt, cur_pt, &mut segments, &mut out);
            }
            start_pt = None;
            cur_pt = None;
            continue;
        }

        let mut parts = line.split_whitespace();
        let Some(tag) = parts.next() else {
            continue;
        };
        match tag {
            "OB" => {
                if let Some(prev_island) = current_island.take() {
                    finish_surface_contour(prev_island, start_pt, cur_pt, &mut segments, &mut out);
                }
                let (Some(xs), Some(ys)) = (parts.next(), parts.next()) else {
                    push_warn(
                        warnings,
                        source_name,
                        Some(line_no as u32),
                        WarningSeverity::Warning,
                        "Malformed OB record in surface",
                    );
                    continue;
                };
                let (Ok(x), Ok(y)) = (xs.parse::<f64>(), ys.parse::<f64>()) else {
                    push_warn(
                        warnings,
                        source_name,
                        Some(line_no as u32),
                        WarningSeverity::Warning,
                        "Invalid OB coordinates in surface",
                    );
                    continue;
                };
                let is_island = !matches!(parts.next(), Some("H" | "h"));
                let p = PointNm::new(units.coord_to_nm(x), units.coord_to_nm(y));
                current_island = Some(is_island);
                start_pt = Some(p);
                cur_pt = Some(p);
                segments.clear();
            }
            "OS" => {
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
            "OC" => {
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

    // Reached EOF inside an unclosed surface — close gracefully.
    if let Some(is_island) = current_island.take() {
        finish_surface_contour(is_island, start_pt, cur_pt, &mut segments, &mut out);
    }
    out
}

fn finish_surface_contour(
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

/// Resolved entry in a `features` file's `$n` symbol table.
#[derive(Debug, Clone)]
enum ResolvedFeatureSymbol {
    Standard(ResolvedStandardSymbol),
    UserBlock(BlockId),
}

/// Parse an ODB++ `features` file into a [`pcb_ir::Layer`] (without VFS user-symbol lookup).
#[allow(clippy::too_many_arguments)]
pub fn parse_features_layer(
    text: &str,
    layer_id: LayerId,
    name: String,
    source_filename: String,
    role: LayerRole,
    file_polarity: FilePolarity,
    default_units: OdbUnits,
    interner: &mut SymbolInterner,
    meta_table: &mut MetaTable,
) -> OdbFeaturesOutput {
    parse_features_layer_with_vfs(
        text,
        layer_id,
        name,
        source_filename,
        role,
        file_polarity,
        default_units,
        None,
        &TextExpandContext::default(),
        interner,
        meta_table,
    )
}

/// Parse an ODB++ `features` file into a [`pcb_ir::Layer`], optionally resolving user-defined
/// symbols (`symbols/<name>/features`) and stroke fonts (`fonts/<name>`) from `vfs`.
#[allow(clippy::too_many_arguments)]
pub fn parse_features_layer_with_vfs(
    text: &str,
    layer_id: LayerId,
    name: String,
    source_filename: String,
    role: LayerRole,
    file_polarity: FilePolarity,
    default_units: OdbUnits,
    vfs: Option<&OdbVfs>,
    text_ctx: &TextExpandContext<'_>,
    interner: &mut SymbolInterner,
    meta_table: &mut MetaTable,
) -> OdbFeaturesOutput {
    parse_features_layer_with_nets(
        text,
        layer_id,
        name,
        source_filename,
        role,
        file_polarity,
        default_units,
        vfs,
        text_ctx,
        None,
        interner,
        meta_table,
    )
}

/// Parse an ODB++ `features` file with optional per-feature (`f_num`) net/pin bindings from `eda/data`.
#[allow(clippy::too_many_arguments)]
pub fn parse_features_layer_with_nets(
    text: &str,
    layer_id: LayerId,
    name: String,
    source_filename: String,
    role: LayerRole,
    file_polarity: FilePolarity,
    default_units: OdbUnits,
    vfs: Option<&OdbVfs>,
    text_ctx: &TextExpandContext<'_>,
    feature_nets: Option<&HashMap<u32, OdbFeatureNetBinding>>,
    interner: &mut SymbolInterner,
    meta_table: &mut MetaTable,
) -> OdbFeaturesOutput {
    let mut layer = Layer::new(layer_id, name, source_filename.clone(), role);
    layer.file_polarity = file_polarity;

    let mut warnings = Vec::new();
    let mut unresolved_symbols: BTreeSet<String> = BTreeSet::new();
    let mut skipped_text_count = 0usize;
    let mut skipped_barcode_count = 0usize;
    let mut draw_order = 0u32;
    let mut primitives = Vec::new();
    let mut user_resolver = vfs.map(|v| UserSymbolResolver::new(v, default_units));
    let mut font_cache = OdbFontCache::new(vfs);

    let units = parse_features_into_primitives_with_nets(
        text,
        &source_filename,
        default_units,
        &mut layer,
        &mut primitives,
        &mut draw_order,
        user_resolver.as_mut(),
        &mut font_cache,
        text_ctx,
        feature_nets,
        interner,
        meta_table,
        &mut warnings,
        &mut unresolved_symbols,
        &mut skipped_text_count,
        &mut skipped_barcode_count,
    );
    layer.primitives = primitives;

    if !unresolved_symbols.is_empty() {
        let preview: Vec<&str> = unresolved_symbols
            .iter()
            .take(5)
            .map(String::as_str)
            .collect();
        let extra = unresolved_symbols.len().saturating_sub(preview.len());
        let suffix = if extra > 0 {
            format!(" (+{extra} more)")
        } else {
            String::new()
        };
        push_warn(
            &mut warnings,
            &source_filename,
            None,
            WarningSeverity::Info,
            format!(
                "Skipped {} unresolved ODB++ symbol(s): {}{}",
                unresolved_symbols.len(),
                preview.join(", "),
                suffix
            ),
        );
    }
    if skipped_text_count > 0 {
        push_warn(
            &mut warnings,
            &source_filename,
            None,
            WarningSeverity::Warning,
            format!("Skipped {skipped_text_count} malformed ODB++ text (T) record(s)"),
        );
    }
    if skipped_barcode_count > 0 {
        push_warn(
            &mut warnings,
            &source_filename,
            None,
            WarningSeverity::Warning,
            format!("Skipped {skipped_barcode_count} malformed ODB++ barcode (B) record(s)"),
        );
    }

    layer.bbox = compute_layer_bbox(&layer);

    OdbFeaturesOutput {
        layer,
        warnings,
        units,
        skipped_text_count,
        skipped_barcode_count,
        unresolved_symbols: unresolved_symbols.into_iter().collect(),
    }
}

/// Core `features` stream parser shared by layer features, user-defined symbols, and `STEP-REPEAT`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn parse_features_into_primitives(
    text: &str,
    source_filename: &str,
    default_units: OdbUnits,
    target_layer: &mut Layer,
    out_primitives: &mut Vec<Primitive>,
    draw_order: &mut u32,
    user_resolver: Option<&mut UserSymbolResolver<'_>>,
    font_cache: &mut OdbFontCache<'_>,
    text_ctx: &TextExpandContext<'_>,
    interner: &mut SymbolInterner,
    meta_table: &mut MetaTable,
    warnings: &mut Vec<ParseWarning>,
    unresolved_symbols: &mut BTreeSet<String>,
    skipped_text_count: &mut usize,
    skipped_barcode_count: &mut usize,
) -> OdbUnits {
    parse_features_into_primitives_with_nets(
        text,
        source_filename,
        default_units,
        target_layer,
        out_primitives,
        draw_order,
        user_resolver,
        font_cache,
        text_ctx,
        None,
        interner,
        meta_table,
        warnings,
        unresolved_symbols,
        skipped_text_count,
        skipped_barcode_count,
    )
}

#[allow(clippy::too_many_arguments)]
fn parse_features_into_primitives_with_nets(
    text: &str,
    source_filename: &str,
    default_units: OdbUnits,
    target_layer: &mut Layer,
    out_primitives: &mut Vec<Primitive>,
    draw_order: &mut u32,
    mut user_resolver: Option<&mut UserSymbolResolver<'_>>,
    font_cache: &mut OdbFontCache<'_>,
    text_ctx: &TextExpandContext<'_>,
    feature_nets: Option<&HashMap<u32, OdbFeatureNetBinding>>,
    interner: &mut SymbolInterner,
    meta_table: &mut MetaTable,
    warnings: &mut Vec<ParseWarning>,
    unresolved_symbols: &mut BTreeSet<String>,
    skipped_text_count: &mut usize,
    skipped_barcode_count: &mut usize,
) -> OdbUnits {
    let mut units = default_units;
    let mut sym_table: HashMap<u32, SymbolTableEntry> = HashMap::new();
    let mut resolved_syms: HashMap<u32, Option<ResolvedFeatureSymbol>> = HashMap::new();
    let mut aperture_cache: HashMap<(u32, i64, i32), ApertureId> = HashMap::new();
    let mut attr_tables = FeatureAttrTables::default();
    let mut feature_index = 0u32;

    let mut lines = normalized_lines(text)
        .enumerate()
        .map(|(idx, l)| (idx + 1, l.trim()));

    while let Some((line_no, line)) = lines.next() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }

        // Directives: UNITS=, ID=, F <count>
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

        // Symbol table: $<idx> <name> [I|M]
        if line.starts_with('$') {
            if let Some(entry) = parse_symbol_table_line(line) {
                sym_table.insert(entry.index, entry);
            }
            continue;
        }

        // Attribute name table: @<idx> <name>
        if let Some(rest) = line.strip_prefix('@') {
            if let Some((idx_s, name_s)) = rest.split_once(char::is_whitespace)
                && let Ok(idx) = idx_s.trim().parse::<u32>()
            {
                attr_tables.names.insert(idx, name_s.trim().to_string());
            }
            continue;
        }

        // Attribute text table: &<idx> <text>
        if let Some(rest) = line.strip_prefix('&') {
            if let Some((idx_s, val_s)) = rest.split_once(char::is_whitespace)
                && let Ok(idx) = idx_s.trim().parse::<u32>()
            {
                attr_tables.texts.insert(idx, val_s.trim().to_string());
            }
            continue;
        }

        // Feature records
        let first_byte = line.as_bytes()[0];
        let is_record = line.len() == 1 || line.as_bytes()[1].is_ascii_whitespace();
        if !is_record || !matches!(first_byte, b'L' | b'P' | b'A' | b'S' | b'T' | b'B') {
            continue;
        }
        let f_num = feature_index;
        feature_index += 1;
        let net_binding = feature_nets.and_then(|m| m.get(&f_num));

        match first_byte {
            b'L' => {
                let (body, attr_str, _) = split_record_suffix(line);
                let toks: Vec<&str> = body.split_whitespace().collect();
                if toks.len() < 8 {
                    push_warn(
                        warnings,
                        source_filename,
                        Some(line_no as u32),
                        WarningSeverity::Warning,
                        "Malformed L (line) record",
                    );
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
                let polarity = parse_polarity(toks[6]);
                let Some(sym) = resolve_sym(
                    sym_idx,
                    units,
                    &sym_table,
                    &mut resolved_syms,
                    target_layer,
                    user_resolver.as_deref_mut(),
                    font_cache,
                    text_ctx,
                    interner,
                    meta_table,
                    warnings,
                    unresolved_symbols,
                ) else {
                    continue;
                };
                let (width_nm, cap_style) = match sym {
                    ResolvedFeatureSymbol::Standard(s) => {
                        if s.is_null {
                            continue;
                        }
                        (s.stroke_width_nm, s.line_cap)
                    }
                    ResolvedFeatureSymbol::UserBlock(bid) => {
                        let Some(w) = block_stroke_width_nm(target_layer, bid) else {
                            continue;
                        };
                        (w, CapStyle::Round)
                    }
                };

                let start = PointNm::new(units.coord_to_nm(xs), units.coord_to_nm(ys));
                let end = PointNm::new(units.coord_to_nm(xe), units.coord_to_nm(ye));
                let meta_id = build_feature_meta(
                    FeatureKind::Trace,
                    attr_str,
                    &attr_tables,
                    net_binding,
                    interner,
                    meta_table,
                );
                out_primitives.push(Primitive {
                    polarity,
                    draw_order: *draw_order,
                    meta_id,
                    kind: PrimitiveKind::TraceSegment {
                        start,
                        end,
                        width_nm,
                        cap_style,
                    },
                });
                *draw_order += 1;
            }
            b'P' => {
                let (body, attr_str, _) = split_record_suffix(line);
                let toks: Vec<&str> = body.split_whitespace().collect();
                if toks.len() < 7 {
                    push_warn(
                        warnings,
                        source_filename,
                        Some(line_no as u32),
                        WarningSeverity::Warning,
                        "Malformed P (pad) record",
                    );
                    continue;
                }
                let (Ok(x), Ok(y)) = (toks[1].parse::<f64>(), toks[2].parse::<f64>()) else {
                    continue;
                };
                let mut cursor = 3usize;
                let (sym_idx, resize_factor) = if toks[cursor] == "-1" {
                    if toks.len() < cursor + 6 {
                        continue;
                    }
                    let (Ok(s_idx), Ok(rf)) = (
                        toks[cursor + 1].parse::<u32>(),
                        toks[cursor + 2].parse::<f64>(),
                    ) else {
                        continue;
                    };
                    cursor += 3;
                    (s_idx, Some(rf))
                } else {
                    let Ok(s_idx) = toks[cursor].parse::<u32>() else {
                        continue;
                    };
                    cursor += 1;
                    (s_idx, None)
                };

                if toks.len() < cursor + 3 {
                    continue;
                }
                let polarity = parse_polarity(toks[cursor]);
                let dcode: i32 = toks[cursor + 1].parse().unwrap_or(0);
                cursor += 2;
                let Some(transform) = parse_orient_def(&toks, &mut cursor) else {
                    push_warn(
                        warnings,
                        source_filename,
                        Some(line_no as u32),
                        WarningSeverity::Warning,
                        "Invalid orient_def in P (pad) record",
                    );
                    continue;
                };

                let Some(sym) = resolve_sym(
                    sym_idx,
                    units,
                    &sym_table,
                    &mut resolved_syms,
                    target_layer,
                    user_resolver.as_deref_mut(),
                    font_cache,
                    text_ctx,
                    interner,
                    meta_table,
                    warnings,
                    unresolved_symbols,
                ) else {
                    continue;
                };

                let position = PointNm::new(units.coord_to_nm(x), units.coord_to_nm(y));
                let meta_id = build_feature_meta(
                    FeatureKind::Pad,
                    attr_str,
                    &attr_tables,
                    net_binding,
                    interner,
                    meta_table,
                );

                match sym {
                    ResolvedFeatureSymbol::Standard(std_sym) => {
                        if std_sym.is_null {
                            continue;
                        }
                        let sym_units = sym_table
                            .get(&sym_idx)
                            .and_then(|e| e.unit_override)
                            .unwrap_or(units);
                        let resize_nm = resize_factor
                            .map(|rf| (rf * sym_units.nm_per_symbol()).round() as i64)
                            .unwrap_or(0);

                        let aperture_id = *aperture_cache
                            .entry((sym_idx, resize_nm, dcode))
                            .or_insert_with(|| {
                                let id = ApertureId(target_layer.apertures.len() as u32);
                                let shape = if resize_nm != 0 {
                                    resize_aperture_shape(&std_sym.shape, resize_nm)
                                } else {
                                    std_sym.shape.clone()
                                };
                                target_layer.apertures.push(ApertureDef {
                                    id,
                                    d_code: dcode,
                                    shape,
                                    meta_id: MetaId::NONE,
                                });
                                id
                            });

                        out_primitives.push(Primitive {
                            polarity,
                            draw_order: *draw_order,
                            meta_id,
                            kind: PrimitiveKind::Flash {
                                aperture_id,
                                position,
                                transform,
                            },
                        });
                        *draw_order += 1;
                    }
                    ResolvedFeatureSymbol::UserBlock(block_id) => {
                        out_primitives.push(Primitive {
                            polarity,
                            draw_order: *draw_order,
                            meta_id,
                            kind: PrimitiveKind::BlockInstance {
                                block_id,
                                offset: position,
                                transform,
                                invert_polarity: polarity == Polarity::Clear,
                            },
                        });
                        *draw_order += 1;
                    }
                }
            }
            b'A' => {
                let (body, attr_str, _) = split_record_suffix(line);
                let toks: Vec<&str> = body.split_whitespace().collect();
                if toks.len() < 11 {
                    push_warn(
                        warnings,
                        source_filename,
                        Some(line_no as u32),
                        WarningSeverity::Warning,
                        "Malformed A (arc) record",
                    );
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
                let polarity = parse_polarity(toks[8]);
                let clockwise = toks[10].eq_ignore_ascii_case("Y");

                let Some(sym) = resolve_sym(
                    sym_idx,
                    units,
                    &sym_table,
                    &mut resolved_syms,
                    target_layer,
                    user_resolver.as_deref_mut(),
                    font_cache,
                    text_ctx,
                    interner,
                    meta_table,
                    warnings,
                    unresolved_symbols,
                ) else {
                    continue;
                };
                let width_nm = match sym {
                    ResolvedFeatureSymbol::Standard(s) => {
                        if s.is_null {
                            continue;
                        }
                        s.stroke_width_nm
                    }
                    ResolvedFeatureSymbol::UserBlock(bid) => {
                        let Some(w) = block_stroke_width_nm(target_layer, bid) else {
                            continue;
                        };
                        w
                    }
                };

                let start = PointNm::new(units.coord_to_nm(xs), units.coord_to_nm(ys));
                let end = PointNm::new(units.coord_to_nm(xe), units.coord_to_nm(ye));
                let center = PointNm::new(units.coord_to_nm(xc), units.coord_to_nm(yc));
                let full_circle = start == end;
                let meta_id = build_feature_meta(
                    FeatureKind::Trace,
                    attr_str,
                    &attr_tables,
                    net_binding,
                    interner,
                    meta_table,
                );
                out_primitives.push(Primitive {
                    polarity,
                    draw_order: *draw_order,
                    meta_id,
                    kind: PrimitiveKind::TraceArc {
                        start,
                        end,
                        center,
                        clockwise,
                        full_circle,
                        width_nm,
                    },
                });
                *draw_order += 1;
            }
            b'S' => {
                let (body, attr_str, _) = split_record_suffix(line);
                let toks: Vec<&str> = body.split_whitespace().collect();
                let polarity = toks
                    .get(1)
                    .map(|p| parse_polarity(p))
                    .unwrap_or(Polarity::Dark);
                let dcode: i32 = toks.get(2).and_then(|s| s.parse().ok()).unwrap_or(0);
                let surface_contours =
                    parse_surface_contours(&mut lines, units, source_filename, warnings);
                if !surface_contours.is_empty() {
                    let meta_id = build_feature_meta(
                        FeatureKind::Pour,
                        attr_str,
                        &attr_tables,
                        net_binding,
                        interner,
                        meta_table,
                    );
                    let has_holes = surface_contours.iter().any(|c| !c.is_island);
                    if !has_holes {
                        let contours: Vec<Contour> =
                            surface_contours.into_iter().map(|c| c.contour).collect();
                        out_primitives.push(Primitive {
                            polarity,
                            draw_order: *draw_order,
                            meta_id,
                            kind: PrimitiveKind::Region { contours },
                        });
                        *draw_order += 1;
                    } else if let Some((center, local_polys)) =
                        resolve_holed_surface(&surface_contours)
                    {
                        let aperture_id = ApertureId(target_layer.apertures.len() as u32);
                        let template_name = interner.intern("odb_surface");
                        target_layer.apertures.push(ApertureDef {
                            id: aperture_id,
                            d_code: dcode,
                            shape: ApertureShape::Macro(MacroGeometry {
                                template_name,
                                polygons: local_polys,
                            }),
                            meta_id: MetaId::NONE,
                        });
                        out_primitives.push(Primitive {
                            polarity,
                            draw_order: *draw_order,
                            meta_id,
                            kind: PrimitiveKind::Flash {
                                aperture_id,
                                position: center,
                                transform: ApertureTransform::IDENTITY,
                            },
                        });
                        *draw_order += 1;
                    }
                }
            }
            b'T' => {
                if let Some(rec) = parse_text_record(line, units) {
                    let meta_id = build_feature_meta(
                        FeatureKind::Text,
                        &rec.attr_str,
                        &attr_tables,
                        net_binding,
                        interner,
                        meta_table,
                    );
                    let font = font_cache.get(&rec.font_name);
                    lower_text_record(&rec, font, text_ctx, meta_id, draw_order, out_primitives);
                } else {
                    *skipped_text_count += 1;
                }
            }
            b'B' => {
                if let Some(rec) = parse_barcode_record(line, units) {
                    let meta_id = build_feature_meta(
                        FeatureKind::Text,
                        &rec.attr_str,
                        &attr_tables,
                        net_binding,
                        interner,
                        meta_table,
                    );
                    let font = font_cache.get(&rec.font_name);
                    lower_barcode_record(
                        &rec,
                        font,
                        text_ctx,
                        meta_id,
                        draw_order,
                        out_primitives,
                        warnings,
                        source_filename,
                        Some(line_no as u32),
                    );
                } else {
                    *skipped_barcode_count += 1;
                }
            }
            _ => {}
        }
    }

    units
}

fn parse_polarity(tok: &str) -> Polarity {
    if tok.eq_ignore_ascii_case("N") {
        Polarity::Clear
    } else {
        Polarity::Dark
    }
}

/// Resolve an ODB++ `S` surface containing islands (`I`) and holes (`H`) into local-space
/// [`PolygonNm`]s centered at `center`, preserving nested `I > H > I` parity without
/// clearing underlying layer primitives.
///
/// Batches consecutive islands and consecutive holes so a ground plane with thousands of
/// via clearance holes runs in a single `i_overlay` pass (`O(N log N)`) instead of `O(N²)`.
fn resolve_holed_surface(contours: &[OdbSurfaceContour]) -> Option<(PointNm, Vec<PolygonNm>)> {
    let mut acc: Vec<PolygonNm> = Vec::new();
    let mut batch: Vec<PolygonNm> = Vec::new();
    let mut batch_is_island: Option<bool> = None;

    let flush = |acc: &mut Vec<PolygonNm>, batch: &mut Vec<PolygonNm>, is_island: bool| {
        if batch.is_empty() {
            return;
        }
        if is_island {
            if acc.is_empty() {
                *acc = std::mem::take(batch);
            } else {
                let next = boolean_union_polygons(acc, batch).unwrap_or_else(|_| acc.clone());
                *acc = next;
                batch.clear();
            }
        } else {
            if !acc.is_empty() {
                let next = boolean_diff_polygons(acc, batch).unwrap_or_else(|_| acc.clone());
                *acc = next;
            }
            batch.clear();
        }
    };

    for sc in contours {
        let mut ring = linearize_contour(&sc.contour, RENDER_ARC_TOL_NM);
        if ring.len() < 3 {
            continue;
        }
        // Normalize to CCW (positive signed area) so `FillRule::NonZero` union/diff
        // behaves identically regardless of ODB++ CW/CCW contour winding.
        if ring_signed_area2_i128(&ring) < 0 {
            ring.reverse();
        }
        let poly = PolygonNm {
            outer: ring,
            holes: Vec::new(),
        };
        if let Some(prev_island) = batch_is_island
            && prev_island != sc.is_island
        {
            flush(&mut acc, &mut batch, prev_island);
        }
        batch_is_island = Some(sc.is_island);
        batch.push(poly);
    }
    if let Some(last_island) = batch_is_island {
        flush(&mut acc, &mut batch, last_island);
    }

    if acc.is_empty() {
        return None;
    }
    let mut bbox: Option<BBoxNm> = None;
    for poly in &acc {
        if let Some(pb) = polygon_bbox(poly) {
            bbox = Some(match bbox {
                Some(b) => b.union(pb),
                None => pb,
            });
        }
    }
    let center = bbox?.center();
    let local_polys = acc
        .into_iter()
        .map(|poly| PolygonNm {
            outer: poly
                .outer
                .into_iter()
                .map(|p| PointNm::new(p.x - center.x, p.y - center.y))
                .collect(),
            holes: poly
                .holes
                .into_iter()
                .map(|h| {
                    h.into_iter()
                        .map(|p| PointNm::new(p.x - center.x, p.y - center.y))
                        .collect()
                })
                .collect(),
        })
        .collect();
    Some((center, local_polys))
}

#[allow(clippy::too_many_arguments)]
fn resolve_sym(
    sym_idx: u32,
    file_units: OdbUnits,
    sym_table: &HashMap<u32, SymbolTableEntry>,
    resolved: &mut HashMap<u32, Option<ResolvedFeatureSymbol>>,
    target_layer: &mut Layer,
    user_resolver: Option<&mut UserSymbolResolver<'_>>,
    font_cache: &mut OdbFontCache<'_>,
    text_ctx: &TextExpandContext<'_>,
    interner: &mut SymbolInterner,
    meta_table: &mut MetaTable,
    warnings: &mut Vec<ParseWarning>,
    unresolved: &mut BTreeSet<String>,
) -> Option<ResolvedFeatureSymbol> {
    if let Some(cached) = resolved.get(&sym_idx) {
        return cached.clone();
    }

    let result = sym_table.get(&sym_idx).and_then(|entry| {
        let eff_units = entry.unit_override.unwrap_or(file_units);
        if let Some(std_sym) = parse_standard_symbol(&entry.name, eff_units, interner) {
            return Some(ResolvedFeatureSymbol::Standard(std_sym));
        }
        if let Some(resolver) = user_resolver
            && let Some(block_id) = resolver.resolve(
                &entry.name,
                target_layer,
                font_cache,
                text_ctx,
                interner,
                meta_table,
                warnings,
                unresolved,
            )
        {
            return Some(ResolvedFeatureSymbol::UserBlock(block_id));
        }
        unresolved.insert(entry.name.clone());
        None
    });

    resolved.insert(sym_idx, result.clone());
    result
}

fn build_feature_meta(
    kind: FeatureKind,
    attr_str: &str,
    tables: &FeatureAttrTables,
    net_binding: Option<&OdbFeatureNetBinding>,
    interner: &mut SymbolInterner,
    meta_table: &mut MetaTable,
) -> MetaId {
    let mut aper_function: Option<AperFunction> = None;
    if !attr_str.trim().is_empty() {
        for (name, val) in tables.decode_attrs(attr_str) {
            match name {
                ".smd" => aper_function = Some(AperFunction::SmdPadCuDef),
                ".fiducial_name" => aper_function = Some(AperFunction::FiducialPad),
                ".pad_usage" => {
                    // 0=toeprint, 1=via, 2=g_fiducial, 3=l_fiducial, 4=tooling_hole, 5=bond_finger
                    match val {
                        Some("0") => aper_function = Some(AperFunction::ComponentPad),
                        Some("1") => aper_function = Some(AperFunction::ViaPad),
                        Some("2" | "3") => aper_function = Some(AperFunction::FiducialPad),
                        _ => {}
                    }
                }
                _ => {}
            }
        }
    }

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
    use pcb_ir::{CapStyle, CopperSide, MIL_NM, MM_NM};

    #[test]
    fn orient_def_0_through_9_matches_cw_then_mirror_x() {
        // Test point (1000, 2000) under ODB++ (CW rot, then X-mirror) vs ApertureTransform::apply_point
        let p = PointNm::new(1_000_000, 2_000_000);

        let odb_apply = |deg_cw: f64, mirror_x: bool, pt: PointNm| -> PointNm {
            let rad = (-deg_cw).to_radians(); // CW = negative CCW
            let (s, c) = rad.sin_cos();
            let mut rx = (pt.x as f64) * c - (pt.y as f64) * s;
            let ry = (pt.x as f64) * s + (pt.y as f64) * c;
            if mirror_x {
                rx = -rx;
            }
            PointNm::new(rx.round() as i64, ry.round() as i64)
        };

        let cases: &[(u8, Option<f64>, f64, bool)] = &[
            (0, None, 0.0, false),
            (1, None, 90.0, false),
            (2, None, 180.0, false),
            (3, None, 270.0, false),
            (4, None, 0.0, true),
            (5, None, 90.0, true),
            (6, None, 180.0, true),
            (7, None, 270.0, true),
            (8, Some(30.0), 30.0, false),
            (8, Some(135.5), 135.5, false),
            (9, Some(30.0), 30.0, true),
            (9, Some(217.25), 217.25, true),
        ];

        for &(code, arg, deg_cw, mx) in cases {
            let tf = orient_def_to_transform(code, arg).unwrap();
            let got = tf.apply_point(p);
            let expected = odb_apply(deg_cw, mx, p);
            assert!(
                (got.x - expected.x).abs() <= 2 && (got.y - expected.y).abs() <= 2,
                "orient_def ({code}, {arg:?}): got {got:?}, expected {expected:?}, tf={tf:?}"
            );
        }
    }

    #[test]
    fn parses_lines_pads_arcs_surfaces_and_unit_overrides() {
        let text = "\
UNITS=MM
$0 r250
$1 s500 M
$2 rect10x20 I
$3 custom_user_sym
@0 .smd
@1 .pad_usage
&0 top_pad
# Features
L 0 0 10 0 0 P 0
L 10 0 10 5 1 P 0
P 5 5 2 P 10 8 45.0;0,1=0;ID=100
P 6 6 -1 0 50 P 11 5;;ID=101
P 7 7 3 P 0 0
A 0 0 0 0 2 0 0 P 0 Y
S P 0;ID=200
OB 0 0 I
OS 20 0
OS 20 10
OS 0 10
OS 0 0
OE
OB 5 2 H
OS 15 2
OS 15 8
OS 5 8
OS 5 2
OE
SE
T 1 1 standard P 0 1 1 1 'REF' 0
B 1 1 UPC39 standard P 0 E 0.2 2 Y N N N T '123'
";
        let mut interner = SymbolInterner::new();
        let mut meta = MetaTable::new();
        let out = parse_features_layer(
            text,
            LayerId(0),
            "top".into(),
            "steps/pcb/layers/top/features".into(),
            LayerRole::Copper {
                index: 1,
                side: CopperSide::Top,
                kind: None,
            },
            FilePolarity::Positive,
            OdbUnits::Inch,
            &mut interner,
            &mut meta,
        );

        assert_eq!(out.units, OdbUnits::Mm);
        assert_eq!(out.skipped_text_count, 0);
        assert_eq!(out.skipped_barcode_count, 0);
        assert_eq!(out.unresolved_symbols, vec!["custom_user_sym"]);
        // 2 lines + 2 pads (3rd was user symbol, no VFS) + 1 arc + 1 surface + lowered T strokes + lowered B bars/label
        assert!(out.layer.primitives.len() > 6);

        // Verify round vs square line caps
        match &out.layer.primitives[0].kind {
            PrimitiveKind::TraceSegment {
                width_nm,
                cap_style,
                ..
            } => {
                assert_eq!(*width_nm, 250_000);
                assert_eq!(*cap_style, CapStyle::Round);
            }
            other => panic!("expected TraceSegment, got {other:?}"),
        }
        match &out.layer.primitives[1].kind {
            PrimitiveKind::TraceSegment {
                width_nm,
                cap_style,
                ..
            } => {
                assert_eq!(*width_nm, 500_000);
                assert_eq!(*cap_style, CapStyle::Square);
            }
            other => panic!("expected TraceSegment, got {other:?}"),
        }

        // Verify per-symbol `I` unit override on `$2 rect10x20 I`
        match &out.layer.primitives[2].kind {
            PrimitiveKind::Flash {
                aperture_id,
                position,
                transform,
            } => {
                assert_eq!(*position, PointNm::new(5 * MM_NM, 5 * MM_NM));
                assert_eq!(transform.mirror, MirrorMode::None);
                assert_eq!(transform.rotation_udeg, 315_000_000);
                let ap = &out.layer.apertures[aperture_id.0 as usize];
                assert_eq!(
                    ap.shape,
                    ApertureShape::Rectangle {
                        width_nm: 10 * MIL_NM,
                        height_nm: 20 * MIL_NM,
                        hole_diameter_nm: None,
                    }
                );
            }
            other => panic!("expected Flash, got {other:?}"),
        }

        // Verify `-1 0 50` resize on `$0 r250` -> 250 + 50 = 300 µm
        match &out.layer.primitives[3].kind {
            PrimitiveKind::Flash { aperture_id, .. } => {
                let ap = &out.layer.apertures[aperture_id.0 as usize];
                assert_eq!(
                    ap.shape,
                    ApertureShape::Circle {
                        diameter_nm: 300_000,
                        hole_diameter_nm: None,
                    }
                );
            }
            other => panic!("expected resized Flash, got {other:?}"),
        }

        // Verify full-circle arc
        assert!(matches!(
            out.layer.primitives[4].kind,
            PrimitiveKind::TraceArc {
                full_circle: true,
                clockwise: true,
                ..
            }
        ));

        // Verify surface with island + hole resolves to a holed MacroGeometry flash
        match &out.layer.primitives[5].kind {
            PrimitiveKind::Flash { aperture_id, .. } => {
                let ap = &out.layer.apertures[aperture_id.0 as usize];
                match &ap.shape {
                    ApertureShape::Macro(mac) => {
                        assert_eq!(mac.polygons.len(), 1);
                        assert_eq!(mac.polygons[0].holes.len(), 1);
                    }
                    other => panic!("expected Macro for holed surface, got {other:?}"),
                }
            }
            other => panic!("expected Flash(Macro) for holed surface, got {other:?}"),
        }

        assert!(out.layer.bbox.is_some());
    }
}
