//! ODB++ stroke font parser (`fonts/standard` and custom `fonts/<name>`),
//! `T` (text) record lowering to [`PrimitiveKind::TraceSegment`]s, and
//! `B` (barcode, Code 39 / `UPC39`) record lowering with diagnostic fallback.

use std::collections::HashMap;
use std::sync::OnceLock;

use pcb_ir::{
    ApertureTransform, CapStyle, Contour, ContourSegment, MetaId, ParseWarning, PointNm, Polarity,
    Primitive, PrimitiveKind, WarningCategory, WarningSeverity,
};

use crate::lines::normalized_lines;

use super::features::{parse_orient_def, split_record_suffix};
use super::matrix::OdbUnits;
use super::vfs::OdbVfs;

/// 12 mils in nanometers (`12 * 25_400 = 304_800 nm`), the ODB++ `T` `width_factor` base unit.
const TEXT_WIDTH_FACTOR_UNIT_NM: f64 = 304_800.0;
/// Minimum stroke width clamp (10 µm) when `width_factor` is 0 or degenerate.
const MIN_STROKE_WIDTH_NM: i64 = 10_000;

/// Single stroke segment inside an ODB++ font glyph (`LINE xs ys xe ye pol shape width`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OdbStrokeLine {
    pub xs: f64,
    pub ys: f64,
    pub xe: f64,
    pub ye: f64,
    pub polarity: Polarity,
    pub cap_style: CapStyle,
    pub width: f64,
}

/// Parsed ODB++ stroke font (`fonts/standard` or custom `fonts/<name>`).
#[derive(Debug, Clone)]
pub struct OdbStrokeFont {
    pub xsize: f64,
    pub ysize: f64,
    pub offset: f64,
    pub glyphs: HashMap<char, Vec<OdbStrokeLine>>,
}

impl OdbStrokeFont {
    /// Horizontal cell pitch in font coordinates (`xsize + offset`, falling back to `1.0`).
    #[inline]
    pub fn cell_x(&self) -> f64 {
        let sum = self.xsize + self.offset;
        if sum > 1e-9 {
            sum
        } else if self.xsize > 1e-9 {
            self.xsize
        } else {
            1.0
        }
    }

    /// Vertical cell height in font coordinates (`ysize`, falling back to `1.0`).
    #[inline]
    pub fn cell_y(&self) -> f64 {
        if self.ysize > 1e-9 { self.ysize } else { 1.0 }
    }
}

/// Context used to expand ODB++ dynamic text variables (`$$JOB`, `$$STEP`, `$$LAYER`, `$$X`, etc.).
#[derive(Debug, Clone, Copy, Default)]
pub struct TextExpandContext<'a> {
    pub job_name: Option<&'a str>,
    pub step_name: Option<&'a str>,
    pub layer_name: Option<&'a str>,
}

/// Cache of parsed ODB++ stroke fonts loaded on demand from [`OdbVfs`].
pub struct OdbFontCache<'a> {
    vfs: Option<&'a OdbVfs>,
    loaded: HashMap<String, Option<OdbStrokeFont>>,
}

impl<'a> OdbFontCache<'a> {
    pub fn new(vfs: Option<&'a OdbVfs>) -> Self {
        Self {
            vfs,
            loaded: HashMap::new(),
        }
    }

    /// Resolve a font by name (`fonts/<name>`), falling back to `fonts/standard`,
    /// then to the built-in ASCII stroke font.
    pub fn get(&mut self, font_name: &str) -> &OdbStrokeFont {
        let key = font_name.trim().to_ascii_lowercase();
        let key = if key.is_empty() {
            String::from("standard")
        } else {
            key
        };

        self.ensure_loaded(&key);
        if self.loaded.get(&key).and_then(Option::as_ref).is_some() {
            return self.loaded.get(&key).and_then(Option::as_ref).unwrap();
        }

        if key != "standard" {
            self.ensure_loaded("standard");
            if self
                .loaded
                .get("standard")
                .and_then(Option::as_ref)
                .is_some()
            {
                return self
                    .loaded
                    .get("standard")
                    .and_then(Option::as_ref)
                    .unwrap();
            }
        }

        builtin_standard_font()
    }

    fn ensure_loaded(&mut self, key: &str) {
        if self.loaded.contains_key(key) {
            return;
        }
        let parsed = self.vfs.and_then(|vfs| {
            let path = format!("fonts/{key}");
            vfs.read_text(&path)
                .ok()
                .flatten()
                .map(|txt| parse_odb_font(&txt))
                .filter(|f| !f.glyphs.is_empty())
        });
        self.loaded.insert(key.to_string(), parsed);
    }
}

