//! Pass 1 of IPC-D-356 parsing: parameters (`P  `), comments (`C  `), aliases, writer & revision detection.

use std::collections::HashMap;

use pcb_ir::{
    MaterialStackupEntry, NetlistSourceKind, ParseWarning, WarningCategory, WarningSeverity,
};

use crate::Units;

use super::records::{is_3x7_or_307, slice_cols, slice_from, strip_prefix_ci};
use super::{DiagCollector, UnitsMode};

// ---------------------------------------------------------------------------
// Pass 1: Parameters, comments, aliases & revision detection
// ---------------------------------------------------------------------------

pub(super) struct Pass1Result {
    pub(super) declared_rev: Option<NetlistSourceKind>,
    pub(super) inferred_rev: NetlistSourceKind,
    pub(super) units_mode: Option<UnitsMode>,
    pub(super) comment_units: Option<Units>,
    pub(super) writer: Option<String>,
    pub(super) writer_evidence: Option<String>,
    pub(super) job: Option<String>,
    pub(super) title: Option<String>,
    pub(super) rev: Option<String>,
    pub(super) secondary_side_layer: Option<u16>,
    pub(super) allegro_copper_count: Option<u16>,
    pub(super) allegro_thickness_nm: Option<i64>,
    pub(super) allegro_stackup: Vec<MaterialStackupEntry>,
    pub(super) aliases_full: HashMap<String, String>,
    pub(super) aliases_bare: HashMap<String, String>,
    pub(super) comment_aliases: HashMap<String, String>,
    pub(super) cname_aliases: HashMap<String, String>,
    pub(super) pname_aliases: HashMap<String, String>,
    pub(super) pin_aliases: HashMap<(String, String), String>,
}

