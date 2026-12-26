//! Multi-EDA Pick-and-Place (PnP / centroid / XY) parser, content sniffer, and component geometry emitter.
//!
//! Supports:
//! - RFC-4180 CSV (`,`), semicolon (`;`), tab (`\t`), Allegro (`!`), and whitespace-aligned tables
//!   with quoted fields, escaped `""` quotes, and lossless ISO-8859-1 fallback (`#9`, `#90`, `#91`).
//! - Protel/Altium 11-column CSV/TXT, KiCad CSV & `.pos`, gEDA `PcbXY` (`.xy`), Eagle `.mnt`/`.mnb`,
//!   JLCPCB `.cpl`, and Cadence Allegro `!`/whitespace centroid tables (`#10`, `#30`, `#31`).
//! - Per-value unit suffixes (`nm`, `um`/`µm`, `mm`, `cm`, `dm`, `m`, `km`, `mil`/`mils`/`th`,
//!   `cmil`, `dmil`, `in`/`inch`/`"`) and file-level unit directives (`#11`, `#68`).
//! - Per-row Top/Bottom side splitting, 30% valid-row yield threshold (`PnpParseError::LowYield`),
//!   and tolerant bad-rotation row skipping (`#12`, `#69`, `#92`).
//! - Rotated component body outlines (`Pad X/Y` -> chip codes -> `1.2 × 0.8 mm` fallback),
//!   Pin-1 chamfer/bar/ray markers, and center crosshairs (`#63`–`#66`).

mod columns;
pub mod geometry;
#[cfg(test)]
mod tests;
pub mod tokenize;
pub mod units;

use pcb_geom::compute_layer_bbox;
use pcb_ir::{
    ComponentMeta, CoordUnits, Layer, LayerId, LayerRole, MetaTable, MountType, ParseWarning,
    PointNm, Side, SymbolInterner, WarningCategory, WarningSeverity,
};
use thiserror::Error;

use crate::StagedFile;
use crate::lines::normalized_lines;
use columns::{
    ColumnMap, extract_value_or_comment, infer_positional_map, is_comment_line, parse_mirror_side,
    parse_mount_token, try_map_header_row,
};
pub use columns::{is_plausible_refdes, parse_side_strict};
use geometry::{BodySpec, compute_body_spec, emit_component_primitives};
use tokenize::{
    Delimiter, coalesce_whitespace_headers, decode_pnp_text, detect_delimiter, is_separator_line,
    tokenize_line,
};
use units::{PnpUnit, parse_coord_nm, parse_rotation_udeg, scan_unit_directive};

/// Errors returned when a candidate Pick-and-Place file fails whole-file validation.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum PnpParseError {
    /// Fewer than 30% of candidate data rows (or 0 rows) parsed into valid components (`#69`).
    #[error(
        "low valid-row yield in Pick-and-Place file ({valid_rows}/{candidate_rows} candidate rows parsed, < 30% threshold)"
    )]
    LowYield {
        valid_rows: usize,
        candidate_rows: usize,
    },
}

/// Options controlling Pick-and-Place parsing and fallback behavior.
#[derive(Debug, Clone, Copy)]
pub struct PnpParseOptions {
    /// Fallback board side when a row (or the file) has no explicit `Side`/`Layer` column.
    pub default_side: Side,
    /// Optional coordinate unit override from the Import Dialog (`None` = use file directives/defaults).
    pub units_override: Option<CoordUnits>,
}

impl Default for PnpParseOptions {
    fn default() -> Self {
        Self {
            default_side: Side::Top,
            units_override: None,
        }
    }
}

/// Summary of component sides present in a Pick-and-Place file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PnpSidesSummary {
    pub has_top: bool,
    pub has_bottom: bool,
    pub fallback_side: Side,
}

impl PnpSidesSummary {
    /// Returns `true` when the file contains both Top and Bottom components (will auto-split).
    #[inline]
    pub const fn is_mixed(self) -> bool {
        self.has_top && self.has_bottom
    }

