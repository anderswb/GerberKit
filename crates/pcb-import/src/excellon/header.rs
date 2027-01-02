//! Excellon / XNC header directive, tool table, and Allegro comment parsing.

use std::collections::HashMap;

use pcb_ir::AperFunction;

use crate::allegro::AllegroToolRecord;
use crate::{ExcellonFormat, Units, ZeroSuppression};

use super::format::{parse_excellon_coord, to_nm};

#[derive(Debug, Clone)]
pub(super) struct ToolInfo {
    pub(super) diameter_nm: i64,
    pub(super) plated: Option<bool>,
    pub(super) tolerance_nm: Option<(i64, i64)>,
    pub(super) aper_function: Option<AperFunction>,
    /// `true` once defined by an in-file `TnnC...` directive (so later redefinitions warn and keep first).
    pub(super) from_in_file: bool,
    /// `true` if diameter came from an external generic tool table or companion file.
    pub(super) from_external_table: bool,
    /// `true` if diameter was synthesized via the `(16 + 8 * n) mil` default formula.
    pub(super) synthesized_default: bool,
}

/// Parsed leading `T<num>` command and any inline tool modifiers, plus any remaining
/// tokens on the same line (e.g. `X1234Y5678` in `T01X1234Y5678`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct ParsedToolCommand<'a> {
    pub(super) tool_number: u32,
    pub(super) raw_diameter: Option<&'a str>,
    pub(super) remaining: &'a str,
}

/// Strip inline `;...` comment from a line (returning trimmed code and optional comment text).
pub(super) fn split_inline_comment(line: &str) -> (&str, Option<&str>) {
    if let Some(pos) = line.find(';') {
        (line[..pos].trim(), Some(line[pos + 1..].trim()))
    } else {
        (line.trim(), None)
    }
}

/// Returns `true` if `upper` starts with `token` followed by end-of-line, whitespace,
/// `,`, or `;` (for `#56` trailing text tolerance on control lines like `M48`, `M95`, `M30`, `M71`, `M72`).
pub(super) fn starts_with_control_token(upper: &str, token: &str) -> bool {
    let Some(rest) = upper.strip_prefix(token) else {
        return false;
    };
    rest.is_empty()
        || rest
            .as_bytes()
            .first()
            .is_some_and(|b| b.is_ascii_whitespace() || matches!(b, b',' | b';'))
}

/// Parse `;FILE_FORMAT = N:M` (case-insensitive, tolerant of whitespace around `=` and `:`).
pub(super) fn parse_file_format_comment(comment_after_semi: &str) -> Option<(u8, u8)> {
    let upper = comment_after_semi.trim().to_ascii_uppercase();
    let rest = upper.strip_prefix("FILE_FORMAT")?;
    let rest = rest.trim_start();
    let rest = rest.strip_prefix('=')?.trim();
    let (i_str, d_str) = rest.split_once(':')?;
    // Allow trailing comments or text after the decimal digit count
    let i_tok = i_str.trim();
    let d_tok: String = d_str
        .trim_start()
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    let iv = i_tok.parse::<u8>().ok()?;
    let dv = d_tok.parse::<u8>().ok()?;
    if iv <= 12 && dv <= 12 {
        Some((iv, dv))
    } else {
        None
    }
}

/// Parse `ICI,ON` / `ICI,OFF` (case-insensitive, ignoring whitespace around `,`).
pub(super) fn parse_ici_directive(upper: &str) -> Option<bool> {
    let rest = upper.strip_prefix("ICI")?;
    let rest = rest.trim_start();
    let rest = rest.strip_prefix(',')?.trim();
    if starts_with_control_token(rest, "ON") {
        Some(true)
    } else if starts_with_control_token(rest, "OFF") {
        Some(false)
    } else {
        None
    }
}

