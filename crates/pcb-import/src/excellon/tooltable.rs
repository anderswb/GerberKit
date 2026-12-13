//! Generic external Excellon tool table parser (`T<nn> <diameter>[mm|in|mil]`)
//! and undefined-tool default diameter synthesis.

use std::collections::HashMap;

use pcb_ir::coords::{MIL_NM, inch_to_nm, mm_to_nm};
use pcb_ir::{ParseWarning, WarningCategory, WarningSeverity};

use crate::Units;
use crate::lines::normalized_lines;

/// Synthesize a deterministic fallback diameter for an undefined Excellon tool `T<n>`:
/// `(16 + 8 * n) mil`, clamped to `[16 mil, 500 mil]`. Never returns 0.
#[inline]
pub fn default_undefined_tool_diameter_nm(tool_number: u32) -> i64 {
    let mils = (16_i64 + 8_i64.saturating_mul(i64::from(tool_number))).clamp(16, 500);
    mils * MIL_NM
}

/// Parse a plain-text external tool table with lines of the form:
/// `T<nn> <diameter>[mm|in|mil]`
///
/// Ignores `#` and `;` comments (full-line and inline). Supports both `.` and `,`
/// decimal separators. Keeps the first definition for duplicate `T<nn>` entries
/// and emits a warning.
pub fn parse_generic_tool_table(
    bytes: &[u8],
    default_units: Units,
    source_name: &str,
    warnings: &mut Vec<ParseWarning>,
) -> HashMap<u32, i64> {
    let text = String::from_utf8_lossy(bytes);
    let mut table: HashMap<u32, i64> = HashMap::new();

    for (line_idx, raw_line) in normalized_lines(&text).enumerate() {
        // Strip inline `#` or `;` comments
        let without_comment = raw_line.split(['#', ';']).next().unwrap_or("").trim();
        if without_comment.is_empty() {
            continue;
        }

        let mut tokens = without_comment.split_whitespace();
        let Some(first) = tokens.next() else { continue };
        let first_upper = first.to_ascii_uppercase();
        let Some(t_rest) = first_upper.strip_prefix('T') else {
            continue;
        };
        let Ok(tnum) = t_rest.parse::<u32>() else {
            continue;
        };
        if tnum == 0 || tnum > 9998 {
            warnings.push(ParseWarning {
                file: source_name.to_owned(),
                line: Some((line_idx + 1) as u32),
                severity: WarningSeverity::Warning,
                category: WarningCategory::Syntax,
                message: format!(
                    "External tool table entry T{tnum} is outside valid range 1..=9998"
                ),
                location_nm: None,
            });
            continue;
        }

        let Some(dia_tok) = tokens.next() else {
            continue;
        };
        let unit_tok = tokens.next();

        // Extract numeric prefix and optional inline unit suffix (e.g. `0.8mm`, `31.5mil`, `0.032in`)
        let dia_lower = dia_tok.to_ascii_lowercase();
        let num_end = dia_lower
            .bytes()
            .take_while(|b| b.is_ascii_digit() || matches!(b, b'.' | b',' | b'+' | b'-'))
            .count();
        if num_end == 0 {
            continue;
        }
        let num_str = dia_lower[..num_end].replace(',', ".");
        let Ok(val) = num_str.parse::<f64>() else {
            continue;
        };
        if !val.is_finite() || val <= 0.0 {
            warnings.push(ParseWarning {
                file: source_name.to_owned(),
                line: Some((line_idx + 1) as u32),
                severity: WarningSeverity::Warning,
                category: WarningCategory::Syntax,
                message: format!(
                    "External tool table entry T{tnum} has non-positive diameter '{dia_tok}'"
                ),
                location_nm: None,
            });
            continue;
        }

        let inline_unit = dia_lower[num_end..].trim();
        let explicit_unit = if !inline_unit.is_empty() {
            Some(inline_unit.to_owned())
        } else {
            unit_tok.map(|u| u.to_ascii_lowercase())
        };

        let dia_nm = match explicit_unit.as_deref() {
            Some("mm") => mm_to_nm(val),
            Some("mil" | "mils" | "th") => (val * (MIL_NM as f64)).round() as i64,
            Some("in" | "inch" | "inches") => inch_to_nm(val),
            _ => match default_units {
                Units::Millimeters => mm_to_nm(val),
                Units::Inches => inch_to_nm(val),
            },
        };

        if let Some(&prev) = table.get(&tnum) {
            if prev != dia_nm {
                warnings.push(ParseWarning {
                    file: source_name.to_owned(),
                    line: Some((line_idx + 1) as u32),
                    severity: WarningSeverity::Warning,
                    category: WarningCategory::Syntax,
                    message: format!(
                        "Duplicate tool T{tnum} in external tool table; keeping first definition"
                    ),
                    location_nm: None,
                });
            }
        } else {
            table.insert(tnum, dia_nm);
        }
    }

    table
}
