//! Excellon / XNC / `.rou` drill & rout body execution (hits, slots, arcs,
//! routed circles, `G93` zero set, `M25`/`M01`/`M02` pattern replay, `M70`/`M80`/`M90`
//! axis transforms, modal routing, and code statistics).

use std::collections::HashMap;

use pcb_geom::compute_layer_bbox;
use pcb_ir::{
    AperFunction, BBoxNm, ContourSegment, DrillCodeStats, DrillLayerKind, FeatureKind, FeatureMeta,
    FormatDialect, FormatOrigin, Layer, LayerId, LayerParseStats, LayerRole, LayerSpan, MetaId,
    MetaTable, ParseWarning, PointNm, Polarity, Primitive, PrimitiveKind, SymbolInterner,
    WarningCategory, WarningSeverity,
};

use crate::allegro::AllegroCompanionData;
use crate::gbrjob::parse_file_function_str;
use crate::gerber::parse_aper_function;
use crate::lines::normalized_lines;
use crate::{DetectionSource, ExcellonFormat, Units};

use super::format::{
    apply_coord_words, detect_excellon_format, extract_word, parse_excellon_coord,
    parse_excellon_dim, to_nm,
};
use super::header::{
    ToolInfo, parse_allegro_excellon_comment, parse_ici_directive, parse_tool_command,
    parse_tool_diameter, parse_unit_line_flags, split_inline_comment, starts_with_control_token,
    tool_from_allegro,
};
use super::tooltable::default_undefined_tool_diameter_nm;

const MAX_CAPTURED_NOTES: usize = 256;

/// Modal Excellon axis transform flags (`M70` swap X↔Y, `M80` mirror X, `M90` mirror Y).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct AxisTransform {
    swap_axes: bool,
    mirror_x: bool,
    mirror_y: bool,
}

impl AxisTransform {
    #[inline]
    fn apply_point(self, p: PointNm) -> PointNm {
        let x = if self.mirror_x {
            p.x.saturating_neg()
        } else {
            p.x
        };
        let y = if self.mirror_y {
            p.y.saturating_neg()
        } else {
            p.y
        };
        if self.swap_axes {
            PointNm::new(y, x)
        } else {
            PointNm::new(x, y)
        }
    }

    #[inline]
    fn is_odd_reflection(self) -> bool {
        self.swap_axes ^ self.mirror_x ^ self.mirror_y
    }
}

/// Modal routing interpolation mode (`G01`/`G02`/`G03`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum RoutInterp {
    #[default]
    Linear,
    ArcCw,
    ArcCcw,
}

/// Recorded operation inside an `M25`..`M01` pattern block for `M02` replay.
#[derive(Debug, Clone)]
enum PatternOp {
    DrillHit {
        tool: u32,
        center: PointNm,
    },
    SlotLine {
        tool: u32,
        start: PointNm,
        end: PointNm,
    },
    SlotArc {
        tool: u32,
        start: PointNm,
        end: PointNm,
        center: PointNm,
        clockwise: bool,
        full_circle: bool,
    },
}

/// Parse an Excellon/XNC/`.rou` file from raw bytes with optional explicit format.
#[allow(clippy::too_many_arguments)]
pub fn parse_excellon(
    bytes: &[u8],
    layer_id: LayerId,
    name: String,
    source_filename: String,
    role: LayerRole,
    format_override: Option<ExcellonFormat>,
    interner: &mut SymbolInterner,
    meta: &mut MetaTable,
    warnings: &mut Vec<ParseWarning>,
) -> Layer {
    parse_excellon_with_companion(
        bytes,
        layer_id,
        name,
        source_filename,
        role,
        format_override,
        None,
        interner,
        meta,
        warnings,
    )
}

/// Parse an Excellon/XNC/`.rou` file with optional companion Allegro `nc_param`/`nc_tools_auto` data.
#[allow(clippy::too_many_arguments)]
pub fn parse_excellon_with_companion(
    bytes: &[u8],
    layer_id: LayerId,
    name: String,
    source_filename: String,
    role: LayerRole,
    format_override: Option<ExcellonFormat>,
    companion: Option<&AllegroCompanionData>,
    interner: &mut SymbolInterner,
    meta: &mut MetaTable,
    warnings: &mut Vec<ParseWarning>,
) -> Layer {
    parse_excellon_with_companion_and_ref(
        bytes,
        layer_id,
        name,
        source_filename,
        role,
        format_override,
        companion,
        None,
        interner,
        meta,
        warnings,
    )
}

/// Parse an Excellon/XNC/`.rou` file with optional companion data and Gerber reference bbox
/// for `AutoBBox` coordinate format scoring.
#[allow(clippy::too_many_arguments)]
pub fn parse_excellon_with_companion_and_ref(
    bytes: &[u8],
    layer_id: LayerId,
    name: String,
    source_filename: String,
    role: LayerRole,
    format_override: Option<ExcellonFormat>,
    companion: Option<&AllegroCompanionData>,
    reference_bbox: Option<BBoxNm>,
    interner: &mut SymbolInterner,
    meta: &mut MetaTable,
    warnings: &mut Vec<ParseWarning>,
) -> Layer {
    parse_excellon_with_external_tools(
        bytes,
        layer_id,
        name,
        source_filename,
        role,
        format_override,
        companion,
        None,
        reference_bbox,
        interner,
        meta,
        warnings,
    )
}