    /// Primary board side for staging classification (`Bottom` if bottom-only, `Top` if top/mixed).
    #[inline]
    pub const fn primary_side(self) -> Side {
        if self.has_bottom && !self.has_top {
            Side::Bottom
        } else if self.has_top {
            Side::Top
        } else {
            self.fallback_side
        }
    }
}

#[derive(Debug, Clone)]
struct ParsedPnpRow {
    refdes: String,
    mid_nm: PointNm,
    ref_nm: Option<PointNm>,
    pad_nm: Option<PointNm>,
    rotation_udeg: i32,
    side: Side,
    footprint: Option<String>,
    value: Option<String>,
    mpn: Option<String>,
    mount: Option<MountType>,
    height_nm: Option<i64>,
}

/// Content-based Pick-and-Place detector with binary guard and Gerber/Excellon/IPC-356 exclusion (`#31`).
pub fn sniff_pnp_content(relative_path: &str, bytes: &[u8]) -> bool {
    if bytes.is_empty() || crate::classify::is_likely_binary(bytes) {
        return false;
    }

    let lower_path = relative_path.replace('\\', "/").to_ascii_lowercase();
    let basename = lower_path.rsplit('/').next().unwrap_or(&lower_path);
    let ext = basename.rsplit_once('.').map(|(_, e)| e).unwrap_or("");

    if matches!(
        ext,
        "gbrjob"
            | "ipc"
            | "356"
            | "d356"
            | "ipc356"
            | "drl"
            | "rou"
            | "xnc"
            | "xln"
            | "exc"
            | "json"
            | "toml"
            | "xml"
            | "html"
            | "md"
            | "pdf"
    ) {
        return false;
    }

    let sample = &bytes[..bytes.len().min(65_536)];
    if crate::ipc356::is_ipc356_content(sample) {
        return false;
    }

    let text = decode_pnp_text(sample);
    if has_gerber_or_excellon_markers(&text) {
        return false;
    }

    let head = &text[..text.floor_char_boundary(4096)];
    let head_low = head.to_ascii_lowercase();

    // Explicit PnP generator banners
    if head_low.contains("pick and place data")
        || head_low.contains("altium designer pick and place")
        || head_low.contains("### module positions")
        || head_low.contains("# pcbxy")
    {
        return true;
    }

    let is_pnp_ext = matches!(
        ext,
        "xy" | "pos" | "mnt" | "mnb" | "cpl" | "pnp" | "centroid"
    ) || basename.ends_with("-pos.csv")
        || basename.ends_with("_pos.csv")
        || basename.ends_with(".pos.csv");
    let is_pnp_name = basename.starts_with("pick place")
        || basename.starts_with("pick_place")
        || basename.starts_with("pick-place")
        || basename.contains("pick_and_place")
        || basename.contains("pick-and-place")
        || basename.contains("centroid");

    let delim = detect_delimiter(&text);
    // Check for an explicit header row containing RefDes + X + Y columns
    for raw in normalized_lines(&text).take(40) {
        let t = raw.trim();
        if t.is_empty() || is_separator_line(t) || t.starts_with('*') || t.starts_with("##") {
            continue;
        }
        let candidate = if let Some(after_hash) = t.strip_prefix('#') {
            after_hash.trim()
        } else {
            t
        };
        if candidate.is_empty() {
            continue;
        }
        let raw_tokens = tokenize_line(candidate, delim);
        let hdr_tokens = if delim == Delimiter::Whitespace {
            coalesce_whitespace_headers(&raw_tokens)
        } else {
            raw_tokens
        };
        if try_map_header_row(&hdr_tokens, delim).is_some() {
            return true;
        }
    }

    // Header-less positional check (Eagle `.mnt`/`.mnb`, header-less `.xy`/`.pos`/`.cpl`, generic `.csv`/`.txt`)
    let is_geda_xy = ext == "xy" || head_low.contains("pcbxy");
    let is_eagle_mnt = matches!(ext, "mnt" | "mnb");
    let default_unit = if is_geda_xy {
        PnpUnit::Mil
    } else {
        PnpUnit::Mm
    };
    let comma_dec = delim.allow_comma_decimal();

    let mut candidates = 0usize;
    let mut valid = 0usize;
    let mut rich_cols = false;
    let mut pos_map: Option<ColumnMap> = None;

    for raw in normalized_lines(&text) {
        let t = raw.trim();
        if t.is_empty() || is_separator_line(t) || is_comment_line(t, delim) {
            continue;
        }
        candidates += 1;
        let tokens = tokenize_line(t, delim);
        if pos_map.is_none() {
            pos_map =
                infer_positional_map(&tokens, is_geda_xy, is_eagle_mnt, default_unit, comma_dec);
        }
        if let Some(ref cmap) = pos_map
            && is_plausible_refdes(tokens.get(cmap.refdes).map_or("", String::as_str))
            && tokens
                .get(cmap.mid_x)
                .and_then(|s| parse_coord_nm(s, default_unit, comma_dec))
                .is_some()
            && tokens
                .get(cmap.mid_y)
                .and_then(|s| parse_coord_nm(s, default_unit, comma_dec))
                .is_some()
            && cmap
                .rotation
                .and_then(|ri| tokens.get(ri))
                .is_none_or(|rs| rs.is_empty() || parse_rotation_udeg(rs, comma_dec).is_some())
        {
            valid += 1;
            if tokens.len() >= 5 {
                rich_cols = true;
            }
        }
        if candidates >= 30 {
            break;
        }
    }

    if candidates == 0 || valid * 10 < candidates * 3 {
        return false;
    }
    if is_pnp_ext || is_pnp_name {
        valid >= 1
    } else {
        (valid >= 2 || (valid == 1 && candidates == 1 && rich_cols)) && valid * 10 >= candidates * 5
    }
}

