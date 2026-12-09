//! Excellon / XNC / `.rou` drill & rout parser plus Allegro companion integration
//! and bounding-box format auto-detection.

use std::collections::HashMap;

use pcb_geom::compute_layer_bbox;
use pcb_ir::coords::{inch_to_nm, mm_to_nm};
use pcb_ir::{
    AperFunction, BBoxNm, ContourSegment, DrillLayerKind, FeatureKind, FeatureMeta, FormatOrigin,
    Layer, LayerId, LayerRole, LayerSpan, MetaId, MetaTable, ParseWarning, PointNm, Polarity,
    Primitive, PrimitiveKind, SymbolInterner, WarningCategory, WarningSeverity,
};

use crate::allegro::{AllegroCompanionData, AllegroToolRecord};
use crate::gbrjob::parse_file_function_str;
use crate::gerber::parse_aper_function;
use crate::{DetectionSource, ExcellonFormat, FormatSource, Units, ZeroSuppression};

#[derive(Debug, Clone)]
struct ToolInfo {
    diameter_nm: i64,
    plated: Option<bool>,
    tolerance_nm: Option<(i64, i64)>,
    aper_function: Option<AperFunction>,
}

/// Detect the best [`ExcellonFormat`] for `bytes` using priority:
/// 1. Explicit header / XNC directives (`METRIC,TZ`, `;FILE_FORMAT=`, explicit decimal coordinates)
/// 2. Companion `nc_param.txt`
/// 3. Bounding-box scoring against loaded Gerber `reference_bbox` (if available)
/// 4. Sensible default (`Metric 3:3 LZ` or `Inch 2:4 LZ`)
pub fn detect_excellon_format(
    bytes: &[u8],
    companion: Option<&AllegroCompanionData>,
    reference_bbox: Option<BBoxNm>,
) -> (ExcellonFormat, DetectionSource) {
    let (fmt, src, _) = detect_excellon_format_detailed(
        bytes,
        companion,
        reference_bbox,
        reference_bbox.is_some(),
        None,
    );
    let det = match src {
        FormatSource::FileHeader => DetectionSource::XncAttribute,
        FormatSource::AllegroNcParam => DetectionSource::AllegroNcParam,
        FormatSource::AutoBBox => DetectionSource::AutoBBox,
        _ => DetectionSource::Filename,
    };
    (fmt, det)
}