/// Full Excellon/XNC/`.rou` parser accepting optional Allegro companion data,
/// an optional external generic tool table (`T<nn> -> diameter_nm`), and a Gerber reference bbox.
#[allow(clippy::too_many_arguments)]
pub fn parse_excellon_with_external_tools(
    bytes: &[u8],
    layer_id: LayerId,
    name: String,
    source_filename: String,
    role: LayerRole,
    format_override: Option<ExcellonFormat>,
    companion: Option<&AllegroCompanionData>,
    external_tools: Option<&HashMap<u32, i64>>,
    reference_bbox: Option<BBoxNm>,
    interner: &mut SymbolInterner,
    meta: &mut MetaTable,
    warnings: &mut Vec<ParseWarning>,
) -> Layer {
    let mut layer = Layer::new(layer_id, name, source_filename.clone(), role);
    let (fmt, det_src) = match format_override {
        Some(f) => (f, DetectionSource::UserOverride),
        None => detect_excellon_format(bytes, companion, reference_bbox),
    };
    let origin = match det_src {
        DetectionSource::UserOverride => FormatOrigin::UserOverride,
        DetectionSource::AllegroNcParam => FormatOrigin::CompanionParam,
        DetectionSource::XncAttribute => FormatOrigin::FileHeader,
        _ => FormatOrigin::AutoBBox,
    };

    let mut stats = DrillCodeStats::default();

    if matches!(
        det_src,
        DetectionSource::AutoBBox | DetectionSource::Filename
    ) {
        stats.warning_count += 1;
        warnings.push(ParseWarning {
            file: source_filename.clone(),
            line: None,
            // Align with PF017 (`PreflightSeverity::Warning`, §2.7 / UX-05)
            severity: WarningSeverity::Warning,
            category: WarningCategory::InferredFormat,
            message: format!(
                "Inferred Excellon format: {}",
                fmt.unambiguous_label(FormatDialect::Excellon)
            ),
            location_nm: None,
        });
    }

    let x_offset_nm = companion
        .and_then(|c| c.nc_param.as_ref())
        .map_or(0, |p| p.x_offset_nm);
    let y_offset_nm = companion
        .and_then(|c| c.nc_param.as_ref())
        .map_or(0, |p| p.y_offset_nm);

    let mut tools: HashMap<u32, ToolInfo> = HashMap::new();
    // Seed supplemental Allegro companion tools (overridden by in-file definitions if present)
    if let Some(comp) = companion {
        let is_rout = matches!(
            role,
            LayerRole::Drill {
                kind: DrillLayerKind::Rout,
                ..
            }
        );
        let src_map = if is_rout && !comp.rout_tools.is_empty() {
            &comp.rout_tools
        } else {
            &comp.drill_tools
        };
        for (&tnum, rec) in src_map {
            tools.insert(tnum, tool_from_allegro(rec));
        }
    }
    // Seed external generic tool table (also overridden by in-file definitions if present)
    if let Some(ext) = external_tools {
        for (&tnum, &dia_nm) in ext {
            tools.entry(tnum).or_insert(ToolInfo {
                diameter_nm: dia_nm,
                plated: None,
                tolerance_nm: None,
                aper_function: None,
                from_in_file: false,
                from_external_table: true,
                synthesized_default: false,
            });
        }
    }

    let saved_metric_digits = if fmt.units == Units::Millimeters {
        (fmt.integer_digits, fmt.decimal_digits)
    } else {
        (3, 3)
    };
    let saved_inch_digits = if fmt.units == Units::Inches {
        (fmt.integer_digits, fmt.decimal_digits)
    } else {
        (2, 4)
    };

    let mut st = ExcellonState {
        source_filename: source_filename.clone(),
        fmt,
        format_override,
        saved_metric_digits,
        saved_inch_digits,
        saw_explicit_unit_directive: false,
        tools_defined_before_unit: Vec::new(),
        in_header: false,
        saw_eof_marker: false,
        incremental: companion
            .and_then(|c| c.nc_param.as_ref())
            .is_some_and(|p| p.incremental),
        zero_offset: PointNm::ZERO,
        x_offset_nm,
        y_offset_nm,
        axis_xform: AxisTransform::default(),
        tools,
        current_tool: None,
        explicit_tool_select: false,
        used_implicit_tool: false,
        raw_pt: PointNm::ZERO,
        rout_mode: false,
        tool_down: false,
        rout_interp: RoutInterp::Linear,
        last_i: None,
        last_j: None,
        last_a: None,
        current_slot_path: Vec::new(),
        next_draw_order: 0,
        active_ta_aper_fn: None,
        active_ta_tol: None,
        file_plated_default: match role {
            LayerRole::Drill { plated, .. } => plated,
            _ => true,
        },
        file_span: match role {
            LayerRole::Drill { span, .. } => span,
            _ => LayerSpan::ThroughHole,
        },
        pattern_recording: false,
        pattern_buffer: Vec::new(),
        pattern_step_offset: PointNm::ZERO,
        stats,
    };

    let text = String::from_utf8_lossy(bytes);
    for (line_idx, raw_line) in normalized_lines(&text).enumerate() {
        let line_num = (line_idx + 1) as u32;
        if st.process_line(raw_line, line_num, interner, meta, &mut layer, warnings) {
            break;
        }
    }

    st.flush_slot(meta, &mut layer);

    // Post-parse validation warnings (`#62`)
    if !st.saw_eof_marker {
        st.stats.warning_count += 1;
        warnings.push(ParseWarning {
            file: source_filename.clone(),
            line: None,
            severity: WarningSeverity::Warning,
            category: WarningCategory::Syntax,
            message: "Excellon file ended without M30 or M00 terminator".into(),
            location_nm: None,
        });
    }
    if layer.primitives.is_empty() {
        st.stats.warning_count += 1;
        warnings.push(ParseWarning {
            file: source_filename.clone(),
            line: None,
            severity: WarningSeverity::Warning,
            category: WarningCategory::Syntax,
            message: "Excellon file parsed with 0 drill hits and 0 routed slots".into(),
            location_nm: None,
        });
    }
    if st.used_implicit_tool && !layer.primitives.is_empty() {
        st.stats.warning_count += 1;
        warnings.push(ParseWarning {
            file: source_filename,
            line: None,
            severity: WarningSeverity::Warning,
            category: WarningCategory::ImplicitDrillTools,
            message: "Drill file relies on comment-only tool definitions and implicit/M00 tool stepping (no explicit Tnn tool calls); re-export with Auto Tool Select (TOOL-SELECT YES) for reliable fab intake.".into(),
            location_nm: None,
        });
    }

    // Finalize tool stats diameters/flags
    for (&tnum, ti) in &st.tools {
        let entry = st.stats.tool_usage.entry(tnum).or_default();
        entry.diameter_nm = ti.diameter_nm;
        entry.from_external_table = ti.from_external_table;
        entry.synthesized_default = ti.synthesized_default;
    }
    st.stats.detected_format_string = st.fmt.unambiguous_label(FormatDialect::Excellon);

    layer.bbox = compute_layer_bbox(&layer);
    layer.source_format = Some((st.fmt, origin));
    layer.parse_stats = Some(LayerParseStats::Drill(st.stats));
    layer
}

struct ExcellonState {
    source_filename: String,
    fmt: ExcellonFormat,
    format_override: Option<ExcellonFormat>,
    saved_metric_digits: (u8, u8),
    saved_inch_digits: (u8, u8),
    saw_explicit_unit_directive: bool,
    tools_defined_before_unit: Vec<(u32, Units)>,
    in_header: bool,
    saw_eof_marker: bool,
    incremental: bool,
    zero_offset: PointNm,
    x_offset_nm: i64,
    y_offset_nm: i64,
    axis_xform: AxisTransform,
    tools: HashMap<u32, ToolInfo>,
    current_tool: Option<u32>,
    explicit_tool_select: bool,
    used_implicit_tool: bool,
    raw_pt: PointNm,
    rout_mode: bool,
    tool_down: bool,
    rout_interp: RoutInterp,
    last_i: Option<i64>,
    last_j: Option<i64>,
    last_a: Option<i64>,
    current_slot_path: Vec<ContourSegment>,
    next_draw_order: u32,
    active_ta_aper_fn: Option<AperFunction>,
    active_ta_tol: Option<(i64, i64)>,
    file_plated_default: bool,
    file_span: LayerSpan,
    pattern_recording: bool,
    pattern_buffer: Vec<PatternOp>,
    pattern_step_offset: PointNm,
    stats: DrillCodeStats,
}

impl ExcellonState {
    #[inline]
    fn push_comment(&mut self, text: &str) {
        if self.stats.comments.len() < MAX_CAPTURED_NOTES && !text.is_empty() {
            self.stats.comments.push(text.to_owned());
        }
    }

    #[inline]
    fn push_machine_note(&mut self, text: &str) {
        if self.stats.machine_notes.len() < MAX_CAPTURED_NOTES && !text.is_empty() {
            self.stats.machine_notes.push(text.to_owned());
        }
    }

    #[inline]
    fn inc_g(&mut self, code: u16) {
        *self.stats.g_codes.entry(code).or_insert(0) += 1;
    }

    #[inline]
    fn inc_m(&mut self, code: u16) {
        *self.stats.m_codes.entry(code).or_insert(0) += 1;
    }

    fn warn(
        &mut self,
        warnings: &mut Vec<ParseWarning>,
        line: Option<u32>,
        severity: WarningSeverity,
        category: WarningCategory,
        message: String,
    ) {
        match severity {
            WarningSeverity::Error => self.stats.error_count += 1,
            WarningSeverity::Warning => self.stats.warning_count += 1,
            WarningSeverity::Info => {}
        }
        warnings.push(ParseWarning {
            file: self.source_filename.clone(),
            line,
            severity,
            category,
            message,
            location_nm: None,
        });
    }

