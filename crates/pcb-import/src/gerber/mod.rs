//! Byte-oriented (`&[u8]`) Gerber RS-274X / X2 / X3 and Cadence Allegro `.art` streaming parser.

mod commands;
mod extended;
mod lexer;

#[cfg(test)]
mod tests;

use std::collections::HashMap;

use pcb_geom::{compute_layer_bbox, compute_primitives_bbox};
use pcb_ir::coords::{inch_to_nm, mm_to_nm};
use pcb_ir::{
    ApertureId, ApertureTransform, BlockId, Contour, ContourSegment, CoordinateFormat,
    FormatOrigin, Layer, LayerId, LayerRole, MetaId, MetaTable, ParseWarning, PointNm, Polarity,
    Primitive, PrimitiveKind, SymbolInterner, WarningCategory, WarningSeverity,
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
}

#[derive(Debug, Clone, Default)]
struct ActiveAttrs {
    aper: HashMap<String, String>,
    obj: HashMap<String, String>,
}

/// Legacy Chapter 8 image transform state (`%MI%` -> `%SF%` -> `%OF%` -> `%IR%` -> `%AS%`).
#[derive(Debug, Clone, Copy)]
struct LegacyImageTransform {
    mirror_a: bool,
    mirror_b: bool,
    scale_a: f64,
    scale_b: f64,
    offset_a_nm: i64,
    offset_b_nm: i64,
    rotation_deg: i32,
    swap_axes: bool,
}

impl Default for LegacyImageTransform {
    fn default() -> Self {
        Self {
            mirror_a: false,
            mirror_b: false,
            scale_a: 1.0,
            scale_b: 1.0,
            offset_a_nm: 0,
            offset_b_nm: 0,
            rotation_deg: 0,
            swap_axes: false,
        }
    }
}

impl LegacyImageTransform {
    fn is_identity(&self) -> bool {
        !self.mirror_a
            && !self.mirror_b
            && (self.scale_a - 1.0).abs() < 1e-12
            && (self.scale_b - 1.0).abs() < 1e-12
            && self.offset_a_nm == 0
            && self.offset_b_nm == 0
            && self.rotation_deg % 360 == 0
            && !self.swap_axes
    }

    fn apply_point(&self, p: PointNm) -> PointNm {
        if self.is_identity() {
            return p;
        }
        // Ucamco §8.1.5 order: MI -> SF -> OF -> IR -> AS
        let mut a = p.x as f64;
        let mut b = p.y as f64;
        if self.mirror_a {
            a = -a;
        }
        if self.mirror_b {
            b = -b;
        }
        a *= self.scale_a;
        b *= self.scale_b;
        a += self.offset_a_nm as f64;
        b += self.offset_b_nm as f64;
        match self.rotation_deg.rem_euclid(360) {
            90 => {
                let na = -b;
                let nb = a;
                a = na;
                b = nb;
            }
            180 => {
                a = -a;
                b = -b;
            }
            270 => {
                let na = b;
                let nb = -a;
                a = na;
                b = nb;
            }
            _ => {}
        }
        if self.swap_axes {
            std::mem::swap(&mut a, &mut b);
        }
        PointNm::new(a.round() as i64, b.round() as i64)
    }

    fn is_odd_mirror(&self) -> bool {
        self.mirror_a ^ self.mirror_b ^ self.swap_axes
    }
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

    let mut parser = GerberParser::new(layer, art_param, format_override, interner, meta, warnings);
    parser.parse_bytes(bytes);
    parser.finish()
}

struct GerberParser<'a> {
    layer: Layer,
    interner: &'a mut SymbolInterner,
    meta: &'a mut MetaTable,
    warnings: &'a mut Vec<ParseWarning>,

    // Format state
    units: Units,
    x_int: u8,
    x_dec: u8,
    y_int: u8,
    y_dec: u8,
    zero_suppression: ZeroSuppression,
    incremental: bool,
    format_locked: bool,
    format_origin: FormatOrigin,

    // Graphics state
    interp: InterpMode,
    multi_quadrant: bool,
    polarity: Polarity,
    transform: ApertureTransform,
    legacy_tf: LegacyImageTransform,
    current_pt: Option<PointNm>,
    current_aperture: Option<ApertureEntry>,
    last_op_d_code: Option<i32>,
    in_region: bool,
    region_contours: Vec<Contour>,
    current_contour: Contour,
    region_start_pt: Option<PointNm>,

    // Tables
    macros: HashMap<String, MacroTemplate>,
    d_code_map: HashMap<i32, ApertureEntry>,
    attrs: ActiveAttrs,
    block_stack: Vec<OpenBlockFrame>,
    open_sr: Option<OpenSrFrame>,
    next_draw_order: u32,
    saw_m02: bool,
    warned_zero_apertures: std::collections::HashSet<ApertureId>,
    line_num: u32,
}