/// Parse an ODB++ `fonts/<name>` stroke font definition file.
pub fn parse_odb_font(text: &str) -> OdbStrokeFont {
    let mut xsize = 1.0f64;
    let mut ysize = 1.0f64;
    let mut offset = 0.0f64;
    let mut glyphs: HashMap<char, Vec<OdbStrokeLine>> = HashMap::new();
    let mut current_char: Option<char> = None;
    let mut current_lines: Vec<OdbStrokeLine> = Vec::new();

    for raw_line in normalized_lines(text) {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }

        if let Some(rest) = trimmed.strip_prefix("XSIZE")
            && rest.starts_with(char::is_whitespace)
        {
            if let Ok(v) = rest.trim().parse::<f64>()
                && v.is_finite()
                && v > 0.0
            {
                xsize = v;
            }
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("YSIZE")
            && rest.starts_with(char::is_whitespace)
        {
            if let Ok(v) = rest.trim().parse::<f64>()
                && v.is_finite()
                && v > 0.0
            {
                ysize = v;
            }
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("OFFSET")
            && rest.starts_with(char::is_whitespace)
        {
            if let Ok(v) = rest.trim().parse::<f64>()
                && v.is_finite()
            {
                offset = v;
            }
            continue;
        }

        if trimmed == "ECHAR" || trimmed.starts_with("ECHAR ") {
            if let Some(ch) = current_char.take() {
                glyphs.insert(ch, std::mem::take(&mut current_lines));
            }
            continue;
        }

        // `CHAR <c>` or `CHAR<c>` (spec example shows `CHAR!` and `CHAR ~`, and `CHAR  ` for space).
        if let Some(after_char) = raw_line
            .trim_start()
            .strip_prefix("CHAR")
            .or_else(|| raw_line.trim_start().strip_prefix("char"))
        {
            if let Some(prev) = current_char.take() {
                glyphs.insert(prev, std::mem::take(&mut current_lines));
            }
            let ch = if let Some(after_sp) = after_char.strip_prefix(' ') {
                after_sp.chars().next().unwrap_or(' ')
            } else {
                after_char.chars().next().unwrap_or(' ')
            };
            current_char = Some(ch);
            current_lines.clear();
            continue;
        }

        if let Some(rest) = trimmed
            .strip_prefix("LINE")
            .filter(|r| r.starts_with(char::is_whitespace))
        {
            if current_char.is_none() {
                continue;
            }
            let toks: Vec<&str> = rest.split_whitespace().collect();
            if toks.len() < 4 {
                continue;
            }
            let (Ok(xs), Ok(ys), Ok(xe), Ok(ye)) = (
                toks[0].parse::<f64>(),
                toks[1].parse::<f64>(),
                toks[2].parse::<f64>(),
                toks[3].parse::<f64>(),
            ) else {
                continue;
            };
            if !(xs.is_finite() && ys.is_finite() && xe.is_finite() && ye.is_finite()) {
                continue;
            }
            let polarity = toks
                .get(4)
                .map(|p| {
                    if p.eq_ignore_ascii_case("N") {
                        Polarity::Clear
                    } else {
                        Polarity::Dark
                    }
                })
                .unwrap_or(Polarity::Dark);
            let cap_style = toks
                .get(5)
                .map(|s| {
                    if s.eq_ignore_ascii_case("S") {
                        CapStyle::Square
                    } else {
                        CapStyle::Round
                    }
                })
                .unwrap_or(CapStyle::Round);
            let width = toks
                .get(6)
                .and_then(|w| w.parse::<f64>().ok())
                .filter(|w| w.is_finite() && *w > 0.0)
                .unwrap_or(0.0);

            current_lines.push(OdbStrokeLine {
                xs,
                ys,
                xe,
                ye,
                polarity,
                cap_style,
                width,
            });
        }
    }

    if let Some(ch) = current_char.take() {
        glyphs.insert(ch, current_lines);
    }

    OdbStrokeFont {
        xsize,
        ysize,
        offset,
        glyphs,
    }
}

/// Parsed ODB++ `T` (text) feature record.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedTextRecord {
    pub x_nm: i64,
    pub y_nm: i64,
    pub font_name: String,
    pub polarity: Polarity,
    pub transform: ApertureTransform,
    pub xsize_nm: i64,
    pub ysize_nm: i64,
    pub width_nm: i64,
    pub text: String,
    pub version: u8,
    pub attr_str: String,
}

/// Parse an ODB++ `T` (text) feature record line:
/// `T <x> <y> <font> <polarity> <orient_def> <xsize> <ysize> <width_factor> '<text>' <version>;<attrs>;ID=<id>`
pub fn parse_text_record(line: &str, units: OdbUnits) -> Option<ParsedTextRecord> {
    let rest = line.strip_prefix('T')?.trim_start();
    let (prefix, quoted_text, suffix) = split_quoted_payload(rest)?;

    let toks: Vec<&str> = prefix.split_whitespace().collect();
    // Minimum prefix: x y font pol orient(1) xsize ysize width_factor = 8 tokens
    if toks.len() < 8 {
        return None;
    }
    let x: f64 = toks[0].parse().ok()?;
    let y: f64 = toks[1].parse().ok()?;
    if !x.is_finite() || !y.is_finite() {
        return None;
    }
    let font_name = toks[2].to_string();
    let polarity = if toks[3].eq_ignore_ascii_case("N") {
        Polarity::Clear
    } else {
        Polarity::Dark
    };

    let mut cursor = 4usize;
    let transform = parse_orient_def(&toks, &mut cursor)?;
    if toks.len() < cursor + 3 {
        return None;
    }
    let xsize: f64 = toks[cursor].parse().ok()?;
    let ysize: f64 = toks[cursor + 1].parse().ok()?;
    let width_factor: f64 = toks[cursor + 2].parse().ok()?;
    if !(xsize.is_finite() && ysize.is_finite() && width_factor.is_finite()) {
        return None;
    }

    let xsize_nm = units.coord_to_nm(xsize).abs();
    let ysize_nm = units.coord_to_nm(ysize).abs();
    let raw_width_nm = (width_factor * TEXT_WIDTH_FACTOR_UNIT_NM).round() as i64;
    let width_nm = if raw_width_nm > 0 {
        raw_width_nm
    } else {
        (ysize_nm / 10).max(MIN_STROKE_WIDTH_NM)
    };

    let (ver_part, attr_str, _) = split_record_suffix(suffix.trim_start());
    let version = ver_part
        .split_whitespace()
        .next()
        .and_then(|v| v.parse::<u8>().ok())
        .unwrap_or(1);

    Some(ParsedTextRecord {
        x_nm: units.coord_to_nm(x),
        y_nm: units.coord_to_nm(y),
        font_name,
        polarity,
        transform,
        xsize_nm,
        ysize_nm,
        width_nm,
        text: quoted_text,
        version,
        attr_str: attr_str.to_string(),
    })
}

/// Expand ODB++ dynamic text variables (`$$JOB`, `$$STEP`, `$$LAYER`, `$$X`, `$$Y`, `$$X_MM`, `$$Y_MM`).
pub fn expand_dynamic_text(raw: &str, x_nm: i64, y_nm: i64, ctx: &TextExpandContext<'_>) -> String {
    if !raw.contains("$$") {
        return raw.to_string();
    }
    let mut s = raw.to_string();
    if let Some(job) = ctx.job_name {
        s = s.replace("$$JOB", job);
    }
    if let Some(step) = ctx.step_name {
        s = s.replace("$$STEP", step);
    }
    if let Some(layer) = ctx.layer_name {
        s = s.replace("$$LAYER", layer);
    }
    if s.contains("$$X_MM") {
        s = s.replace("$$X_MM", &format!("{:.3}", x_nm as f64 / 1_000_000.0));
    }
    if s.contains("$$Y_MM") {
        s = s.replace("$$Y_MM", &format!("{:.3}", y_nm as f64 / 1_000_000.0));
    }
    if s.contains("$$X") {
        s = s.replace("$$X", &format!("{:.4}", x_nm as f64 / 25_400_000.0));
    }
    if s.contains("$$Y") {
        s = s.replace("$$Y", &format!("{:.4}", y_nm as f64 / 25_400_000.0));
    }
    s
}