    #[inline]
    fn total_x_offset(&self) -> i64 {
        self.x_offset_nm.saturating_add(self.zero_offset.x)
    }

    #[inline]
    fn total_y_offset(&self) -> i64 {
        self.y_offset_nm.saturating_add(self.zero_offset.y)
    }

    /// Reset modal routing state on tool change (`#8`).
    fn reset_rout_state(&mut self, meta: &mut MetaTable, layer: &mut Layer) {
        self.flush_slot(meta, layer);
        self.rout_mode = false;
        self.tool_down = false;
        self.rout_interp = RoutInterp::Linear;
        self.last_i = None;
        self.last_j = None;
        self.last_a = None;
    }

    /// Ensure an active tool exists (using implicit Allegro tool 1 if no explicit `Tnn` was seen).
    fn ensure_active_tool(&mut self) -> Option<u32> {
        if self.current_tool.is_none() && !self.explicit_tool_select {
            self.current_tool = self.tools.keys().copied().min();
            if self.current_tool.is_some() {
                self.used_implicit_tool = true;
            }
        }
        self.current_tool
    }

    /// Process a single physical line. Returns `true` on `M30` end-of-program.
    fn process_line(
        &mut self,
        raw_line: &str,
        line_num: u32,
        interner: &mut SymbolInterner,
        meta: &mut MetaTable,
        layer: &mut Layer,
        warnings: &mut Vec<ParseWarning>,
    ) -> bool {
        let line = raw_line.trim();
        if line.is_empty() {
            return false;
        }

        // Full-line `;` comment: XNC `; #@!`, Allegro `;Tnn Holesize ...`, `;TYPE=...`
        if let Some(after_semi) = line.strip_prefix(';') {
            let trimmed = after_semi.trim_start();
            self.push_comment(trimmed);
            if let Some(xnc) = trimmed.strip_prefix("#@!") {
                let attr = xnc.trim();
                if let Some(val) = attr.strip_prefix("TF.FileFunction,") {
                    if let Some(r) = parse_file_function_str(val) {
                        if let LayerRole::Drill { plated, span, .. } = r {
                            self.file_plated_default = plated;
                            self.file_span = span;
                        }
                        if layer.role == LayerRole::Unknown {
                            layer.role = r;
                        }
                    }
                } else if let Some(val) = attr.strip_prefix("TA.AperFunction,") {
                    self.active_ta_aper_fn = Some(parse_aper_function(val, interner));
                } else if let Some(val) = attr.strip_prefix("TA.DrillTolerance,") {
                    if let Some((p, m)) = val.split_once(',')
                        && let (Ok(pv), Ok(mv)) = (
                            p.trim().replace(',', ".").parse::<f64>(),
                            m.trim().replace(',', ".").parse::<f64>(),
                        )
                    {
                        self.active_ta_tol =
                            Some((to_nm(pv, self.fmt.units), to_nm(mv, self.fmt.units)));
                    }
                } else if attr.starts_with("TD") {
                    self.active_ta_aper_fn = None;
                    self.active_ta_tol = None;
                }
            } else {
                parse_allegro_excellon_comment(
                    trimmed,
                    self.fmt.units,
                    &mut self.tools,
                    &mut self.file_plated_default,
                );
            }
            return false;
        }

        // Strip inline `;` comment before command dispatch (`#56`)
        let (code, inline_comment) = split_inline_comment(line);
        if let Some(c) = inline_comment {
            self.push_comment(c);
        }
        if code.is_empty() {
            return false;
        }

        let upper = code.to_ascii_uppercase();

        // Operator message / canned text M-codes (`#1`, `#88`): NEVER emit hits
        if starts_with_control_token(&upper, "M45")
            || starts_with_control_token(&upper, "M47")
            || starts_with_control_token(&upper, "M97")
            || starts_with_control_token(&upper, "M98")
        {
            if let Ok(mcode) = upper[1..3].parse::<u16>() {
                self.inc_m(mcode);
            }
            let payload = code[3..].trim_start_matches([',', ' ', '\t']);
            self.push_comment(if payload.is_empty() { code } else { payload });
            return false;
        }

        if starts_with_control_token(&upper, "M48") {
            self.inc_m(48);
            self.in_header = true;
            return false;
        }
        if starts_with_control_token(&upper, "%") {
            self.in_header = false;
            return false;
        }
        if starts_with_control_token(&upper, "M95") {
            self.inc_m(95);
            self.in_header = false;
            return false;
        }
        if starts_with_control_token(&upper, "M30") {
            self.inc_m(30);
            self.saw_eof_marker = true;
            self.flush_slot(meta, layer);
            return true;
        }
        if starts_with_control_token(&upper, "M00") {
            self.inc_m(0);
            self.saw_eof_marker = true;
            self.flush_slot(meta, layer);
            // Allegro `TOOL-SELECT NO` manual tool stepping
            if !self.explicit_tool_select {
                let next_tool = match self.current_tool {
                    Some(cur) => self.tools.keys().copied().filter(|&k| k > cur).min(),
                    None => self.tools.keys().copied().min(),
                };
                if next_tool.is_some() {
                    self.used_implicit_tool = true;
                }
                self.current_tool = next_tool;
            }
            return false;
        }

        // `FMAT,1` rejection (`#61`) vs `FMAT,2`
        if upper.starts_with("FMAT") {
            let arg = upper
                .strip_prefix("FMAT")
                .unwrap_or("")
                .trim_start()
                .trim_start_matches(',')
                .trim();
            if arg.starts_with('1') && !arg.starts_with("10") {
                self.warn(
                    warnings,
                    Some(line_num),
                    WarningSeverity::Error,
                    WarningCategory::Syntax,
                    "Excellon Format 1 (FMAT,1) is unsupported".into(),
                );
            }
            self.push_machine_note(code);
            return false;
        }

        // `ICI,ON` / `ICI,OFF` (`#54`)
        if let Some(inc) = parse_ici_directive(&upper) {
            self.incremental = inc;
            self.push_machine_note(code);
            return false;
        }

        // `METRIC` / `INCH` header directives
        if starts_with_control_token(&upper, "METRIC") {
            self.saw_explicit_unit_directive = true;
            if self.format_override.is_none() {
                let prev_units = self.fmt.units;
                self.fmt.units = Units::Millimeters;
                let mut zs = None;
                let mut digs = None;
                parse_unit_line_flags(&upper, &mut zs, &mut digs);
                if let Some(z) = zs {
                    self.fmt.zero_suppression = z;
                }
                if let Some((i, d)) = digs {
                    self.fmt.integer_digits = i;
                    self.fmt.decimal_digits = d;
                    self.saved_metric_digits = (i, d);
                } else if prev_units != Units::Millimeters {
                    (self.fmt.integer_digits, self.fmt.decimal_digits) = self.saved_metric_digits;
                }
            }
            return false;
        }
        if starts_with_control_token(&upper, "INCH") {
            self.saw_explicit_unit_directive = true;
            if self.format_override.is_none() {
                let prev_units = self.fmt.units;
                self.fmt.units = Units::Inches;
                let mut zs = None;
                let mut digs = None;
                parse_unit_line_flags(&upper, &mut zs, &mut digs);
                if let Some(z) = zs {
                    self.fmt.zero_suppression = z;
                }
                if let Some((i, d)) = digs {
                    self.fmt.integer_digits = i;
                    self.fmt.decimal_digits = d;
                    self.saved_inch_digits = (i, d);
                } else if prev_units != Units::Inches {
                    (self.fmt.integer_digits, self.fmt.decimal_digits) = self.saved_inch_digits;
                }
            }
            return false;
        }

        // `M71` (Metric) / `M72` (Inch) in header or body (`#55`)
        if starts_with_control_token(&upper, "M71") {
            self.inc_m(71);
            if self.format_override.is_none() {
                self.handle_unit_switch(Units::Millimeters, line_num, warnings);
            }
            self.saw_explicit_unit_directive = true;
            return false;
        }
        if starts_with_control_token(&upper, "M72") {
            self.inc_m(72);
            if self.format_override.is_none() {
                self.handle_unit_switch(Units::Inches, line_num, warnings);
            }
            self.saw_explicit_unit_directive = true;
            return false;
        }

        // `G90` (Absolute) / `G91` (Incremental)
        if starts_with_control_token(&upper, "G90") {
            self.inc_g(90);
            self.incremental = false;
            return false;
        }
        if starts_with_control_token(&upper, "G91") {
            self.inc_g(91);
            self.incremental = true;
            return false;
        }

        // `G93X<x>Y<y>` Zero Set (`#4`): sets zero_offset, NEVER emits a drill hit
        if let Some(rest) = upper.strip_prefix("G93") {
            self.inc_g(93);
            let x = extract_word(rest, 'X').map_or(0, |s| parse_excellon_coord(s, self.fmt));
            let y = extract_word(rest, 'Y').map_or(0, |s| parse_excellon_coord(s, self.fmt));
            self.zero_offset = PointNm::new(x, y);
            return false;
        }

        // `G05` (Drill mode) — may have coordinates on the same line (e.g. `G05X100Y200`)
        if let Some(rest) = upper.strip_prefix("G05")
            && (rest.is_empty() || rest.as_bytes().first().is_some_and(|b| !b.is_ascii_digit()))
        {
            self.inc_g(5);
            self.flush_slot(meta, layer);
            self.rout_mode = false;
            let rest = rest.trim();
            if !rest.is_empty() {
                self.execute_body_command(rest, code, line_num, meta, layer, warnings);
            }
            return false;
        }

        // `M14` (`#53`) / `M15` (tool down), `M16` / `M17` (tool up)
        if starts_with_control_token(&upper, "M14") {
            self.inc_m(14);
            self.tool_down = true;
            return false;
        }
        if starts_with_control_token(&upper, "M15") {
            self.inc_m(15);
            self.tool_down = true;
            return false;
        }
        if starts_with_control_token(&upper, "M16") || starts_with_control_token(&upper, "M17") {
            if let Ok(mc) = upper[1..3].parse::<u16>() {
                self.inc_m(mc);
            }
            self.tool_down = false;
            self.flush_slot(meta, layer);
            return false;
        }

        // Pattern record & replay (`M25`, `M01`, `M02`, `M08`, `#5`)
        if starts_with_control_token(&upper, "M25") {
            self.inc_m(25);
            self.pattern_recording = true;
            self.pattern_buffer.clear();
            self.pattern_step_offset = PointNm::ZERO;
            return false;
        }
        if starts_with_control_token(&upper, "M01") {
            self.inc_m(1);
            self.pattern_recording = false;
            return false;
        }
        if starts_with_control_token(&upper, "M08") {
            self.inc_m(8);
            self.pattern_recording = false;
            self.pattern_step_offset = PointNm::ZERO;
            self.axis_xform = AxisTransform::default();
            return false;
        }
        if let Some(rest) = upper.strip_prefix("M02")
            && (rest.is_empty() || rest.as_bytes().first().is_some_and(|b| !b.is_ascii_digit()))
        {
            self.inc_m(2);
            self.handle_m02(rest, meta, layer);
            return false;
        }

        // Axis transforms (`M70` swap X↔Y, `M80` mirror X, `M90` mirror Y, `#6`)
        if starts_with_control_token(&upper, "M70") {
            self.inc_m(70);
            self.axis_xform.swap_axes = true;
            return false;
        }
        if starts_with_control_token(&upper, "M80") {
            self.inc_m(80);
            self.axis_xform.mirror_x = true;
            return false;
        }
        if starts_with_control_token(&upper, "M90") {
            self.inc_m(90);
            self.axis_xform.mirror_y = true;
            return false;
        }

        // Swallow-and-note machine G-codes (`#1`): G04, G07, G34..=G48, G81..=G84
        if let Some(gcode) = parse_leading_code(&upper, 'G')
            && (gcode == 4
                || gcode == 7
                || (34..=48).contains(&gcode)
                || (81..=84).contains(&gcode))
        {
            self.inc_g(gcode);
            self.push_machine_note(code);
            return false;
        }

        // Header / machine bookkeeping tokens (`#88`)
        if is_machine_bookkeeping_line(&upper) {
            self.push_machine_note(code);
            return false;
        }

        // Tool definition / selection (`T<num>...`), supporting combined `T01X1234Y5678` (`#7`)
        // and rout-state reset on tool change (`#8`).
        let mut body_cmd = upper.as_str();
        if upper.starts_with('T') && upper.as_bytes().get(1).is_some_and(u8::is_ascii_digit) {
            if let Some(cmd) = parse_tool_command(&upper) {
                self.handle_tool_command(cmd, line_num, meta, layer, warnings);
                if self.in_header || cmd.remaining.is_empty() {
                    return false;
                }
                body_cmd = cmd.remaining;
            } else {
                self.warn(
                    warnings,
                    Some(line_num),
                    WarningSeverity::Warning,
                    WarningCategory::Syntax,
                    format!("Unrecognized tool command '{code}'"),
                );
                return false;
            }
        }

        if self.in_header {
            self.warn(
                warnings,
                Some(line_num),
                WarningSeverity::Info,
                WarningCategory::Syntax,
                format!("Unrecognized Excellon header directive '{code}'"),
            );
            return false;
        }

        self.execute_body_command(body_cmd, code, line_num, meta, layer, warnings);
        false
    }