impl<'a> GerberParser<'a> {
    fn new(
        layer: Layer,
        art_param: Option<&AllegroArtParam>,
        format_override: Option<CoordinateFormat>,
        interner: &'a mut SymbolInterner,
        meta: &'a mut MetaTable,
        warnings: &'a mut Vec<ParseWarning>,
    ) -> Self {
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
            units,
            x_int: int_d,
            x_dec: dec_d,
            y_int: int_d,
            y_dec: dec_d,
            zero_suppression: zs,
            incremental: false,
            format_locked,
            format_origin,
            interp: InterpMode::Linear,
            multi_quadrant: false,
            polarity: Polarity::Dark,
            transform: ApertureTransform::IDENTITY,
            legacy_tf: LegacyImageTransform::default(),
            current_pt: Some(PointNm::ZERO),
            current_aperture: None,
            last_op_d_code: None,
            in_region: false,
            region_contours: Vec::new(),
            current_contour: Contour::default(),
            region_start_pt: None,
            macros: HashMap::new(),
            d_code_map: HashMap::new(),
            attrs: ActiveAttrs::default(),
            block_stack: Vec::new(),
            open_sr: None,
            next_draw_order: 0,
            saw_m02: false,
            warned_zero_apertures: std::collections::HashSet::new(),
            line_num: 1,
        }
    }

    fn parse_bytes(&mut self, bytes: &[u8]) {
        // Strip optional UTF-8 BOM
        let data = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
        let mut i = 0;
        let len = data.len();

        while i < len {
            let b = data[i];
            if b == b'\n' {
                self.line_num += 1;
                i += 1;
                continue;
            }
            if b.is_ascii_whitespace() {
                i += 1;
                continue;
            }

            if b == b'%' {
                // Extended command block `%...%`
                i += 1;
                let start = i;
                while i < len && data[i] != b'%' {
                    if data[i] == b'\n' {
                        self.line_num += 1;
                    }
                    i += 1;
                }
                let block = &data[start..i];
                if i < len && data[i] == b'%' {
                    i += 1;
                }
                self.handle_extended_block(block);
            } else {
                // Word command terminated by `*`
                let start = i;
                while i < len && data[i] != b'*' && data[i] != b'%' {
                    if data[i] == b'\n' {
                        self.line_num += 1;
                    }
                    i += 1;
                }
                let cmd = &data[start..i];
                if i < len && data[i] == b'*' {
                    i += 1;
                }
                self.handle_word_command(cmd);
                if self.saw_m02 {
                    break;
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

        if !self.saw_m02 {
            self.warn(
                WarningSeverity::Warning,
                WarningCategory::Truncation,
                "Missing M02* end-of-file command".into(),
            );
        }

        if !self.legacy_tf.is_identity() {
            apply_legacy_transform_to_primitives(&mut self.layer.primitives, self.legacy_tf);
            for b in &mut self.layer.blocks {
                apply_legacy_transform_to_primitives(&mut b.primitives, self.legacy_tf);
            }
        }

        // Recompute block bboxes and layer bbox
        let blocks_len = self.layer.blocks.len();
        for idx in 0..blocks_len {
            let prims = self.layer.blocks[idx].primitives.clone();
            self.layer.blocks[idx].bbox = compute_primitives_bbox(&prims, &self.layer);
        }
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
        self.layer
    }

    fn warn(&mut self, severity: WarningSeverity, category: WarningCategory, message: String) {
        self.warnings.push(ParseWarning {
            file: self.layer.source_filename.clone(),
            line: Some(self.line_num),
            severity,
            category,
            message,
            location_nm: self.current_pt,
        });
    }

    fn push_primitive(&mut self, mut prim: Primitive) {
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

    fn dim_to_nm(&self, v: f64) -> i64 {
        match self.units {
            Units::Millimeters => mm_to_nm(v),
            Units::Inches => inch_to_nm(v),
        }
    }

    fn parse_coord(&self, raw: &str, int_digits: u8, dec_digits: u8) -> i64 {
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

fn apply_legacy_transform_to_primitives(prims: &mut [Primitive], tf: LegacyImageTransform) {
    let flip_arc = tf.is_odd_mirror();
    for prim in prims {
        match &mut prim.kind {
            PrimitiveKind::Flash { position, .. } => {
                *position = tf.apply_point(*position);
            }
            PrimitiveKind::TraceSegment { start, end, .. } => {
                *start = tf.apply_point(*start);
                *end = tf.apply_point(*end);
            }
            PrimitiveKind::TraceArc {
                start,
                end,
                center,
                clockwise,
                ..
            } => {
                *start = tf.apply_point(*start);
                *end = tf.apply_point(*end);
                *center = tf.apply_point(*center);
                if flip_arc {
                    *clockwise = !*clockwise;
                }
            }
            PrimitiveKind::Region { contours } => {
                for c in contours {
                    for seg in &mut c.segments {
                        match seg {
                            ContourSegment::Line { start, end } => {
                                *start = tf.apply_point(*start);
                                *end = tf.apply_point(*end);
                            }
                            ContourSegment::Arc {
                                start,
                                end,
                                center,
                                clockwise,
                                ..
                            } => {
                                *start = tf.apply_point(*start);
                                *end = tf.apply_point(*end);
                                *center = tf.apply_point(*center);
                                if flip_arc {
                                    *clockwise = !*clockwise;
                                }
                            }
                        }
                    }
                }
            }
            PrimitiveKind::DrillHit { center, .. } => {
                *center = tf.apply_point(*center);
            }
            PrimitiveKind::DrillSlot { path, .. } => {
                for seg in path {
                    match seg {
                        ContourSegment::Line { start, end } => {
                            *start = tf.apply_point(*start);
                            *end = tf.apply_point(*end);
                        }
                        ContourSegment::Arc {
                            start,
                            end,
                            center,
                            clockwise,
                            ..
                        } => {
                            *start = tf.apply_point(*start);
                            *end = tf.apply_point(*end);
                            *center = tf.apply_point(*center);
                            if flip_arc {
                                *clockwise = !*clockwise;
                            }
                        }
                    }
                }
            }
            PrimitiveKind::BlockInstance { offset, .. } => {
                *offset = tf.apply_point(*offset);
            }
        }
    }
}
