//! Byte-oriented (`&[u8]`) Gerber RS-274X / X2 / X3 and Cadence Allegro `.art` streaming parser.

use std::collections::HashMap;

use pcb_geom::{compute_layer_bbox, compute_primitives_bbox, regular_polygon_ring};
use pcb_ir::coords::{inch_to_nm, mm_to_nm};
use pcb_ir::{
    AperFunction, ApertureDef, ApertureId, ApertureShape, ApertureTransform, BlockDef, BlockId,
    CapStyle, Contour, ContourSegment, CoordinateFormat, FeatureKind, FeatureMeta, FormatOrigin,
    Layer, LayerId, LayerRole, LayerSpan, MetaId, MetaTable, MirrorMode, MountType, NetRef,
    ParseWarning, PinRef, PointNm, Polarity, Primitive, PrimitiveKind, SymbolId, SymbolInterner,
    WarningCategory, WarningSeverity,
};
use smallvec::SmallVec;

use crate::FormatSource;
use crate::Units;
use crate::ZeroSuppression;
use crate::allegro::{AllegroArtParam, parse_allegro_g04_header};
use crate::gbrjob::{parse_file_function_str, parse_file_polarity_str};
use crate::gerber_macro::{MacroTemplate, evaluate_macro};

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

/// Scan Gerber header `%MO` / `%FS` directives (with `art_param.txt` fallback) to detect
/// the file's coordinate format without doing a full geometry parse.
pub fn detect_gerber_format(
    bytes: &[u8],
    art_param: Option<&AllegroArtParam>,
) -> (CoordinateFormat, FormatOrigin) {
    let (fmt, src, _) = detect_gerber_format_detailed(bytes, art_param);
    let origin = match src {
        FormatSource::AllegroArtParam => FormatOrigin::CompanionParam,
        _ => FormatOrigin::FileHeader,
    };
    (fmt, origin)
}

/// Detailed variant of [`detect_gerber_format`] that also returns a [`FormatSource`] and
/// human-readable provenance detail string explaining which directives or companion settings matched.
pub fn detect_gerber_format_detailed(
    bytes: &[u8],
    art_param: Option<&AllegroArtParam>,
) -> (CoordinateFormat, FormatSource, String) {
    let mut units = art_param
        .and_then(|p| p.units)
        .unwrap_or(Units::Millimeters);
    let mut int_d = art_param.and_then(|p| p.integer_digits).unwrap_or(3);
    let mut dec_d = art_param.and_then(|p| p.decimal_digits).unwrap_or(6);
    let mut zs = art_param
        .and_then(|p| p.zero_suppression)
        .unwrap_or(ZeroSuppression::Leading);
    let mut saw_mo: Option<&'static str> = None;
    let mut saw_fs: Option<String> = None;

    let data = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    // Scan the first 64 KiB (more than enough for all Gerber headers)
    let scan = &data[..data.len().min(65_536)];
    let mut i = 0;
    while i < scan.len() {
        if scan[i] == b'%' {
            i += 1;
            let start = i;
            while i < scan.len() && scan[i] != b'%' {
                i += 1;
            }
            let block = &scan[start..i];
            if i < scan.len() {
                i += 1;
            }
            let trimmed = trim_ascii_bytes(block);
            if trimmed.starts_with(b"AM") {
                continue;
            }
            for sub in trimmed.split(|&b| b == b'*') {
                let cmd = trim_ascii_bytes(sub);
                if cmd.len() < 2 {
                    continue;
                }
                let s = decode_lossy_bytes(cmd);
                let s = s.trim();
                if s.len() < 2 || !s.is_char_boundary(2) {
                    continue;
                }
                match &s[..2] {
                    "MO" => match &s[2..] {
                        "MM" => {
                            units = Units::Millimeters;
                            saw_mo = Some("%MOMM*");
                        }
                        "IN" => {
                            units = Units::Inches;
                            saw_mo = Some("%MOIN*");
                        }
                        _ => {}
                    },
                    "FS" => {
                        let b = &s.as_bytes()[2..];
                        let mut k = 0;
                        while k < b.len() {
                            match b[k] {
                                b'L' => zs = ZeroSuppression::Leading,
                                b'T' => zs = ZeroSuppression::Trailing,
                                b'X' if k + 2 < b.len() => {
                                    if let (Some(iv), Some(dv)) = (
                                        (b[k + 1] as char).to_digit(10),
                                        (b[k + 2] as char).to_digit(10),
                                    ) {
                                        int_d = iv as u8;
                                        dec_d = dv as u8;
                                    }
                                    k += 2;
                                }
                                _ => {}
                            }
                            k += 1;
                        }
                        saw_fs = Some(format!("%{s}*"));
                    }
                    _ => {}
                }
            }
            if saw_mo.is_some() && saw_fs.is_some() {
                break;
            }
        } else {
            i += 1;
        }
    }

    let fmt = CoordinateFormat {
        units,
        integer_digits: int_d,
        decimal_digits: dec_d,
        zero_suppression: zs,
    };

    let (source, detail) = match (saw_mo, saw_fs) {
        (Some(mo), Some(fs)) => (
            FormatSource::FileHeader,
            format!("File header ({mo}, {fs})"),
        ),
        (Some(mo), None) => {
            if art_param.and_then(|p| p.integer_digits).is_some() {
                (
                    FormatSource::AllegroArtParam,
                    format!("File header ({mo}) + art_param.txt ({int_d}:{dec_d})"),
                )
            } else {
                (
                    FormatSource::FileHeader,
                    format!("File header ({mo}; digits defaulted to {int_d}:{dec_d})"),
                )
            }
        }
        (None, Some(fs)) => {
            if art_param.and_then(|p| p.units).is_some() {
                (
                    FormatSource::AllegroArtParam,
                    format!("File header ({fs}) + art_param.txt (units)"),
                )
            } else {
                (
                    FormatSource::FileHeader,
                    format!("File header ({fs}; units defaulted to MM)"),
                )
            }
        }
        (None, None) => {
            if art_param.is_some() {
                (
                    FormatSource::AllegroArtParam,
                    format!("Allegro art_param.txt ({})", fmt.short_label()),
                )
            } else {
                (
                    FormatSource::DefaultFallback,
                    format!(
                        "Parser default (no %MO/%FS found; using {})",
                        fmt.short_label()
                    ),
                )
            }
        }
    };

    (fmt, source, detail)
}

/// Scan the leading header of a Gerber file for `%TF.GenerationSoftware,<vendor>,<app>,<ver>*%`
/// or KiCad-style `G04 #@! TF.GenerationSoftware,...*` comments.
pub fn scan_gerber_generation_software(bytes: &[u8]) -> Option<String> {
    let head = &bytes[..bytes.len().min(32_768)];
    let text = String::from_utf8_lossy(head);
    for part in text.split('%') {
        for cmd in part.split('*') {
            let c = cmd.trim();
            let val = c.strip_prefix("TF.GenerationSoftware,").or_else(|| {
                let g04 = c.strip_prefix("G04").or_else(|| c.strip_prefix("g04"))?;
                let attr = g04.trim_start().strip_prefix("#@!")?.trim();
                attr.strip_prefix("TF.GenerationSoftware,")
            });
            if let Some(raw) = val {
                let parts: Vec<&str> = raw
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .collect();
                if !parts.is_empty() {
                    return Some(parts.join(" "));
                }
            }
        }
    }
    None
}