/// Detailed variant of [`detect_excellon_format`] returning [`FormatSource`] and a human-readable
/// provenance string explaining which header directives, companion file, or heuristic matched.
pub fn detect_excellon_format_detailed(
    bytes: &[u8],
    companion: Option<&AllegroCompanionData>,
    reference_bbox: Option<BBoxNm>,
    has_gerber_reference: bool,
    fallback_units: Option<Units>,
) -> (ExcellonFormat, FormatSource, String) {
    let text = String::from_utf8_lossy(bytes);
    let mut explicit_units: Option<Units> = None;
    let mut explicit_unit_tok: Option<String> = None;
    let mut explicit_zs: Option<ZeroSuppression> = None;
    let mut explicit_digits: Option<(u8, u8)> = None;
    let mut saw_file_format_comment = false;
    let mut has_decimal_coords = false;

    for raw_line in text.lines() {
        let line = raw_line.trim();
        let upper = line.to_ascii_uppercase();
        if upper.starts_with("METRIC") {
            explicit_units = Some(Units::Millimeters);
            explicit_unit_tok = Some(line.to_owned());
            parse_unit_line_flags(&upper, &mut explicit_zs, &mut explicit_digits);
        } else if upper.starts_with("INCH") {
            explicit_units = Some(Units::Inches);
            explicit_unit_tok = Some(line.to_owned());
            parse_unit_line_flags(&upper, &mut explicit_zs, &mut explicit_digits);
        } else if upper == "M71" {
            explicit_units = Some(Units::Millimeters);
            explicit_unit_tok = Some("M71".into());
        } else if upper == "M72" {
            explicit_units = Some(Units::Inches);
            explicit_unit_tok = Some("M72".into());
        } else if let Some(rest) = upper.strip_prefix(";FILE_FORMAT=")
            && let Some((i, d)) = rest.trim().split_once(':')
            && let (Ok(iv), Ok(dv)) = (i.parse::<u8>(), d.parse::<u8>())
            && iv <= 12
            && dv <= 12
        {
            explicit_digits = Some((iv, dv));
            saw_file_format_comment = true;
        } else if !line.starts_with(';')
            && !line.starts_with('T')
            && (line.contains('X') || line.contains('Y'))
            && line.contains('.')
        {
            has_decimal_coords = true;
        }
    }

    // Priority 1: Explicit header format (or XNC decimal coordinates)
    if has_decimal_coords {
        let units = explicit_units.unwrap_or(Units::Millimeters);
        let fmt = ExcellonFormat {
            units,
            integer_digits: 3,
            decimal_digits: 3,
            zero_suppression: ZeroSuppression::None,
        };
        let unit_note = explicit_unit_tok
            .as_deref()
            .map(|t| format!("{t}, "))
            .unwrap_or_default();
        return (
            fmt,
            FormatSource::FileHeader,
            format!("File header ({unit_note}explicit decimal coordinates)"),
        );
    }

    if let (Some(u), Some((i, d)), Some(zs)) = (explicit_units, explicit_digits, explicit_zs) {
        let fmt = ExcellonFormat {
            units: u,
            integer_digits: i,
            decimal_digits: d,
            zero_suppression: zs,
        };
        let mut parts = Vec::new();
        if let Some(tok) = explicit_unit_tok {
            parts.push(tok);
        }
        if saw_file_format_comment {
            parts.push(format!(";FILE_FORMAT={i}:{d}"));
        }
        let detail = if parts.is_empty() {
            format!("File header ({})", fmt.short_label())
        } else {
            format!("File header ({})", parts.join(", "))
        };
        return (fmt, FormatSource::FileHeader, detail);
    }

    // Priority 2: Companion nc_param.txt
    if let Some(comp) = companion
        && let Some(nc) = &comp.nc_param
        && let Some(mut fmt) = nc.to_excellon_format()
    {
        let mut note = format!("Allegro nc_param.txt ({})", fmt.short_label());
        if let Some(u) = explicit_units
            && u != fmt.units
        {
            fmt.units = u;
            if let Some(tok) = explicit_unit_tok {
                note = format!("Allegro nc_param.txt + file header unit ({tok})");
            }
        }
        return (fmt, FormatSource::AllegroNcParam, note);
    }

    // Inspect sample coordinates once to detect unmistakable Trailing Zero Suppression
    // (coordinates that start with leading '0's AND have varying digit lengths, e.g. `001435` vs `00115748`).
    let sample_coords = extract_sample_raw_coords(&text, 64);
    let mut inferred_tz = false;
    let mut max_coord_digits: usize = 0;
    if explicit_zs.is_none() && !sample_coords.is_empty() {
        let mut min_len = usize::MAX;
        let mut has_leading_zero = false;
        for &(xs, ys) in &sample_coords {
            for s in [xs, ys] {
                let d = s.trim_start_matches(['+', '-']);
                if !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()) {
                    min_len = min_len.min(d.len());
                    max_coord_digits = max_coord_digits.max(d.len());
                    if d.len() >= 2 && d.starts_with('0') {
                        has_leading_zero = true;
                    }
                }
            }
        }
        if has_leading_zero && min_len < max_coord_digits {
            inferred_tz = true;
        }
    }

    // Priority 3: BBox scoring against Gerber copper/outline extents
    if let Some(ref_bb) = reference_bbox {
        let unit_candidates: &[Units] = match explicit_units {
            Some(u) => &[u],
            None => &[Units::Millimeters, Units::Inches],
        };
        let all_digit_candidates: &[(u8, u8)] = &[
            (3, 3),
            (3, 5),
            (2, 4),
            (2, 5),
            (2, 3),
            (3, 4),
            (3, 2),
            (4, 2),
        ];
        let digit_candidates: Vec<(u8, u8)> = match explicit_digits {
            Some(d) => vec![d],
            None => {
                // Under Trailing or None zero suppression, a format with fewer total digits than
                // an observed raw coordinate (e.g. 6-digit `3:3` vs 8-digit `00115748`) is invalid.
                let min_total = max_coord_digits as u8;
                let feasible: Vec<(u8, u8)> = all_digit_candidates
                    .iter()
                    .copied()
                    .filter(|&(i, d)| !inferred_tz || (i + d) >= min_total)
                    .collect();
                if feasible.is_empty() {
                    all_digit_candidates.to_vec()
                } else {
                    feasible
                }
            }
        };
        let zs_candidates: &[ZeroSuppression] = match explicit_zs {
            Some(z) => &[z],
            None if inferred_tz => &[ZeroSuppression::Trailing],
            None => &[
                ZeroSuppression::Leading,
                ZeroSuppression::Trailing,
                ZeroSuppression::None,
            ],
        };

        // Scan explicit `TnnC<dia>` tool diameters for unit plausibility (e.g. `C.01` = 10 mil -> Inches, never 0.01 mm)
        let mut tool_dias: Vec<f64> = Vec::new();
        for raw_line in text.lines() {
            let u = raw_line.trim().to_ascii_uppercase();
            if u.starts_with('T')
                && let Some((_, Some(d))) = parse_tool_line(&u)
                && d > 0.0
            {
                tool_dias.push(d);
            }
        }

        if !sample_coords.is_empty() {
            let mut best: Option<(f64, ExcellonFormat)> = None;
            for &units in unit_candidates {
                let unit_penalty = if explicit_units.is_none() && !tool_dias.is_empty() {
                    let min_d = tool_dias.iter().copied().fold(f64::INFINITY, f64::min);
                    let max_d = tool_dias.iter().copied().fold(0.0_f64, f64::max);
                    match units {
                        // Nobody drills < 0.08 mm (80 um) mechanical PCB holes in mm,
                        // whereas 0.010..0.060 in (10..60 mil) is standard imperial.
                        Units::Millimeters if min_d < 0.08 => 1e11,
                        // Nobody drills > 1.5 in (38 mm) PCB holes in inches,
                        // whereas 2.0..6.0 mm mounting holes are standard metric.
                        Units::Inches if max_d > 1.5 => 1e11,
                        _ => 0.0,
                    }
                } else {
                    0.0
                };
                for &(int_d, dec_d) in &digit_candidates {
                    for &zs in zs_candidates {
                        let digit_overflow_penalty = if explicit_digits.is_none()
                            && zs != ZeroSuppression::Leading
                            && (int_d + dec_d) < max_coord_digits as u8
                        {
                            1e13
                        } else {
                            0.0
                        };
                        let fmt = ExcellonFormat {
                            units,
                            integer_digits: int_d,
                            decimal_digits: dec_d,
                            zero_suppression: zs,
                        };
                        let score = unit_penalty
                            + digit_overflow_penalty
                            + score_format_against_bbox(&sample_coords, fmt, ref_bb);
                        if best.is_none_or(|(bs, _)| score < bs) {
                            best = Some((score, fmt));
                        }
                    }
                }
            }
            if let Some((_, fmt)) = best {
                return (
                    fmt,
                    FormatSource::AutoBBox,
                    format!(
                        "No format header in file — auto-matched coordinate scale ({}) against Gerber board size",
                        fmt.short_label()
                    ),
                );
            }
        }
    }

    // Priority 4: Default (or PendingAutoBBox during staging when Gerbers are present)
    let units = explicit_units
        .or(fallback_units)
        .unwrap_or(Units::Millimeters);
    let (int_d, dec_d) = explicit_digits.unwrap_or(if max_coord_digits >= 8 {
        (3, 5)
    } else {
        match units {
            Units::Millimeters => (3, 3),
            Units::Inches => (2, 4),
        }
    });
    let zs = explicit_zs.unwrap_or(if inferred_tz {
        ZeroSuppression::Trailing
    } else {
        ZeroSuppression::Leading
    });
    let fmt = ExcellonFormat {
        units,
        integer_digits: int_d,
        decimal_digits: dec_d,
        zero_suppression: zs,
    };
    let partial_hint = explicit_unit_tok
        .as_deref()
        .map(|t| format!("partial header '{t}', missing digits/zero suppression; "))
        .unwrap_or_default();
    if has_gerber_reference && reference_bbox.is_none() {
        (
            fmt,
            FormatSource::PendingAutoBBox,
            format!(
                "No format header in file — will auto-match coordinate scale against Gerber board size on import ({partial_hint}preview: {})",
                fmt.short_label()
            ),
        )
    } else {
        (
            fmt,
            FormatSource::DefaultFallback,
            format!(
                "No format header or companion file — using parser default ({partial_hint}{})",
                fmt.short_label()
            ),
        )
    }
}

fn parse_unit_line_flags(
    upper: &str,
    zs: &mut Option<ZeroSuppression>,
    digits: &mut Option<(u8, u8)>,
) {
    for part in upper.split(',').skip(1) {
        let p = part.trim();
        match p {
            // Excellon spec (opposite of Gerber %FS):
            // `TZ` = Trailing Zeros included (= Leading zeros suppressed)
            // `LZ` = Leading Zeros included (= Trailing zeros suppressed)
            "TZ" => *zs = Some(ZeroSuppression::Leading),
            "LZ" => *zs = Some(ZeroSuppression::Trailing),
            _ if p.contains('.') && p.bytes().all(|b| b == b'0' || b == b'.') => {
                if let Some((i, d)) = p.split_once('.')
                    && i.len() <= 12
                    && d.len() <= 12
                {
                    *digits = Some((i.len() as u8, d.len() as u8));
                }
            }
            _ => {}
        }
    }
}