fn has_gerber_or_excellon_markers(text: &str) -> bool {
    if text.contains("%FSLA")
        || text.contains("%FSTA")
        || text.contains("%MOIN")
        || text.contains("%MOMM")
        || text.contains("%ADD")
        || text.contains("%TF.")
        || text.contains("#@! TF.FileFunction")
        || text.contains("D01*")
        || text.contains("D02*")
        || text.contains("D03*")
    {
        return true;
    }
    for raw in normalized_lines(text).take(40) {
        let u = raw.trim().to_ascii_uppercase();
        if u == "M48" || u.starts_with("M48,") || u == "M30" {
            return true;
        }
    }
    false
}

/// Detect fallback file-level board side from extension, filename, and header comments.
fn detect_fallback_side(relative_path: &str, text: &str) -> Side {
    let lower_path = relative_path.replace('\\', "/").to_ascii_lowercase();
    let basename = lower_path.rsplit('/').next().unwrap_or(&lower_path);
    if basename.ends_with(".mnb") {
        return Side::Bottom;
    }
    if basename.ends_with(".mnt") {
        return Side::Top;
    }

    let head = text[..text.floor_char_boundary(4096)].to_ascii_lowercase();
    for line in normalized_lines(&head) {
        let t = line.trim();
        if t.starts_with('*') || t.starts_with('#') {
            if t.contains("bottom layer")
                || t.contains("bot layer")
                || t.contains("side : bottom")
                || t.contains("side : bot")
                || t.contains("side: bottom")
            {
                return Side::Bottom;
            }
            if t.contains("top layer") || t.contains("side : top") || t.contains("side: top") {
                return Side::Top;
            }
        }
    }

    if basename.contains("_bot")
        || basename.contains("-bot")
        || basename.contains(".bot")
        || basename.contains("bottom")
        || basename.contains("_b_pos")
        || basename.contains("-b-pos")
        || basename.contains("-b.pos")
    {
        Side::Bottom
    } else {
        Side::Top
    }
}

