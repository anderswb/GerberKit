//! Excellon / XNC header directive, tool table, and Allegro comment parsing.

use std::collections::HashMap;

use pcb_ir::AperFunction;

use crate::allegro::AllegroToolRecord;
use crate::{Units, ZeroSuppression};

use super::format::to_nm;

#[derive(Debug, Clone)]
pub(super) struct ToolInfo {
    pub(super) diameter_nm: i64,
    pub(super) plated: Option<bool>,
    pub(super) tolerance_nm: Option<(i64, i64)>,
    pub(super) aper_function: Option<AperFunction>,
}

pub(super) fn parse_unit_line_flags(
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
    }
}

pub(super) fn parse_allegro_excellon_comment(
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
pub(super) fn parse_tool_line(upper: &str) -> Option<(u32, Option<f64>)> {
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