fn extract_sample_raw_coords(text: &str, limit: usize) -> Vec<(&str, &str)> {
    let mut out = Vec::new();
    let mut in_header = false;
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line == "M48" {
            in_header = true;
            continue;
        }
        if line == "%" || line == "M95" {
            in_header = false;
            continue;
        }
        if in_header || line.is_empty() || line.starts_with(';') {
            continue;
        }
        if let (Some(xs), Some(ys)) = (extract_word(line, 'X'), extract_word(line, 'Y')) {
            out.push((xs, ys));
            if out.len() >= limit {
                break;
            }
        }
    }
    out
}

fn score_format_against_bbox(samples: &[(&str, &str)], fmt: ExcellonFormat, ref_bb: BBoxNm) -> f64 {
    let mut inside = 0usize;
    let mut dist_sum = 0.0_f64;
    let margin = (ref_bb.width().max(ref_bb.height()) as f64) * 0.05 + 1_000_000.0;
    let min_x = ref_bb.min.x as f64 - margin;
    let max_x = ref_bb.max.x as f64 + margin;
    let min_y = ref_bb.min.y as f64 - margin;
    let max_y = ref_bb.max.y as f64 + margin;

    let mut d_min_x = f64::INFINITY;
    let mut d_max_x = f64::NEG_INFINITY;
    let mut d_min_y = f64::INFINITY;
    let mut d_max_y = f64::NEG_INFINITY;

    for &(xs, ys) in samples {
        let x = parse_excellon_coord(xs, fmt) as f64;
        let y = parse_excellon_coord(ys, fmt) as f64;
        d_min_x = d_min_x.min(x);
        d_max_x = d_max_x.max(x);
        d_min_y = d_min_y.min(y);
        d_max_y = d_max_y.max(y);
        if x >= min_x && x <= max_x && y >= min_y && y <= max_y {
            inside += 1;
        } else {
            let dx = if x < min_x {
                min_x - x
            } else if x > max_x {
                x - max_x
            } else {
                0.0
            };
            let dy = if y < min_y {
                min_y - y
            } else if y > max_y {
                y - max_y
            } else {
                0.0
            };
            dist_sum += dx.hypot(dy);
        }
    }

    let miss_ratio = 1.0 - (inside as f64) / (samples.len().max(1) as f64);
    // Span-fill & oversize penalties:
    // - A valid drill format should never blow up the drill extents to be much larger than the PCB
    //   (prevents 10x/100x wrong scales from accidentally overlapping an origin-shifted board).
    // - Among formats that fit within the board span, prefer the one that best fills `ref_bb`
    //   rather than shrinking all hits into a tiny 10x/100x corner.
    let ref_w = (ref_bb.width() as f64).max(1.0);
    let ref_h = (ref_bb.height() as f64).max(1.0);
    let d_w = (d_max_x - d_min_x).max(0.0);
    let d_h = (d_max_y - d_min_y).max(0.0);
    let oversize_penalty = if d_w > ref_w * 1.25 || d_h > ref_h * 1.25 {
        1e13 + (d_w - ref_w).max(0.0) + (d_h - ref_h).max(0.0)
    } else {
        0.0
    };
    let fill_penalty = ((ref_w - d_w).max(0.0) / ref_w + (ref_h - d_h).max(0.0) / ref_h) * 1e6;

    miss_ratio * 1e12 + oversize_penalty + dist_sum + fill_penalty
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
    let mut layer = Layer::new(layer_id, name, source_filename.clone(), role);
    let (mut fmt, det_src) = match format_override {
        Some(f) => (f, DetectionSource::UserOverride),
        None => detect_excellon_format(bytes, companion, reference_bbox),
    };
    let origin = match det_src {
        DetectionSource::UserOverride => FormatOrigin::UserOverride,
        DetectionSource::AllegroNcParam => FormatOrigin::CompanionParam,
        DetectionSource::XncAttribute => FormatOrigin::FileHeader,
        _ => FormatOrigin::AutoBBox,
    };

    if matches!(
        det_src,
        DetectionSource::AutoBBox | DetectionSource::Filename
    ) {
        warnings.push(ParseWarning {
            file: source_filename.clone(),
            line: None,
            severity: WarningSeverity::Info,
            category: WarningCategory::InferredFormat,
            message: format!(
                "Inferred Excellon format: {:?} {}:{} {:?}",
                fmt.units, fmt.integer_digits, fmt.decimal_digits, fmt.zero_suppression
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
    // Seed supplemental Allegro tools (overridden by in-file tool definitions if present)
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

    let text = String::from_utf8_lossy(bytes);
    let mut in_header = false;
    let mut incremental = companion
        .and_then(|c| c.nc_param.as_ref())
        .is_some_and(|p| p.incremental);
    let mut current_tool: Option<u32> = None;
    let mut explicit_tool_select = false;
    let mut used_implicit_tool = false;
    let mut current_pt = PointNm::ZERO;
    let mut rout_mode = false;
    let mut tool_down = false;
    let mut current_slot_path: Vec<ContourSegment> = Vec::new();
    let mut next_draw_order: u32 = 0;

    // Active XNC `; #@!` attributes
    let mut active_ta_aper_fn: Option<AperFunction> = None;
    let mut active_ta_tol: Option<(i64, i64)> = None;
    let mut file_plated_default = match role {
        LayerRole::Drill { plated, .. } => plated,
        _ => true,
    };
    let mut file_span = match role {
        LayerRole::Drill { span, .. } => span,
        _ => LayerSpan::ThroughHole,
    };

    for (line_idx, raw_line) in text.lines().enumerate() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }

        // Comments: XNC `; #@!`, Allegro `;Tnn Holesize ...`, `;TYPE=...`
        if let Some(after_semi) = line.strip_prefix(';') {
            let trimmed = after_semi.trim_start();
            if let Some(xnc) = trimmed.strip_prefix("#@!") {
                let attr = xnc.trim();
                if let Some(val) = attr.strip_prefix("TF.FileFunction,") {
                    if let Some(r) = parse_file_function_str(val) {
                        if let LayerRole::Drill { plated, span, .. } = r {
                            file_plated_default = plated;
                            file_span = span;
                        }
                        if layer.role == LayerRole::Unknown {
                            layer.role = r;
                        }
                    }
                } else if let Some(val) = attr.strip_prefix("TA.AperFunction,") {
                    active_ta_aper_fn = Some(parse_aper_function(val, interner));
                } else if let Some(val) = attr.strip_prefix("TA.DrillTolerance,") {
                    if let Some((p, m)) = val.split_once(',')
                        && let (Ok(pv), Ok(mv)) = (p.trim().parse::<f64>(), m.trim().parse::<f64>())
                    {
                        active_ta_tol = Some((to_nm(pv, fmt.units), to_nm(mv, fmt.units)));
                    }
                } else if attr.starts_with("TD") {
                    active_ta_aper_fn = None;
                    active_ta_tol = None;
                }
            } else {
                parse_allegro_excellon_comment(
                    trimmed,
                    fmt.units,
                    &mut tools,
                    &mut file_plated_default,
                );
            }
            continue;
        }

        let upper = line.to_ascii_uppercase();

        if upper == "M48" {
            in_header = true;
            continue;
        }
        if upper == "%" || upper == "M95" {
            in_header = false;
            continue;
        }
        if upper == "M30" {
            flush_slot(
                &mut current_slot_path,
                current_tool,
                &tools,
                file_plated_default,
                file_span,
                &mut next_draw_order,
                meta,
                &mut layer,
            );
            break;
        }
        if upper == "M00" {
            flush_slot(
                &mut current_slot_path,
                current_tool,
                &tools,
                file_plated_default,
                file_span,
                &mut next_draw_order,
                meta,
                &mut layer,
            );
            // In Allegro `TOOL-SELECT NO` drill files, `M00` signals a manual tool change
            // advancing sequentially through the header's `; Holesize N.` tool table.
            if !explicit_tool_select {
                let next_tool = match current_tool {
                    Some(cur) => tools.keys().copied().filter(|&k| k > cur).min(),
                    None => tools.keys().copied().min(),
                };
                if next_tool.is_some() {
                    used_implicit_tool = true;
                }
                current_tool = next_tool;
            }
            continue;
        }
        if upper.starts_with("FMAT") {
            continue;
        }
        if upper.starts_with("METRIC") {
            if format_override.is_none() {
                fmt.units = Units::Millimeters;
                let mut zs = None;
                let mut digs = None;
                parse_unit_line_flags(&upper, &mut zs, &mut digs);
                if let Some(z) = zs {
                    fmt.zero_suppression = z;
                }
                if let Some((i, d)) = digs {
                    fmt.integer_digits = i;
                    fmt.decimal_digits = d;
                }
            }
            continue;
        }
        if upper.starts_with("INCH") {
            if format_override.is_none() {
                fmt.units = Units::Inches;
                let mut zs = None;
                let mut digs = None;
                parse_unit_line_flags(&upper, &mut zs, &mut digs);
                if let Some(z) = zs {
                    fmt.zero_suppression = z;
                }
                if let Some((i, d)) = digs {
                    fmt.integer_digits = i;
                    fmt.decimal_digits = d;
                }
            }
            continue;
        }
        if upper == "M71" {
            if format_override.is_none() {
                fmt.units = Units::Millimeters;
            }
            continue;
        }
        if upper == "M72" {
            if format_override.is_none() {
                fmt.units = Units::Inches;
            }
            continue;
        }
        if upper == "G90" {
            incremental = false;
            continue;
        }
        if upper == "G91" {
            incremental = true;
            continue;
        }
        if upper == "G05" {
            rout_mode = false;
            continue;
        }
        if upper == "G40" || upper == "G41" || upper == "G42" {
            continue;
        }
        if upper.starts_with('F') && upper[1..].bytes().all(|b| b.is_ascii_digit() || b == b'.') {
            // Feedrate command
            continue;
        }
        if upper == "M15" {
            tool_down = true;
            continue;
        }
        if upper == "M16" || upper == "M17" {
            tool_down = false;
            flush_slot(
                &mut current_slot_path,
                current_tool,
                &tools,
                file_plated_default,
                file_span,
                &mut next_draw_order,
                meta,
                &mut layer,
            );
            continue;
        }

        // Tool definition or selection: `T01C0.25`, `T1C.8`, `T03C1.`, `T01`, `T0`
        if upper.starts_with('T') {
            if let Some((tnum, dia_opt)) = parse_tool_line(&upper) {
                if let Some(dia) = dia_opt {
                    let dia_nm = to_nm(dia, fmt.units);
                    let entry = tools.entry(tnum).or_insert(ToolInfo {
                        diameter_nm: dia_nm,
                        plated: None,
                        tolerance_nm: None,
                        aper_function: None,
                    });
                    entry.diameter_nm = dia_nm;
                    if let Some(af) = active_ta_aper_fn {
                        entry.aper_function = Some(af);
                        if entry.plated.is_none() {
                            match af {
                                AperFunction::MechanicalDrill => {
                                    entry.plated = Some(false);
                                }
                                AperFunction::ViaDrill | AperFunction::ComponentDrill => {
                                    entry.plated = Some(true);
                                }
                                _ => {}
                            }
                        }
                    }
                    if active_ta_tol.is_some() {
                        entry.tolerance_nm = active_ta_tol;
                    }
                    // If outside header, a tool definition also selects the tool
                    if !in_header {
                        explicit_tool_select = true;
                        current_tool = if tnum == 0 { None } else { Some(tnum) };
                    }
                } else {
                    // Tool selection (`T0` / `T00` unloads tool).
                    // Also handle 4-digit CNC tool+offset codes like `T0301` -> tool `03`
                    // when `301` is undefined but `3` is defined.
                    flush_slot(
                        &mut current_slot_path,
                        current_tool,
                        &tools,
                        file_plated_default,
                        file_span,
                        &mut next_draw_order,
                        meta,
                        &mut layer,
                    );
                    explicit_tool_select = true;
                    let resolved_tnum = if tnum >= 100
                        && !tools.contains_key(&tnum)
                        && tools.contains_key(&(tnum / 100))
                    {
                        tnum / 100
                    } else {
                        tnum
                    };
                    if resolved_tnum != 0 && !tools.contains_key(&resolved_tnum) {
                        // Keep hits visible (and surface PF016) instead of silently dropping
                        // all holes when a legacy drill file omits `C<dia>` (e.g. `T1F095S3`).
                        tools.insert(
                            resolved_tnum,
                            ToolInfo {
                                diameter_nm: 0,
                                plated: None,
                                tolerance_nm: None,
                                aper_function: active_ta_aper_fn,
                            },
                        );
                    }
                    current_tool = if resolved_tnum == 0 {
                        None
                    } else {
                        Some(resolved_tnum)
                    };
                }
            }
            continue;
        }

        if in_header {
            continue;
        }

        // G85 linear slot: `X#Y#G85X#Y#`
        if let Some(g85_pos) = upper.find("G85") {
            if current_tool.is_none() && !explicit_tool_select {
                current_tool = tools.keys().copied().min();
                if current_tool.is_some() {
                    used_implicit_tool = true;
                }
            }
            let left = &upper[..g85_pos];
            let right = &upper[g85_pos + 3..];
            let start =
                apply_coord_words(left, current_pt, fmt, incremental, x_offset_nm, y_offset_nm);
            let end = apply_coord_words(right, start, fmt, incremental, x_offset_nm, y_offset_nm);
            current_pt = end;
            if let Some(tnum) = current_tool
                && let Some(ti) = tools.get(&tnum)
            {
                let meta_id = build_drill_meta(ti, FeatureKind::Slot, meta);
                layer.primitives.push(Primitive {
                    polarity: Polarity::Dark,
                    draw_order: next_draw_order,
                    meta_id,
                    kind: PrimitiveKind::DrillSlot {
                        path: vec![ContourSegment::Line { start, end }],
                        width_nm: ti.diameter_nm,
                        plated: ti.plated.unwrap_or(file_plated_default),
                        span: file_span,
                        tool_number: Some(tnum),
                    },
                });
                next_draw_order += 1;
            }
            continue;
        }

        // Routing rapid move `G00X#Y#`
        if let Some(rest) = upper.strip_prefix("G00") {
            rout_mode = true;
            flush_slot(
                &mut current_slot_path,
                current_tool,
                &tools,
                file_plated_default,
                file_span,
                &mut next_draw_order,
                meta,
                &mut layer,
            );
            current_pt =
                apply_coord_words(rest, current_pt, fmt, incremental, x_offset_nm, y_offset_nm);
            continue;
        }

        // Linear rout `G01X#Y#`
        if let Some(rest) = upper.strip_prefix("G01") {
            let next_pt =
                apply_coord_words(rest, current_pt, fmt, incremental, x_offset_nm, y_offset_nm);
            if tool_down && next_pt != current_pt {
                current_slot_path.push(ContourSegment::Line {
                    start: current_pt,
                    end: next_pt,
                });
            }
            current_pt = next_pt;
            continue;
        }

        // Circular rout `G02` (CW) / `G03` (CCW) with `A#` radius (<= 180 deg) or `I#J#`
        if upper.starts_with("G02") || upper.starts_with("G03") {
            let clockwise = upper.starts_with("G02");
            let rest = &upper[3..];
            let next_pt =
                apply_coord_words(rest, current_pt, fmt, incremental, x_offset_nm, y_offset_nm);
            if tool_down {
                let center = if let Some(a_str) = extract_word(rest, 'A') {
                    let r_nm = parse_excellon_dim(a_str, fmt).abs();
                    arc_center_from_radius(current_pt, next_pt, r_nm, clockwise)
                } else {
                    let i_nm = extract_word(rest, 'I').map_or(0, |s| parse_excellon_coord(s, fmt));
                    let j_nm = extract_word(rest, 'J').map_or(0, |s| parse_excellon_coord(s, fmt));
                    PointNm::new(current_pt.x + i_nm, current_pt.y + j_nm)
                };
                current_slot_path.push(ContourSegment::Arc {
                    start: current_pt,
                    end: next_pt,
                    center,
                    clockwise,
                    full_circle: current_pt == next_pt,
                });
            }
            current_pt = next_pt;
            continue;
        }

        // Excellon Repeat Hole command `R<count>[X<dx>][Y<dy>]`:
        // steps incrementally by (dx, dy) `count` times from `current_pt`.
        if upper.starts_with('R') && upper.as_bytes().get(1).is_some_and(u8::is_ascii_digit) {
            if let Some(count_str) = extract_word(&upper, 'R')
                && let Ok(raw_count) = count_str.parse::<usize>()
            {
                const MAX_REPEAT_HITS: usize = 100_000;
                let count = if raw_count > MAX_REPEAT_HITS {
                    warnings.push(ParseWarning {
                        file: source_filename.clone(),
                        line: Some((line_idx + 1) as u32),
                        severity: WarningSeverity::Warning,
                        category: WarningCategory::Syntax,
                        message: format!(
                            "Repeat drill count R{raw_count} exceeds safety limit ({MAX_REPEAT_HITS}); truncating"
                        ),
                        location_nm: None,
                    });
                    MAX_REPEAT_HITS
                } else {
                    raw_count
                };
                let dx = extract_word(&upper, 'X').map_or(0, |s| parse_excellon_coord(s, fmt));
                let dy = extract_word(&upper, 'Y').map_or(0, |s| parse_excellon_coord(s, fmt));
                if !rout_mode {
                    if current_tool.is_none() && !explicit_tool_select {
                        current_tool = tools.keys().copied().min();
                        if current_tool.is_some() {
                            used_implicit_tool = true;
                        }
                    }
                    if let Some(tnum) = current_tool
                        && let Some(ti) = tools.get(&tnum)
                    {
                        let meta_id = build_drill_meta(ti, FeatureKind::Drill, meta);
                        let is_backdrill = matches!(file_span, LayerSpan::Backdrill { .. })
                            || ti.aper_function == Some(AperFunction::Backdrill);
                        for _ in 0..count {
                            current_pt = PointNm::new(
                                current_pt.x.saturating_add(dx),
                                current_pt.y.saturating_add(dy),
                            );
                            layer.primitives.push(Primitive {
                                polarity: Polarity::Dark,
                                draw_order: next_draw_order,
                                meta_id,
                                kind: PrimitiveKind::DrillHit {
                                    center: current_pt,
                                    finished_diameter_nm: ti.diameter_nm,
                                    plated: ti.plated.unwrap_or(file_plated_default),
                                    span: file_span,
                                    is_backdrill,
                                    tool_number: Some(tnum),
                                },
                            });
                            next_draw_order += 1;
                        }
                    }
                }
            }
            continue;
        }

        // Coordinate hit line `X#Y#` (or modal `X#` / `Y#`)
        if upper.contains('X') || upper.contains('Y') {
            let next_pt = apply_coord_words(
                &upper,
                current_pt,
                fmt,
                incremental,
                x_offset_nm,
                y_offset_nm,
            );
            if rout_mode && tool_down {
                if next_pt != current_pt {
                    current_slot_path.push(ContourSegment::Line {
                        start: current_pt,
                        end: next_pt,
                    });
                }
            } else if !rout_mode {
                if current_tool.is_none() && !explicit_tool_select {
                    current_tool = tools.keys().copied().min();
                    if current_tool.is_some() {
                        used_implicit_tool = true;
                    }
                }
                if let Some(tnum) = current_tool {
                    if let std::collections::hash_map::Entry::Vacant(e) = tools.entry(tnum) {
                        e.insert(ToolInfo {
                            diameter_nm: 500_000, // 0.50 mm fallback when no tool table exists
                            plated: None,
                            tolerance_nm: None,
                            aper_function: None,
                        });
                        warnings.push(ParseWarning {
                            file: source_filename.clone(),
                            line: Some((line_idx + 1) as u32),
                            severity: WarningSeverity::Warning,
                            category: WarningCategory::Syntax,
                            message: format!(
                                "Drill tool T{tnum} has no defined diameter in file or companion report; using 0.50 mm fallback"
                            ),
                            location_nm: None,
                        });
                    }
                    if let Some(ti) = tools.get(&tnum) {
                        let meta_id = build_drill_meta(ti, FeatureKind::Drill, meta);
                        let is_backdrill = matches!(file_span, LayerSpan::Backdrill { .. })
                            || ti.aper_function == Some(AperFunction::Backdrill);
                        layer.primitives.push(Primitive {
                            polarity: Polarity::Dark,
                            draw_order: next_draw_order,
                            meta_id,
                            kind: PrimitiveKind::DrillHit {
                                center: next_pt,
                                finished_diameter_nm: ti.diameter_nm,
                                plated: ti.plated.unwrap_or(file_plated_default),
                                span: file_span,
                                is_backdrill,
                                tool_number: Some(tnum),
                            },
                        });
                        next_draw_order += 1;
                    }
                }
            }
            current_pt = next_pt;
        }
    }

    flush_slot(
        &mut current_slot_path,
        current_tool,
        &tools,
        file_plated_default,
        file_span,
        &mut next_draw_order,
        meta,
        &mut layer,
    );

    if used_implicit_tool && !layer.primitives.is_empty() {
        warnings.push(ParseWarning {
            file: source_filename,
            line: None,
            severity: WarningSeverity::Warning,
            category: WarningCategory::ImplicitDrillTools,
            message: "Drill file relies on comment-only tool definitions and implicit/M00 tool stepping (no explicit Tnn tool calls); re-export with Auto Tool Select (TOOL-SELECT YES) for reliable fab intake.".into(),
            location_nm: None,
        });
    }

    layer.bbox = compute_layer_bbox(&layer);
    layer.source_format = Some((fmt, origin));
    layer
}

#[allow(clippy::too_many_arguments)]
fn flush_slot(
    path: &mut Vec<ContourSegment>,
    current_tool: Option<u32>,
    tools: &HashMap<u32, ToolInfo>,
    default_plated: bool,
    span: LayerSpan,
    next_draw_order: &mut u32,
    meta: &mut MetaTable,
    layer: &mut Layer,
) {
    if path.is_empty() {
        return;
    }
    let segs = std::mem::take(path);
    let (width_nm, plated, meta_id) = match current_tool.and_then(|t| tools.get(&t)) {
        Some(ti) => (
            ti.diameter_nm,
            ti.plated.unwrap_or(default_plated),
            build_drill_meta(ti, FeatureKind::Slot, meta),
        ),
        None => (0, default_plated, MetaId::NONE),
    };
    layer.primitives.push(Primitive {
        polarity: Polarity::Dark,
        draw_order: *next_draw_order,
        meta_id,
        kind: PrimitiveKind::DrillSlot {
            path: segs,
            width_nm,
            plated,
            span,
            tool_number: current_tool,
        },
    });
    *next_draw_order += 1;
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

fn tool_from_allegro(rec: &AllegroToolRecord) -> ToolInfo {
    let tol = match (rec.tol_plus_nm, rec.tol_minus_nm) {
        (Some(p), Some(m)) => Some((p, m)),
        _ => None,
    };
    ToolInfo {
        diameter_nm: rec.diameter_nm,
        plated: rec.plated,
        tolerance_nm: tol,
        aper_function: None,
    }
}

fn parse_allegro_excellon_comment(
    comment: &str,
    default_units: Units,
    tools: &mut HashMap<u32, ToolInfo>,
    file_plated_default: &mut bool,
) {
    let upper = comment.to_ascii_uppercase();
    if upper.starts_with("TYPE=NON_PLATED") || upper.starts_with("TYPE=NPTH") {
        *file_plated_default = false;
        return;
    }
    if upper.starts_with("TYPE=PLATED") || upper.starts_with("TYPE=PTH") {
        *file_plated_default = true;
        return;
    }

    // Allegro:
    //   `T01 Holesize 1. = 0.250000 Tolerance = +0.000000/-0.000000 PLATED MM Quantity = 1860`
    //   or (`TOOL-SELECT NO` without `Tnn` prefix):
    //   `Holesize 1. = 0.254000 Tolerance = +0.000000/-0.000000 PLATED MM Quantity = 696`
    if let Some(hs_pos) = upper.find("HOLESIZE") {
        let tnum = if upper.starts_with('T') {
            upper
                .split_whitespace()
                .next()
                .and_then(|t_tok| t_tok.strip_prefix('T'))
                .and_then(|n| n.parse::<u32>().ok())
        } else if upper.starts_with("HOLESIZE") {
            upper[hs_pos + "HOLESIZE".len()..]
                .split_whitespace()
                .next()
                .and_then(|n| n.trim_end_matches('.').parse::<u32>().ok())
        } else {
            None
        };
        let Some(tnum) = tnum else { return };

        let is_mils = upper.contains(" MILS") || upper.contains(" MIL ") || upper.ends_with(" MIL");
        let units = if upper.contains(" MM ") || upper.ends_with(" MM") {
            Units::Millimeters
        } else if upper.contains(" INCH") || is_mils {
            Units::Inches
        } else {
            default_units
        };
        let comment_val_to_nm = |val: f64| -> i64 {
            if is_mils {
                to_nm(val * 0.001, Units::Inches)
            } else {
                to_nm(val, units)
            }
        };
        let mut parsed_dia_nm: Option<i64> = None;
        if let Some(eq_rel) = upper[hs_pos..].find('=') {
            let after_eq = upper[hs_pos + eq_rel + 1..].trim_start();
            let dia_tok = after_eq.split_whitespace().next().unwrap_or("");
            if let Ok(dia_val) = dia_tok.parse::<f64>()
                && dia_val > 0.0
            {
                parsed_dia_nm = Some(comment_val_to_nm(dia_val));
            }
        }
        let plated = if upper.contains("NON_PLATED") || upper.contains("NON-PLATED") {
            Some(false)
        } else if upper.contains("PLATED") {
            Some(true)
        } else {
            None
        };
        let mut tol: Option<(i64, i64)> = None;
        if let Some(pos) = upper.find("TOLERANCE")
            && let Some(eq) = upper[pos..].find('=')
        {
            let after_eq = upper[pos + eq + 1..].trim_start();
            let tol_tok = after_eq.split_whitespace().next().unwrap_or("");
            if let Some((p_s, m_s)) = tol_tok.split_once('/')
                && let (Ok(pv), Ok(mv)) = (p_s.parse::<f64>(), m_s.parse::<f64>())
            {
                tol = Some((comment_val_to_nm(pv.abs()), comment_val_to_nm(mv.abs())));
            }
        }
        let entry = tools.entry(tnum).or_insert(ToolInfo {
            diameter_nm: parsed_dia_nm.unwrap_or(0),
            plated,
            tolerance_nm: tol,
            aper_function: None,
        });
        if entry.diameter_nm == 0
            && let Some(d) = parsed_dia_nm
        {
            entry.diameter_nm = d;
        }
        if plated.is_some() {
            entry.plated = plated;
        }
        if tol.is_some() {
            entry.tolerance_nm = tol;
        }
    }
}

/// Parse `T01C.25`, `T1C0.8`, `T03C1.`, `T01F100S500C0.25`, `T01`, or `T0`.
fn parse_tool_line(upper: &str) -> Option<(u32, Option<f64>)> {
    let rest = upper.strip_prefix('T')?;
    let digits_len = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits_len == 0 {
        return None;
    }
    let tnum = rest[..digits_len].parse::<u32>().ok()?;
    let tail = &rest[digits_len..];
    if let Some(c_pos) = tail.find('C') {
        let after_c = &tail[c_pos + 1..];
        let num_len = after_c
            .bytes()
            .take_while(|b| b.is_ascii_digit() || matches!(b, b'.' | b'+' | b'-'))
            .count();
        let dia_str = &after_c[..num_len];
        // Handle trailing dot like `1.` -> `1.0`
        let dia = dia_str
            .trim_end_matches('.')
            .parse::<f64>()
            .ok()
            .or_else(|| dia_str.parse::<f64>().ok());
        Some((tnum, dia))
    } else {
        Some((tnum, None))
    }
}

fn extract_word(line: &str, letter: char) -> Option<&str> {
    let pos = line.find(letter)?;
    let rest = &line[pos + 1..];
    let len = rest
        .bytes()
        .take_while(|b| b.is_ascii_digit() || matches!(b, b'+' | b'-' | b'.'))
        .count();
    if len == 0 {
        return None;
    }
    Some(&rest[..len])
}

fn apply_coord_words(
    line: &str,
    prev: PointNm,
    fmt: ExcellonFormat,
    incremental: bool,
    x_off_nm: i64,
    y_off_nm: i64,
) -> PointNm {
    let x = match extract_word(line, 'X') {
        Some(xs) => {
            let v = parse_excellon_coord(xs, fmt);
            if incremental {
                prev.x + v
            } else {
                v + x_off_nm
            }
        }
        None => prev.x,
    };
    let y = match extract_word(line, 'Y') {
        Some(ys) => {
            let v = parse_excellon_coord(ys, fmt);
            if incremental {
                prev.y + v
            } else {
                v + y_off_nm
            }
        }
        None => prev.y,
    };
    PointNm::new(x, y)
}

fn parse_excellon_dim(raw: &str, fmt: ExcellonFormat) -> i64 {
    if raw.contains('.') {
        let v = raw.parse::<f64>().unwrap_or(0.0);
        to_nm(v, fmt.units)
    } else {
        parse_excellon_coord(raw, fmt)
    }
}

pub fn parse_excellon_coord(raw: &str, fmt: ExcellonFormat) -> i64 {
    let s = raw.trim();
    if s.is_empty() {
        return 0;
    }
    if s.contains('.') {
        return s.parse::<f64>().map(|v| to_nm(v, fmt.units)).unwrap_or(0);
    }
    let (neg, digits) = if let Some(rest) = s.strip_prefix('-') {
        (true, rest)
    } else if let Some(rest) = s.strip_prefix('+') {
        (false, rest)
    } else {
        (false, s)
    };
    let total_digits = usize::from(fmt.integer_digits) + usize::from(fmt.decimal_digits);
    let value_i128: i128 = match fmt.zero_suppression {
        ZeroSuppression::Leading | ZeroSuppression::None => digits.parse::<i128>().unwrap_or(0),
        ZeroSuppression::Trailing => {
            let mut padded = digits.to_owned();
            while padded.len() < total_digits {
                padded.push('0');
            }
            padded.parse::<i128>().unwrap_or(0)
        }
    };
    let scale_unit: i128 = match fmt.units {
        Units::Millimeters => 1_000_000,
        Units::Inches => 25_400_000,
    };
    let divisor: i128 = 10_i128.pow(u32::from(fmt.decimal_digits.min(18)));
    let nm = (value_i128
        .saturating_mul(scale_unit)
        .saturating_add(divisor / 2))
        / divisor;
    let signed = if neg { nm.saturating_neg() } else { nm };
    signed.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64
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

fn to_nm(val: f64, units: Units) -> i64 {
    match units {
        Units::Millimeters => mm_to_nm(val),
        Units::Inches => inch_to_nm(val),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pcb_ir::MM_NM;

    #[test]
    fn parses_allegro_drl_trailing_dot_and_no_suppression() {
        let drl = b"M48\nMETRIC\nT01C.25\nT03C1.\n;T01 Holesize 1. = 0.250000 Tolerance = +0.050000/-0.050000 PLATED MM Quantity = 1\n%\nG90\nT01\nX00463720Y00075000\nT03\nX01000000Y02000000\nM30\n";
        let fmt = ExcellonFormat {
            units: Units::Millimeters,
            integer_digits: 3,
            decimal_digits: 5,
            zero_suppression: ZeroSuppression::None,
        };
        let mut interner = SymbolInterner::new();
        let mut meta = MetaTable::new();
        let mut warnings = Vec::new();
        let layer = parse_excellon(
            drl,
            LayerId(0),
            "Drill".into(),
            "test.drl".into(),
            LayerRole::Drill {
                plated: true,
                mixed_plating: false,
                span: LayerSpan::ThroughHole,
                kind: DrillLayerKind::Drill,
            },
            Some(fmt),
            &mut interner,
            &mut meta,
            &mut warnings,
        );
        assert_eq!(layer.primitives.len(), 2);
        match layer.primitives[0].kind {
            PrimitiveKind::DrillHit {
                center,
                finished_diameter_nm,
                plated,
                ..
            } => {
                assert_eq!(center, PointNm::new(4_637_200, 750_000));
                assert_eq!(finished_diameter_nm, 250_000);
                assert!(plated);
            }
            _ => panic!("expected DrillHit"),
        }
        match layer.primitives[1].kind {
            PrimitiveKind::DrillHit {
                center,
                finished_diameter_nm,
                ..
            } => {
                assert_eq!(center, PointNm::new(10 * MM_NM, 20 * MM_NM));
                assert_eq!(finished_diameter_nm, MM_NM);
            }
            _ => panic!("expected DrillHit"),
        }
    }

    #[test]
    fn parses_xnc_arc_rout_with_a_radius() {
        let xnc = b"M48\n; #@! TF.FileFunction,NonPlated,1,2,NPTH,Rout\nMETRIC,TZ\nT1C2.0\n%\nG90\nT1\nG00X0.0Y0.0\nM15\nG01X10.0Y0.0\nG03X10.0Y10.0A5.0\nM16\nM30\n";
        let mut interner = SymbolInterner::new();
        let mut meta = MetaTable::new();
        let mut warnings = Vec::new();
        let layer = parse_excellon(
            xnc,
            LayerId(0),
            "Rout".into(),
            "Rout.xnc".into(),
            LayerRole::Unknown,
            None,
            &mut interner,
            &mut meta,
            &mut warnings,
        );
        assert_eq!(layer.primitives.len(), 1);
        match &layer.primitives[0].kind {
            PrimitiveKind::DrillSlot {
                path,
                width_nm,
                plated,
                ..
            } => {
                assert_eq!(path.len(), 2);
                assert_eq!(*width_nm, 2 * MM_NM);
                assert!(!plated);
                match path[1] {
                    ContourSegment::Arc {
                        center, clockwise, ..
                    } => {
                        assert!(!clockwise);
                        assert_eq!(center, PointNm::new(10 * MM_NM, 5 * MM_NM));
                    }
                    _ => panic!("expected Arc segment"),
                }
            }
            _ => panic!("expected DrillSlot"),
        }
    }

    #[test]
    fn parses_allegro_tool_select_no_with_m00_and_repeat() {
        // Allegro `TOOL-SELECT NO` emits `;   Holesize N. = <dia> ...` without `Tnn`,
        // starts on tool 1 implicitly, and uses `M00` for manual tool changes.
        let drl = b"M48\nMETRIC,TZ\n;   Holesize 1. = 0.254000 Tolerance = +0.000000/-0.000000 PLATED MM Quantity = 3\n;   Holesize 2. = 3.175000 Tolerance = +0.000000/-0.000000 NON_PLATED MM Quantity = 2\n%\nG90\nX0010000Y0020000\nR02X0010000\nM00\nX0050000Y0050000\nX0060000Y0050000\nM30\n";
        let mut interner = SymbolInterner::new();
        let mut meta = MetaTable::new();
        let mut warnings = Vec::new();
        let layer = parse_excellon(
            drl,
            LayerId(0),
            "Drill".into(),
            "test-1-4.drl".into(),
            LayerRole::Drill {
                kind: DrillLayerKind::Drill,
                plated: true,
                span: LayerSpan::ThroughHole,
                mixed_plating: true,
            },
            None,
            &mut interner,
            &mut meta,
            &mut warnings,
        );
        assert_eq!(layer.primitives.len(), 5);
        assert!(
            warnings
                .iter()
                .any(|w| w.category == WarningCategory::ImplicitDrillTools
                    && w.severity == WarningSeverity::Warning),
            "Expected ImplicitDrillTools warning, got: {warnings:?}"
        );
        for (i, prim) in layer.primitives.iter().enumerate() {
            match prim.kind {
                PrimitiveKind::DrillHit {
                    finished_diameter_nm,
                    plated,
                    tool_number,
                    ..
                } => {
                    if i < 3 {
                        assert_eq!(tool_number, Some(1));
                        assert_eq!(finished_diameter_nm, 254_000);
                        assert!(plated);
                    } else {
                        assert_eq!(tool_number, Some(2));
                        assert_eq!(finished_diameter_nm, 3_175_000);
                        assert!(!plated);
                    }
                }
                _ => panic!("expected DrillHit"),
            }
        }
    }

    #[test]
    fn parses_allegro_holesize_mils_not_inches() {
        // Allegro `ENHANCED_EXCELLON NO` with `OUTPUT-UNITS ENGLISH` emits diameters in MILS (0.001 in),
        // not inches. `8.000000 MILS` must parse as 203,200 nm (0.2032 mm), NOT 203.2 mm!
        let drl = b";T01 Holesize 1. = 8.000000 Tolerance = +1.000000/-1.000000 PLATED MILS Quantity = 1\n;T02 Holesize 2. = 105.000000 Tolerance = +0.000000/-0.000000 NON_PLATED MILS Quantity = 1\n%\nG90\nT01\nX010000Y020000\nT02\nX030000Y040000\nM30\n";
        let mut interner = SymbolInterner::new();
        let mut meta = MetaTable::new();
        let mut warnings = Vec::new();
        let fmt = ExcellonFormat {
            units: Units::Inches,
            integer_digits: 2,
            decimal_digits: 4,
            zero_suppression: ZeroSuppression::None,
        };
        let layer = parse_excellon(
            drl,
            LayerId(0),
            "Drill".into(),
            "ncdrill-1-12.drl".into(),
            LayerRole::Drill {
                kind: DrillLayerKind::Drill,
                plated: true,
                span: LayerSpan::ThroughHole,
                mixed_plating: true,
            },
            Some(fmt),
            &mut interner,
            &mut meta,
            &mut warnings,
        );
        assert_eq!(layer.primitives.len(), 2);
        match layer.primitives[0].kind {
            PrimitiveKind::DrillHit {
                finished_diameter_nm,
                plated,
                ..
            } => {
                assert_eq!(finished_diameter_nm, 203_200); // 8 mil = 0.2032 mm
                assert!(plated);
            }
            _ => panic!("expected DrillHit"),
        }
        match layer.primitives[1].kind {
            PrimitiveKind::DrillHit {
                finished_diameter_nm,
                plated,
                ..
            } => {
                assert_eq!(finished_diameter_nm, 2_667_000); // 105 mil = 2.667 mm
                assert!(!plated);
            }
            _ => panic!("expected DrillHit"),
        }
        let m0 = meta.get(layer.primitives[0].meta_id);
        assert_eq!(m0.drill_tolerance, Some((25_400, 25_400))); // +/- 1 mil
    }

    #[test]
    fn parses_excellon_tz_as_leading_zero_suppression_and_4digit_tool_offset() {
        // Excellon `INCH,TZ` keeps trailing zeros (= leading zeros suppressed):
        // `X16910Y10810` in 2:4 INCHES = (1.6910 in, 1.0810 in), NOT (16.910 in, 10.810 in).
        // `T0301` selects tool 3 with cutter-comp offset 01.
        let drl = b"M48\n;FILE_FORMAT=2:4\nINCH,TZ\nT03C0.028\n%\nT0301\nX16910Y10810\nM30\n";
        let mut interner = SymbolInterner::new();
        let mut meta = MetaTable::new();
        let mut warnings = Vec::new();
        let layer = parse_excellon(
            drl,
            LayerId(0),
            "Drill".into(),
            "eagle.drd".into(),
            LayerRole::Drill {
                kind: DrillLayerKind::Drill,
                plated: true,
                span: LayerSpan::ThroughHole,
                mixed_plating: false,
            },
            None,
            &mut interner,
            &mut meta,
            &mut warnings,
        );
        assert_eq!(layer.primitives.len(), 1);
        match layer.primitives[0].kind {
            PrimitiveKind::DrillHit {
                center,
                finished_diameter_nm,
                tool_number,
                ..
            } => {
                // 1.6910 in = 42,951,400 nm; 1.0810 in = 27,457,400 nm
                assert_eq!(center, PointNm::new(42_951_400, 27_457_400));
                assert_eq!(finished_diameter_nm, 711_200); // 0.028 in
                assert_eq!(tool_number, Some(3));
            }
            _ => panic!("expected DrillHit"),
        }
    }
}