    fn handle_unit_switch(
        &mut self,
        target: Units,
        line_num: u32,
        warnings: &mut Vec<ParseWarning>,
    ) {
        let prev_units = self.fmt.units;
        // Save current digits under previous unit before switching
        match prev_units {
            Units::Millimeters => {
                self.saved_metric_digits = (self.fmt.integer_digits, self.fmt.decimal_digits);
            }
            Units::Inches => {
                self.saved_inch_digits = (self.fmt.integer_digits, self.fmt.decimal_digits);
            }
        }

        // If `M71` appears after tool definitions in a file that lacked a header unit directive,
        // rescale previously inch-assumed tool diameters to millimeters and warn (`#55`).
        if !self.saw_explicit_unit_directive && !self.tools_defined_before_unit.is_empty() {
            let mut rescaled = 0usize;
            for &(tnum, def_units) in &self.tools_defined_before_unit {
                if def_units != target
                    && let Some(ti) = self.tools.get_mut(&tnum)
                {
                    let factor = match (def_units, target) {
                        (Units::Inches, Units::Millimeters) => 1.0 / 25.4,
                        (Units::Millimeters, Units::Inches) => 25.4,
                        _ => 1.0,
                    };
                    ti.diameter_nm = ((ti.diameter_nm as f64) * factor).round() as i64;
                    rescaled += 1;
                }
            }
            self.tools_defined_before_unit.clear();
            if rescaled > 0 {
                self.warn(
                    warnings,
                    Some(line_num),
                    WarningSeverity::Warning,
                    WarningCategory::InferredFormat,
                    format!(
                        "Unit switch to {target:?} appeared after {rescaled} tool definition(s) without a header unit directive; rescaled tool diameters"
                    ),
                );
            }
        }

        self.fmt.units = target;
        let (i, d) = match target {
            Units::Millimeters => self.saved_metric_digits,
            Units::Inches => self.saved_inch_digits,
        };
        self.fmt.integer_digits = i;
        self.fmt.decimal_digits = d;
    }