/// Scan leading `G04` comments of a Gerber file for well-known EDA generator signatures
/// (e.g. `G04 PADS Layout ...`, `G04 Altium ...`, `G04 EAGLE ...`, `G04 KiCad ...`).
/// Returns `(eda_name, matched_comment)`.
pub fn scan_gerber_eda_comment(bytes: &[u8]) -> Option<(String, String)> {
    let head = &bytes[..bytes.len().min(16_384)];
    let text = String::from_utf8_lossy(head);
    for raw_line in text.lines() {
        let line = raw_line.trim();
        let Some(rest) = line
            .strip_prefix("G04")
            .or_else(|| line.strip_prefix("g04"))
        else {
            continue;
        };
        let comment = rest.trim_end_matches('*').trim();
        if comment.is_empty() {
            continue;
        }
        let upper = comment.to_ascii_uppercase();
        if upper.contains("PADS LAYOUT") {
            return Some(("PADS Layout".into(), comment.to_owned()));
        }
        if upper.contains("PADS POWERPCB") || upper.contains("POWERPCB") {
            return Some(("PADS PowerPCB".into(), comment.to_owned()));
        }
        if upper.contains("PADS PCB") || upper.contains("MENTOR GRAPHICS PADS") {
            return Some(("PADS".into(), comment.to_owned()));
        }
        if upper.contains("ALTIUM DESIGNER") || upper.contains("PROTEL") {
            return Some(("Altium Designer".into(), comment.to_owned()));
        }
        if upper.contains("KICAD") || upper.contains("PCBNEW") {
            return Some(("KiCad".into(), comment.to_owned()));
        }
        if upper.contains("EAGLE") && !upper.contains("BEAGLE") {
            return Some(("EAGLE".into(), comment.to_owned()));
        }
        if upper.contains("EASYEDA") {
            return Some(("EasyEDA".into(), comment.to_owned()));
        }
        if upper.contains("ORCAD") {
            return Some(("OrCAD".into(), comment.to_owned()));
        }
        if upper.contains("DIPTRACE") {
            return Some(("DipTrace".into(), comment.to_owned()));
        }
        if upper.contains("XPEDITION") || upper.contains("EXPEDITION PCB") {
            return Some(("Siemens Xpedition".into(), comment.to_owned()));
        }
        if upper.contains("ZUKEN") || upper.contains("CR-5000") || upper.contains("CR-8000") {
            return Some(("Zuken CR".into(), comment.to_owned()));
        }
    }
    None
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

    fn handle_extended_block(&mut self, raw: &[u8]) {
        let trimmed = trim_ascii_bytes(raw);
        if trimmed.is_empty() {
            return;
        }
        // `%AM<name>*...%` is a single multi-statement macro definition
        if trimmed.starts_with(b"AM") {
            self.handle_am(trimmed);
            return;
        }

        // Split multi-command extended blocks on `*` (e.g. `%FSLAX35Y35*MOMM*%`)
        for sub in trimmed.split(|&b| b == b'*') {
            let cmd = trim_ascii_bytes(sub);
            if cmd.is_empty() {
                continue;
            }
            self.handle_single_extended_cmd(cmd);
        }
    }

    fn handle_am(&mut self, block: &[u8]) {
        let text = decode_lossy_bytes(&block[2..]);
        let mut parts = text.split('*');
        let Some(name_raw) = parts.next() else {
            return;
        };
        let name = name_raw.trim().to_owned();
        if name.is_empty() {
            return;
        }
        let statements: Vec<String> = parts
            .map(|s| s.replace(['\r', '\n'], "").trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect();
        self.macros
            .insert(name.clone(), MacroTemplate { name, statements });
    }

    fn handle_single_extended_cmd(&mut self, cmd: &[u8]) {
        let s = decode_lossy_bytes(cmd);
        let s = s.trim();
        if s.len() < 2 || !s.is_char_boundary(2) {
            return;
        }
        match &s[..2] {
            "MO" => {
                if !self.format_locked {
                    match &s[2..] {
                        "MM" => {
                            self.units = Units::Millimeters;
                            self.format_origin = FormatOrigin::FileHeader;
                        }
                        "IN" => {
                            self.units = Units::Inches;
                            self.format_origin = FormatOrigin::FileHeader;
                        }
                        _ => {}
                    }
                }
            }
            "FS" => {
                if !self.format_locked {
                    self.parse_fs(&s[2..]);
                    self.format_origin = FormatOrigin::FileHeader;
                }
            }
            "IP" => match &s[2..] {
                "POS" => self.layer.image_polarity = Polarity::Dark,
                "NEG" => self.layer.image_polarity = Polarity::Clear,
                _ => {}
            },
            "LP" => match &s[2..] {
                "D" => self.polarity = Polarity::Dark,
                "C" => self.polarity = Polarity::Clear,
                _ => {}
            },
            "LM" => {
                self.transform.mirror = match &s[2..] {
                    "N" => MirrorMode::None,
                    "X" => MirrorMode::X,
                    "Y" => MirrorMode::Y,
                    "XY" => MirrorMode::XY,
                    _ => self.transform.mirror,
                };
            }
            "LR" => {
                if let Ok(deg) = s[2..].trim().parse::<f64>() {
                    self.transform.rotation_udeg =
                        ((deg * 1_000_000.0).round() as i64).rem_euclid(360_000_000) as i32;
                }
            }
            "LS" => {
                if let Ok(sc) = s[2..].trim().parse::<f64>()
                    && sc > 0.0
                {
                    self.transform.scale_ppm =
                        (sc * 1_000_000.0).round().clamp(1.0, u32::MAX as f64) as u32;
                }
            }
            "AD" => self.parse_ad(&s[2..]),
            "AB" => self.handle_ab(&s[2..]),
            "SR" => self.handle_sr(&s[2..]),
            "TF" => self.handle_tf(&s[2..]),
            "TA" => self.handle_ta(&s[2..]),
            "TO" => self.handle_to(&s[2..]),
            "TD" => self.handle_td(&s[2..]),
            // Legacy Chapter 8 image transforms
            "MI" => self.parse_mi(&s[2..]),
            "SF" => self.parse_sf(&s[2..]),
            "OF" => self.parse_of(&s[2..]),
            "IR" => {
                if let Ok(deg) = s[2..].trim().parse::<i32>() {
                    self.legacy_tf.rotation_deg = deg;
                }
            }
            "AS" => {
                let body = s[2..].trim();
                self.legacy_tf.swap_axes = body.eq_ignore_ascii_case("AYBX");
            }
            // No-op legacy commands
            "IN" | "LN" | "KO" | "IC" => {}
            _ => {}
        }
    }

    fn parse_fs(&mut self, rest: &str) {
        let bytes = rest.as_bytes();
        let mut idx = 0;
        while idx < bytes.len() {
            match bytes[idx] {
                b'L' => self.zero_suppression = ZeroSuppression::Leading,
                b'T' => self.zero_suppression = ZeroSuppression::Trailing,
                b'A' => self.incremental = false,
                b'I' => self.incremental = true,
                b'X' if idx + 2 < bytes.len() => {
                    if let (Some(i), Some(d)) = (
                        (bytes[idx + 1] as char).to_digit(10),
                        (bytes[idx + 2] as char).to_digit(10),
                    ) {
                        self.x_int = i as u8;
                        self.x_dec = d as u8;
                    }
                    idx += 2;
                }
                b'Y' if idx + 2 < bytes.len() => {
                    if let (Some(i), Some(d)) = (
                        (bytes[idx + 1] as char).to_digit(10),
                        (bytes[idx + 2] as char).to_digit(10),
                    ) {
                        self.y_int = i as u8;
                        self.y_dec = d as u8;
                    }
                    idx += 2;
                }
                _ => {}
            }
            idx += 1;
        }
    }

    fn parse_mi(&mut self, rest: &str) {
        let b = rest.as_bytes();
        let mut i = 0;
        while i + 1 < b.len() {
            match b[i] {
                b'A' => {
                    self.legacy_tf.mirror_a = b[i + 1] == b'1';
                    i += 2;
                }
                b'B' => {
                    self.legacy_tf.mirror_b = b[i + 1] == b'1';
                    i += 2;
                }
                _ => i += 1,
            }
        }
    }

    fn parse_sf(&mut self, rest: &str) {
        if let Some(a) = extract_axis_float(rest, 'A') {
            self.legacy_tf.scale_a = a;
        }
        if let Some(b) = extract_axis_float(rest, 'B') {
            self.legacy_tf.scale_b = b;
        }
    }

    fn parse_of(&mut self, rest: &str) {
        if let Some(a) = extract_axis_float(rest, 'A') {
            self.legacy_tf.offset_a_nm = self.dim_to_nm(a);
        }
        if let Some(b) = extract_axis_float(rest, 'B') {
            self.legacy_tf.offset_b_nm = self.dim_to_nm(b);
        }
    }

    fn parse_ad(&mut self, rest: &str) {
        let Some(after_d) = rest.strip_prefix('D') else {
            return;
        };
        let digits_len = after_d.bytes().take_while(|b| b.is_ascii_digit()).count();
        if digits_len == 0 {
            return;
        }
        let Ok(d_code) = after_d[..digits_len].parse::<i32>() else {
            return;
        };
        let body = &after_d[digits_len..];
        let (name, params_str) = match body.split_once(',') {
            Some((n, p)) => (n.trim(), p.trim()),
            None => (body.trim(), ""),
        };

        let params: Vec<f64> = if params_str.is_empty() {
            Vec::new()
        } else {
            params_str
                .split(['X', 'x'])
                .filter_map(|p| p.trim().parse::<f64>().ok())
                .collect()
        };

        let shape = match name {
            "C" if !params.is_empty() => ApertureShape::Circle {
                diameter_nm: self.dim_to_nm(params[0]),
                hole_diameter_nm: params
                    .get(1)
                    .copied()
                    .filter(|&v| v > 0.0)
                    .map(|v| self.dim_to_nm(v)),
            },
            "R" if params.len() >= 2 => ApertureShape::Rectangle {
                width_nm: self.dim_to_nm(params[0]),
                height_nm: self.dim_to_nm(params[1]),
                hole_diameter_nm: params
                    .get(2)
                    .copied()
                    .filter(|&v| v > 0.0)
                    .map(|v| self.dim_to_nm(v)),
            },
            "O" if params.len() >= 2 => ApertureShape::Obround {
                width_nm: self.dim_to_nm(params[0]),
                height_nm: self.dim_to_nm(params[1]),
                hole_diameter_nm: params
                    .get(2)
                    .copied()
                    .filter(|&v| v > 0.0)
                    .map(|v| self.dim_to_nm(v)),
            },
            "P" if params.len() >= 2 => ApertureShape::Polygon {
                outer_diameter_nm: self.dim_to_nm(params[0]),
                vertices: (params[1].round() as u16).clamp(3, 64),
                rotation_udeg: params
                    .get(2)
                    .copied()
                    .map(|deg| ((deg * 1_000_000.0).round() as i64).rem_euclid(360_000_000) as i32)
                    .unwrap_or(0),
                hole_diameter_nm: params
                    .get(3)
                    .copied()
                    .filter(|&v| v > 0.0)
                    .map(|v| self.dim_to_nm(v)),
            },
            _ => {
                if let Some(tmpl) = self.macros.get(name).cloned() {
                    let sym = self.interner.intern(&tmpl.name);
                    let geom = evaluate_macro(&tmpl, sym, &params, self.units);
                    ApertureShape::Macro(geom)
                } else {
                    self.warn(
                        WarningSeverity::Warning,
                        WarningCategory::Syntax,
                        format!("Undefined aperture macro `{name}` for D{d_code}"),
                    );
                    return;
                }
            }
        };

        let meta_id = self.build_aperture_meta();
        let id = ApertureId(self.layer.apertures.len() as u32);
        self.layer.apertures.push(ApertureDef {
            id,
            d_code,
            shape,
            meta_id,
        });
        self.d_code_map.insert(d_code, ApertureEntry::Standard(id));
    }

    fn handle_ab(&mut self, rest: &str) {
        let trimmed = rest.trim();
        if trimmed.is_empty() {
            self.close_ab();
        } else if let Some(after_d) = trimmed.strip_prefix('D')
            && let Ok(d_code) = after_d.parse::<i32>()
        {
            self.block_stack.push(OpenBlockFrame {
                d_code,
                primitives: Vec::new(),
                next_draw_order: 0,
            });
        }
    }

    fn close_ab(&mut self) {
        let Some(frame) = self.block_stack.pop() else {
            return;
        };
        let block_id = BlockId(self.layer.blocks.len() as u32);
        let bbox = compute_primitives_bbox(&frame.primitives, &self.layer);
        self.layer.blocks.push(BlockDef {
            id: block_id,
            d_code: Some(frame.d_code),
            primitives: frame.primitives,
            bbox,
        });
        let meta_id = self.build_aperture_meta();
        self.d_code_map
            .insert(frame.d_code, ApertureEntry::Block { block_id, meta_id });
        // Rev 2024.05: current point becomes undefined after closing `%AB*%`
        self.current_pt = None;
    }

    fn handle_sr(&mut self, rest: &str) {
        // Any new `%SR%` implicitly closes an already-open `%SR%`
        if self.open_sr.is_some() {
            self.close_sr();
        }
        let trimmed = rest.trim();
        if trimmed.is_empty() {
            return;
        }
        let nx = extract_axis_u32(trimmed, 'X').unwrap_or(1).max(1);
        let ny = extract_axis_u32(trimmed, 'Y').unwrap_or(1).max(1);
        let step_x = extract_axis_float(trimmed, 'I').unwrap_or(0.0);
        let step_y = extract_axis_float(trimmed, 'J').unwrap_or(0.0);

        if nx == 1 && ny == 1 && step_x == 0.0 && step_y == 0.0 {
            return;
        }

        self.open_sr = Some(OpenSrFrame {
            nx,
            ny,
            step_x_nm: self.dim_to_nm(step_x),
            step_y_nm: self.dim_to_nm(step_y),
            primitives: Vec::new(),
            next_draw_order: 0,
        });
    }

    fn close_sr(&mut self) {
        let Some(sr) = self.open_sr.take() else {
            return;
        };
        if sr.primitives.is_empty() {
            return;
        }
        let block_id = BlockId(self.layer.blocks.len() as u32);
        let bbox = compute_primitives_bbox(&sr.primitives, &self.layer);
        self.layer.blocks.push(BlockDef {
            id: block_id,
            d_code: None,
            primitives: sr.primitives,
            bbox,
        });

        // Ucamco §4.11: step strictly first in +Y, then in +X!
        const MAX_SR_INSTANCES: usize = 250_000;
        let total = (sr.nx as usize).saturating_mul(sr.ny as usize);
        if total > MAX_SR_INSTANCES {
            self.warn(
                WarningSeverity::Warning,
                WarningCategory::Syntax,
                format!(
                    "Step-and-repeat block ({}x{} = {total} instances) exceeds safety limit ({MAX_SR_INSTANCES}); truncating",
                    sr.nx, sr.ny
                ),
            );
        }
        let mut emitted = 0usize;
        'sr_loop: for ix in 0..sr.nx {
            for iy in 0..sr.ny {
                if emitted >= MAX_SR_INSTANCES {
                    break 'sr_loop;
                }
                emitted += 1;
                let offset = PointNm::new(
                    i64::from(ix).saturating_mul(sr.step_x_nm),
                    i64::from(iy).saturating_mul(sr.step_y_nm),
                );
                self.push_primitive(Primitive {
                    polarity: Polarity::Dark,
                    draw_order: 0,
                    meta_id: MetaId::NONE,
                    kind: PrimitiveKind::BlockInstance {
                        block_id,
                        offset,
                        transform: ApertureTransform::IDENTITY,
                        invert_polarity: false,
                    },
                });
            }
        }
    }

    fn handle_tf(&mut self, rest: &str) {
        let (key, val) = match rest.split_once(',') {
            Some((k, v)) => (k.trim(), v.trim()),
            None => (rest.trim(), ""),
        };
        match key {
            ".FileFunction" => {
                if self.layer.role == LayerRole::Unknown
                    && let Some(r) = parse_file_function_str(val)
                {
                    self.layer.role = r;
                }
            }
            ".FilePolarity" => {
                if let Some(pol) = parse_file_polarity_str(val) {
                    self.layer.file_polarity = pol;
                }
            }
            ".SameCoordinates" if !val.is_empty() => {
                self.layer.same_coordinates_id = Some(self.interner.intern(val));
            }
            _ => {}
        }
    }

    fn handle_ta(&mut self, rest: &str) {
        let (key, val) = match rest.split_once(',') {
            Some((k, v)) => (k.trim().to_owned(), v.trim().to_owned()),
            None => (rest.trim().to_owned(), String::new()),
        };
        if !key.is_empty() {
            self.attrs.aper.insert(key, val);
        }
    }

    fn handle_to(&mut self, rest: &str) {
        let (key, val) = match rest.split_once(',') {
            Some((k, v)) => (k.trim().to_owned(), v.trim().to_owned()),
            None => (rest.trim().to_owned(), String::new()),
        };
        if !key.is_empty() {
            self.attrs.obj.insert(key, val);
        }
    }

    fn handle_td(&mut self, rest: &str) {
        // `%TD` NEVER deletes `%TF` file attributes!
        let name = rest.trim();
        if name.is_empty() {
            self.attrs.aper.clear();
            self.attrs.obj.clear();
        } else {
            self.attrs.aper.remove(name);
            self.attrs.obj.remove(name);
        }
    }

    fn handle_word_command(&mut self, raw: &[u8]) {
        let trimmed = trim_ascii_bytes(raw);
        if trimmed.is_empty() {
            return;
        }
        // Comments `G04...`
        if trimmed.starts_with(b"G04") || trimmed.starts_with(b"g04") {
            return;
        }

        let s = decode_lossy_bytes(trimmed);
        let s = s.trim();
        if s.is_empty() {
            return;
        }

        // Tokenize letter+value words (e.g., `G01X100Y200D01`, `G54D10`, `G36`, `M02`)
        let mut x_str: Option<&str> = None;
        let mut y_str: Option<&str> = None;
        let mut i_str: Option<&str> = None;
        let mut j_str: Option<&str> = None;
        let mut d_code: Option<i32> = None;

        let bytes = s.as_bytes();
        let mut idx = 0;
        while idx < bytes.len() {
            let ch = bytes[idx];
            if ch.is_ascii_whitespace() {
                idx += 1;
                continue;
            }
            if !ch.is_ascii_alphabetic() {
                idx += 1;
                continue;
            }
            let letter = ch.to_ascii_uppercase();
            idx += 1;
            let val_start = idx;
            while idx < bytes.len()
                && (bytes[idx].is_ascii_digit() || matches!(bytes[idx], b'+' | b'-' | b'.'))
            {
                idx += 1;
            }
            let val_str = &s[val_start..idx];

            match letter {
                b'G' => {
                    if let Ok(code) = val_str.parse::<u32>() {
                        match code {
                            1 => self.interp = InterpMode::Linear,
                            2 => self.interp = InterpMode::CircularCw,
                            3 => self.interp = InterpMode::CircularCcw,
                            36 => {
                                self.in_region = true;
                                self.region_contours.clear();
                                self.current_contour = Contour::default();
                                self.region_start_pt = None;
                            }
                            37 => self.finish_region(),
                            54 | 55 => {} // legacy aperture-select prefix
                            70 => self.units = Units::Inches,
                            71 => self.units = Units::Millimeters,
                            74 => self.multi_quadrant = false,
                            75 => self.multi_quadrant = true,
                            90 => self.incremental = false,
                            91 => self.incremental = true,
                            _ => {}
                        }
                    }
                }
                b'M' => {
                    if let Ok(code) = val_str.parse::<u32>() {
                        match code {
                            2 => self.saw_m02 = true,
                            0 | 1 => {}
                            _ => {}
                        }
                    }
                }
                b'D' => {
                    if let Ok(code) = val_str.parse::<i32>() {
                        d_code = Some(code);
                    }
                }
                b'X' => x_str = Some(val_str),
                b'Y' => y_str = Some(val_str),
                b'I' => i_str = Some(val_str),
                b'J' => j_str = Some(val_str),
                _ => {}
            }
        }

        // Handle D-code actions (including legacy modal D01/D02/D03 without explicit D-code,
        // per Ucamco §8.2.4, commonly emitted by PADS / Protel / legacy RS-274X writers).
        let has_xy = x_str.is_some() || y_str.is_some();
        let has_ij = i_str.is_some() || j_str.is_some();

        if let Some(d) = d_code
            && d >= 10
        {
            if let Some(&entry) = self.d_code_map.get(&d) {
                self.current_aperture = Some(entry);
            } else {
                self.warn(
                    WarningSeverity::Warning,
                    WarningCategory::Syntax,
                    format!("Selected undefined aperture D{d}"),
                );
            }
            return;
        }

        let effective_d = match d_code {
            Some(d @ 1..=3) => {
                self.last_op_d_code = Some(d);
                Some(d)
            }
            Some(d) => Some(d),
            None if has_xy || has_ij => self.last_op_d_code,
            None => None,
        };

        if let Some(d) = effective_d {
            // Coordinate-less `G01D02*` is a no-op move
            if d == 2 && !has_xy {
                return;
            }

            let prev_pt = self.current_pt;
            let base = prev_pt.unwrap_or(PointNm::ZERO);
            let target = PointNm::new(
                match x_str {
                    Some(xs) => {
                        let v = self.parse_coord(xs, self.x_int, self.x_dec);
                        if self.incremental { base.x + v } else { v }
                    }
                    None => base.x,
                },
                match y_str {
                    Some(ys) => {
                        let v = self.parse_coord(ys, self.y_int, self.y_dec);
                        if self.incremental { base.y + v } else { v }
                    }
                    None => base.y,
                },
            );

            match d {
                1 => {
                    // D01: Interpolate (draw)
                    let start = prev_pt.unwrap_or(target);
                    let i_nm = i_str.map_or(0, |s| self.parse_coord(s, self.x_int, self.x_dec));
                    let j_nm = j_str.map_or(0, |s| self.parse_coord(s, self.y_int, self.y_dec));
                    if self.in_region {
                        self.add_region_segment(start, target, i_nm, j_nm, has_ij);
                    } else {
                        self.emit_stroke(start, target, i_nm, j_nm, has_ij);
                    }
                    self.current_pt = Some(target);
                }
                2 => {
                    // D02: Move
                    if self.in_region {
                        self.close_current_contour();
                        self.region_start_pt = Some(target);
                    }
                    self.current_pt = Some(target);
                }
                3 => {
                    // D03: Flash
                    if !self.in_region {
                        self.emit_flash(target);
                    }
                    self.current_pt = Some(target);
                }
                _ => {}
            }
        }
    }

    fn close_current_contour(&mut self) {
        if self.current_contour.segments.is_empty() {
            return;
        }
        if let Some(start_pt) = self.region_start_pt
            && let Some(last) = self.current_contour.segments.last()
        {
            let last_end = match *last {
                ContourSegment::Line { end, .. } | ContourSegment::Arc { end, .. } => end,
            };
            if last_end != start_pt {
                self.current_contour.segments.push(ContourSegment::Line {
                    start: last_end,
                    end: start_pt,
                });
            }
        }
        let finished = std::mem::take(&mut self.current_contour);
        self.region_contours.push(finished);
    }

    fn finish_region(&mut self) {
        if !self.in_region {
            return;
        }
        self.close_current_contour();
        self.in_region = false;
        self.region_start_pt = None;
        let contours = std::mem::take(&mut self.region_contours);
        if contours.is_empty() {
            return;
        }
        // Regions inherit both active `%TA` and `%TO` attributes
        let meta_id = self.build_object_meta(None, Some(FeatureKind::Pour), true);
        self.push_primitive(Primitive {
            polarity: self.polarity,
            draw_order: 0,
            meta_id,
            kind: PrimitiveKind::Region { contours },
        });
    }

    fn add_region_segment(
        &mut self,
        start: PointNm,
        end: PointNm,
        i_nm: i64,
        j_nm: i64,
        _has_ij: bool,
    ) {
        if self.region_start_pt.is_none() {
            self.region_start_pt = Some(start);
        }
        match self.interp {
            InterpMode::Linear => {
                if start != end {
                    self.current_contour
                        .segments
                        .push(ContourSegment::Line { start, end });
                }
            }
            InterpMode::CircularCw | InterpMode::CircularCcw => {
                let cw = self.interp == InterpMode::CircularCw;
                if let Some((center, full_circle)) =
                    self.resolve_arc_center(start, end, i_nm, j_nm, cw)
                {
                    self.current_contour.segments.push(ContourSegment::Arc {
                        start,
                        end,
                        center,
                        clockwise: cw,
                        full_circle,
                    });
                }
            }
        }
    }

    fn resolve_arc_center(
        &self,
        start: PointNm,
        end: PointNm,
        i_nm: i64,
        j_nm: i64,
        clockwise: bool,
    ) -> Option<(PointNm, bool)> {
        if self.multi_quadrant {
            let center = PointNm::new(start.x + i_nm, start.y + j_nm);
            let full_circle = start == end;
            Some((center, full_circle))
        } else {
            // Single-quadrant (G74): start == end is a 0-degree arc (skip)
            if start == end {
                return None;
            }
            let ai = i_nm.abs();
            let aj = j_nm.abs();
            let candidates = [
                PointNm::new(start.x + ai, start.y + aj),
                PointNm::new(start.x + ai, start.y - aj),
                PointNm::new(start.x - ai, start.y + aj),
                PointNm::new(start.x - ai, start.y - aj),
            ];
            let mut best: Option<(PointNm, f64)> = None;
            for c in candidates {
                let rs = ((start.x - c.x) as f64).hypot((start.y - c.y) as f64);
                let re = ((end.x - c.x) as f64).hypot((end.y - c.y) as f64);
                let err = (rs - re).abs();
                let sa = ((start.y - c.y) as f64).atan2((start.x - c.x) as f64);
                let ea = ((end.y - c.y) as f64).atan2((end.x - c.x) as f64);
                let sweep = if clockwise {
                    (sa - ea).rem_euclid(std::f64::consts::TAU)
                } else {
                    (ea - sa).rem_euclid(std::f64::consts::TAU)
                };
                if sweep <= std::f64::consts::FRAC_PI_2 + 1e-3
                    && best.is_none_or(|(_, be)| err < be)
                {
                    best = Some((c, err));
                }
            }
            let center = best
                .map(|(c, _)| c)
                .unwrap_or(PointNm::new(start.x + i_nm, start.y + j_nm));
            Some((center, false))
        }
    }

    fn emit_flash(&mut self, pos: PointNm) {
        let Some(entry) = self.current_aperture else {
            return;
        };
        match entry {
            ApertureEntry::Standard(ap_id) => {
                let (d_code, is_zero, ap_meta_id, circle_diameter_nm) = {
                    let ap = &self.layer.apertures[ap_id.0 as usize];
                    let circle_dia = match ap.shape {
                        ApertureShape::Circle { diameter_nm, .. } => Some(diameter_nm),
                        _ => None,
                    };
                    (ap.d_code, ap.shape.is_zero_size(), ap.meta_id, circle_dia)
                };
                if is_zero
                    && self.layer.role.is_physical_imaging_layer()
                    && self.warned_zero_apertures.insert(ap_id)
                {
                    self.warn(
                        WarningSeverity::Warning,
                        WarningCategory::ZeroSizeAperture,
                        format!("Zero-size aperture D{d_code} flashed on physical layer"),
                    );
                }
                let meta_id =
                    self.build_object_meta(Some(ap_meta_id), Some(FeatureKind::Pad), false);

                // Gerber drill layer mapping: circular D03 flashes -> DrillHit
                if let LayerRole::Drill { plated, span, .. } = self.layer.role
                    && let Some(diameter_nm) = circle_diameter_nm
                {
                    let is_backdrill = matches!(span, LayerSpan::Backdrill { .. })
                        || self.meta.get(meta_id).aper_function == Some(AperFunction::Backdrill);
                    let dia = self.transform.scale_dim(diameter_nm);
                    self.push_primitive(Primitive {
                        polarity: self.polarity,
                        draw_order: 0,
                        meta_id,
                        kind: PrimitiveKind::DrillHit {
                            center: pos,
                            finished_diameter_nm: dia,
                            plated,
                            span,
                            is_backdrill,
                            tool_number: None,
                        },
                    });
                    return;
                }

                self.push_primitive(Primitive {
                    polarity: self.polarity,
                    draw_order: 0,
                    meta_id,
                    kind: PrimitiveKind::Flash {
                        aperture_id: ap_id,
                        position: pos,
                        transform: self.transform,
                    },
                });
            }
            ApertureEntry::Block {
                block_id,
                meta_id: ap_meta_id,
            } => {
                let meta_id = self.build_object_meta(Some(ap_meta_id), None, false);
                self.push_primitive(Primitive {
                    polarity: Polarity::Dark,
                    draw_order: 0,
                    meta_id,
                    kind: PrimitiveKind::BlockInstance {
                        block_id,
                        offset: pos,
                        transform: self.transform,
                        invert_polarity: self.polarity == Polarity::Clear,
                    },
                });
            }
        }
    }

    fn emit_stroke(&mut self, start: PointNm, end: PointNm, i_nm: i64, j_nm: i64, _has_ij: bool) {
        let Some(ApertureEntry::Standard(ap_id)) = self.current_aperture else {
            return;
        };
        #[derive(Clone, Copy)]
        enum StrokeShape {
            Circle(i64),
            Rect {
                width_nm: i64,
                height_nm: i64,
            },
            Obround {
                width_nm: i64,
                height_nm: i64,
            },
            Polygon {
                outer_diameter_nm: i64,
                vertices: u16,
                rotation_udeg: i32,
            },
            Macro,
        }
        let (d_code, is_zero, ap_meta_id, stroke_shape) = {
            let ap = &self.layer.apertures[ap_id.0 as usize];
            let shape = match ap.shape {
                ApertureShape::Circle { diameter_nm, .. } => StrokeShape::Circle(diameter_nm),
                ApertureShape::Rectangle {
                    width_nm,
                    height_nm,
                    ..
                } => StrokeShape::Rect {
                    width_nm,
                    height_nm,
                },
                ApertureShape::Obround {
                    width_nm,
                    height_nm,
                    ..
                } => StrokeShape::Obround {
                    width_nm,
                    height_nm,
                },
                ApertureShape::Polygon {
                    outer_diameter_nm,
                    vertices,
                    rotation_udeg,
                    ..
                } => StrokeShape::Polygon {
                    outer_diameter_nm,
                    vertices,
                    rotation_udeg,
                },
                ApertureShape::Macro(_) => StrokeShape::Macro,
            };
            (ap.d_code, ap.shape.is_zero_size(), ap.meta_id, shape)
        };
        if is_zero
            && self.layer.role.is_physical_imaging_layer()
            && self.warned_zero_apertures.insert(ap_id)
        {
            self.warn(
                WarningSeverity::Warning,
                WarningCategory::ZeroSizeAperture,
                format!("Zero-size aperture D{d_code} stroked on physical layer"),
            );
        }

        let default_kind = if matches!(self.layer.role, LayerRole::Outline { .. }) {
            FeatureKind::Outline
        } else {
            FeatureKind::Trace
        };
        let meta_id = self.build_object_meta(Some(ap_meta_id), Some(default_kind), false);

        // Gerber drill/rout layer mapping: D01 draws -> DrillSlot
        if let LayerRole::Drill { plated, span, .. } = self.layer.role {
            let width_nm = match stroke_shape {
                StrokeShape::Circle(diameter_nm) => self.transform.scale_dim(diameter_nm),
                StrokeShape::Rect { width_nm, .. } | StrokeShape::Obround { width_nm, .. } => {
                    self.transform.scale_dim(width_nm)
                }
                _ => 0,
            };
            let seg = match self.interp {
                InterpMode::Linear => Some(ContourSegment::Line { start, end }),
                InterpMode::CircularCw | InterpMode::CircularCcw => {
                    let cw = self.interp == InterpMode::CircularCw;
                    self.resolve_arc_center(start, end, i_nm, j_nm, cw).map(
                        |(center, full_circle)| ContourSegment::Arc {
                            start,
                            end,
                            center,
                            clockwise: cw,
                            full_circle,
                        },
                    )
                }
            };
            if let Some(seg) = seg {
                self.push_primitive(Primitive {
                    polarity: self.polarity,
                    draw_order: 0,
                    meta_id,
                    kind: PrimitiveKind::DrillSlot {
                        path: vec![seg],
                        width_nm,
                        plated,
                        span,
                        tool_number: None,
                    },
                });
            }
            return;
        }

        match self.interp {
            InterpMode::Linear => match stroke_shape {
                StrokeShape::Circle(diameter_nm) => {
                    let width_nm = self.transform.scale_dim(diameter_nm);
                    self.push_primitive(Primitive {
                        polarity: self.polarity,
                        draw_order: 0,
                        meta_id,
                        kind: PrimitiveKind::TraceSegment {
                            start,
                            end,
                            width_nm,
                            cap_style: CapStyle::Round,
                        },
                    });
                }
                StrokeShape::Rect {
                    width_nm,
                    height_nm,
                } => {
                    let contour =
                        swept_rect_contour(start, end, width_nm, height_nm, self.transform);
                    self.push_primitive(Primitive {
                        polarity: self.polarity,
                        draw_order: 0,
                        meta_id,
                        kind: PrimitiveKind::Region {
                            contours: vec![contour],
                        },
                    });
                }
                StrokeShape::Obround {
                    width_nm,
                    height_nm,
                } => {
                    let contour =
                        swept_rect_contour(start, end, width_nm, height_nm, self.transform);
                    self.push_primitive(Primitive {
                        polarity: self.polarity,
                        draw_order: 0,
                        meta_id,
                        kind: PrimitiveKind::Region {
                            contours: vec![contour],
                        },
                    });
                }
                StrokeShape::Polygon {
                    outer_diameter_nm,
                    vertices,
                    rotation_udeg,
                } => {
                    let ring = regular_polygon_ring(outer_diameter_nm, vertices, rotation_udeg);
                    let contour = swept_polygon_contour(start, end, &ring, self.transform);
                    self.push_primitive(Primitive {
                        polarity: self.polarity,
                        draw_order: 0,
                        meta_id,
                        kind: PrimitiveKind::Region {
                            contours: vec![contour],
                        },
                    });
                }
                StrokeShape::Macro => {
                    // Fallback: stroke as circular trace with bbox extent
                    self.push_primitive(Primitive {
                        polarity: self.polarity,
                        draw_order: 0,
                        meta_id,
                        kind: PrimitiveKind::TraceSegment {
                            start,
                            end,
                            width_nm: 0,
                            cap_style: CapStyle::Round,
                        },
                    });
                }
            },
            InterpMode::CircularCw | InterpMode::CircularCcw => {
                let cw = self.interp == InterpMode::CircularCw;
                if let Some((center, full_circle)) =
                    self.resolve_arc_center(start, end, i_nm, j_nm, cw)
                {
                    let width_nm = match stroke_shape {
                        StrokeShape::Circle(diameter_nm) => self.transform.scale_dim(diameter_nm),
                        StrokeShape::Rect { width_nm, .. }
                        | StrokeShape::Obround { width_nm, .. } => {
                            self.transform.scale_dim(width_nm)
                        }
                        _ => 0,
                    };
                    self.push_primitive(Primitive {
                        polarity: self.polarity,
                        draw_order: 0,
                        meta_id,
                        kind: PrimitiveKind::TraceArc {
                            start,
                            end,
                            center,
                            clockwise: cw,
                            full_circle,
                            width_nm,
                        },
                    });
                }
            }
        }
    }

    fn build_aperture_meta(&mut self) -> MetaId {
        if self.attrs.aper.is_empty() {
            return MetaId::NONE;
        }
        let mut fm = FeatureMeta::default();
        self.apply_ta_attrs(&mut fm);
        self.meta.insert(fm)
    }

    fn build_object_meta(
        &mut self,
        base_ap_meta: Option<MetaId>,
        default_kind: Option<FeatureKind>,
        include_ta: bool,
    ) -> MetaId {
        let base_empty = base_ap_meta.is_none_or(MetaId::is_none);
        if base_empty && self.attrs.obj.is_empty() && (!include_ta || self.attrs.aper.is_empty()) {
            return MetaId::NONE;
        }
        let mut fm = match base_ap_meta {
            Some(id) if !id.is_none() => self.meta.get(id).clone(),
            _ => FeatureMeta::default(),
        };
        if include_ta {
            self.apply_ta_attrs(&mut fm);
        }
        self.apply_to_attrs(&mut fm);
        if fm.kind.is_none() {
            fm.kind = default_kind;
        }
        self.meta.insert(fm)
    }

    fn apply_ta_attrs(&mut self, fm: &mut FeatureMeta) {
        if let Some(val) = self.attrs.aper.get(".AperFunction") {
            fm.aper_function = Some(parse_aper_function(val, self.interner));
        }
        if let Some(val) = self.attrs.aper.get(".DrillTolerance")
            && let Some((p, m)) = val.split_once(',')
            && let (Ok(pv), Ok(mv)) = (p.trim().parse::<f64>(), m.trim().parse::<f64>())
        {
            fm.drill_tolerance = Some((self.dim_to_nm(pv), self.dim_to_nm(mv)));
        }
        if let Some(val) = self.attrs.aper.get(".FlashText")
            && !val.is_empty()
        {
            fm.flash_text = Some(self.interner.intern(val));
            fm.kind = Some(FeatureKind::Text);
        }
    }

    fn apply_to_attrs(&mut self, fm: &mut FeatureMeta) {
        if let Some(val) = self.attrs.obj.get(".N") {
            let trimmed = val.trim();
            if trimmed.is_empty() {
                fm.nets = NetRef::Unconnected;
            } else if trimmed.eq_ignore_ascii_case("N/C") {
                fm.nets = NetRef::NoConnect;
            } else {
                let mut nets: SmallVec<[SymbolId; 1]> = SmallVec::new();
                for n in trimmed.split(',') {
                    let nt = n.trim();
                    if !nt.is_empty() {
                        nets.push(self.interner.intern(nt));
                    }
                }
                if nets.is_empty() {
                    fm.nets = NetRef::Unconnected;
                } else {
                    fm.nets = NetRef::Nets(nets);
                }
            }
        }
        if let Some(val) = self.attrs.obj.get(".C")
            && !val.trim().is_empty()
        {
            fm.component_ref = Some(self.interner.intern(val.trim()));
        }
        if let Some(val) = self.attrs.obj.get(".P") {
            let parts: Vec<&str> = val.split(',').map(str::trim).collect();
            if let Some(&comp) = parts.first()
                && !comp.is_empty()
            {
                let component = self.interner.intern(comp);
                let pin = parts
                    .get(1)
                    .copied()
                    .filter(|s| !s.is_empty())
                    .map(|s| self.interner.intern(s));
                let function = parts
                    .get(2)
                    .copied()
                    .filter(|s| !s.is_empty())
                    .map(|s| self.interner.intern(s));
                fm.pin_ref = Some(PinRef {
                    component,
                    pin,
                    function,
                });
            }
        }

        // Gerber X3 component attributes
        let has_x3 = self.attrs.obj.contains_key(".CRot")
            || self.attrs.obj.contains_key(".CMnt")
            || self.attrs.obj.contains_key(".CMPN")
            || self.attrs.obj.contains_key(".CVal")
            || self.attrs.obj.contains_key(".CFtp")
            || self.attrs.obj.contains_key(".CHgt");
        if has_x3 {
            let mut cm = fm.component_meta.take().unwrap_or_default();
            if let Some(v) = self.attrs.obj.get(".CRot")
                && let Ok(deg) = v.trim().parse::<f64>()
            {
                cm.rotation_udeg =
                    Some(((deg * 1_000_000.0).round() as i64).rem_euclid(360_000_000) as i32);
            }
            if let Some(v) = self.attrs.obj.get(".CMnt") {
                cm.mount = Some(match v.trim().to_ascii_uppercase().as_str() {
                    "SMD" => MountType::Smd,
                    "TH" => MountType::ThroughHole,
                    "PRESSFIT" => MountType::Pressfit,
                    _ => MountType::Other,
                });
            }
            if let Some(v) = self.attrs.obj.get(".CMPN")
                && !v.trim().is_empty()
            {
                cm.mpn = Some(self.interner.intern(v.trim()));
            }
            if let Some(v) = self.attrs.obj.get(".CVal")
                && !v.trim().is_empty()
            {
                cm.value = Some(self.interner.intern(v.trim()));
            }
            if let Some(v) = self.attrs.obj.get(".CFtp")
                && !v.trim().is_empty()
            {
                cm.footprint = Some(self.interner.intern(v.trim()));
            }
            if let Some(v) = self.attrs.obj.get(".CHgt")
                && let Ok(h) = v.trim().parse::<f64>()
            {
                cm.height_nm = Some(self.dim_to_nm(h));
            }
            fm.component_meta = Some(cm);
            if fm.kind.is_none() {
                fm.kind = Some(FeatureKind::Component);
            }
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

/// Parse `%TA.AperFunction` string into [`AperFunction`].
pub fn parse_aper_function(val: &str, interner: &mut SymbolInterner) -> AperFunction {
    let head = val.split(',').next().unwrap_or("").trim();
    let second = val.split(',').nth(1).map(str::trim).unwrap_or("");
    match head {
        "SMDPad" => {
            if second.eq_ignore_ascii_case("SMDef") {
                AperFunction::SmdPadSmDef
            } else {
                AperFunction::SmdPadCuDef
            }
        }
        "ViaPad" => AperFunction::ViaPad,
        "ComponentPad" => AperFunction::ComponentPad,
        "ThermalReliefPad" => AperFunction::ThermalReliefPad,
        "HeatsinkPad" => AperFunction::HeatsinkPad,
        "CastellatedPad" => AperFunction::CastellatedPad,
        "FiducialPad" => AperFunction::FiducialPad,
        "Conductor" => AperFunction::Conductor,
        "NonConductor" => AperFunction::NonConductor,
        "EtchedComponent" => AperFunction::EtchedComponent,
        "AntiPad" => AperFunction::AntiPad,
        "Profile" => AperFunction::Profile,
        "ComponentDrill" => AperFunction::ComponentDrill,
        "ViaDrill" => AperFunction::ViaDrill,
        "MechanicalDrill" => AperFunction::MechanicalDrill,
        "Backdrill" => AperFunction::Backdrill,
        "ComponentMain" => AperFunction::ComponentMain,
        "ComponentOutline" => AperFunction::ComponentOutline,
        "ComponentPin" => AperFunction::ComponentPin,
        _ => AperFunction::Other(interner.intern(val)),
    }
}

/// Compute exact convex-hull swept Minkowski region of a rotated/scaled rectangle stroked from `start` to `end`.
fn swept_rect_contour(
    start: PointNm,
    end: PointNm,
    width_nm: i64,
    height_nm: i64,
    transform: ApertureTransform,
) -> Contour {
    let hx = width_nm / 2;
    let hy = height_nm / 2;
    let local = [
        PointNm::new(-hx, -hy),
        PointNm::new(hx, -hy),
        PointNm::new(hx, hy),
        PointNm::new(-hx, hy),
    ];
    swept_polygon_contour(start, end, &local, transform)
}

fn swept_polygon_contour(
    start: PointNm,
    end: PointNm,
    local_ring: &[PointNm],
    transform: ApertureTransform,
) -> Contour {
    let mut pts = Vec::with_capacity(local_ring.len() * 2);
    for &p in local_ring {
        pts.push(transform.apply_point_with_offset(p, start));
        if start != end {
            pts.push(transform.apply_point_with_offset(p, end));
        }
    }
    let hull = convex_hull(&pts);
    let mut segments = Vec::with_capacity(hull.len());
    for i in 0..hull.len() {
        segments.push(ContourSegment::Line {
            start: hull[i],
            end: hull[(i + 1) % hull.len()],
        });
    }
    Contour { segments }
}

/// Andrew's monotone chain convex hull in exact `i128` arithmetic.
fn convex_hull(points: &[PointNm]) -> Vec<PointNm> {
    let mut pts = points.to_vec();
    pts.sort_by_key(|p| (p.x, p.y));
    pts.dedup();
    if pts.len() <= 2 {
        return pts;
    }
    let mut lower: Vec<PointNm> = Vec::new();
    for &p in &pts {
        while lower.len() >= 2
            && pcb_geom::cross_i128(lower[lower.len() - 2], lower[lower.len() - 1], p) <= 0
        {
            lower.pop();
        }
        lower.push(p);
    }
    let mut upper: Vec<PointNm> = Vec::new();
    for &p in pts.iter().rev() {
        while upper.len() >= 2
            && pcb_geom::cross_i128(upper[upper.len() - 2], upper[upper.len() - 1], p) <= 0
        {
            upper.pop();
        }
        upper.push(p);
    }
    lower.pop();
    upper.pop();
    lower.extend(upper);
    lower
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

fn trim_ascii_bytes(mut b: &[u8]) -> &[u8] {
    while let Some(&first) = b.first() {
        if first.is_ascii_whitespace() {
            b = &b[1..];
        } else {
            break;
        }
    }
    while let Some(&last) = b.last() {
        if last.is_ascii_whitespace() {
            b = &b[..b.len() - 1];
        } else {
            break;
        }
    }
    b
}

/// Lossy UTF-8 / Windows-1252 byte decoder so raw `0x96` bytes in legacy `G04` comments never fail.
fn decode_lossy_bytes(bytes: &[u8]) -> String {
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.to_owned();
    }
    bytes.iter().map(|&b| b as char).collect()
}

fn extract_axis_float(s: &str, axis: char) -> Option<f64> {
    let pos = s.find(axis)?;
    let rest = &s[pos + 1..];
    let len = rest
        .bytes()
        .take_while(|b| b.is_ascii_digit() || matches!(b, b'+' | b'-' | b'.'))
        .count();
    if len == 0 {
        return None;
    }
    rest[..len].parse::<f64>().ok()
}

fn extract_axis_u32(s: &str, axis: char) -> Option<u32> {
    let pos = s.find(axis)?;
    let rest = &s[pos + 1..];
    let len = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
    if len == 0 {
        return None;
    }
    rest[..len].parse::<u32>().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use pcb_ir::{CopperSide, MM_NM};

    #[test]
    fn parses_multi_command_allegro_header_and_full_circle_arc() {
        let gbr = b"G04 Allegro test\x96en-dash*\n\
%FSLAX35Y35*MOMM*%\n\
%IR0*IPPOS*OFA0.00000B0.00000*MIA0B0*SFA1.00000B1.00000*%\n\
%ADD10C,.1*%\n\
G75*\n\
G54D10*\n\
G01X690000Y700000D02*\n\
G03I-150000J0D01*\n\
M02*\n";
        let mut interner = SymbolInterner::new();
        let mut meta = MetaTable::new();
        let mut warnings = Vec::new();
        let layer = parse_gerber(
            gbr,
            LayerId(0),
            "Top".into(),
            "top.art".into(),
            LayerRole::Copper {
                index: 1,
                side: CopperSide::Top,
                kind: None,
            },
            &mut interner,
            &mut meta,
            &mut warnings,
        );
        assert!(warnings.is_empty());
        assert_eq!(layer.primitives.len(), 1);
        match &layer.primitives[0].kind {
            PrimitiveKind::TraceArc {
                start,
                end,
                center,
                clockwise,
                full_circle,
                width_nm,
            } => {
                assert_eq!(*start, PointNm::new(6_900_000, 7_000_000));
                assert_eq!(*end, *start);
                assert_eq!(*center, PointNm::new(5_400_000, 7_000_000));
                assert!(!clockwise);
                assert!(*full_circle);
                assert_eq!(*width_nm, 100_000);
            }
            other => panic!("expected TraceArc, got {other:?}"),
        }
    }

    #[test]
    fn sr_steps_plus_y_then_plus_x_and_td_preserves_tf() {
        let gbr = b"%TF.FileFunction,Copper,L1,Top*%\n\
%TF.FilePolarity,Positive*%\n\
%FSLAX36Y36*%\n\
%MOMM*%\n\
%TO.N,GND,VCC*%\n\
%TD*%\n\
%ADD10C,1.0*%\n\
%SRX2Y2I10.0J5.0*%\n\
D10*\n\
X0Y0D03*\n\
%SR*%\n\
M02*\n";
        let mut interner = SymbolInterner::new();
        let mut meta = MetaTable::new();
        let mut warnings = Vec::new();
        let layer = parse_gerber(
            gbr,
            LayerId(0),
            "Test".into(),
            "test.gbr".into(),
            LayerRole::Unknown,
            &mut interner,
            &mut meta,
            &mut warnings,
        );
        // %TD*% did NOT erase %TF.FileFunction
        assert!(matches!(layer.role, LayerRole::Copper { index: 1, .. }));
        assert_eq!(layer.primitives.len(), 4);
        let offsets: Vec<PointNm> = layer
            .primitives
            .iter()
            .map(|p| match p.kind {
                PrimitiveKind::BlockInstance { offset, .. } => offset,
                _ => panic!("expected BlockInstance"),
            })
            .collect();
        // Order: (0,0), (0,5), (10,0), (10,5)
        assert_eq!(
            offsets,
            vec![
                PointNm::new(0, 0),
                PointNm::new(0, 5 * MM_NM),
                PointNm::new(10 * MM_NM, 0),
                PointNm::new(10 * MM_NM, 5 * MM_NM),
            ]
        );
    }

    #[test]
    fn zero_size_aperture_warns_only_when_flashed_on_physical_layer() {
        let gbr = b"%FSLAX36Y36*%\n%MOMM*%\n%ADD10C,0*%\nD10*\nG36*\nX0Y0D02*\nX1000000Y0D01*\nX1000000Y1000000D01*\nX0Y0D01*\nG37*\nM02*\n";
        let mut interner = SymbolInterner::new();
        let mut meta = MetaTable::new();
        let mut warnings = Vec::new();
        let _layer = parse_gerber(
            gbr,
            LayerId(0),
            "Top".into(),
            "top.gbr".into(),
            LayerRole::Copper {
                index: 1,
                side: CopperSide::Top,
                kind: None,
            },
            &mut interner,
            &mut meta,
            &mut warnings,
        );
        // Dummy C,0 selected before G36* must NOT emit a warning!
        assert!(warnings.is_empty());
    }

    #[test]
    fn modal_d01_draws_coordinate_blocks_without_explicit_d_code() {
        // Legacy PADS RS-274X omits repeated `D01` on consecutive draw blocks.
        let gbr = b"%FSLAX35Y35*%\n%MOIN*%\n%ADD10C,0.010*%\nD10*\nG01X100000Y100000D02*\nX200000Y100000D01*\nX200000Y200000*\nX100000Y200000*\nM02*\n";
        let mut interner = SymbolInterner::new();
        let mut meta = MetaTable::new();
        let mut warnings = Vec::new();
        let layer = parse_gerber(
            gbr,
            LayerId(0),
            "Silk".into(),
            "sstop.pho".into(),
            LayerRole::Silkscreen {
                side: pcb_ir::Side::Top,
                index: 0,
            },
            &mut interner,
            &mut meta,
            &mut warnings,
        );
        assert_eq!(
            layer.primitives.len(),
            3,
            "Expected 3 strokes (1 explicit D01 + 2 modal D01)"
        );
    }
}
