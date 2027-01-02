//! Excellon / XNC / `.rou` drill & rout body execution (hits, slots, arcs,
//! routed circles, `G93` zero set, `M25`/`M01`/`M02` pattern replay, `M70`/`M80`/`M90`
//! axis transforms, modal routing, and code statistics).

use std::collections::HashMap;

use pcb_geom::compute_layer_bbox;
use pcb_ir::{
    AperFunction, BBoxNm, ContourSegment, DrillCodeStats, DrillLayerKind, FormatDialect,
    FormatOrigin, Layer, LayerId, LayerParseStats, LayerRole, LayerSpan, MetaTable, ParseWarning,
    PointNm, SymbolInterner, WarningCategory, WarningSeverity,
};

use crate::allegro::AllegroCompanionData;
use crate::lines::normalized_lines;
use crate::{DetectionSource, ExcellonFormat, Units};

use super::format::detect_excellon_format;
use super::header::{ToolInfo, tool_from_allegro};

mod commands;
mod emit;

pub(super) const MAX_CAPTURED_NOTES: usize = 256;

/// Modal Excellon axis transform flags (`M70` swap X↔Y, `M80` mirror X, `M90` mirror Y).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct AxisTransform {
    swap_axes: bool,
    mirror_x: bool,
    mirror_y: bool,
}

impl AxisTransform {
    #[inline]
    pub(super) fn apply_point(self, p: PointNm) -> PointNm {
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
    pub(super) fn is_odd_reflection(self) -> bool {
        self.swap_axes ^ self.mirror_x ^ self.mirror_y
    }
}

/// Modal routing interpolation mode (`G01`/`G02`/`G03`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum RoutInterp {
    #[default]
    Linear,
    ArcCw,
    ArcCcw,
}

/// Recorded operation inside an `M25`..`M01` pattern block for `M02` replay.
#[derive(Debug, Clone)]
pub(super) enum PatternOp {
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
        active_type_plated: None,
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

pub(super) struct ExcellonState {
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
    active_type_plated: Option<bool>,
    file_plated_default: bool,
    file_span: LayerSpan,
    pattern_recording: bool,
    pattern_buffer: Vec<PatternOp>,
    pattern_step_offset: PointNm,
    stats: DrillCodeStats,
}

impl ExcellonState {
    #[inline]
    pub(super) fn push_comment(&mut self, text: &str) {
        if self.stats.comments.len() < MAX_CAPTURED_NOTES && !text.is_empty() {
            self.stats.comments.push(text.to_owned());
        }
    }

    #[inline]
    pub(super) fn push_machine_note(&mut self, text: &str) {
        if self.stats.machine_notes.len() < MAX_CAPTURED_NOTES && !text.is_empty() {
            self.stats.machine_notes.push(text.to_owned());
        }
    }

    #[inline]
    pub(super) fn inc_g(&mut self, code: u16) {
        *self.stats.g_codes.entry(code).or_insert(0) += 1;
    }

    #[inline]
    pub(super) fn inc_m(&mut self, code: u16) {
        *self.stats.m_codes.entry(code).or_insert(0) += 1;
    }

    pub(super) fn warn(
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
    pub(super) fn total_x_offset(&self) -> i64 {
        self.x_offset_nm.saturating_add(self.zero_offset.x)
    }

    #[inline]
    pub(super) fn total_y_offset(&self) -> i64 {
        self.y_offset_nm.saturating_add(self.zero_offset.y)
    }

    /// Reset modal routing state on tool change (`#8`).
    pub(super) fn reset_rout_state(&mut self, meta: &mut MetaTable, layer: &mut Layer) {
        self.flush_slot(meta, layer);
        self.rout_mode = false;
        self.tool_down = false;
        self.rout_interp = RoutInterp::Linear;
        self.last_i = None;
        self.last_j = None;
        self.last_a = None;
    }

    /// Ensure an active tool exists (using implicit Allegro tool 1 if no explicit `Tnn` was seen).
    pub(super) fn ensure_active_tool(&mut self) -> Option<u32> {
        if self.current_tool.is_none() && !self.explicit_tool_select {
            self.current_tool = self.tools.keys().copied().min();
            if self.current_tool.is_some() {
                self.used_implicit_tool = true;
            }
        }
        self.current_tool
    }
}