/// Lower a parsed ODB++ `T` record into [`PrimitiveKind::TraceSegment`] primitives using `font`.
pub fn lower_text_record(
    rec: &ParsedTextRecord,
    font: &OdbStrokeFont,
    ctx: &TextExpandContext<'_>,
    meta_id: MetaId,
    draw_order: &mut u32,
    out: &mut Vec<Primitive>,
) {
    if rec.xsize_nm <= 0 || rec.ysize_nm <= 0 || rec.text.is_empty() {
        return;
    }
    let expanded = expand_dynamic_text(&rec.text, rec.x_nm, rec.y_nm, ctx);
    let origin = PointNm::new(rec.x_nm, rec.y_nm);
    let sx = (rec.xsize_nm as f64) / font.cell_x();
    let sy = (rec.ysize_nm as f64) / font.cell_y();
    let fallback = builtin_standard_font();

    // For version == 0, shift local X so the lower-left of the first character's actual glyph
    // bounding box coincides with the insertion point (spec p. 183).
    let version0_x_shift = if rec.version == 0 {
        expanded
            .chars()
            .next()
            .and_then(|ch| lookup_glyph(font, fallback, ch))
            .and_then(|lines| {
                lines
                    .iter()
                    .map(|l| l.xs.min(l.xe))
                    .reduce(f64::min)
                    .map(|min_x| min_x * sx)
            })
            .unwrap_or(0.0)
    } else {
        0.0
    };

    for (char_idx, ch) in expanded.chars().enumerate() {
        if ch == ' ' {
            continue;
        }
        let Some((lines, use_fallback)) = lookup_glyph_with_source(font, fallback, ch) else {
            continue;
        };
        let (char_sx, char_sy) = if use_fallback {
            (
                (rec.xsize_nm as f64) / fallback.cell_x(),
                (rec.ysize_nm as f64) / fallback.cell_y(),
            )
        } else {
            (sx, sy)
        };
        let x_advance = (char_idx as f64) * (rec.xsize_nm as f64) - version0_x_shift;

        for seg in lines {
            let local_start = PointNm::new(
                (x_advance + seg.xs * char_sx).round() as i64,
                (seg.ys * char_sy).round() as i64,
            );
            let local_end = PointNm::new(
                (x_advance + seg.xe * char_sx).round() as i64,
                (seg.ye * char_sy).round() as i64,
            );
            let start = rec.transform.apply_point_with_offset(local_start, origin);
            let end = rec.transform.apply_point_with_offset(local_end, origin);
            let eff_pol = if seg.polarity == Polarity::Clear {
                rec.polarity.toggled()
            } else {
                rec.polarity
            };
            out.push(Primitive {
                polarity: eff_pol,
                draw_order: *draw_order,
                meta_id,
                kind: PrimitiveKind::TraceSegment {
                    start,
                    end,
                    width_nm: rec.width_nm,
                    cap_style: seg.cap_style,
                },
            });
            *draw_order += 1;
        }
    }
}

fn lookup_glyph<'a>(
    font: &'a OdbStrokeFont,
    fallback: &'a OdbStrokeFont,
    ch: char,
) -> Option<&'a [OdbStrokeLine]> {
    lookup_glyph_with_source(font, fallback, ch).map(|(lines, _)| lines)
}

fn lookup_glyph_with_source<'a>(
    font: &'a OdbStrokeFont,
    fallback: &'a OdbStrokeFont,
    ch: char,
) -> Option<(&'a [OdbStrokeLine], bool)> {
    if let Some(lines) = font.glyphs.get(&ch) {
        return Some((lines.as_slice(), false));
    }
    let upper = ch.to_ascii_uppercase();
    if upper != ch
        && let Some(lines) = font.glyphs.get(&upper)
    {
        return Some((lines.as_slice(), false));
    }
    if let Some(lines) = fallback.glyphs.get(&ch) {
        return Some((lines.as_slice(), true));
    }
    if upper != ch
        && let Some(lines) = fallback.glyphs.get(&upper)
    {
        return Some((lines.as_slice(), true));
    }
    None
}

/// Parsed ODB++ `B` (barcode) feature record.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedBarcodeRecord {
    pub x_nm: i64,
    pub y_nm: i64,
    pub barcode_type: String,
    pub font_name: String,
    pub polarity: Polarity,
    pub transform: ApertureTransform,
    pub elem_width_nm: i64,
    pub height_nm: i64,
    pub full_ascii: bool,
    pub checksum: bool,
    pub inverted_bg: bool,
    pub add_text: bool,
    pub text_on_top: bool,
    pub text: String,
    pub attr_str: String,
}

/// Parse an ODB++ `B` (barcode) feature record line:
/// `B <x> <y> <barcode> <font> <polarity> <orient_def> E <w> <h> <fasc> <cs> <bg> <astr> <astr_pos> '<text>';<attrs>;ID=<id>`
pub fn parse_barcode_record(line: &str, units: OdbUnits) -> Option<ParsedBarcodeRecord> {
    let rest = line.strip_prefix('B')?.trim_start();
    let (prefix, quoted_text, suffix) = split_quoted_payload(rest)?;

    let toks: Vec<&str> = prefix.split_whitespace().collect();
    // Minimum prefix: x y barcode font pol orient(1) E w h fasc cs bg astr astr_pos = 14 tokens
    if toks.len() < 14 {
        return None;
    }
    let x: f64 = toks[0].parse().ok()?;
    let y: f64 = toks[1].parse().ok()?;
    if !x.is_finite() || !y.is_finite() {
        return None;
    }
    let barcode_type = toks[2].to_string();
    let font_name = toks[3].to_string();
    let polarity = if toks[4].eq_ignore_ascii_case("N") {
        Polarity::Clear
    } else {
        Polarity::Dark
    };

    let mut cursor = 5usize;
    let transform = parse_orient_def(&toks, &mut cursor)?;

    // Optional constant 'E' token (reserved per spec, present in all standard exports)
    if toks
        .get(cursor)
        .is_some_and(|t| t.eq_ignore_ascii_case("E"))
    {
        cursor += 1;
    }

    if toks.len() < cursor + 7 {
        return None;
    }
    let w: f64 = toks[cursor].parse().ok()?;
    let h: f64 = toks[cursor + 1].parse().ok()?;
    if !w.is_finite() || !h.is_finite() {
        return None;
    }
    let full_ascii = toks[cursor + 2].eq_ignore_ascii_case("Y");
    let checksum = toks[cursor + 3].eq_ignore_ascii_case("Y");
    let inverted_bg = toks[cursor + 4].eq_ignore_ascii_case("Y");
    let add_text = toks[cursor + 5].eq_ignore_ascii_case("Y");
    let text_on_top = !toks[cursor + 6].eq_ignore_ascii_case("B");

    let (_, attr_str, _) = split_record_suffix(suffix.trim_start());

    Some(ParsedBarcodeRecord {
        x_nm: units.coord_to_nm(x),
        y_nm: units.coord_to_nm(y),
        barcode_type,
        font_name,
        polarity,
        transform,
        elem_width_nm: units.coord_to_nm(w).abs(),
        height_nm: units.coord_to_nm(h).abs(),
        full_ascii,
        checksum,
        inverted_bg,
        add_text,
        text_on_top,
        text: quoted_text,
        attr_str: attr_str.to_string(),
    })
}