    fn handle_tool_command(
        &mut self,
        cmd: super::header::ParsedToolCommand<'_>,
        line_num: u32,
        meta: &mut MetaTable,
        layer: &mut Layer,
        warnings: &mut Vec<ParseWarning>,
    ) {
        let tnum = cmd.tool_number;

        // Validate tool numbers in 1..=9998 (0 = spindle unload, `#59`, `#62`)
        if tnum > 9998 {
            self.warn(
                warnings,
                Some(line_num),
                WarningSeverity::Warning,
                WarningCategory::Syntax,
                format!("Out-of-range Excellon tool number T{tnum} (must be 1..=9998); skipping"),
            );
            return;
        }

        if tnum == 0 {
            // `T0` / `T00` (even with `C..` in header) is spindle unload — never insert tool 0 (`#59`)
            if !self.in_header {
                self.reset_rout_state(meta, layer);
                self.explicit_tool_select = true;
                self.current_tool = None;
            }
            return;
        }

        if let Some(raw_dia) = cmd.raw_diameter {
            if let Some((dia_nm, file_val, scaled_mils)) = parse_tool_diameter(raw_dia, self.fmt) {
                if file_val <= 0.0 || file_val >= 10_000.0 {
                    self.warn(
                        warnings,
                        Some(line_num),
                        WarningSeverity::Warning,
                        WarningCategory::Syntax,
                        format!(
                            "Tool T{tnum} has implausible diameter '{raw_dia}' ({file_val} {:?})",
                            self.fmt.units
                        ),
                    );
                }
                if scaled_mils {
                    self.warn(
                        warnings,
                        Some(line_num),
                        WarningSeverity::Warning,
                        WarningCategory::InferredFormat,
                        format!(
                            "Tool T{tnum} diameter '{raw_dia}' in Inches was >= 4.0 in; interpreted as mils ({file_val:.4} in)"
                        ),
                    );
                }

                // Tool redefinition (`#58`): keep first in-file definition; warn if different
                if let Some(existing) = self.tools.get(&tnum)
                    && existing.from_in_file
                {
                    if existing.diameter_nm != dia_nm {
                        self.warn(
                            warnings,
                            Some(line_num),
                            WarningSeverity::Warning,
                            WarningCategory::Syntax,
                            format!(
                                "Tool T{tnum} redefined with different diameter; keeping first definition"
                            ),
                        );
                    }
                } else {
                    let entry = self.tools.entry(tnum).or_insert(ToolInfo {
                        diameter_nm: dia_nm,
                        plated: None,
                        tolerance_nm: None,
                        aper_function: None,
                        from_in_file: true,
                        from_external_table: false,
                        synthesized_default: false,
                    });
                    entry.diameter_nm = dia_nm;
                    entry.from_in_file = true;
                    entry.from_external_table = false;
                    entry.synthesized_default = false;
                    if let Some(af) = self.active_ta_aper_fn {
                        entry.aper_function = Some(af);
                        if entry.plated.is_none() {
                            match af {
                                AperFunction::MechanicalDrill => entry.plated = Some(false),
                                AperFunction::ViaDrill | AperFunction::ComponentDrill => {
                                    entry.plated = Some(true);
                                }
                                _ => {}
                            }
                        }
                    }
                    if self.active_ta_tol.is_some() {
                        entry.tolerance_nm = self.active_ta_tol;
                    }
                    if !self.saw_explicit_unit_directive {
                        self.tools_defined_before_unit.push((tnum, self.fmt.units));
                    }
                }
            }
            if !self.in_header {
                self.reset_rout_state(meta, layer);
                self.explicit_tool_select = true;
                self.current_tool = Some(tnum);
            }
        } else {
            // Tool selection in body (or bare `Tnn` in header)
            if self.in_header {
                return;
            }
            self.reset_rout_state(meta, layer);
            self.explicit_tool_select = true;
            // Handle 4-digit CNC tool+offset codes like `T0301` -> tool `03`
            // when `301` is undefined but `3` is defined.
            let resolved_tnum = if tnum >= 100
                && !self.tools.contains_key(&tnum)
                && self.tools.contains_key(&(tnum / 100))
            {
                tnum / 100
            } else {
                tnum
            };
            if !self.tools.contains_key(&resolved_tnum) {
                // Undefined tool default formula (`#27`): (16 + 8 * n) mil clamped to [16, 500] mil
                let synth_nm = default_undefined_tool_diameter_nm(resolved_tnum);
                self.tools.insert(
                    resolved_tnum,
                    ToolInfo {
                        diameter_nm: synth_nm,
                        plated: None,
                        tolerance_nm: None,
                        aper_function: self.active_ta_aper_fn,
                        from_in_file: false,
                        from_external_table: false,
                        synthesized_default: true,
                    },
                );
                self.warn(
                    warnings,
                    Some(line_num),
                    WarningSeverity::Warning,
                    WarningCategory::ImplicitDrillTools,
                    format!(
                        "Drill tool T{resolved_tnum} is undefined; synthesized default diameter {:.3} mm",
                        (synth_nm as f64) / 1_000_000.0
                    ),
                );
            }
            self.current_tool = Some(resolved_tnum);
        }
    }

    fn handle_m02(&mut self, rest: &str, meta: &mut MetaTable, layer: &mut Layer) {
        let has_x = extract_word(rest, 'X').is_some();
        let has_y = extract_word(rest, 'Y').is_some();
        let has_m70 = rest.contains("M70");
        let has_m80 = rest.contains("M80");
        let has_m90 = rest.contains("M90");

        if !has_x && !has_y && !has_m70 && !has_m80 && !has_m90 {
            // Bare `M02`: end pattern block and reset step offset & axis transforms
            self.pattern_recording = false;
            self.pattern_step_offset = PointNm::ZERO;
            self.axis_xform = AxisTransform::default();
            return;
        }

        let dx = extract_word(rest, 'X').map_or(0, |s| parse_excellon_coord(s, self.fmt));
        let dy = extract_word(rest, 'Y').map_or(0, |s| parse_excellon_coord(s, self.fmt));
        self.pattern_step_offset = PointNm::new(
            self.pattern_step_offset.x.saturating_add(dx),
            self.pattern_step_offset.y.saturating_add(dy),
        );

        let mut step_xform = self.axis_xform;
        if has_m70 {
            step_xform.swap_axes = true;
        }
        if has_m80 {
            step_xform.mirror_x = true;
        }
        if has_m90 {
            step_xform.mirror_y = true;
        }

        let ops = self.pattern_buffer.clone();
        let step_off = self.pattern_step_offset;
        let flip = step_xform.is_odd_reflection();
        let xform_pt = |p: PointNm| -> PointNm {
            let tp = step_xform.apply_point(p);
            PointNm::new(
                tp.x.saturating_add(step_off.x),
                tp.y.saturating_add(step_off.y),
            )
        };

        for op in ops {
            match op {
                PatternOp::DrillHit { tool, center } => {
                    self.emit_drill_hit_raw(tool, xform_pt(center), false, meta, layer);
                }
                PatternOp::SlotLine { tool, start, end } => {
                    self.emit_single_slot_raw(
                        tool,
                        ContourSegment::Line {
                            start: xform_pt(start),
                            end: xform_pt(end),
                        },
                        false,
                        meta,
                        layer,
                    );
                }
                PatternOp::SlotArc {
                    tool,
                    start,
                    end,
                    center,
                    clockwise,
                    full_circle,
                } => {
                    self.emit_single_slot_raw(
                        tool,
                        ContourSegment::Arc {
                            start: xform_pt(start),
                            end: xform_pt(end),
                            center: xform_pt(center),
                            clockwise: if flip { !clockwise } else { clockwise },
                            full_circle,
                        },
                        false,
                        meta,
                        layer,
                    );
                }
            }
        }
    }