/// Inspect both file-level markers and per-row side columns to summarize Top/Bottom presence.
pub fn detect_pnp_sides(relative_path: &str, bytes: &[u8]) -> PnpSidesSummary {
    let text = decode_pnp_text(&bytes[..bytes.len().min(131_072)]);
    let fallback_side = detect_fallback_side(relative_path, &text);
    let opts = PnpParseOptions {
        default_side: fallback_side,
        units_override: None,
    };
    let mut dummy_warnings = Vec::new();
    match parse_rows(&text, relative_path, &opts, &mut dummy_warnings) {
        Ok((rows, _)) if !rows.is_empty() => {
            let has_top = rows.iter().any(|r| r.side == Side::Top);
            let has_bottom = rows.iter().any(|r| r.side == Side::Bottom);
            PnpSidesSummary {
                has_top,
                has_bottom,
                fallback_side,
            }
        }
        _ => PnpSidesSummary {
            has_top: fallback_side == Side::Top,
            has_bottom: fallback_side == Side::Bottom,
            fallback_side,
        },
    }
}

/// Detect the primary board side (`Top` vs `Bottom`) of a PnP file.
pub fn detect_pnp_side(relative_path: &str, bytes: &[u8]) -> Side {
    detect_pnp_sides(relative_path, bytes).primary_side()
}

/// Parse a Pick-and-Place file into 1 or 2 [`Layer`]s (`LayerRole::Component`), splitting into
/// `<base_name> (top)` and `<base_name> (bottom)` when both sides are present (`#12`), and
/// enforcing the 30% valid-row threshold (`#69`).
pub fn try_parse_pnp_layers(
    bytes: &[u8],
    base_name: &str,
    source_filename: &str,
    opts: &PnpParseOptions,
    interner: &mut SymbolInterner,
    meta: &mut MetaTable,
    warnings: &mut Vec<ParseWarning>,
) -> Result<Vec<Layer>, PnpParseError> {
    let text = decode_pnp_text(bytes);
    let (rows, file_mount) = parse_rows(&text, source_filename, opts, warnings)?;

    let mut top_rows = Vec::new();
    let mut bot_rows = Vec::new();
    for row in rows {
        match row.side {
            Side::Top => top_rows.push(row),
            Side::Bottom => bot_rows.push(row),
        }
    }

    let is_mixed = !top_rows.is_empty() && !bot_rows.is_empty();
    let mut layers = Vec::with_capacity(if is_mixed { 2 } else { 1 });

    if !top_rows.is_empty() {
        let name = if is_mixed {
            format!("{base_name} (top)")
        } else {
            base_name.to_owned()
        };
        layers.push(build_component_layer(
            &top_rows,
            LayerId(0),
            name,
            source_filename.to_owned(),
            LayerRole::Component {
                side: Side::Top,
                layer_index: 1,
            },
            file_mount,
            interner,
            meta,
        ));
    }

    if !bot_rows.is_empty() {
        let name = if is_mixed {
            format!("{base_name} (bottom)")
        } else {
            base_name.to_owned()
        };
        layers.push(build_component_layer(
            &bot_rows,
            LayerId(0),
            name,
            source_filename.to_owned(),
            LayerRole::Component {
                side: Side::Bottom,
                layer_index: 2,
            },
            file_mount,
            interner,
            meta,
        ));
    }

    Ok(layers)
}

/// Helper called by `import_plan` to parse a staged Pick-and-Place file into 1–2 layers plus warnings.
pub(crate) fn parse_staged_pnp(
    sf: &StagedFile,
    display_name: &str,
) -> (Vec<Layer>, SymbolInterner, MetaTable, Vec<ParseWarning>) {
    let mut interner = SymbolInterner::new();
    let mut meta = MetaTable::new();
    let mut warnings = Vec::new();
    let default_side = match sf.role {
        LayerRole::Component { side, .. } => side,
        _ => detect_pnp_side(&sf.relative_path, &sf.bytes),
    };
    let opts = PnpParseOptions {
        default_side,
        units_override: sf.format_override.map(|f| f.units),
    };
    let layers = match try_parse_pnp_layers(
        &sf.bytes,
        display_name,
        &sf.relative_path,
        &opts,
        &mut interner,
        &mut meta,
        &mut warnings,
    ) {
        Ok(mut layers) => {
            if layers.len() == 1 && !matches!(sf.role, LayerRole::Component { .. }) {
                layers[0].role = sf.role;
            }
            layers
        }
        Err(err) => {
            warnings.push(ParseWarning {
                file: sf.relative_path.clone(),
                line: None,
                severity: WarningSeverity::Warning,
                category: WarningCategory::Syntax,
                message: err.to_string(),
                location_nm: None,
            });
            Vec::new()
        }
    };
    (layers, interner, meta, warnings)
}