pub(super) fn parse_unit_line_flags(
    upper: &str,
    zs: &mut Option<ZeroSuppression>,
    digits: &mut Option<(u8, u8)>,
) {
    let (code, _) = split_inline_comment(upper);
    for part in code.split(',').skip(1) {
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

pub(super) fn tool_from_allegro(rec: &AllegroToolRecord) -> ToolInfo {
    let tol = match (rec.tol_plus_nm, rec.tol_minus_nm) {
        (Some(p), Some(m)) => Some((p, m)),
        _ => None,
    };
    ToolInfo {
        diameter_nm: rec.diameter_nm,
        plated: rec.plated,
        tolerance_nm: tol,
        aper_function: None,
        from_in_file: false,
        from_external_table: true,
        synthesized_default: false,
    }
}

/// Extract coordinate units from an Allegro `;Holesize ... MILS|INCH|MM` comment.
pub(super) fn parse_holesize_comment_units(
    comment_after_semi: &str,
) -> Option<(Units, &'static str)> {
    let upper = comment_after_semi.to_ascii_uppercase();
    if !upper.contains("HOLESIZE") {
        return None;
    }
    if upper.contains(" MILS") || upper.contains(" MIL ") || upper.ends_with(" MIL") {
        Some((Units::Inches, ";Holesize MILS"))
    } else if upper.contains(" INCH") {
        Some((Units::Inches, ";Holesize INCH"))
    } else if upper.contains(" MM ") || upper.ends_with(" MM") {
        Some((Units::Millimeters, ";Holesize MM"))
    } else {
        None
    }
}

pub(super) fn parse_allegro_excellon_comment(
    comment: &str,
    default_units: Units,
    tools: &mut HashMap<u32, ToolInfo>,
    active_type_plated: &mut Option<bool>,
    file_plated_default: &mut bool,
) {
    let upper = comment.to_ascii_uppercase();
    if upper.starts_with("TYPE=NON_PLATED")
        || upper.starts_with("TYPE=NON-PLATED")
        || upper.starts_with("TYPE=NPTH")
    {
        *active_type_plated = Some(false);
        *file_plated_default = false;
        return;
    }
    if upper.starts_with("TYPE=PLATED") || upper.starts_with("TYPE=PTH") {
        *active_type_plated = Some(true);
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
        let is_mm = upper.contains(" MM ") || upper.ends_with(" MM");
        let is_inch = upper.contains(" INCH");
        let has_explicit_unit = is_mils || is_mm || is_inch;
        let units = if is_mm {
            Units::Millimeters
        } else if is_inch || is_mils {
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
            from_in_file: false,
            from_external_table: false,
            synthesized_default: false,
        });
        // Explicit `MILS`/`INCH`/`MM` units in in-file `;Holesize` comments take precedence
        // over unitless companion tables (`nc_tools_auto.txt`), while preserving explicit `TnnC...`.
        if let Some(d) = parsed_dia_nm
            && (entry.diameter_nm == 0
                || (!entry.from_in_file && entry.from_external_table && has_explicit_unit))
        {
            entry.diameter_nm = d;
            entry.from_external_table = false;
        }
        if plated.is_some() {
            entry.plated = plated;
        }
        if tol.is_some() {
            entry.tolerance_nm = tol;
        }
    }
}

/// Scan numeric token length (digits, `+`, `-`, `.`, or `,` when used as decimal separator).
fn scan_numeric_len(s: &str) -> usize {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_digit()
            || matches!(b, b'.' | b'+' | b'-')
            || (b == b',' && bytes.get(i + 1).is_some_and(u8::is_ascii_digit))
        {
            i += 1;
        } else {
            break;
        }
    }
    i
}

/// Parse `T01C.25`, `T1C0,8`, `T03C1.`, `T01F100S500C0.25`, `T01X1234Y5678`, `T01`, or `T0`.
///
/// Advances past `T<num>` and any inline tool modifiers (`C`, `F`, `S`, `H`, `Z`, `B`),
/// leaving any trailing coordinate/motion commands (`X`, `Y`, `G`, `M`, `R`) in `remaining`.
pub(super) fn parse_tool_command(upper: &str) -> Option<ParsedToolCommand<'_>> {
    let rest = upper.strip_prefix('T')?;
    let digits_len = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits_len == 0 {
        return None;
    }
    let tool_number = rest[..digits_len].parse::<u32>().ok()?;
    let mut cursor = rest[digits_len..].trim_start();
    let mut raw_diameter: Option<&str> = None;

    while let Some(first) = cursor.as_bytes().first().copied() {
        if matches!(first, b'C' | b'F' | b'S' | b'H' | b'Z' | b'B') {
            let after_key = &cursor[1..];
            let num_len = scan_numeric_len(after_key);
            if first == b'C' && num_len > 0 {
                raw_diameter = Some(&after_key[..num_len]);
            }
            cursor = after_key[num_len..].trim_start();
        } else {
            break;
        }
    }

    Some(ParsedToolCommand {
        tool_number,
        raw_diameter,
        remaining: cursor,
    })
}

/// Parse a raw `C<val>` tool diameter string into `(diameter_nm, value_in_file_units, scaled_mils_heuristic)`.
///
/// - Supports `.` and `,` decimal separators (`#60`) and trailing dots (`1.`).
/// - If `<val>` has neither `.` nor `,`, parses it using the active `CoordinateFormat` (`#49`).
/// - If `fmt.units == Units::Inches` and parsed diameter `>= 4.0 in` (4000 mil), divides by 1000
///   (interpreting as mils) and sets `scaled_mils_heuristic = true` (`#50`).
pub(super) fn parse_tool_diameter(raw: &str, fmt: ExcellonFormat) -> Option<(i64, f64, bool)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (mut dia_nm, mut file_val) = if trimmed.contains('.') || trimmed.contains(',') {
        let normalized = trimmed.replace(',', ".");
        let v = normalized
            .trim_end_matches('.')
            .parse::<f64>()
            .ok()
            .or_else(|| normalized.parse::<f64>().ok())?;
        (to_nm(v, fmt.units), v)
    } else {
        // Implicit decimal tool diameter (`#49`): decode with active CoordinateFormat
        let nm = parse_excellon_coord(trimmed, fmt);
        let v = match fmt.units {
            Units::Millimeters => (nm as f64) / 1_000_000.0,
            Units::Inches => (nm as f64) / 25_400_000.0,
        };
        (nm, v)
    };

    let mut scaled_mils = false;
    // Large Inch Diameter Heuristic (`#50`): >= 4.0 in -> divide by 1000 (mils)
    if fmt.units == Units::Inches && (4.0..10_000.0).contains(&file_val) {
        file_val /= 1000.0;
        dia_nm = to_nm(file_val, Units::Inches);
        scaled_mils = true;
    }

    Some((dia_nm, file_val, scaled_mils))
}

/// Simple float parser for format-scoring tool diameter plausibility checks.
pub(super) fn parse_tool_dia_float(raw: &str) -> Option<f64> {
    let normalized = raw.trim().replace(',', ".");
    normalized
        .trim_end_matches('.')
        .parse::<f64>()
        .ok()
        .or_else(|| normalized.parse::<f64>().ok())
}