    fn execute_body_command(
        &mut self,
        upper: &str,
        raw_code: &str,
        line_num: u32,
        meta: &mut MetaTable,
        layer: &mut Layer,
        warnings: &mut Vec<ParseWarning>,
    ) {
        // G85 linear slot: `X#Y#G85X#Y#` or `G85X#Y#`
        if let Some(g85_pos) = upper.find("G85")
            && (g85_pos == 0 || starts_with_coord_axis(upper))
        {
            self.inc_g(85);
            let tnum = self.ensure_active_tool();
            let left = &upper[..g85_pos];
            let right = &upper[g85_pos + 3..];
            let start_raw = apply_coord_words(
                left,
                self.raw_pt,
                self.fmt,
                self.incremental,
                self.total_x_offset(),
                self.total_y_offset(),
            );
            let end_raw = apply_coord_words(
                right,
                start_raw,
                self.fmt,
                self.incremental,
                self.total_x_offset(),
                self.total_y_offset(),
            );
            self.raw_pt = end_raw;
            if let Some(tnum) = tnum {
                let start = self.axis_xform.apply_point(start_raw);
                let end = self.axis_xform.apply_point(end_raw);
                if self.pattern_recording {
                    self.pattern_buffer.push(PatternOp::SlotLine {
                        tool: tnum,
                        start: start_raw,
                        end: end_raw,
                    });
                }
                self.emit_single_slot_raw(
                    tnum,
                    ContourSegment::Line { start, end },
                    true,
                    meta,
                    layer,
                );
            }
            return;
        }

        // G87 routed slot (`#2`): `G87X#Y#` from current_pos to (x, y)
        if let Some(rest) = upper.strip_prefix("G87") {
            self.inc_g(87);
            let tnum = self.ensure_active_tool();
            let start_raw = self.raw_pt;
            let end_raw = apply_coord_words(
                rest,
                start_raw,
                self.fmt,
                self.incremental,
                self.total_x_offset(),
                self.total_y_offset(),
            );
            self.raw_pt = end_raw;
            if let Some(tnum) = tnum {
                let start = self.axis_xform.apply_point(start_raw);
                let end = self.axis_xform.apply_point(end_raw);
                if self.pattern_recording {
                    self.pattern_buffer.push(PatternOp::SlotLine {
                        tool: tnum,
                        start: start_raw,
                        end: end_raw,
                    });
                }
                self.emit_single_slot_raw(
                    tnum,
                    ContourSegment::Line { start, end },
                    true,
                    meta,
                    layer,
                );
            }
            return;
        }

        // G32 (CW) / G33 (CCW) routed circle (`#3`)
        if upper.starts_with("G32") || upper.starts_with("G33") {
            let clockwise = upper.starts_with("G32");
            self.inc_g(if clockwise { 32 } else { 33 });
            let rest = &upper[3..];
            let tnum = self.ensure_active_tool();
            let target_raw = apply_coord_words(
                rest,
                self.raw_pt,
                self.fmt,
                self.incremental,
                self.total_x_offset(),
                self.total_y_offset(),
            );
            let (center_raw, start_raw) = if let Some(a_str) = extract_word(rest, 'A') {
                let r_nm = parse_excellon_dim(a_str, self.fmt).abs();
                let c = target_raw;
                let s = PointNm::new(c.x.saturating_add(r_nm), c.y);
                (c, s)
            } else if extract_word(rest, 'I').is_some() || extract_word(rest, 'J').is_some() {
                let i_nm = extract_word(rest, 'I').map_or(0, |s| parse_excellon_coord(s, self.fmt));
                let j_nm = extract_word(rest, 'J').map_or(0, |s| parse_excellon_coord(s, self.fmt));
                let s = target_raw;
                let c = PointNm::new(s.x.saturating_add(i_nm), s.y.saturating_add(j_nm));
                (c, s)
            } else {
                // Center at (X, Y), start at previous position
                (target_raw, self.raw_pt)
            };
            self.raw_pt = target_raw;

            if let Some(tnum) = tnum {
                let flip = self.axis_xform.is_odd_reflection();
                let eff_cw = if flip { !clockwise } else { clockwise };
                let center = self.axis_xform.apply_point(center_raw);
                let start = self.axis_xform.apply_point(start_raw);
                if self.pattern_recording {
                    self.pattern_buffer.push(PatternOp::SlotArc {
                        tool: tnum,
                        start: start_raw,
                        end: start_raw,
                        center: center_raw,
                        clockwise,
                        full_circle: true,
                    });
                }
                self.emit_single_slot_raw(
                    tnum,
                    ContourSegment::Arc {
                        start,
                        end: start,
                        center,
                        clockwise: eff_cw,
                        full_circle: true,
                    },
                    true,
                    meta,
                    layer,
                );
            }
            return;
        }

        // Routing rapid move `G00X#Y#` (or routed linear segment if `tool_down == true`, `#52`)
        if let Some(rest) = upper.strip_prefix("G00") {
            self.inc_g(0);
            self.rout_mode = true;
            let next_raw = apply_coord_words(
                rest,
                self.raw_pt,
                self.fmt,
                self.incremental,
                self.total_x_offset(),
                self.total_y_offset(),
            );
            if self.tool_down {
                if next_raw != self.raw_pt {
                    self.push_rout_line(self.raw_pt, next_raw);
                }
            } else {
                self.flush_slot(meta, layer);
            }
            self.raw_pt = next_raw;
            return;
        }

        // Linear rout `G01X#Y#` (sets modal `RoutInterp::Linear`, `#51`)
        if let Some(rest) = upper.strip_prefix("G01") {
            self.inc_g(1);
            self.rout_mode = true;
            self.rout_interp = RoutInterp::Linear;
            let next_raw = apply_coord_words(
                rest,
                self.raw_pt,
                self.fmt,
                self.incremental,
                self.total_x_offset(),
                self.total_y_offset(),
            );
            if self.tool_down && next_raw != self.raw_pt {
                self.push_rout_line(self.raw_pt, next_raw);
            }
            self.raw_pt = next_raw;
            return;
        }

        // Circular rout `G02` (CW) / `G03` (CCW) with `A#` radius or `I#J#` (`#51`, `#89`)
        if upper.starts_with("G02") || upper.starts_with("G03") {
            let clockwise = upper.starts_with("G02");
            self.inc_g(if clockwise { 2 } else { 3 });
            self.rout_mode = true;
            self.rout_interp = if clockwise {
                RoutInterp::ArcCw
            } else {
                RoutInterp::ArcCcw
            };
            let rest = &upper[3..];
            self.execute_rout_arc(rest, clockwise, line_num, warnings);
            return;
        }

        // Repeat Hole command `R<count>[X<dx>][Y<dy>]`
        if upper.starts_with('R')
            && upper.as_bytes().get(1).is_some_and(u8::is_ascii_digit)
            && let Some(count_str) = extract_word(upper, 'R')
            && let Ok(raw_count) = count_str.parse::<usize>()
        {
            self.stats.repeat_count += 1;
            const MAX_REPEAT_HITS: usize = 100_000;
            let count = if raw_count > MAX_REPEAT_HITS {
                self.warn(
                    warnings,
                    Some(line_num),
                    WarningSeverity::Warning,
                    WarningCategory::Syntax,
                    format!(
                        "Repeat drill count R{raw_count} exceeds safety limit ({MAX_REPEAT_HITS}); truncating"
                    ),
                );
                MAX_REPEAT_HITS
            } else {
                raw_count
            };
            let dx = extract_word(upper, 'X').map_or(0, |s| parse_excellon_coord(s, self.fmt));
            let dy = extract_word(upper, 'Y').map_or(0, |s| parse_excellon_coord(s, self.fmt));
            if !self.rout_mode
                && let Some(tnum) = self.ensure_active_tool()
            {
                for _ in 0..count {
                    self.raw_pt = PointNm::new(
                        self.raw_pt.x.saturating_add(dx),
                        self.raw_pt.y.saturating_add(dy),
                    );
                    if self.pattern_recording {
                        self.pattern_buffer.push(PatternOp::DrillHit {
                            tool: tnum,
                            center: self.raw_pt,
                        });
                    }
                    let pt = self.axis_xform.apply_point(self.raw_pt);
                    self.emit_drill_hit_raw(tnum, pt, true, meta, layer);
                }
            }
            return;
        }

        // Coordinate-only line: MUST begin with valid `X` or `Y` axis (`#1`)
        if starts_with_coord_axis(upper) {
            if self.rout_mode && self.tool_down {
                match self.rout_interp {
                    RoutInterp::Linear => {
                        let next_raw = apply_coord_words(
                            upper,
                            self.raw_pt,
                            self.fmt,
                            self.incremental,
                            self.total_x_offset(),
                            self.total_y_offset(),
                        );
                        if next_raw != self.raw_pt {
                            self.push_rout_line(self.raw_pt, next_raw);
                        }
                        self.raw_pt = next_raw;
                    }
                    RoutInterp::ArcCw => {
                        self.execute_rout_arc(upper, true, line_num, warnings);
                    }
                    RoutInterp::ArcCcw => {
                        self.execute_rout_arc(upper, false, line_num, warnings);
                    }
                }
            } else if !self.rout_mode {
                let next_raw = apply_coord_words(
                    upper,
                    self.raw_pt,
                    self.fmt,
                    self.incremental,
                    self.total_x_offset(),
                    self.total_y_offset(),
                );
                if let Some(tnum) = self.ensure_active_tool() {
                    if self.pattern_recording {
                        self.pattern_buffer.push(PatternOp::DrillHit {
                            tool: tnum,
                            center: next_raw,
                        });
                    }
                    let pt = self.axis_xform.apply_point(next_raw);
                    self.emit_drill_hit_raw(tnum, pt, true, meta, layer);
                }
                self.raw_pt = next_raw;
            } else {
                // In rout mode with tool up: just update position
                self.raw_pt = apply_coord_words(
                    upper,
                    self.raw_pt,
                    self.fmt,
                    self.incremental,
                    self.total_x_offset(),
                    self.total_y_offset(),
                );
            }
            return;
        }

        // Unknown / unrecognized body line (`#1`): warn and skip — NEVER emit a phantom hit
        self.warn(
            warnings,
            Some(line_num),
            WarningSeverity::Warning,
            WarningCategory::Syntax,
            format!("Unrecognized Excellon command '{raw_code}'; skipping"),
        );
    }