/// Parse a Pick-and-Place centroid file into a single [`Layer`] (`LayerRole::Component`).
///
/// Retained for single-layer callers; multi-side splitting in staged imports uses [`try_parse_pnp_layers`].
#[allow(clippy::too_many_arguments)]
pub fn parse_pnp(
    bytes: &[u8],
    layer_id: LayerId,
    name: String,
    source_filename: String,
    role: LayerRole,
    interner: &mut SymbolInterner,
    meta: &mut MetaTable,
) -> Layer {
    let default_side = match role {
        LayerRole::Component { side, .. } => side,
        _ => detect_pnp_side(&source_filename, bytes),
    };
    let opts = PnpParseOptions {
        default_side,
        units_override: None,
    };
    let text = decode_pnp_text(bytes);
    let mut warnings = Vec::new();
    match parse_rows(&text, &source_filename, &opts, &mut warnings) {
        Ok((rows, file_mount)) => build_component_layer(
            &rows,
            layer_id,
            name,
            source_filename,
            role,
            file_mount,
            interner,
            meta,
        ),
        Err(_) => Layer::new(layer_id, name, source_filename, role),
    }
}

#[allow(clippy::too_many_arguments)]
fn build_component_layer(
    rows: &[ParsedPnpRow],
    layer_id: LayerId,
    name: String,
    source_filename: String,
    role: LayerRole,
    file_mount: Option<MountType>,
    interner: &mut SymbolInterner,
    meta: &mut MetaTable,
) -> Layer {
    let mut layer = Layer::new(layer_id, name, source_filename, role);
    let mut next_draw_order = 0u32;

    for row in rows {
        let refdes_sym = interner.intern(&row.refdes);
        let footprint_sym = row
            .footprint
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(|s| interner.intern(s));
        let value_sym = row
            .value
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(|s| interner.intern(s));
        let mpn_sym = row
            .mpn
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(|s| interner.intern(s));

        let body: BodySpec = compute_body_spec(
            row.mid_nm,
            row.pad_nm,
            row.rotation_udeg,
            row.footprint.as_deref(),
        );

        let ref_pos_nm = row.ref_nm.filter(|&p| p != row.mid_nm);
        let comp_meta = ComponentMeta {
            rotation_udeg: Some(row.rotation_udeg),
            mount: row.mount.or(file_mount),
            mpn: mpn_sym,
            value: value_sym,
            footprint: footprint_sym,
            height_nm: row.height_nm,
            ref_pos_nm,
            pad_pos_nm: row.pad_nm,
            body_size_nm: Some((body.width_nm, body.height_nm)),
        };

        emit_component_primitives(
            &mut layer,
            meta,
            &mut next_draw_order,
            refdes_sym,
            comp_meta,
            row.mid_nm,
            body,
        );
    }

    layer.bbox = compute_layer_bbox(&layer);
    layer
}

