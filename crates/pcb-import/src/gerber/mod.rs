//! Byte-oriented (`&[u8]`) Gerber RS-274X / RS-274D / X2 / X3 and Cadence Allegro `.art` streaming parser.

mod commands;
mod extended;
mod lexer;
mod transforms;

#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};

use pcb_geom::{compute_layer_bbox, compute_primitives_bbox};
use pcb_ir::coords::{inch_to_nm, mm_to_nm};
use pcb_ir::{
    ApertureId, ApertureTransform, BlockId, Contour, CoordinateFormat, FormatOrigin,
    GerberCodeStats, Layer, LayerId, LayerParseStats, LayerRole, LegacyGerberMeta, MetaId,
    MetaTable, ParseWarning, PointNm, Polarity, Primitive, PrimitiveKind, SymbolId, SymbolInterner,
    WarningCategory, WarningSeverity,
};

use crate::Units;
use crate::ZeroSuppression;
use crate::allegro::{AllegroArtParam, parse_allegro_g04_header};
use crate::gerber_macro::MacroTemplate;

pub use extended::parse_aper_function;
pub use lexer::{
    detect_gerber_format, detect_gerber_format_detailed, scan_gerber_eda_comment,
    scan_gerber_generation_software,
};

use transforms::{
    ImageJustifyAxis, LegacyImageTransform, PendingBBoxKnockout, rect_contour, translate_primitives,
};

/// Callback for resolving `%IF<filename>*%` include files relative to the import root.
pub type IncludeResolver<'r> = &'r dyn Fn(&str) -> Option<Vec<u8>>;

const MAX_INCLUDE_DEPTH: u8 = 10;
const MAX_RATE_LIMITED_WARNINGS: u32 = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InterpMode {
    Linear,
    CircularCw,
    CircularCcw,
}

#[derive(Debug, Clone, Copy)]
enum ApertureEntry {
    Standard(ApertureId),
    Block { block_id: BlockId, meta_id: MetaId },
    Undefined(i32),
    TentativeRs274d(ApertureId),
}

#[derive(Debug, Clone)]
struct OpenBlockFrame {
    d_code: i32,
    primitives: Vec<Primitive>,
    next_draw_order: u32,
}

#[derive(Debug, Clone)]
struct OpenSrFrame {
    nx: u32,
    ny: u32,
    step_x_nm: i64,
    step_y_nm: i64,
    primitives: Vec<Primitive>,
    next_draw_order: u32,
    legacy_tf: LegacyImageTransform,
}

#[derive(Debug, Clone, Default)]
struct ActiveAttrs {
    aper: HashMap<String, String>,
    obj: HashMap<String, String>,
}

/// Parse a single Gerber file from raw bytes (lossy UTF-8 / Windows-1252 comment handling).
#[allow(clippy::too_many_arguments)]
pub fn parse_gerber(
    bytes: &[u8],
    layer_id: LayerId,
    name: String,
    source_filename: String,
    role: LayerRole,
    interner: &mut SymbolInterner,
    meta: &mut MetaTable,
    warnings: &mut Vec<ParseWarning>,
) -> Layer {
    parse_gerber_with_art_param(
        bytes,
        layer_id,
        name,
        source_filename,
        role,
        None,
        None,
        interner,
        meta,
        warnings,
    )
}

/// Parse a Gerber file with optional companion Allegro `art_param.txt` defaults and
/// optional user `format_override` (which supersedes `%MO`/`%FS` directives when `Some`).
#[allow(clippy::too_many_arguments)]
pub fn parse_gerber_with_art_param(
    bytes: &[u8],
    layer_id: LayerId,
    name: String,
    source_filename: String,
    role: LayerRole,
    art_param: Option<&AllegroArtParam>,
    format_override: Option<CoordinateFormat>,
    interner: &mut SymbolInterner,
    meta: &mut MetaTable,
    warnings: &mut Vec<ParseWarning>,
) -> Layer {
    parse_gerber_with_options(
        bytes,
        layer_id,
        name,
        source_filename,
        role,
        art_param,
        format_override,
        None,
        interner,
        meta,
        warnings,
    )
}