    fn push_rout_line(&mut self, start_raw: PointNm, end_raw: PointNm) {
        if self.pattern_recording
            && let Some(tnum) = self.current_tool
        {
            self.pattern_buffer.push(PatternOp::SlotLine {
                tool: tnum,
                start: start_raw,
                end: end_raw,
            });
        }
        let start = self.axis_xform.apply_point(start_raw);
        let end = self.axis_xform.apply_point(end_raw);
        self.current_slot_path
            .push(ContourSegment::Line { start, end });
    }

    fn execute_rout_arc(
        &mut self,
        rest: &str,
        clockwise: bool,
        line_num: u32,
        warnings: &mut Vec<ParseWarning>,
    ) {
        let next_raw = apply_coord_words(
            rest,
            self.raw_pt,
            self.fmt,
            self.incremental,
            self.total_x_offset(),
            self.total_y_offset(),
        );

        let a_opt = extract_word(rest, 'A').map(|s| parse_excellon_dim(s, self.fmt).abs());
        let i_opt = extract_word(rest, 'I').map(|s| parse_excellon_coord(s, self.fmt));
        let j_opt = extract_word(rest, 'J').map(|s| parse_excellon_coord(s, self.fmt));

        if let Some(a) = a_opt {
            self.last_a = Some(a);
            self.last_i = None;
            self.last_j = None;
        } else if i_opt.is_some() || j_opt.is_some() {
            self.last_i = i_opt.or(Some(0));
            self.last_j = j_opt.or(Some(0));
            self.last_a = None;
        }

        if self.tool_down {
            let start_raw = self.raw_pt;
            let (center_raw, full_circle) = if let Some(r_nm) = a_opt.or(self.last_a) {
                if start_raw == next_raw && r_nm > 0 {
                    // Full 360° circle with explicit `A > 0` (`#89`)
                    self.warn(
                        warnings,
                        Some(line_num),
                        WarningSeverity::Warning,
                        WarningCategory::Syntax,
                        "Full-circle routed arc with radius A has ambiguous center; offsetting center by +A along X".into(),
                    );
                    (
                        PointNm::new(start_raw.x.saturating_add(r_nm), start_raw.y),
                        true,
                    )
                } else {
                    let chord = ((next_raw.x - start_raw.x) as f64)
                        .hypot((next_raw.y - start_raw.y) as f64);
                    if (2.0 * (r_nm as f64)) + 10.0 < chord {
                        self.warn(
                            warnings,
                            Some(line_num),
                            WarningSeverity::Warning,
                            WarningCategory::Syntax,
                            format!(
                                "Arc radius A ({:.4} mm) is less than half the chord length ({:.4} mm); clamping to semicircle",
                                (r_nm as f64) / 1_000_000.0,
                                (chord * 0.5) / 1_000_000.0
                            ),
                        );
                    }
                    (
                        arc_center_from_radius(start_raw, next_raw, r_nm, clockwise),
                        start_raw == next_raw,
                    )
                }
            } else {
                let i_nm = i_opt.or(self.last_i).unwrap_or(0);
                let j_nm = j_opt.or(self.last_j).unwrap_or(0);
                (
                    PointNm::new(
                        start_raw.x.saturating_add(i_nm),
                        start_raw.y.saturating_add(j_nm),
                    ),
                    start_raw == next_raw,
                )
            };

            if self.pattern_recording
                && let Some(tnum) = self.current_tool
            {
                self.pattern_buffer.push(PatternOp::SlotArc {
                    tool: tnum,
                    start: start_raw,
                    end: next_raw,
                    center: center_raw,
                    clockwise,
                    full_circle,
                });
            }

            let flip = self.axis_xform.is_odd_reflection();
            let eff_cw = if flip { !clockwise } else { clockwise };
            self.current_slot_path.push(ContourSegment::Arc {
                start: self.axis_xform.apply_point(start_raw),
                end: self.axis_xform.apply_point(next_raw),
                center: self.axis_xform.apply_point(center_raw),
                clockwise: eff_cw,
                full_circle,
            });
        }
        self.raw_pt = next_raw;
    }