fn parse_rows(
    text: &str,
    source_filename: &str,
    opts: &PnpParseOptions,
    warnings: &mut Vec<ParseWarning>,
) -> Result<(Vec<ParsedPnpRow>, Option<MountType>), PnpParseError> {
    let lower_path = source_filename.replace('\\', "/").to_ascii_lowercase();
    let basename = lower_path.rsplit('/').next().unwrap_or(&lower_path);
    let ext = basename.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
    let is_eagle_mnt = matches!(ext, "mnt" | "mnb");
    let mut is_geda_xy = ext == "xy";

    let delim = detect_delimiter(text);
    let comma_dec = delim.allow_comma_decimal();

    let mut file_unit: Option<PnpUnit> = None;
    let mut header_unit: Option<PnpUnit> = None;
    let mut file_mount: Option<MountType> = None;
    let file_side = if basename.ends_with(".mnb") {
        Side::Bottom
    } else if basename.ends_with(".mnt") {
        Side::Top
    } else {
        opts.default_side
    };

    // Pass 1: Locate explicit header line (if any) and scan file-level directives
    let lines: Vec<&str> = normalized_lines(text).collect();
    let mut header_line_idx: Option<usize> = None;
    let mut header_map: Option<ColumnMap> = None;

    for (idx, &raw) in lines.iter().enumerate() {
        let t = raw.trim();
        if t.is_empty() || is_separator_line(t) {
            continue;
        }
        let low = t.to_ascii_lowercase();
        if low.contains("pcbxy") {
            is_geda_xy = true;
        }
        if low.contains("for smd") {
            file_mount = Some(MountType::Smd);
        } else if low.contains("for thr") || low.contains("for th") {
            file_mount = Some(MountType::ThroughHole);
        }
        if let Some(u) = scan_unit_directive(t) {
            file_unit = Some(u);
        }

        if header_map.is_none() {
            let candidate = if t.starts_with('*') || t.starts_with("##") {
                None
            } else if let Some(after_hash) = t.strip_prefix('#') {
                Some(after_hash.trim())
            } else {
                Some(t)
            };
            if let Some(cand) = candidate
                && !cand.is_empty()
            {
                let raw_toks = tokenize_line(cand, delim);
                let hdr_toks = if delim == Delimiter::Whitespace {
                    coalesce_whitespace_headers(&raw_toks)
                } else {
                    raw_toks
                };
                if let Some((cmap, h_unit)) = try_map_header_row(&hdr_toks, delim) {
                    header_line_idx = Some(idx);
                    header_map = Some(cmap);
                    if h_unit.is_some() {
                        header_unit = h_unit;
                    }
                }
            }
        }
    }

    let default_unit = opts
        .units_override
        .map(PnpUnit::from_coord_units)
        .or(file_unit)
        .or(header_unit)
        .unwrap_or(if is_geda_xy {
            PnpUnit::Mil
        } else {
            PnpUnit::Mm
        });

    // Pass 2: Stream candidate rows, applying 30% yield gate and bad-rotation warning skip
    let start_idx = header_line_idx.map_or(0, |h| h + 1);
    let has_explicit_header = header_map.is_some();
    let mut active_map = header_map;
    let mut candidate_rows = 0usize;
    let mut rows = Vec::new();

    for (offset, &raw) in lines[start_idx..].iter().enumerate() {
        let line_no = start_idx + offset + 1;
        let t = raw.trim();
        if t.is_empty() || is_separator_line(t) || is_comment_line(t, delim) {
            continue;
        }

        let tokens = tokenize_line(t, delim);
        if tokens.is_empty() || tokens.iter().all(String::is_empty) {
            continue;
        }

        // Skip repeated table header lines inside concatenated reports
        if has_explicit_header {
            let check_toks = if delim == Delimiter::Whitespace {
                coalesce_whitespace_headers(&tokens)
            } else {
                tokens.clone()
            };
            if try_map_header_row(&check_toks, delim).is_some() {
                continue;
            }
        }

        candidate_rows += 1;

        if active_map.is_none() {
            active_map =
                infer_positional_map(&tokens, is_geda_xy, is_eagle_mnt, default_unit, comma_dec);
        }
        let Some(ref cmap) = active_map else {
            continue;
        };

        let Some(refdes_raw) = tokens.get(cmap.refdes).map(|s| s.trim()) else {
            continue;
        };
        if refdes_raw.is_empty()
            || (!has_explicit_header && !is_plausible_refdes(refdes_raw))
            || !refdes_raw
                .bytes()
                .next()
                .is_some_and(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            continue;
        }

        let (Some(x_str), Some(y_str)) = (tokens.get(cmap.mid_x), tokens.get(cmap.mid_y)) else {
            continue;
        };
        let (Some(mid_x), Some(mid_y)) = (
            parse_coord_nm(x_str, default_unit, comma_dec),
            parse_coord_nm(y_str, default_unit, comma_dec),
        ) else {
            continue;
        };
        let mid_nm = PointNm::new(mid_x, mid_y);

        // Rotation (`#92`: bad rotation emits WarningCategory::Syntax with line number and skips row)
        let rotation_udeg = if let Some(rot_idx) = cmap.rotation {
            if let Some(rot_raw) = tokens.get(rot_idx).map(|s| s.trim())
                && !rot_raw.is_empty()
            {
                match parse_rotation_udeg(rot_raw, comma_dec) {
                    Some(u) => u,
                    None => {
                        warnings.push(ParseWarning {
                            file: source_filename.to_owned(),
                            line: Some(line_no as u32),
                            severity: WarningSeverity::Warning,
                            category: WarningCategory::Syntax,
                            message: format!(
                                "Skipping component '{refdes_raw}' with invalid rotation '{rot_raw}'"
                            ),
                            location_nm: Some(mid_nm),
                        });
                        continue;
                    }
                }
            } else {
                0
            }
        } else {
            0
        };

        let ref_nm = match (cmap.ref_x, cmap.ref_y) {
            (Some(rx_i), Some(ry_i)) => match (
                tokens
                    .get(rx_i)
                    .and_then(|s| parse_coord_nm(s, default_unit, comma_dec)),
                tokens
                    .get(ry_i)
                    .and_then(|s| parse_coord_nm(s, default_unit, comma_dec)),
            ) {
                (Some(rx), Some(ry)) => Some(PointNm::new(rx, ry)),
                _ => None,
            },
            _ => None,
        };

        let pad_nm = match (cmap.pad_x, cmap.pad_y) {
            (Some(px_i), Some(py_i)) => match (
                tokens
                    .get(px_i)
                    .and_then(|s| parse_coord_nm(s, default_unit, comma_dec)),
                tokens
                    .get(py_i)
                    .and_then(|s| parse_coord_nm(s, default_unit, comma_dec)),
            ) {
                (Some(px), Some(py)) => Some(PointNm::new(px, py)),
                _ => None,
            },
            _ => None,
        };

        let side = cmap
            .side
            .and_then(|si| tokens.get(si))
            .and_then(|s| {
                if cmap.side_is_mirror {
                    parse_mirror_side(s)
                } else {
                    parse_side_strict(s)
                }
            })
            .unwrap_or(file_side);

        let (footprint, value) = if cmap.eagle_trailing_package && tokens.len() >= 6 {
            let pkg = tokens.last().cloned().filter(|s| !s.is_empty());
            let val_joined = tokens[4..tokens.len() - 1].join(" ");
            let val = (!val_joined.trim().is_empty()).then(|| val_joined.trim().to_owned());
            (pkg, val)
        } else {
            let fp = cmap
                .footprint
                .and_then(|fi| tokens.get(fi))
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());
            let val = extract_value_or_comment(&tokens, cmap);
            (fp, val)
        };

        let mpn = cmap
            .mpn
            .and_then(|mi| tokens.get(mi))
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        let mount = cmap
            .mount
            .and_then(|mi| tokens.get(mi))
            .and_then(|s| parse_mount_token(s));
        let height_nm = cmap
            .height
            .and_then(|hi| tokens.get(hi))
            .and_then(|s| parse_coord_nm(s, default_unit, comma_dec));

        rows.push(ParsedPnpRow {
            refdes: refdes_raw.to_owned(),
            mid_nm,
            ref_nm,
            pad_nm,
            rotation_udeg,
            side,
            footprint,
            value,
            mpn,
            mount,
            height_nm,
        });
    }

    let valid_rows = rows.len();
    if valid_rows == 0 || valid_rows * 10 < candidate_rows * 3 {
        return Err(PnpParseError::LowYield {
            valid_rows,
            candidate_rows,
        });
    }

    Ok((rows, file_mount))
}
