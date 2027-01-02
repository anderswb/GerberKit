//! Excellon coordinate format detection (`AutoBBox`), scoring, and coordinate parsing.

use pcb_ir::coords::{inch_to_nm, mm_to_nm};
use pcb_ir::{BBoxNm, FormatDialect, PointNm};

use crate::allegro::AllegroCompanionData;
use crate::lines::normalized_lines;
use crate::{DetectionSource, ExcellonFormat, FormatSource, Units, ZeroSuppression};

use super::header::{
    parse_file_format_comment, parse_holesize_comment_units, parse_tool_command,
    parse_tool_dia_float, parse_unit_line_flags, split_inline_comment, starts_with_control_token,
};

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
    let mut holesize_units: Option<(Units, &'static str)> = None;

    let mut in_header = false;
    let mut saw_body_coord = false;

    for raw_line in normalized_lines(&text) {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(after_semi) = line.strip_prefix(';') {
            // `;FILE_FORMAT = N:M` only honored inside header or before first body coordinate (`#57`)
            if in_header || !saw_body_coord {
                if let Some((iv, dv)) = parse_file_format_comment(after_semi) {
                    explicit_digits = Some((iv, dv));
                    saw_file_format_comment = true;
                }
                if holesize_units.is_none()
                    && let Some(hint) = parse_holesize_comment_units(after_semi)
                {
                    holesize_units = Some(hint);
                }
            }
            continue;
        }
        let (code, _) = split_inline_comment(line);
        let upper = code.to_ascii_uppercase();
        if starts_with_control_token(&upper, "M48") {
            in_header = true;
        } else if starts_with_control_token(&upper, "%") || starts_with_control_token(&upper, "M95")
        {
            in_header = false;
        } else if upper.starts_with("METRIC") {
            explicit_units = Some(Units::Millimeters);
            explicit_unit_tok = Some(code.to_owned());
            parse_unit_line_flags(&upper, &mut explicit_zs, &mut explicit_digits);
        } else if upper.starts_with("INCH") {
            explicit_units = Some(Units::Inches);
            explicit_unit_tok = Some(code.to_owned());
            parse_unit_line_flags(&upper, &mut explicit_zs, &mut explicit_digits);
        } else if starts_with_control_token(&upper, "M71") {
            if explicit_units.is_none() {
                explicit_units = Some(Units::Millimeters);
                explicit_unit_tok = Some("M71".into());
            }
        } else if starts_with_control_token(&upper, "M72") {
            if explicit_units.is_none() {
                explicit_units = Some(Units::Inches);
                explicit_unit_tok = Some("M72".into());
            }
        } else if !in_header
            && !upper.starts_with('T')
            && (upper.contains('X') || upper.contains('Y'))
        {
            saw_body_coord = true;
            if let Some(xw) = extract_word(&upper, 'X')
                && (xw.contains('.') || xw.contains(','))
            {
                has_decimal_coords = true;
            }
            if let Some(yw) = extract_word(&upper, 'Y')
                && (yw.contains('.') || yw.contains(','))
            {
                has_decimal_coords = true;
            }
        }
    }

    // Precedence: explicit `METRIC`/`INCH` > `M71`/`M72` > Allegro `;Holesize ... MILS|INCH|MM`.
    if explicit_units.is_none()
        && let Some((u, tok)) = holesize_units
    {
        explicit_units = Some(u);
        explicit_unit_tok = Some(tok.to_owned());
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
            format!(
                "File header ({})",
                fmt.unambiguous_label(FormatDialect::Excellon)
            )
        } else {
            format!("File header ({})", parts.join(", "))
        };
        return (fmt, FormatSource::FileHeader, detail);
    }

    // `;FILE_FORMAT=N:M` in header disables AutoBBox override (`#57`)
    if saw_file_format_comment && let Some((i, d)) = explicit_digits {
        let u = explicit_units
            .or(fallback_units)
            .unwrap_or(Units::Millimeters);
        let zs = explicit_zs.unwrap_or(ZeroSuppression::Leading);
        let fmt = ExcellonFormat {
            units: u,
            integer_digits: i,
            decimal_digits: d,
            zero_suppression: zs,
        };
        return (
            fmt,
            FormatSource::FileHeader,
            format!("File header (;FILE_FORMAT={i}:{d})"),
        );
    }

    // Priority 2: Companion nc_param.txt
    if let Some(comp) = companion
        && let Some(nc) = &comp.nc_param
        && let Some(mut fmt) = nc.to_excellon_format()
    {
        let mut note = format!(
            "Allegro nc_param.txt ({})",
            fmt.unambiguous_label(FormatDialect::Excellon)
        );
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
        for raw_line in normalized_lines(&text) {
            let (code, _) = split_inline_comment(raw_line.trim());
            let u = code.to_ascii_uppercase();
            if u.starts_with('T')
                && let Some(cmd) = parse_tool_command(&u)
                && let Some(raw_d) = cmd.raw_diameter
                && (raw_d.contains('.') || raw_d.contains(','))
                && let Some(d) = parse_tool_dia_float(raw_d)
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
                        fmt.unambiguous_label(FormatDialect::Excellon)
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
                fmt.unambiguous_label(FormatDialect::Excellon)
            ),
        )
    } else {
        (
            fmt,
            FormatSource::DefaultFallback,
            format!(
                "No format header or companion file — using parser default ({partial_hint}{})",
                fmt.unambiguous_label(FormatDialect::Excellon)
            ),
        )
    }
}

fn extract_sample_raw_coords(text: &str, limit: usize) -> Vec<(&str, &str)> {
    let mut out = Vec::new();
    let mut in_header = false;
    for raw_line in normalized_lines(text) {
        let (code, _) = split_inline_comment(raw_line.trim());
        if code.is_empty() {
            continue;
        }
        if starts_with_control_token(code, "M48") || starts_with_control_token(code, "m48") {
            in_header = true;
            continue;
        }
        if starts_with_control_token(code, "%")
            || starts_with_control_token(code, "M95")
            || starts_with_control_token(code, "m95")
        {
            in_header = false;
            continue;
        }
        if in_header {
            continue;
        }
        if let (Some(xs), Some(ys)) = (extract_word(code, 'X'), extract_word(code, 'Y')) {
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

pub(super) fn extract_word(line: &str, letter: char) -> Option<&str> {
    let pos = line.find(letter)?;
    let rest = &line[pos + 1..];
    let bytes = rest.as_bytes();
    let mut len = 0;
    while len < bytes.len() {
        let b = bytes[len];
        if b.is_ascii_digit()
            || matches!(b, b'+' | b'-' | b'.')
            || (b == b',' && bytes.get(len + 1).is_some_and(u8::is_ascii_digit))
        {
            len += 1;
        } else {
            break;
        }
    }
    if len == 0 {
        return None;
    }
    Some(&rest[..len])
}

pub(super) fn apply_coord_words(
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

pub(super) fn parse_excellon_dim(raw: &str, fmt: ExcellonFormat) -> i64 {
    if raw.contains('.') || raw.contains(',') {
        let normalized = raw.replace(',', ".");
        let v = normalized.parse::<f64>().unwrap_or(0.0);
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
    if s.contains('.') || s.contains(',') {
        let normalized = s.replace(',', ".");
        return normalized
            .parse::<f64>()
            .map(|v| to_nm(v, fmt.units))
            .unwrap_or(0);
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

pub(super) fn to_nm(val: f64, units: Units) -> i64 {
    match units {
        Units::Millimeters => mm_to_nm(val),
        Units::Inches => inch_to_nm(val),
    }
}