    fn emit_drill_hit_raw(
        &mut self,
        tnum: u32,
        center: PointNm,
        _from_primary: bool,
        meta: &mut MetaTable,
        layer: &mut Layer,
    ) {
        let Some(ti) = self.tools.get(&tnum) else {
            return;
        };
        let meta_id = build_drill_meta(ti, FeatureKind::Drill, meta);
        let is_backdrill = matches!(self.file_span, LayerSpan::Backdrill { .. })
            || ti.aper_function == Some(AperFunction::Backdrill);
        layer.primitives.push(Primitive {
            polarity: Polarity::Dark,
            draw_order: self.next_draw_order,
            meta_id,
            kind: PrimitiveKind::DrillHit {
                center,
                finished_diameter_nm: ti.diameter_nm,
                plated: ti.plated.unwrap_or(self.file_plated_default),
                span: self.file_span,
                is_backdrill,
                tool_number: Some(tnum),
            },
        });
        self.next_draw_order += 1;
        let entry = self.stats.tool_usage.entry(tnum).or_default();
        entry.hit_count += 1;
    }

    fn emit_single_slot_raw(
        &mut self,
        tnum: u32,
        seg: ContourSegment,
        _from_primary: bool,
        meta: &mut MetaTable,
        layer: &mut Layer,
    ) {
        let Some(ti) = self.tools.get(&tnum) else {
            return;
        };
        let len_nm = segment_length_nm(&seg);
        let meta_id = build_drill_meta(ti, FeatureKind::Slot, meta);
        layer.primitives.push(Primitive {
            polarity: Polarity::Dark,
            draw_order: self.next_draw_order,
            meta_id,
            kind: PrimitiveKind::DrillSlot {
                path: vec![seg],
                width_nm: ti.diameter_nm,
                plated: ti.plated.unwrap_or(self.file_plated_default),
                span: self.file_span,
                tool_number: Some(tnum),
            },
        });
        self.next_draw_order += 1;
        let entry = self.stats.tool_usage.entry(tnum).or_default();
        entry.slot_count += 1;
        entry.total_slot_length_nm = entry.total_slot_length_nm.saturating_add(len_nm);
    }

    fn flush_slot(&mut self, meta: &mut MetaTable, layer: &mut Layer) {
        if self.current_slot_path.is_empty() {
            return;
        }
        let segs = std::mem::take(&mut self.current_slot_path);
        let total_len: i64 = segs
            .iter()
            .map(segment_length_nm)
            .fold(0i64, i64::saturating_add);
        let (width_nm, plated, meta_id) = match self.current_tool.and_then(|t| self.tools.get(&t)) {
            Some(ti) => (
                ti.diameter_nm,
                ti.plated.unwrap_or(self.file_plated_default),
                build_drill_meta(ti, FeatureKind::Slot, meta),
            ),
            None => (0, self.file_plated_default, MetaId::NONE),
        };
        if let Some(tnum) = self.current_tool {
            let entry = self.stats.tool_usage.entry(tnum).or_default();
            entry.route_count += 1;
            entry.total_slot_length_nm = entry.total_slot_length_nm.saturating_add(total_len);
        }
        layer.primitives.push(Primitive {
            polarity: Polarity::Dark,
            draw_order: self.next_draw_order,
            meta_id,
            kind: PrimitiveKind::DrillSlot {
                path: segs,
                width_nm,
                plated,
                span: self.file_span,
                tool_number: self.current_tool,
            },
        });
        self.next_draw_order += 1;
    }
}

/// Returns `true` if `upper` begins with a valid `X` or `Y` coordinate word (followed by a digit, `+`, `-`, `.`, or `,`).
fn starts_with_coord_axis(upper: &str) -> bool {
    let bytes = upper.as_bytes();
    bytes.len() >= 2
        && matches!(bytes[0], b'X' | b'Y')
        && (bytes[1].is_ascii_digit() || matches!(bytes[1], b'+' | b'-' | b'.' | b','))
}

/// Parse a leading 1- or 2-digit G/M code (e.g. `G04`, `G40`, `G82`) when followed by non-digit.
fn parse_leading_code(upper: &str, prefix: char) -> Option<u16> {
    let rest = upper.strip_prefix(prefix)?;
    let digits_len = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits_len == 0 || digits_len > 3 {
        return None;
    }
    rest[..digits_len].parse::<u16>().ok()
}

/// Returns `true` for header/machine bookkeeping lines (`DETECT`, `ATC`, `VER`, `TCST`,
/// `AFS`, `BLKD`, `SBK`, `SG`, and standalone `S<num>`/`F<num>`/`Z<num>`/`H<num>`/`C<num>`).
fn is_machine_bookkeeping_line(upper: &str) -> bool {
    for kw in [
        "DETECT", "ATC", "VER", "TCST", "AFS", "BLKD", "SBK", "SG", "INCH", "METRIC",
    ] {
        if starts_with_control_token(upper, kw) {
            return true;
        }
    }
    // Standalone spindle/feed/retract/hit-limit/diameter register lines (`S500`, `F100`, `Z-10`, `H1000`, `C0.5`)
    if let Some(&first) = upper.as_bytes().first()
        && matches!(first, b'S' | b'F' | b'Z' | b'H' | b'C')
        && upper.len() >= 2
        && upper[1..]
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'.' | b',' | b'+' | b'-'))
    {
        return true;
    }
    false
}

fn segment_length_nm(seg: &ContourSegment) -> i64 {
    match *seg {
        ContourSegment::Line { start, end } => {
            let dx = (end.x - start.x) as f64;
            let dy = (end.y - start.y) as f64;
            dx.hypot(dy).round() as i64
        }
        ContourSegment::Arc {
            start,
            end,
            center,
            clockwise,
            full_circle,
        } => {
            let r = ((start.x - center.x) as f64).hypot((start.y - center.y) as f64);
            if full_circle {
                return (2.0 * std::f64::consts::PI * r).round() as i64;
            }
            let a0 = ((start.y - center.y) as f64).atan2((start.x - center.x) as f64);
            let a1 = ((end.y - center.y) as f64).atan2((end.x - center.x) as f64);
            let mut sweep = if clockwise { a0 - a1 } else { a1 - a0 };
            if sweep <= 0.0 {
                sweep += 2.0 * std::f64::consts::PI;
            }
            (r * sweep).round() as i64
        }
    }
}

fn build_drill_meta(ti: &ToolInfo, kind: FeatureKind, meta: &mut MetaTable) -> MetaId {
    let fm = FeatureMeta {
        kind: Some(kind),
        aper_function: ti.aper_function,
        drill_tolerance: ti.tolerance_nm,
        ..FeatureMeta::default()
    };
    meta.insert(fm)
}

/// Compute arc center from `start`, `end`, and unsigned radius `r_nm` spanning `<= 180 deg` (XNC §3.13-3.14).
fn arc_center_from_radius(start: PointNm, end: PointNm, r_nm: i64, clockwise: bool) -> PointNm {
    let mx = ((start.x + end.x) as f64) * 0.5;
    let my = ((start.y + end.y) as f64) * 0.5;
    let dx = (end.x - start.x) as f64;
    let dy = (end.y - start.y) as f64;
    let d = dx.hypot(dy);
    if d <= 1e-6 {
        return start;
    }
    let r = (r_nm as f64).max(d * 0.5);
    let h = (r * r - (d * 0.5) * (d * 0.5)).max(0.0).sqrt();
    // Unit left normal of (start -> end): (-dy/d, dx/d)
    // For CCW <= 180 deg, center is to the LEFT of chord; for CW <= 180 deg, to the RIGHT.
    let sign = if clockwise { -1.0 } else { 1.0 };
    let cx = mx + sign * (-dy / d) * h;
    let cy = my + sign * (dx / d) * h;
    PointNm::new(cx.round() as i64, cy.round() as i64)
}