/// Parse a Gerber file with optional companion Allegro `art_param.txt` defaults,
/// optional user `format_override`, and optional `%IF<filename>*%` include resolver.
#[allow(clippy::too_many_arguments)]
pub fn parse_gerber_with_options(
    bytes: &[u8],
    layer_id: LayerId,
    name: String,
    source_filename: String,
    role: LayerRole,
    art_param: Option<&AllegroArtParam>,
    format_override: Option<CoordinateFormat>,
    include_resolver: Option<IncludeResolver<'_>>,
    interner: &mut SymbolInterner,
    meta: &mut MetaTable,
    warnings: &mut Vec<ParseWarning>,
) -> Layer {
    let mut layer = Layer::new(layer_id, name, source_filename.clone(), role);

    // Check Allegro G04 header for Mode: Positive / Negative fallback.
    // On SolderMask layers, Allegro `Mode: Positive` plots mask openings as dark
    // (semantic `FilePolarity::Negative`), while `Mode: Negative` plots resist as dark.
    if let Some(hdr) = parse_allegro_g04_header(bytes)
        && let Some(mode_pol) = hdr.mode
    {
        layer.file_polarity = if matches!(role, LayerRole::SolderMask { .. }) {
            match mode_pol {
                pcb_ir::FilePolarity::Positive => pcb_ir::FilePolarity::Negative,
                pcb_ir::FilePolarity::Negative => pcb_ir::FilePolarity::Positive,
            }
        } else {
            mode_pol
        };
    }

    let mut parser = GerberParser::new(
        layer,
        art_param,
        format_override,
        include_resolver,
        interner,
        meta,
        warnings,
    );
    parser.parse_bytes(bytes);
    parser.finish()
}

struct GerberParser<'a> {
    layer: Layer,
    interner: &'a mut SymbolInterner,
    meta: &'a mut MetaTable,
    warnings: &'a mut Vec<ParseWarning>,
    include_resolver: Option<IncludeResolver<'a>>,
    include_depth: u8,
    current_file: String,

    // Format state
    units: Units,
    x_int: u8,
    x_dec: u8,
    y_int: u8,
    y_dec: u8,
    zero_suppression: ZeroSuppression,
    incremental: bool,
    format_locked: bool,
    had_art_param: bool,
    saw_fs: bool,
    saw_mo: bool,
    format_origin: FormatOrigin,

    // Graphics state
    interp: InterpMode,
    multi_quadrant: bool,
    polarity: Polarity,
    transform: ApertureTransform,
    legacy_tf: LegacyImageTransform,
    image_offset_a_nm: i64,
    image_offset_b_nm: i64,
    justify_a: ImageJustifyAxis,
    justify_b: ImageJustifyAxis,
    pending_bbox_knockouts: Vec<PendingBBoxKnockout>,
    current_pt: Option<PointNm>,
    current_aperture: Option<ApertureEntry>,
    /// Modal lamp state: initialized to `2` (D02 = move/lamp off) so bare coordinates
    /// before the first D-code update `current_pt` without drawing (`#36`).
    last_op_d_code: i32,
    in_region: bool,
    region_contours: Vec<Contour>,
    current_contour: Contour,
    region_start_pt: Option<PointNm>,
    active_level_name: Option<SymbolId>,

    // Tables & stats
    macros: HashMap<String, MacroTemplate>,
    d_code_map: HashMap<i32, ApertureEntry>,
    anisotropic_ap_cache: HashMap<(ApertureId, ApertureTransform, u64), ApertureId>,
    attrs: ActiveAttrs,
    block_stack: Vec<OpenBlockFrame>,
    open_sr: Option<OpenSrFrame>,
    next_draw_order: u32,
    saw_any_aperture_def: bool,
    used_rs274d_dummy: bool,
    saw_eof: bool,
    saw_m02: bool,
    after_m02_warned: bool,
    warned_zero_apertures: HashSet<ApertureId>,
    warned_legacy_dcodes: HashSet<i32>,
    warned_undefined_dcodes: HashSet<i32>,
    undefined_op_warn_count: u32,
    unknown_char_warn_count: u32,
    stats: GerberCodeStats,
    legacy_meta: LegacyGerberMeta,
    has_legacy_meta: bool,
    line_num: u32,
}

