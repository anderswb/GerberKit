//! Gerber header scanning (`%MO`/`%FS`, EDA signatures) and byte-level lexing helpers.

use pcb_ir::{CoordinateFormat, FormatDialect, FormatOrigin};

use crate::allegro::AllegroArtParam;
use crate::{FormatSource, Units, ZeroSuppression};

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
                    format!(
                        "Allegro art_param.txt ({})",
                        fmt.unambiguous_label(FormatDialect::Gerber)
                    ),
                )
            } else {
                (
                    FormatSource::DefaultFallback,
                    format!(
                        "Parser default (no %MO/%FS found; using {})",
                        fmt.unambiguous_label(FormatDialect::Gerber)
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

pub(super) fn trim_ascii_bytes(mut b: &[u8]) -> &[u8] {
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
pub(super) fn decode_lossy_bytes(bytes: &[u8]) -> String {
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.to_owned();
    }
    bytes.iter().map(|&b| b as char).collect()
}

pub(super) fn extract_axis_float(s: &str, axis: char) -> Option<f64> {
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

pub(super) fn extract_axis_u32(s: &str, axis: char) -> Option<u32> {
    let pos = s.find(axis)?;
    let rest = &s[pos + 1..];
    let len = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
    if len == 0 {
        return None;
    }
    rest[..len].parse::<u32>().ok()
}