pub(super) fn run_pass1(
    lines: &[String],
    _units_override: Option<Units>,
    source_filename: &str,
    strict: bool,
    warnings: &mut Vec<ParseWarning>,
) -> Pass1Result {
    let mut declared_rev: Option<NetlistSourceKind> = None;
    let mut has_rev_b_param = false;
    let mut has_rev_b_long_line = false;
    let mut has_rev_a_construct = false;

    let mut units_mode: Option<UnitsMode> = None;
    let mut comment_units: Option<Units> = None;
    let mut writer: Option<String> = None;
    let mut writer_evidence: Option<String> = None;
    let mut job: Option<String> = None;
    let mut title: Option<String> = None;
    let mut rev: Option<String> = None;
    let mut secondary_side_layer: Option<u16> = None;
    let mut allegro_copper_count: Option<u16> = None;
    let mut allegro_thickness_nm: Option<i64> = None;
    let mut allegro_stackup: Vec<MaterialStackupEntry> = Vec::new();
    let mut in_allegro_layer_table = false;

    let mut aliases_full: HashMap<String, String> = HashMap::new();
    let mut aliases_bare: HashMap<String, String> = HashMap::new();
    let mut comment_aliases: HashMap<String, String> = HashMap::new();
    let mut cname_aliases: HashMap<String, String> = HashMap::new();
    let mut pname_aliases: HashMap<String, String> = HashMap::new();
    let mut pin_aliases: HashMap<(String, String), String> = HashMap::new();
    let mut last_nname_key: Option<(String, String)> = None;

    let mut diag = DiagCollector::new(source_filename, strict);

    if source_filename.contains("Fabrication Testpoint Report") {
        writer = Some("Altium Designer".into());
        writer_evidence = Some(source_filename.to_owned());
    }

    for (idx, line) in lines.iter().enumerate() {
        let line_no = (idx + 1) as u32;
        if line.trim().is_empty() {
            continue;
        }
        let b0 = line.as_bytes()[0];

        if matches!(b0, b'C' | b'c') && (line.len() == 1 || line.as_bytes()[1] == b' ') {
            let text = slice_from(line, 2).trim();
            detect_writer_from_comment(text, &mut writer, &mut writer_evidence);

            // Allegro comment metadata mining
            let lower = text.to_ascii_lowercase();
            if lower.contains("unit of measure:") {
                if lower.contains("millimeter") || lower.contains("mm") {
                    comment_units = Some(Units::Millimeters);
                } else if lower.contains("inch") || lower.contains("mil") {
                    comment_units = Some(Units::Inches);
                }
            } else if lower.starts_with("units:") {
                if lower.contains("mm") || lower.contains("millimeter") {
                    comment_units = Some(Units::Millimeters);
                } else if lower.contains("inch") {
                    comment_units = Some(Units::Inches);
                }
            } else if let Some(rest) = lower.strip_prefix("number of etch layers:") {
                if let Ok(n) = rest.trim().parse::<u16>()
                    && n > 0
                {
                    allegro_copper_count = Some(n);
                }
            } else if let Some(rest) = lower.strip_prefix("board thickness(mils):") {
                if let Ok(mils) = rest.trim().parse::<f64>() {
                    allegro_thickness_nm = Some((mils * 25_400.0).round() as i64);
                }
            } else if text.contains("BOARD LAYER INFORMATION") {
                in_allegro_layer_table = true;
            } else if in_allegro_layer_table {
                if text.is_empty() || text.contains("PADSTACK INFORMATION") {
                    in_allegro_layer_table = false;
                } else if !text.starts_with("---") && !lower.starts_with("layer") {
                    let cols: Vec<&str> = text.split_whitespace().collect();
                    if cols.len() >= 5 && cols[4].parse::<u16>().is_ok() {
                        allegro_stackup.push(MaterialStackupEntry {
                            layer_type: cols[2].to_owned(),
                            name: Some(cols[0].to_owned()),
                            material: Some(cols[1].to_owned()),
                            color: None,
                            thickness_nm: None,
                            dielectric_constant: None,
                            loss_tangent: None,
                        });
                    }
                }
            }

            // Comment-based NNAME aliases (older Allegro)
            if let Some(pos) = text.find("NNAME") {
                let tail = &text[pos..];
                let mut parts = tail.split_whitespace();
                if let (Some(key), Some(full)) = (parts.next(), parts.next())
                    && key.len() > 5
                {
                    comment_aliases
                        .entry(key.to_owned())
                        .or_insert_with(|| full.to_owned());
                    let bare = &key[5..];
                    if !bare.is_empty() {
                        comment_aliases
                            .entry(bare.to_owned())
                            .or_insert_with(|| full.to_owned());
                    }
                }
            }

            // Optional C  PIN <refdes>-<alias> <real_pin>
            if let Some(rest) = strip_prefix_ci(text, "PIN ") {
                let mut parts = rest.split_whitespace();
                if let (Some(rp), Some(real_pin)) = (parts.next(), parts.next())
                    && let Some((r, a)) = rp.rsplit_once('-')
                {
                    pin_aliases.insert((r.to_owned(), a.to_owned()), real_pin.to_owned());
                }
            }
            continue;
        }

        if matches!(b0, b'P' | b'p') && (line.len() == 1 || line.as_bytes()[1] == b' ') {
            let after_p = slice_from(line, 4);
            let trimmed = after_p.trim();
            if trimmed.is_empty() {
                continue;
            }

            // NNAME alias handling (all 5 conventions + multi-line continuation)
            if let Some(rest) = strip_prefix_ci(trimmed, "NNAME") {
                has_rev_a_construct = true;
                if let Some((full_key, bare_key, val)) =
                    parse_nname_fields(rest, last_nname_key.as_ref())
                {
                    if let Some(prev) = aliases_full.get_mut(&full_key) {
                        if let Some((ref lk_full, _)) = last_nname_key
                            && lk_full == &full_key
                        {
                            // Multi-line continuation of same alias
                            prev.push_str(&val);
                            if !bare_key.is_empty()
                                && let Some(pb) = aliases_bare.get_mut(&bare_key)
                            {
                                pb.push_str(&val);
                            }
                        } else if prev != &val {
                            diag.emit(
                                "W-ALIAS",
                                WarningSeverity::Warning,
                                WarningCategory::Syntax,
                                Some(line_no),
                                format!("Conflicting NNAME definition for '{full_key}'"),
                            );
                        }
                    } else {
                        aliases_full.insert(full_key.clone(), val.clone());
                        if !bare_key.is_empty() {
                            aliases_bare.insert(bare_key.clone(), val);
                        }
                        last_nname_key = Some((full_key, bare_key));
                    }
                }
                continue;
            }
            last_nname_key = None;

            // Optional vendor CNAME / PNAME
            if let Some(rest) = strip_prefix_ci(trimmed, "CNAME") {
                if let Some((fk, bk, val)) = parse_nname_fields(rest, None) {
                    cname_aliases.insert(fk, val.clone());
                    if !bk.is_empty() {
                        cname_aliases.insert(bk, val);
                    }
                }
                continue;
            }
            if let Some(rest) = strip_prefix_ci(trimmed, "PNAME") {
                if let Some((fk, bk, val)) = parse_nname_fields(rest, None) {
                    pname_aliases.insert(fk, val.clone());
                    if !bk.is_empty() {
                        pname_aliases.insert(bk, val);
                    }
                }
                continue;
            }

            let mut parts = trimmed.splitn(2, char::is_whitespace);
            let kw = parts.next().unwrap_or("");
            let val = parts.next().unwrap_or("").trim();

            match kw.to_ascii_uppercase().as_str() {
                "JOB" => {
                    if val.to_ascii_uppercase().contains("CAM350") && writer.is_none() {
                        writer = Some("CAM350".into());
                        writer_evidence = Some(format!("P  JOB {val}"));
                    }
                    job = Some(val.to_owned());
                }
                "CODE" | "DIM" | "FORM" | "TOL" => {}
                "TITLE" => title = Some(val.to_owned()),
                "NUM" => {}
                "REV" => rev = Some(val.to_owned()),
                s if s.starts_with("AREA")
                    && (s.len() == 4 || s[4..].bytes().all(|b| b.is_ascii_digit())) => {}
                "ARRAYDIM" => {
                    if writer.is_none() {
                        writer = Some("KiCad".into());
                        writer_evidence = Some("P  arrayDim".into());
                    }
                }
                "VER" => {
                    let u = val.to_ascii_uppercase();
                    if u.contains("356B") {
                        declared_rev = Some(NetlistSourceKind::IpcD356B);
                    } else if u.contains("356A") {
                        declared_rev = Some(NetlistSourceKind::IpcD356A);
                    } else if u.contains("356") {
                        declared_rev = Some(NetlistSourceKind::IpcD356);
                    }
                }
                "UNITS" => {
                    if let Some(parsed) = parse_units_directive(val) {
                        if let Some(prev) = units_mode {
                            if prev != parsed {
                                diag.emit(
                                    "E-UNITS2",
                                    WarningSeverity::Error,
                                    WarningCategory::Syntax,
                                    Some(line_no),
                                    format!(
                                        "Conflicting second P  UNITS directive '{val}'; keeping first"
                                    ),
                                );
                            }
                        } else {
                            units_mode = Some(parsed);
                        }
                    }
                }
                "IMAGE" | "REMOVED_CONDUCTORS" => {
                    has_rev_a_construct = true;
                }
                "SOURCE" => {
                    has_rev_b_param = true;
                    if writer.is_none() && !val.is_empty() {
                        writer = Some(val.to_owned());
                        writer_evidence = Some(format!("P  SOURCE {val}"));
                    }
                }
                "SECONDARY_SIDE_LAYER" => {
                    has_rev_b_param = true;
                    if let Ok(n) = val.parse::<u16>()
                        && n >= 2
                    {
                        secondary_side_layer = Some(n);
                    }
                }
                "TEST" | "GRID_UNITS" | "ADJACENCY" | "BOARD_THICKNESS" => {
                    has_rev_b_param = true;
                }
                other => {
                    diag.emit(
                        "I-PARAM",
                        WarningSeverity::Info,
                        WarningCategory::Syntax,
                        Some(line_no),
                        format!("Unknown P parameter keyword '{other}'"),
                    );
                }
            }
            continue;
        }

        // Op-code census for revision inference
        let op = slice_cols(line, 1, 3).trim();
        if op == "999" {
            break;
        }
        if line.trim_end().len() > 80 && !is_3x7_or_307(op) {
            has_rev_b_long_line = true;
        }
        if matches!(
            op,
            "307" | "309" | "370" | "378" | "379" | "380" | "389" | "390"
        ) || (op.len() == 3 && op.starts_with('0') && op.bytes().all(|b| b.is_ascii_digit()))
        {
            has_rev_a_construct = true;
        }
    }

    // Revision inference per §11
    let inferred_rev = if declared_rev == Some(NetlistSourceKind::IpcD356B)
        || has_rev_b_param
        || has_rev_b_long_line
    {
        NetlistSourceKind::IpcD356B
    } else if declared_rev == Some(NetlistSourceKind::IpcD356A) || has_rev_a_construct {
        NetlistSourceKind::IpcD356A
    } else {
        NetlistSourceKind::IpcD356
    };

    if !source_filename.is_empty() {
        diag.flush_into(warnings);
    }

    Pass1Result {
        declared_rev,
        inferred_rev,
        units_mode,
        comment_units,
        writer,
        writer_evidence,
        job,
        title,
        rev,
        secondary_side_layer,
        allegro_copper_count,
        allegro_thickness_nm,
        allegro_stackup,
        aliases_full,
        aliases_bare,
        comment_aliases,
        cname_aliases,
        pname_aliases,
        pin_aliases,
    }
}