impl<'a> GerberParser<'a> {
    fn new(
        layer: Layer,
        art_param: Option<&AllegroArtParam>,
        format_override: Option<CoordinateFormat>,
        include_resolver: Option<IncludeResolver<'a>>,
        interner: &'a mut SymbolInterner,
        meta: &'a mut MetaTable,
        warnings: &'a mut Vec<ParseWarning>,
    ) -> Self {
        let current_file = layer.source_filename.clone();
        let had_art_param = art_param.is_some();
        let (units, int_d, dec_d, zs, format_locked, format_origin) =
            if let Some(ovr) = format_override {
                (
                    ovr.units,
                    ovr.integer_digits,
                    ovr.decimal_digits,
                    ovr.zero_suppression,
                    true,
                    FormatOrigin::UserOverride,
                )
            } else {
                let u = art_param
                    .and_then(|p| p.units)
                    .unwrap_or(Units::Millimeters);
                let i = art_param.and_then(|p| p.integer_digits).unwrap_or(3);
                let d = art_param.and_then(|p| p.decimal_digits).unwrap_or(6);
                let z = art_param
                    .and_then(|p| p.zero_suppression)
                    .unwrap_or(ZeroSuppression::Leading);
                let origin = if art_param.is_some() {
                    FormatOrigin::CompanionParam
                } else {
                    FormatOrigin::FileHeader
                };
                (u, i, d, z, false, origin)
            };

        Self {
            layer,
            interner,
            meta,
            warnings,
            include_resolver,
            include_depth: 0,
            current_file,
            units,
            x_int: int_d,
            x_dec: dec_d,
            y_int: int_d,
            y_dec: dec_d,
            zero_suppression: zs,
            incremental: false,
            format_locked,
            had_art_param,
            saw_fs: false,
            saw_mo: false,
            format_origin,
            interp: InterpMode::Linear,
            multi_quadrant: false,
            polarity: Polarity::Dark,
            transform: ApertureTransform::IDENTITY,
            legacy_tf: LegacyImageTransform::default(),
            image_offset_a_nm: 0,
            image_offset_b_nm: 0,
            justify_a: ImageJustifyAxis::None,
            justify_b: ImageJustifyAxis::None,
            pending_bbox_knockouts: Vec::new(),
            current_pt: Some(PointNm::ZERO),
            current_aperture: None,
            last_op_d_code: 2,
            in_region: false,
            region_contours: Vec::new(),
            current_contour: Contour::default(),
            region_start_pt: None,
            active_level_name: None,
            macros: HashMap::new(),
            d_code_map: HashMap::new(),
            anisotropic_ap_cache: HashMap::new(),
            attrs: ActiveAttrs::default(),
            block_stack: Vec::new(),
            open_sr: None,
            next_draw_order: 0,
            saw_any_aperture_def: false,
            used_rs274d_dummy: false,
            saw_eof: false,
            saw_m02: false,
            after_m02_warned: false,
            warned_zero_apertures: HashSet::new(),
            warned_legacy_dcodes: HashSet::new(),
            warned_undefined_dcodes: HashSet::new(),
            undefined_op_warn_count: 0,
            unknown_char_warn_count: 0,
            stats: GerberCodeStats::default(),
            legacy_meta: LegacyGerberMeta::default(),
            has_legacy_meta: false,
            line_num: 1,
        }
    }