/// Lower an ODB++ `B` (barcode) record into bar `Region`s (for Code 39 / `UPC39`) and
/// optional human-readable stroke text, or emit a diagnostic warning + fallback for unknown types.
#[allow(clippy::too_many_arguments)]
pub fn lower_barcode_record(
    rec: &ParsedBarcodeRecord,
    font: &OdbStrokeFont,
    ctx: &TextExpandContext<'_>,
    meta_id: MetaId,
    draw_order: &mut u32,
    out: &mut Vec<Primitive>,
    warnings: &mut Vec<ParseWarning>,
    source_name: &str,
    line_no: Option<u32>,
) {
    let expanded = expand_dynamic_text(&rec.text, rec.x_nm, rec.y_nm, ctx);
    let origin = PointNm::new(rec.x_nm, rec.y_nm);
    let narrow_w = rec.elem_width_nm.max(MIN_STROKE_WIDTH_NM);
    let bar_h = rec.height_nm.max(narrow_w);

    let is_code39 = rec.barcode_type.eq_ignore_ascii_case("UPC39")
        || rec.barcode_type.eq_ignore_ascii_case("CODE39");

    if !is_code39 {
        warnings.push(ParseWarning {
            file: source_name.to_string(),
            line: line_no,
            severity: WarningSeverity::Info,
            category: WarningCategory::Syntax,
            message: format!(
                "Unsupported ODB++ barcode type '{}'; rendered fallback outline/label",
                rec.barcode_type
            ),
            location_nm: Some(origin),
        });
        let est_w = ((expanded.len().max(4) as i64) * narrow_w * 12).max(bar_h);
        emit_barcode_rect(
            0,
            0,
            est_w,
            bar_h,
            origin,
            rec.transform,
            rec.polarity,
            meta_id,
            draw_order,
            out,
        );
        if rec.add_text && !expanded.is_empty() {
            emit_barcode_label(
                rec, &expanded, est_w, bar_h, font, ctx, meta_id, draw_order, out,
            );
        }
        return;
    }

    // Encode Code 39: `*` + payload + optional mod-43 checksum + `*`
    let mut symbols: Vec<char> = Vec::with_capacity(expanded.len() + 3);
    symbols.push('*');
    let mut checksum_acc: usize = 0;
    for ch in expanded.chars() {
        let up = ch.to_ascii_uppercase();
        if let Some(val) = code39_value(up) {
            symbols.push(up);
            checksum_acc += val;
        } else {
            symbols.push(' ');
        }
    }
    if rec.checksum {
        symbols.push(CODE39_ALPHABET[checksum_acc % 43]);
    }
    symbols.push('*');

    // Compute bar X-intervals in local coordinates (wide = 3 * narrow, inter-char gap = 1 * narrow).
    let wide_w = narrow_w * 3;
    let mut bars: Vec<(i64, i64)> = Vec::new();
    let mut cur_x: i64 = 0;
    for (idx, &sym) in symbols.iter().enumerate() {
        if idx > 0 {
            cur_x += narrow_w; // inter-character narrow space
        }
        let pat = code39_pattern(sym);
        for (elem_idx, &is_wide) in pat.iter().enumerate() {
            let w = if is_wide { wide_w } else { narrow_w };
            if elem_idx % 2 == 0 {
                bars.push((cur_x, cur_x + w));
            }
            cur_x += w;
        }
    }
    let total_w = cur_x;

    // Inverted background: emit a solid background box first, then clear the bars inside it.
    let bar_pol = if rec.inverted_bg {
        let pad = narrow_w * 2;
        emit_barcode_rect(
            -pad,
            -pad,
            total_w + pad,
            bar_h + pad,
            origin,
            rec.transform,
            rec.polarity,
            meta_id,
            draw_order,
            out,
        );
        rec.polarity.toggled()
    } else {
        rec.polarity
    };

    for (x0, x1) in bars {
        emit_barcode_rect(
            x0,
            0,
            x1,
            bar_h,
            origin,
            rec.transform,
            bar_pol,
            meta_id,
            draw_order,
            out,
        );
    }

    if rec.add_text && !expanded.is_empty() {
        emit_barcode_label(
            rec, &expanded, total_w, bar_h, font, ctx, meta_id, draw_order, out,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_barcode_label(
    rec: &ParsedBarcodeRecord,
    expanded: &str,
    total_w: i64,
    bar_h: i64,
    font: &OdbStrokeFont,
    ctx: &TextExpandContext<'_>,
    meta_id: MetaId,
    draw_order: &mut u32,
    out: &mut Vec<Primitive>,
) {
    let char_count = expanded.chars().count().max(1) as i64;
    let char_h = (bar_h / 4).max(MIN_STROKE_WIDTH_NM * 5);
    let char_w = ((total_w / char_count).min(char_h)).max(MIN_STROKE_WIDTH_NM * 4);
    let label_w = char_w * char_count;
    let local_x = ((total_w - label_w) / 2).max(0);
    let gap = (char_h / 3).max(MIN_STROKE_WIDTH_NM * 2);
    let local_y = if rec.text_on_top {
        bar_h + gap
    } else {
        -(char_h + gap)
    };
    let origin = PointNm::new(rec.x_nm, rec.y_nm);
    let world_pos = rec
        .transform
        .apply_point_with_offset(PointNm::new(local_x, local_y), origin);

    let text_rec = ParsedTextRecord {
        x_nm: world_pos.x,
        y_nm: world_pos.y,
        font_name: rec.font_name.clone(),
        polarity: rec.polarity,
        transform: rec.transform,
        xsize_nm: char_w,
        ysize_nm: char_h,
        width_nm: (char_h / 8).max(MIN_STROKE_WIDTH_NM),
        text: expanded.to_string(),
        version: 1,
        attr_str: String::new(),
    };
    lower_text_record(&text_rec, font, ctx, meta_id, draw_order, out);
}

#[allow(clippy::too_many_arguments)]
fn emit_barcode_rect(
    x0: i64,
    y0: i64,
    x1: i64,
    y1: i64,
    origin: PointNm,
    transform: ApertureTransform,
    polarity: Polarity,
    meta_id: MetaId,
    draw_order: &mut u32,
    out: &mut Vec<Primitive>,
) {
    let p0 = transform.apply_point_with_offset(PointNm::new(x0, y0), origin);
    let p1 = transform.apply_point_with_offset(PointNm::new(x1, y0), origin);
    let p2 = transform.apply_point_with_offset(PointNm::new(x1, y1), origin);
    let p3 = transform.apply_point_with_offset(PointNm::new(x0, y1), origin);
    let contour = Contour {
        segments: vec![
            ContourSegment::Line { start: p0, end: p1 },
            ContourSegment::Line { start: p1, end: p2 },
            ContourSegment::Line { start: p2, end: p3 },
            ContourSegment::Line { start: p3, end: p0 },
        ],
    };
    out.push(Primitive {
        polarity,
        draw_order: *draw_order,
        meta_id,
        kind: PrimitiveKind::Region {
            contours: vec![contour],
        },
    });
    *draw_order += 1;
}

/// Split `<prefix> '<quoted>' <suffix>` (or `"<quoted>"`), handling spaces and `;` inside quotes.
fn split_quoted_payload(s: &str) -> Option<(&str, String, &str)> {
    let bytes = s.as_bytes();
    let quote_start = bytes.iter().position(|&b| b == b'\'' || b == b'"')?;
    let quote_char = bytes[quote_start];
    let prefix = &s[..quote_start];
    let after_open = &s[quote_start + 1..];

    let mut payload = String::new();
    let mut chars = after_open.char_indices().peekable();
    while let Some((idx, ch)) = chars.next() {
        if ch as u32 == u32::from(quote_char) {
            // Handle escaped doubled quote `''`
            if chars
                .peek()
                .is_some_and(|&(_, next_ch)| next_ch as u32 == u32::from(quote_char))
            {
                chars.next();
                payload.push(ch);
                continue;
            }
            let suffix = &after_open[idx + ch.len_utf8()..];
            return Some((prefix, payload, suffix));
        }
        if ch == '\\'
            && let Some(&(_, next_ch)) = chars.peek()
            && next_ch as u32 == u32::from(quote_char)
        {
            chars.next();
            payload.push(next_ch);
            continue;
        }
        payload.push(ch);
    }
    None
}

// ---------------------------------------------------------------------------
// Code 39 (UPC39) lookup table
// ---------------------------------------------------------------------------

const CODE39_ALPHABET: [char; 43] = [
    '0', '1', '2', '3', '4', '5', '6', '7', '8', '9', 'A', 'B', 'C', 'D', 'E', 'F', 'G', 'H', 'I',
    'J', 'K', 'L', 'M', 'N', 'O', 'P', 'Q', 'R', 'S', 'T', 'U', 'V', 'W', 'X', 'Y', 'Z', '-', '.',
    ' ', '$', '/', '+', '%',
];

fn code39_value(ch: char) -> Option<usize> {
    CODE39_ALPHABET.iter().position(|&c| c == ch)
}

/// 9-element Code 39 pattern (`true` = wide, `false` = narrow; alternating bar/space starting with bar).
fn code39_pattern(ch: char) -> [bool; 9] {
    let bits: u16 = match ch {
        '0' => 0b000110100,
        '1' => 0b100100001,
        '2' => 0b001100001,
        '3' => 0b101100000,
        '4' => 0b000110001,
        '5' => 0b100110000,
        '6' => 0b001110000,
        '7' => 0b000100101,
        '8' => 0b100100100,
        '9' => 0b001100100,
        'A' => 0b100001001,
        'B' => 0b001001001,
        'C' => 0b101001000,
        'D' => 0b000011001,
        'E' => 0b100011000,
        'F' => 0b001011000,
        'G' => 0b000001101,
        'H' => 0b100001100,
        'I' => 0b001001100,
        'J' => 0b000011100,
        'K' => 0b100000011,
        'L' => 0b001000011,
        'M' => 0b101000010,
        'N' => 0b000010011,
        'O' => 0b100010010,
        'P' => 0b001010010,
        'Q' => 0b000000111,
        'R' => 0b100000110,
        'S' => 0b001000110,
        'T' => 0b000010110,
        'U' => 0b110000001,
        'V' => 0b011000001,
        'W' => 0b111000000,
        'X' => 0b010010001,
        'Y' => 0b110010000,
        'Z' => 0b011010000,
        '-' => 0b010000101,
        '.' => 0b110000100,
        ' ' => 0b011000100,
        '$' => 0b010101000,
        '/' => 0b010100010,
        '+' => 0b010001010,
        '%' => 0b000101010,
        '*' => 0b010010100,
        _ => 0b011000100, // space fallback
    };
    let mut out = [false; 9];
    for (i, slot) in out.iter_mut().enumerate() {
        *slot = ((bits >> (8 - i)) & 1) != 0;
    }
    out
}

// ---------------------------------------------------------------------------
// Built-in minimal ASCII stroke font (4x6 grid, cell 5x6) fallback
// ---------------------------------------------------------------------------

/// Built-in fallback stroke font used when `fonts/standard` is absent from the ODB++ archive.
pub fn builtin_standard_font() -> &'static OdbStrokeFont {
    static FONT: OnceLock<OdbStrokeFont> = OnceLock::new();
    FONT.get_or_init(build_builtin_font)
}

fn build_builtin_font() -> OdbStrokeFont {
    let mut glyphs: HashMap<char, Vec<OdbStrokeLine>> = HashMap::new();

    let mut add = |ch: char, segs: &[(f64, f64, f64, f64)]| {
        let lines = segs
            .iter()
            .map(|&(xs, ys, xe, ye)| OdbStrokeLine {
                xs,
                ys,
                xe,
                ye,
                polarity: Polarity::Dark,
                cap_style: CapStyle::Round,
                width: 0.4,
            })
            .collect();
        glyphs.insert(ch, lines);
    };

    // Digits 0-9 (4x6 glyph inside 5x6 cell)
    add(
        '0',
        &[
            (0., 1., 0., 5.),
            (0., 5., 1., 6.),
            (1., 6., 3., 6.),
            (3., 6., 4., 5.),
            (4., 5., 4., 1.),
            (4., 1., 3., 0.),
            (3., 0., 1., 0.),
            (1., 0., 0., 1.),
            (0.5, 1., 3.5, 5.),
        ],
    );
    add('1', &[(1., 5., 2., 6.), (2., 6., 2., 0.), (1., 0., 3., 0.)]);
    add(
        '2',
        &[
            (0., 5., 1., 6.),
            (1., 6., 3., 6.),
            (3., 6., 4., 5.),
            (4., 5., 4., 4.),
            (4., 4., 0., 0.),
            (0., 0., 4., 0.),
        ],
    );
    add(
        '3',
        &[
            (0., 5., 1., 6.),
            (1., 6., 3., 6.),
            (3., 6., 4., 5.),
            (4., 5., 4., 4.),
            (4., 4., 3., 3.),
            (2., 3., 3., 3.),
            (3., 3., 4., 2.),
            (4., 2., 4., 1.),
            (4., 1., 3., 0.),
            (3., 0., 1., 0.),
            (1., 0., 0., 1.),
        ],
    );
    add('4', &[(3., 0., 3., 6.), (3., 6., 0., 2.), (0., 2., 4., 2.)]);
    add(
        '5',
        &[
            (4., 6., 0., 6.),
            (0., 6., 0., 3.),
            (0., 3., 3., 3.),
            (3., 3., 4., 2.),
            (4., 2., 4., 1.),
            (4., 1., 3., 0.),
            (3., 0., 1., 0.),
            (1., 0., 0., 1.),
        ],
    );
    add(
        '6',
        &[
            (3., 6., 1., 6.),
            (1., 6., 0., 5.),
            (0., 5., 0., 1.),
            (0., 1., 1., 0.),
            (1., 0., 3., 0.),
            (3., 0., 4., 1.),
            (4., 1., 4., 2.),
            (4., 2., 3., 3.),
            (3., 3., 0., 3.),
        ],
    );
    add('7', &[(0., 6., 4., 6.), (4., 6., 1., 0.)]);
    add(
        '8',
        &[
            (1., 3., 0., 4.),
            (0., 4., 0., 5.),
            (0., 5., 1., 6.),
            (1., 6., 3., 6.),
            (3., 6., 4., 5.),
            (4., 5., 4., 4.),
            (4., 4., 3., 3.),
            (1., 3., 3., 3.),
            (1., 3., 0., 2.),
            (0., 2., 0., 1.),
            (0., 1., 1., 0.),
            (1., 0., 3., 0.),
            (3., 0., 4., 1.),
            (4., 1., 4., 2.),
            (4., 2., 3., 3.),
        ],
    );
    add(
        '9',
        &[
            (1., 0., 3., 0.),
            (3., 0., 4., 1.),
            (4., 1., 4., 5.),
            (4., 5., 3., 6.),
            (3., 6., 1., 6.),
            (1., 6., 0., 5.),
            (0., 5., 0., 4.),
            (0., 4., 1., 3.),
            (1., 3., 4., 3.),
        ],
    );

    // Uppercase A-Z
    add(
        'A',
        &[
            (0., 0., 0., 4.),
            (0., 4., 2., 6.),
            (2., 6., 4., 4.),
            (4., 4., 4., 0.),
            (0., 2., 4., 2.),
        ],
    );
    add(
        'B',
        &[
            (0., 0., 0., 6.),
            (0., 6., 3., 6.),
            (3., 6., 4., 5.),
            (4., 5., 4., 4.),
            (4., 4., 3., 3.),
            (0., 3., 3., 3.),
            (3., 3., 4., 2.),
            (4., 2., 4., 1.),
            (4., 1., 3., 0.),
            (3., 0., 0., 0.),
        ],
    );
    add(
        'C',
        &[
            (4., 5., 3., 6.),
            (3., 6., 1., 6.),
            (1., 6., 0., 5.),
            (0., 5., 0., 1.),
            (0., 1., 1., 0.),
            (1., 0., 3., 0.),
            (3., 0., 4., 1.),
        ],
    );
    add(
        'D',
        &[
            (0., 0., 0., 6.),
            (0., 6., 2.5, 6.),
            (2.5, 6., 4., 4.5),
            (4., 4.5, 4., 1.5),
            (4., 1.5, 2.5, 0.),
            (2.5, 0., 0., 0.),
        ],
    );
    add(
        'E',
        &[
            (4., 6., 0., 6.),
            (0., 6., 0., 0.),
            (0., 0., 4., 0.),
            (0., 3., 3., 3.),
        ],
    );
    add('F', &[(4., 6., 0., 6.), (0., 6., 0., 0.), (0., 3., 3., 3.)]);
    add(
        'G',
        &[
            (4., 5., 3., 6.),
            (3., 6., 1., 6.),
            (1., 6., 0., 5.),
            (0., 5., 0., 1.),
            (0., 1., 1., 0.),
            (1., 0., 3., 0.),
            (3., 0., 4., 1.),
            (4., 1., 4., 3.),
            (4., 3., 2., 3.),
        ],
    );
    add('H', &[(0., 0., 0., 6.), (4., 0., 4., 6.), (0., 3., 4., 3.)]);
    add('I', &[(1., 6., 3., 6.), (2., 6., 2., 0.), (1., 0., 3., 0.)]);
    add(
        'J',
        &[
            (1., 6., 4., 6.),
            (3., 6., 3., 1.),
            (3., 1., 2., 0.),
            (2., 0., 1., 0.),
            (1., 0., 0., 1.),
        ],
    );
    add(
        'K',
        &[(0., 0., 0., 6.), (4., 6., 0., 2.5), (1.5, 3.8, 4., 0.)],
    );
    add('L', &[(0., 6., 0., 0.), (0., 0., 4., 0.)]);
    add(
        'M',
        &[
            (0., 0., 0., 6.),
            (0., 6., 2., 3.),
            (2., 3., 4., 6.),
            (4., 6., 4., 0.),
        ],
    );
    add('N', &[(0., 0., 0., 6.), (0., 6., 4., 0.), (4., 0., 4., 6.)]);
    add(
        'O',
        &[
            (0., 1., 0., 5.),
            (0., 5., 1., 6.),
            (1., 6., 3., 6.),
            (3., 6., 4., 5.),
            (4., 5., 4., 1.),
            (4., 1., 3., 0.),
            (3., 0., 1., 0.),
            (1., 0., 0., 1.),
        ],
    );
    add(
        'P',
        &[
            (0., 0., 0., 6.),
            (0., 6., 3., 6.),
            (3., 6., 4., 5.),
            (4., 5., 4., 4.),
            (4., 4., 3., 3.),
            (3., 3., 0., 3.),
        ],
    );
    add(
        'Q',
        &[
            (0., 1., 0., 5.),
            (0., 5., 1., 6.),
            (1., 6., 3., 6.),
            (3., 6., 4., 5.),
            (4., 5., 4., 1.),
            (4., 1., 3., 0.),
            (3., 0., 1., 0.),
            (1., 0., 0., 1.),
            (2.5, 1.5, 4., 0.),
        ],
    );
    add(
        'R',
        &[
            (0., 0., 0., 6.),
            (0., 6., 3., 6.),
            (3., 6., 4., 5.),
            (4., 5., 4., 4.),
            (4., 4., 3., 3.),
            (3., 3., 0., 3.),
            (2., 3., 4., 0.),
        ],
    );
    add(
        'S',
        &[
            (4., 5., 3., 6.),
            (3., 6., 1., 6.),
            (1., 6., 0., 5.),
            (0., 5., 0., 4.),
            (0., 4., 1., 3.),
            (1., 3., 3., 3.),
            (3., 3., 4., 2.),
            (4., 2., 4., 1.),
            (4., 1., 3., 0.),
            (3., 0., 1., 0.),
            (1., 0., 0., 1.),
        ],
    );
    add('T', &[(0., 6., 4., 6.), (2., 6., 2., 0.)]);
    add(
        'U',
        &[
            (0., 6., 0., 1.),
            (0., 1., 1., 0.),
            (1., 0., 3., 0.),
            (3., 0., 4., 1.),
            (4., 1., 4., 6.),
        ],
    );
    add('V', &[(0., 6., 2., 0.), (2., 0., 4., 6.)]);
    add(
        'W',
        &[
            (0., 6., 0.8, 0.),
            (0.8, 0., 2., 3.),
            (2., 3., 3.2, 0.),
            (3.2, 0., 4., 6.),
        ],
    );
    add('X', &[(0., 6., 4., 0.), (0., 0., 4., 6.)]);
    add('Y', &[(0., 6., 2., 3.), (4., 6., 2., 3.), (2., 3., 2., 0.)]);
    add('Z', &[(0., 6., 4., 6.), (4., 6., 0., 0.), (0., 0., 4., 0.)]);

    // Punctuation & symbols
    add('-', &[(0.5, 3., 3.5, 3.)]);
    add('_', &[(0., 0., 4., 0.)]);
    add('+', &[(2., 1.5, 2., 4.5), (0.5, 3., 3.5, 3.)]);
    add('=', &[(0.5, 2., 3.5, 2.), (0.5, 4., 3.5, 4.)]);
    add('.', &[(2., 0., 2., 0.3)]);
    add(',', &[(2., 0.5, 1.5, -0.5)]);
    add(':', &[(2., 1.5, 2., 1.8), (2., 4.2, 2., 4.5)]);
    add(';', &[(2., 4.2, 2., 4.5), (2., 1.5, 1.5, 0.5)]);
    add('/', &[(0., 0., 4., 6.)]);
    add('\\', &[(0., 6., 4., 0.)]);
    add('!', &[(2., 6., 2., 2.), (2., 0., 2., 0.3)]);
    add(
        '?',
        &[
            (0.5, 5., 1.5, 6.),
            (1.5, 6., 3., 6.),
            (3., 6., 3.5, 5.),
            (3.5, 5., 2., 3.),
            (2., 3., 2., 2.),
            (2., 0., 2., 0.3),
        ],
    );
    add(
        '(',
        &[(3., 6., 1.5, 4.5), (1.5, 4.5, 1.5, 1.5), (1.5, 1.5, 3., 0.)],
    );
    add(
        ')',
        &[(1., 6., 2.5, 4.5), (2.5, 4.5, 2.5, 1.5), (2.5, 1.5, 1., 0.)],
    );
    add('[', &[(3., 6., 1., 6.), (1., 6., 1., 0.), (1., 0., 3., 0.)]);
    add(']', &[(1., 6., 3., 6.), (3., 6., 3., 0.), (3., 0., 1., 0.)]);
    add(
        '*',
        &[
            (2., 1.5, 2., 4.5),
            (0.7, 2.2, 3.3, 3.8),
            (0.7, 3.8, 3.3, 2.2),
        ],
    );
    add(
        '#',
        &[
            (1., 0., 1., 6.),
            (3., 0., 3., 6.),
            (0., 2., 4., 2.),
            (0., 4., 4., 4.),
        ],
    );
    add(
        '$',
        &[
            (3.5, 5., 1., 5.),
            (1., 5., 0.5, 4.),
            (0.5, 4., 3.5, 2.),
            (3.5, 2., 3., 1.),
            (3., 1., 0.5, 1.),
            (2., 6., 2., 0.),
        ],
    );
    add(
        '%',
        &[(0., 0., 4., 6.), (0.5, 5., 1., 5.), (3., 1., 3.5, 1.)],
    );
    add('\'', &[(2., 6., 2., 4.5)]);
    add('"', &[(1.2, 6., 1.2, 4.5), (2.8, 6., 2.8, 4.5)]);
    add('<', &[(3.5, 5., 0.5, 3.), (0.5, 3., 3.5, 1.)]);
    add('>', &[(0.5, 5., 3.5, 3.), (3.5, 3., 0.5, 1.)]);
    add(
        '@',
        &[
            (3., 2., 2., 2.),
            (2., 2., 1.5, 3.),
            (1.5, 3., 2.5, 4.),
            (2.5, 4., 3.5, 3.),
            (3.5, 3., 3.5, 1.5),
            (3.5, 1.5, 2., 0.5),
            (2., 0.5, 0.5, 1.5),
            (0.5, 1.5, 0.5, 4.5),
            (0.5, 4.5, 2., 5.5),
            (2., 5.5, 3.5, 4.5),
        ],
    );
    add(
        '&',
        &[
            (4., 0., 1., 4.),
            (1., 4., 1., 5.),
            (1., 5., 2., 6.),
            (2., 6., 3., 5.),
            (3., 5., 0.5, 2.),
            (0.5, 2., 0.5, 1.),
            (0.5, 1., 1.5, 0.),
            (1.5, 0., 4., 2.),
        ],
    );
    add('~', &[(0., 3., 1., 4.), (1., 4., 3., 2.), (3., 2., 4., 3.)]);
    add('^', &[(0.5, 4., 2., 6.), (2., 6., 3.5, 4.)]);
    add('|', &[(2., 0., 2., 6.)]);

    OdbStrokeFont {
        xsize: 4.0,
        ysize: 6.0,
        offset: 1.0,
        glyphs,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pcb_ir::MM_NM;

    #[test]
    fn parses_odb_standard_font_and_lowers_text_with_orient_and_mirror() {
        let font_src = "\
XSIZE 0.302000
YSIZE 0.302000
OFFSET 0.000000
CHAR!
LINE 0.000000 0.000000 0.000000 0.200000 P R 0.012000
LINE 0.000000 -0.100000 0.000000 -0.100000 P S 0.012000
ECHAR
CHAR A
LINE 0.000000 0.000000 0.151000 0.302000 P R 0.012000
LINE 0.151000 0.302000 0.302000 0.000000 P R 0.012000
ECHAR
";
        let font = parse_odb_font(font_src);
        assert!((font.xsize - 0.302).abs() < 1e-6);
        assert_eq!(font.glyphs.get(&'!').unwrap().len(), 2);
        assert_eq!(font.glyphs.get(&'A').unwrap().len(), 2);

        // Text with semicolon inside quotes, 90° CW rotation (orient_def = 1), width_factor = 0.5 (6 mils)
        let line = "T 10 20 standard P 1 2.0 3.0 0.5 'A!;' 1;0;ID=42";
        let rec = parse_text_record(line, OdbUnits::Mm).expect("valid T record");
        assert_eq!(rec.x_nm, 10 * MM_NM);
        assert_eq!(rec.y_nm, 20 * MM_NM);
        assert_eq!(rec.text, "A!;");
        assert_eq!(rec.width_nm, 152_400); // 0.5 * 12 mils = 6 mils = 152.4 µm
        assert_eq!(rec.transform.rotation_udeg, 270_000_000); // 90° CW = 270° CCW

        let mut prims = Vec::new();
        let mut draw_order = 0;
        lower_text_record(
            &rec,
            &font,
            &TextExpandContext::default(),
            MetaId::NONE,
            &mut draw_order,
            &mut prims,
        );
        // 'A' (2 segs) + '!' (2 segs) + ';' (2 segs from builtin fallback) = 6 TraceSegments
        assert_eq!(prims.len(), 6);
        assert!(prims.iter().all(|p| matches!(
            p.kind,
            PrimitiveKind::TraceSegment {
                width_nm: 152_400,
                ..
            }
        )));
        // First segment of 'A': local (0, 0) -> (1mm, 3mm). Under 90° CW around origin + (10, 20):
        // (x, y) -> (y, -x) => (10, 20) -> (13, 19) mm
        match &prims[0].kind {
            PrimitiveKind::TraceSegment { start, end, .. } => {
                assert_eq!(*start, PointNm::new(10 * MM_NM, 20 * MM_NM));
                assert_eq!(*end, PointNm::new(13 * MM_NM, 19 * MM_NM));
            }
            other => panic!("expected TraceSegment, got {other:?}"),
        }
    }

    #[test]
    fn parses_and_lowers_code39_barcode_with_label_and_unknown_fallback() {
        let font = builtin_standard_font();
        let line = "B 5 10 UPC39 standard P 8 0 E 0.25 4.0 N Y Y Y T 'AB1';0;ID=7";
        let rec = parse_barcode_record(line, OdbUnits::Mm).expect("valid B record");
        assert_eq!(rec.barcode_type, "UPC39");
        assert_eq!(rec.text, "AB1");
        assert!(rec.checksum);
        assert!(rec.inverted_bg);
        assert!(rec.add_text);
        assert!(rec.text_on_top);

        let mut prims = Vec::new();
        let mut warnings = Vec::new();
        let mut draw_order = 0;
        lower_barcode_record(
            &rec,
            font,
            &TextExpandContext::default(),
            MetaId::NONE,
            &mut draw_order,
            &mut prims,
            &mut warnings,
            "test",
            Some(1),
        );
        assert!(warnings.is_empty());
        // 1 dark bg Region + (6 symbols * 5 bars = 30) clear bar Regions + text TraceSegments
        let regions = prims
            .iter()
            .filter(|p| matches!(p.kind, PrimitiveKind::Region { .. }))
            .count();
        let strokes = prims
            .iter()
            .filter(|p| matches!(p.kind, PrimitiveKind::TraceSegment { .. }))
            .count();
        assert_eq!(regions, 31);
        assert!(strokes > 0);
        assert_eq!(prims[0].polarity, Polarity::Dark);
        assert_eq!(prims[1].polarity, Polarity::Clear);

        // Unknown barcode type should emit an Info warning and fallback outline
        let unknown = parse_barcode_record(
            "B 0 0 QR2D standard P 0 E 0.2 2.0 N N N N B 'XYZ'",
            OdbUnits::Mm,
        )
        .unwrap();
        let mut u_prims = Vec::new();
        let mut u_warns = Vec::new();
        lower_barcode_record(
            &unknown,
            font,
            &TextExpandContext::default(),
            MetaId::NONE,
            &mut draw_order,
            &mut u_prims,
            &mut u_warns,
            "test",
            Some(2),
        );
        assert_eq!(u_warns.len(), 1);
        assert_eq!(u_prims.len(), 1);
    }
}