fn detect_writer_from_comment(
    text: &str,
    writer: &mut Option<String>,
    evidence: &mut Option<String>,
) {
    if writer.is_some() {
        return;
    }
    let lower = text.to_ascii_lowercase();
    if lower.contains("from allegro") || lower.contains("allegro") && lower.contains("ipc-d-356") {
        *writer = Some("Cadence Allegro".into());
        *evidence = Some(text.to_owned());
    } else if lower.contains("generated by eagle") {
        *writer = Some("EAGLE / Fusion".into());
        *evidence = Some(text.to_owned());
    } else if lower.starts_with("cam350") {
        *writer = Some("CAM350".into());
        *evidence = Some(text.to_owned());
    } else if lower.contains("end alias section") {
        *writer = Some("PADS".into());
        *evidence = Some(text.to_owned());
    } else if lower.contains("ipc-d-356a netlist export utility") {
        *writer = Some("P-CAD".into());
        *evidence = Some(text.to_owned());
    } else if lower.contains("altium") {
        *writer = Some("Altium Designer".into());
        *evidence = Some(text.to_owned());
    } else if lower.contains("kicad") {
        *writer = Some("KiCad".into());
        *evidence = Some(text.to_owned());
    }
}

fn parse_nname_fields(
    rest: &str,
    prev_key: Option<&(String, String)>,
) -> Option<(String, String, String)> {
    if rest.is_empty() {
        return None;
    }
    if rest.starts_with(char::is_whitespace) {
        // Space after NNAME: either `P  NNAME alias FULL` or continuation `P  NNAME +CONT`
        let t = rest.trim();
        if let Some(cont) = t.strip_prefix('+')
            && let Some((fk, bk)) = prev_key
        {
            return Some((fk.clone(), bk.clone(), cont.to_owned()));
        }
        let mut parts = t.splitn(2, char::is_whitespace);
        let alias = parts.next()?.trim();
        let full = parts.next()?.trim();
        if alias.is_empty() || full.is_empty() {
            return None;
        }
        let bare = alias
            .strip_prefix("NNAME")
            .or_else(|| alias.strip_prefix("nname"))
            .unwrap_or(alias);
        Some((alias.to_owned(), bare.to_owned(), full.to_owned()))
    } else {
        // No space after NNAME: `P  NNAME00001 FULL` or `P  NNAMEm0000 FULL`
        let mut parts = rest.splitn(2, char::is_whitespace);
        let suffix = parts.next()?.trim();
        let full = parts.next()?.trim();
        if suffix.is_empty() || full.is_empty() {
            return None;
        }
        let full_key = format!("NNAME{suffix}");
        Some((full_key, suffix.to_owned(), full.to_owned()))
    }
}

fn parse_units_directive(val: &str) -> Option<UnitsMode> {
    let collapsed: String = val
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .to_ascii_uppercase();
    match collapsed.as_str() {
        "CUST" | "CUST0" | "INCH" | "INCHES" => Some(UnitsMode::Cust0InchDeg),
        "CUST1" | "MM" | "MILLIMETER" | "MILLIMETERS" => Some(UnitsMode::Cust1MmDeg),
        "CUST2" => Some(UnitsMode::Cust2InchRad),
        "SI" | "SI0" => Some(UnitsMode::SiMmDeg),
        "SI1" => Some(UnitsMode::SiMmRad),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Test Record Parsing (Level 1 Fixed Columns -> Level 2 Anchor Fallback)
// ---------------------------------------------------------------------------