    pub(super) fn parse_bytes(&mut self, bytes: &[u8]) {
        // Strip optional UTF-8 BOM
        let data = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
        let mut i = 0;
        let len = data.len();

        while i < len {
            let b = data[i];
            if let Some(adv) = consume_line_break(data, i) {
                self.line_num += 1;
                i += adv;
                continue;
            }
            if b.is_ascii_whitespace() {
                i += 1;
                continue;
            }

            if self.saw_m02 && !self.after_m02_warned && self.include_depth == 0 {
                self.after_m02_warned = true;
                self.warn(
                    WarningSeverity::Info,
                    WarningCategory::Syntax,
                    "Data found after M02*; continuing to parse concatenated Gerber stream".into(),
                );
            }

            if b == b'%' {
                // Extended command block `%...%`
                i += 1;
                let start = i;
                while i < len && data[i] != b'%' {
                    if let Some(adv) = consume_line_break(data, i) {
                        self.line_num += 1;
                        i += adv;
                        continue;
                    }
                    i += 1;
                }
                let block = &data[start..i];
                if i < len && data[i] == b'%' {
                    i += 1;
                }
                self.handle_extended_block(block);
            } else {
                // Word command terminated by `*` (with block-level `G04`/`G4` comment scanning
                // that consumes `%` inside comments up to `*`, per `#14`).
                let start = i;
                let mut hit_comment = false;
                while i < len && data[i] != b'*' && data[i] != b'%' {
                    if let Some(adv) = consume_line_break(data, i) {
                        self.line_num += 1;
                        i += adv;
                        continue;
                    }
                    if let Some(after_g04) = match_g04_at(data, i) {
                        // Execute any preceding word command before the mid-block `G04`/`G4`
                        let prefix = &data[start..i];
                        if !prefix.is_empty() {
                            self.handle_word_command(prefix);
                        }
                        *self.stats.g_codes.entry(4).or_insert(0) += 1;
                        i = after_g04;
                        while i < len && data[i] != b'*' {
                            if let Some(adv) = consume_line_break(data, i) {
                                self.line_num += 1;
                                i += adv;
                                continue;
                            }
                            i += 1;
                        }
                        if i < len && data[i] == b'*' {
                            i += 1;
                        } else {
                            self.warn(
                                WarningSeverity::Warning,
                                WarningCategory::Syntax,
                                "Unterminated G04 comment".into(),
                            );
                        }
                        hit_comment = true;
                        break;
                    }
                    i += 1;
                }
                if !hit_comment {
                    let cmd = &data[start..i];
                    if i < len && data[i] == b'*' {
                        i += 1;
                    }
                    self.handle_word_command(cmd);
                }
            }
        }
    }

    fn finish(mut self) -> Layer {
        // Implicitly close any unclosed region, SR, or AB blocks cleanly
        if self.in_region {
            self.finish_region();
        }
        if self.open_sr.is_some() {
            self.close_sr();
        }
        while !self.block_stack.is_empty() {
            self.close_ab();
        }

        if !self.saw_eof {
            self.warn(
                WarningSeverity::Warning,
                WarningCategory::Truncation,
                "Missing M02* end-of-file command".into(),
            );
        }

        if !self.format_locked && !self.had_art_param {
            if !self.saw_fs {
                self.warn(
                    WarningSeverity::Warning,
                    WarningCategory::Syntax,
                    "Missing %FS format specification; defaulted to 3:6 leading zero suppression"
                        .into(),
                );
            }
            if !self.saw_mo {
                self.warn(
                    WarningSeverity::Warning,
                    WarningCategory::Syntax,
                    "Missing %MO unit specification; defaulted to millimeters".into(),
                );
            }
        }

        // RS-274D detection (`#16`): zero `%AD` definitions + at least one dummy D-code draw/flash
        if !self.saw_any_aperture_def && self.used_rs274d_dummy {
            self.stats.is_rs274d = true;
            self.warn(
                WarningSeverity::Warning,
                WarningCategory::ZeroSizeAperture,
                "RS-274D file detected (no embedded aperture table); rendering undefined apertures as cosmetic hairlines".into(),
            );
        }

        // Recompute block bboxes first
        let blocks_len = self.layer.blocks.len();
        for idx in 0..blocks_len {
            let prims = self.layer.blocks[idx].primitives.clone();
            self.layer.blocks[idx].bbox = compute_primitives_bbox(&prims, &self.layer);
        }

        // Populate deferred bbox-relative `%KO` knockouts using dark-object bbox (`#78`)
        if !self.pending_bbox_knockouts.is_empty()
            && let Some(dark_bb) = compute_layer_bbox(&self.layer)
        {
            for ko in self.pending_bbox_knockouts.drain(..) {
                let bb = dark_bb.expand_by(ko.border_nm.max(0));
                if let Some(prim) = self.layer.primitives.get_mut(ko.prim_index) {
                    prim.polarity = ko.polarity;
                    prim.kind = PrimitiveKind::Region {
                        contours: vec![rect_contour(bb.min.x, bb.min.y, bb.max.x, bb.max.y)],
                    };
                }
            }
        }

        // Apply file-level `%IO` image offset (`#80`)
        if self.image_offset_a_nm != 0 || self.image_offset_b_nm != 0 {
            translate_primitives(
                &mut self.layer.primitives,
                self.image_offset_a_nm,
                self.image_offset_b_nm,
            );
        }

        // Apply `%IJ` image justify (`#79`) based on dark-object bbox
        if (self.justify_a != ImageJustifyAxis::None || self.justify_b != ImageJustifyAxis::None)
            && let Some(bb) = compute_layer_bbox(&self.layer)
        {
            let dx = match self.justify_a {
                ImageJustifyAxis::None => 0,
                ImageJustifyAxis::LowerLeft => -bb.min.x,
                ImageJustifyAxis::Center => -bb.center().x,
                ImageJustifyAxis::Offset(target) => target.saturating_sub(bb.min.x),
            };
            let dy = match self.justify_b {
                ImageJustifyAxis::None => 0,
                ImageJustifyAxis::LowerLeft => -bb.min.y,
                ImageJustifyAxis::Center => -bb.center().y,
                ImageJustifyAxis::Offset(target) => target.saturating_sub(bb.min.y),
            };
            translate_primitives(&mut self.layer.primitives, dx, dy);
        }

        // Final layer bbox (dark primitives only, `#87`)
        self.layer.bbox = compute_layer_bbox(&self.layer);
        self.layer.source_format = Some((
            CoordinateFormat {
                units: self.units,
                integer_digits: self.x_int,
                decimal_digits: self.x_dec,
                zero_suppression: self.zero_suppression,
            },
            self.format_origin,
        ));
        self.layer.parse_stats = Some(LayerParseStats::Gerber(self.stats));
        if self.has_legacy_meta {
            self.layer.legacy_meta = Some(self.legacy_meta);
        }
        self.layer
    }

    pub(super) fn warn(
        &mut self,
        severity: WarningSeverity,
        category: WarningCategory,
        message: String,
    ) {
        match severity {
            WarningSeverity::Error => self.stats.error_count += 1,
            WarningSeverity::Warning => self.stats.warning_count += 1,
            WarningSeverity::Info => {}
        }
        self.warnings.push(ParseWarning {
            file: self.current_file.clone(),
            line: Some(self.line_num),
            severity,
            category,
            message,
            location_nm: self.current_pt,
        });
    }

    pub(super) fn in_local_block(&self) -> bool {
        !self.block_stack.is_empty() || self.open_sr.is_some()
    }

    pub(super) fn active_legacy_tf(&self) -> LegacyImageTransform {
        if self.in_local_block() {
            LegacyImageTransform::default()
        } else {
            self.legacy_tf
        }
    }

    pub(super) fn push_primitive(&mut self, mut prim: Primitive) {
        if let Some(frame) = self.block_stack.last_mut() {
            prim.draw_order = frame.next_draw_order;
            frame.next_draw_order += 1;
            frame.primitives.push(prim);
        } else if let Some(sr) = self.open_sr.as_mut() {
            prim.draw_order = sr.next_draw_order;
            sr.next_draw_order += 1;
            sr.primitives.push(prim);
        } else {
            prim.draw_order = self.next_draw_order;
            self.next_draw_order += 1;
            self.layer.primitives.push(prim);
        }
    }

    pub(super) fn dim_to_nm(&self, v: f64) -> i64 {
        match self.units {
            Units::Millimeters => mm_to_nm(v),
            Units::Inches => inch_to_nm(v),
        }
    }

    pub(super) fn parse_coord(&self, raw: &str, int_digits: u8, dec_digits: u8) -> i64 {
        let s = raw.trim();
        if s.is_empty() {
            return 0;
        }
        // Handle explicit decimal point if present
        if s.contains('.') {
            return s.parse::<f64>().map(|v| self.dim_to_nm(v)).unwrap_or(0);
        }
        let (neg, digits) = if let Some(rest) = s.strip_prefix('-') {
            (true, rest)
        } else if let Some(rest) = s.strip_prefix('+') {
            (false, rest)
        } else {
            (false, s)
        };
        let total_digits = usize::from(int_digits) + usize::from(dec_digits);
        let value_i128: i128 = match self.zero_suppression {
            ZeroSuppression::Leading | ZeroSuppression::None => digits.parse::<i128>().unwrap_or(0),
            ZeroSuppression::Trailing => {
                let mut padded = digits.to_owned();
                while padded.len() < total_digits {
                    padded.push('0');
                }
                padded.parse::<i128>().unwrap_or(0)
            }
        };
        let scale_unit: i128 = match self.units {
            Units::Millimeters => 1_000_000,
            Units::Inches => 25_400_000,
        };
        let divisor: i128 = 10_i128.pow(u32::from(dec_digits.min(18)));
        let nm = (value_i128
            .saturating_mul(scale_unit)
            .saturating_add(divisor / 2))
            / divisor;
        let signed = if neg { nm.saturating_neg() } else { nm };
        signed.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64
    }
}

/// If `data[pos]` begins a physical line break (`\r\n`, `\n\r`, `\r`, or `\n`), return
/// the number of bytes to advance (`1` or `2`).
fn consume_line_break(data: &[u8], pos: usize) -> Option<usize> {
    match *data.get(pos)? {
        b'\r' => Some(if data.get(pos + 1) == Some(&b'\n') {
            2
        } else {
            1
        }),
        b'\n' => Some(if data.get(pos + 1) == Some(&b'\r') {
            2
        } else {
            1
        }),
        _ => None,
    }
}

/// Match `G04` or `G4` (case-insensitive, allowing space/tab after `G`) followed by a non-digit
/// or end of buffer. Returns the byte index immediately after the `4` if matched.
fn match_g04_at(data: &[u8], pos: usize) -> Option<usize> {
    let b = *data.get(pos)?;
    if b != b'G' && b != b'g' {
        return None;
    }
    let mut k = pos + 1;
    while k < data.len() && matches!(data[k], b' ' | b'\t') {
        k += 1;
    }
    let end = if data.get(k..k + 2) == Some(b"04") {
        k + 2
    } else if data.get(k) == Some(&b'4') {
        k + 1
    } else {
        return None;
    };
    if data.get(end).is_some_and(u8::is_ascii_digit) {
        return None;
    }
    Some(end)
}

/// Resolve an `%IF<filename>*%` include path relative to `parent_file`, blocking absolute
/// paths and `..` traversal outside the import root (`#43`).
pub(super) fn resolve_include_path(parent_file: &str, include_name: &str) -> Option<String> {
    let raw = include_name.trim().replace('\\', "/");
    if raw.is_empty() || raw.starts_with('/') {
        return None;
    }
    if raw.as_bytes().get(1) == Some(&b':') {
        return None;
    }
    let parent_norm = parent_file.replace('\\', "/");
    let mut stack: Vec<&str> = match parent_norm.rsplit_once('/') {
        Some((dir, _)) if !dir.is_empty() => dir.split('/').filter(|s| !s.is_empty()).collect(),
        _ => Vec::new(),
    };
    for seg in raw.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                stack.pop()?;
            }
            other => stack.push(other),
        }
    }
    if stack.is_empty() {
        return None;
    }
    Some(stack.join("/"))
}
