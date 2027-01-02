//! Cadence Allegro companion parameter files (`art_param.txt`, `nc_param.txt`,
//! `nc_tools_auto.txt`, `ncroutebits_auto.txt`), Allegro `G04 FILE IDENTIFICATION RECORD`
//! headers, and IPC-D-356A stackup hint reader.

use std::collections::HashMap;

use pcb_ir::coords::{inch_to_nm, mm_to_nm};
use pcb_ir::{CopperSide, DrawingKind, FilePolarity, LayerRole, Side};

use crate::{ExcellonFormat, Units, ZeroSuppression};

/// Parsed `art_param.txt` settings.
#[derive(Debug, Clone, Default)]
pub struct AllegroArtParam {
    pub units: Option<Units>,
    pub integer_digits: Option<u8>,
    pub decimal_digits: Option<u8>,
    pub zero_suppression: Option<ZeroSuppression>,
}

/// Parsed `nc_param.txt` settings.
#[derive(Debug, Clone, Default)]
pub struct AllegroNcParam {
    pub units: Option<Units>,
    pub integer_digits: Option<u8>,
    pub decimal_digits: Option<u8>,
    pub zero_suppression: Option<ZeroSuppression>,
    pub x_offset_nm: i64,
    pub y_offset_nm: i64,
    pub incremental: bool,
}

impl AllegroNcParam {
    /// Convert into an [`ExcellonFormat`] when units and digit counts are present.
    pub fn to_excellon_format(&self) -> Option<ExcellonFormat> {
        Some(ExcellonFormat {
            units: self.units?,
            integer_digits: self.integer_digits?,
            decimal_digits: self.decimal_digits?,
            zero_suppression: self.zero_suppression.unwrap_or(ZeroSuppression::None),
        })
    }
}

/// Supplemental tool record from `nc_tools_auto.txt` or `ncroutebits_auto.txt`.
#[derive(Debug, Clone, Copy)]
pub struct AllegroToolRecord {
    pub tool_number: u32,
    pub diameter_nm: i64,
    pub plated: Option<bool>,
    pub tol_plus_nm: Option<i64>,
    pub tol_minus_nm: Option<i64>,
}

/// Aggregated Allegro companion metadata discovered in a package/folder.
#[derive(Debug, Clone, Default)]
pub struct AllegroCompanionData {
    pub art_param: Option<AllegroArtParam>,
    pub nc_param: Option<AllegroNcParam>,
    pub drill_tools: HashMap<u32, AllegroToolRecord>,
    pub rout_tools: HashMap<u32, AllegroToolRecord>,
}

/// Parsed Cadence Allegro `G04 FILE IDENTIFICATION RECORD` from a `.art` Gerber file.
#[derive(Debug, Clone, Default)]
pub struct AllegroG04Header {
    pub layout_name: Option<String>,
    pub film_name: Option<String>,
    pub file_origin: Option<String>,
    pub mode: Option<FilePolarity>,
    pub layers: Vec<String>,
}

/// Parse Allegro `art_param.txt`.
pub fn parse_art_param(bytes: &[u8]) -> AllegroArtParam {
    let text = String::from_utf8_lossy(bytes);
    let mut out = AllegroArtParam::default();
    let mut lead = false;
    let mut trail = false;

    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let Some(key) = parts.next() else { continue };
        let Some(val) = parts.next() else { continue };
        match key.to_ascii_uppercase().as_str() {
            "OUTPUT-UNITS" => {
                out.units = match val.to_ascii_uppercase().as_str() {
                    "MM" | "METRIC" => Some(Units::Millimeters),
                    "INCHES" | "INCH" | "ENGLISH" => Some(Units::Inches),
                    _ => out.units,
                };
            }
            "FORMAT" => {
                if let Some((i, d)) = val.split_once('.')
                    && let (Ok(iv), Ok(dv)) = (i.parse::<u8>(), d.parse::<u8>())
                {
                    out.integer_digits = Some(iv);
                    out.decimal_digits = Some(dv);
                }
            }
            "SUPPRESS-LEAD-ZEROES" => lead = val.eq_ignore_ascii_case("YES"),
            "SUPPRESS-TRAIL-ZEROES" => trail = val.eq_ignore_ascii_case("YES"),
            _ => {}
        }
    }

    out.zero_suppression = Some(if lead {
        ZeroSuppression::Leading
    } else if trail {
        ZeroSuppression::Trailing
    } else {
        ZeroSuppression::None
    });
    out
}

/// Parse Allegro `nc_param.txt`.
pub fn parse_nc_param(bytes: &[u8]) -> AllegroNcParam {
    let text = String::from_utf8_lossy(bytes);
    let mut out = AllegroNcParam::default();
    let mut lead = false;
    let mut trail = false;
    let mut x_off_raw: f64 = 0.0;
    let mut y_off_raw: f64 = 0.0;

    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let Some(key) = parts.next() else { continue };
        let Some(val) = parts.next() else { continue };
        match key.to_ascii_uppercase().as_str() {
            "INTEGER-PLACES" => {
                out.integer_digits = val.parse::<u8>().ok();
            }
            "DECIMAL-PLACES" => {
                out.decimal_digits = val.parse::<u8>().ok();
            }
            "OUTPUT-UNITS" => {
                out.units = match val.to_ascii_uppercase().as_str() {
                    "METRIC" | "MM" => Some(Units::Millimeters),
                    "ENGLISH" | "INCH" | "INCHES" => Some(Units::Inches),
                    _ => out.units,
                };
            }
            "COORDINATES" => {
                out.incremental = val.eq_ignore_ascii_case("INCREMENTAL");
            }
            "SUPPRESS-LEAD-ZEROES" => lead = val.eq_ignore_ascii_case("YES"),
            "SUPPRESS-TRAIL-ZEROES" => trail = val.eq_ignore_ascii_case("YES"),
            "X-OFFSET" => {
                if let Ok(v) = val.parse::<f64>() {
                    x_off_raw = v;
                }
            }
            "Y-OFFSET" => {
                if let Ok(v) = val.parse::<f64>() {
                    y_off_raw = v;
                }
            }
            _ => {}
        }
    }

    out.zero_suppression = Some(if lead {
        ZeroSuppression::Leading
    } else if trail {
        ZeroSuppression::Trailing
    } else {
        ZeroSuppression::None
    });

    let units = out.units.unwrap_or(Units::Millimeters);
    out.x_offset_nm = to_nm(x_off_raw, units);
    out.y_offset_nm = to_nm(y_off_raw, units);
    out
}

/// Parse Allegro `nc_tools_auto.txt` (`<dia> <P|N> <Tnn> <+tol> <-tol>`).
///
/// When `units` is `Units::Inches`, Allegro English-mode exports often write diameters and
/// tolerances in **mils** (thousandths of an inch, e.g. `10.00`, `40.00`, `125.00`) without
/// a unit suffix. If any diameter in the table is `>= 2.0`, the table is interpreted as mils.
pub fn parse_nc_tools_auto(bytes: &[u8], units: Units) -> HashMap<u32, AllegroToolRecord> {
    struct RawToolRow {
        tool_num: u32,
        dia: f64,
        plated: Option<bool>,
        tol_plus: Option<f64>,
        tol_minus: Option<f64>,
    }

    let text = String::from_utf8_lossy(bytes);
    let mut rows: Vec<RawToolRow> = Vec::new();
    for line in text.lines() {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 3 {
            continue;
        }
        let Ok(dia) = cols[0].parse::<f64>() else {
            continue;
        };
        if !dia.is_finite() || dia <= 0.0 {
            continue;
        }
        let plated = match cols[1].to_ascii_uppercase().as_str() {
            "P" => Some(true),
            "N" => Some(false),
            _ => None,
        };
        let Some(tool_num) = cols[2]
            .strip_prefix(['T', 't'])
            .and_then(|n| n.parse::<u32>().ok())
        else {
            continue;
        };
        let tol_plus = cols.get(3).and_then(|s| s.parse::<f64>().ok());
        let tol_minus = cols.get(4).and_then(|s| s.parse::<f64>().ok());
        rows.push(RawToolRow {
            tool_num,
            dia,
            plated,
            tol_plus,
            tol_minus,
        });
    }

    let is_mils = units == Units::Inches && rows.iter().any(|r| r.dia >= 2.0);
    let conv = |v: f64| -> i64 {
        if is_mils {
            inch_to_nm(v * 0.001)
        } else {
            to_nm(v, units)
        }
    };

    let mut map = HashMap::with_capacity(rows.len());
    for row in rows {
        map.insert(
            row.tool_num,
            AllegroToolRecord {
                tool_number: row.tool_num,
                diameter_nm: conv(row.dia),
                plated: row.plated,
                tol_plus_nm: row.tol_plus.map(conv),
                tol_minus_nm: row.tol_minus.map(conv),
            },
        );
    }
    map
}

/// Parse Allegro `ncroutebits_auto.txt` (`<dia> <Tnn>`).
///
/// Applies the same English-mils detection as [`parse_nc_tools_auto`].
pub fn parse_ncroutebits_auto(bytes: &[u8], units: Units) -> HashMap<u32, AllegroToolRecord> {
    let text = String::from_utf8_lossy(bytes);
    let mut rows: Vec<(u32, f64)> = Vec::new();
    for line in text.lines() {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 2 {
            continue;
        }
        let Ok(dia) = cols[0].parse::<f64>() else {
            continue;
        };
        if !dia.is_finite() || dia <= 0.0 {
            continue;
        }
        let Some(tool_num) = cols[1]
            .strip_prefix(['T', 't'])
            .and_then(|n| n.parse::<u32>().ok())
        else {
            continue;
        };
        rows.push((tool_num, dia));
    }

    let is_mils = units == Units::Inches && rows.iter().any(|r| r.1 >= 2.0);
    let mut map = HashMap::with_capacity(rows.len());
    for (tool_num, dia) in rows {
        let diameter_nm = if is_mils {
            inch_to_nm(dia * 0.001)
        } else {
            to_nm(dia, units)
        };
        map.insert(
            tool_num,
            AllegroToolRecord {
                tool_number: tool_num,
                diameter_nm,
                plated: None,
                tol_plus_nm: None,
                tol_minus_nm: None,
            },
        );
    }
    map
}

/// Parse PADS Layout `Drill Sizes Report` (`.rep` companion file, e.g. `drl01.rep`):
/// `<tool> <size> <x|-> <feed> <speed> <qty>`.
///
/// When `board_units` is `Units::Inches`, PADS reports drill sizes in **mils** (thousandths of an
/// inch); when `Units::Millimeters`, sizes are in millimeters.
pub fn parse_pads_drill_report(
    bytes: &[u8],
    board_units: Units,
) -> HashMap<u32, AllegroToolRecord> {
    let text = String::from_utf8_lossy(bytes);
    if !text.to_ascii_lowercase().contains("drill sizes report") {
        return HashMap::new();
    }
    let mut map = HashMap::new();
    for line in text.lines() {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 3 {
            continue;
        }
        let Ok(tool_num) = cols[0].parse::<u32>() else {
            continue;
        };
        let Ok(size_val) = cols[1].parse::<f64>() else {
            continue;
        };
        if tool_num == 0 || size_val <= 0.0 {
            continue;
        }
        let plated = match cols[2].to_ascii_lowercase().as_str() {
            "x" | "p" | "y" | "yes" | "plated" => Some(true),
            "-" | "n" | "no" | "npth" => Some(false),
            _ => None,
        };
        let diameter_nm = match board_units {
            Units::Inches => inch_to_nm(size_val * 0.001),
            Units::Millimeters => mm_to_nm(size_val),
        };
        map.insert(
            tool_num,
            AllegroToolRecord {
                tool_number: tool_num,
                diameter_nm,
                plated,
                tol_plus_nm: None,
                tol_minus_nm: None,
            },
        );
    }
    map
}

/// Scan the leading comments of a Gerber file for Cadence Allegro's
/// `G04 ================== begin FILE IDENTIFICATION RECORD` block.
pub fn parse_allegro_g04_header(bytes: &[u8]) -> Option<AllegroG04Header> {
    // Only scan the first 16 KiB of header comments
    let head = &bytes[..bytes.len().min(16_384)];
    let text = String::from_utf8_lossy(head);
    let mut in_record = false;
    let mut hdr = AllegroG04Header::default();
    let mut found = false;

    for raw_line in text.lines() {
        let line = raw_line.trim();
        let Some(rest) = line
            .strip_prefix("G04")
            .or_else(|| line.strip_prefix("g04"))
        else {
            if in_record {
                break;
            }
            continue;
        };
        let comment = rest.trim_end_matches('*').trim();
        if comment.contains("begin FILE IDENTIFICATION RECORD") {
            in_record = true;
            found = true;
            continue;
        }
        if comment.contains("end FILE IDENTIFICATION RECORD") {
            break;
        }
        if !in_record {
            continue;
        }
        if let Some((k, v)) = comment.split_once(':') {
            let key = k.trim();
            let val = v.trim();
            match key {
                "Layout Name" => hdr.layout_name = Some(val.to_owned()),
                "Film Name" => hdr.film_name = Some(val.to_owned()),
                "File Origin" => hdr.file_origin = Some(val.to_owned()),
                "Mode" => {
                    hdr.mode = if val.eq_ignore_ascii_case("Negative") {
                        Some(FilePolarity::Negative)
                    } else if val.eq_ignore_ascii_case("Positive") {
                        Some(FilePolarity::Positive)
                    } else {
                        hdr.mode
                    };
                }
                "Layer" if !val.is_empty() => {
                    hdr.layers.push(val.to_owned());
                }
                _ => {}
            }
        }
    }

    found.then_some(hdr)
}

/// Classify an Allegro `G04 FILE IDENTIFICATION RECORD` by highest-specificity primary class:
/// `ETCH/*` > `SOLDERMASK`/`PASTEMASK`/`SILKSCREEN` > `ASSEMBLY`/`FAB`/`DRILL` drawings >
/// `BOARD GEOMETRY/DESIGN_OUTLINE` alone.
pub fn classify_allegro_g04(hdr: &AllegroG04Header) -> Option<(LayerRole, FilePolarity)> {
    let mut best_rank: u8 = u8::MAX;
    let mut best_role: Option<LayerRole> = None;

    for entry in &hdr.layers {
        let upper = entry.to_ascii_uppercase();
        let (rank, role) = if let Some(sub) = upper.strip_prefix("ETCH/") {
            let role = if sub == "TOP" {
                LayerRole::Copper {
                    index: 1,
                    side: CopperSide::Top,
                    kind: None,
                }
            } else if sub == "BOTTOM" || sub == "BOT" {
                LayerRole::Copper {
                    index: 99, // Normalized later when total copper count is known
                    side: CopperSide::Bottom,
                    kind: None,
                }
            } else {
                let idx = extract_leading_layer_number(sub)
                    .or_else(|| {
                        hdr.film_name
                            .as_deref()
                            .map(|f| f.to_ascii_uppercase())
                            .and_then(|u| extract_film_layer_number(&u))
                    })
                    .or_else(|| extract_trailing_number(sub))
                    .unwrap_or(2);
                let kind = if sub.contains("GND")
                    || sub.contains("GROUND")
                    || sub.contains("PWR")
                    || sub.contains("POWER")
                    || sub.contains("VCC")
                    || sub.contains("VDD")
                    || sub.contains("PLANE")
                {
                    Some(pcb_ir::CopperKind::Plane)
                } else if sub.contains("SIG") || sub.contains("SIGNAL") {
                    Some(pcb_ir::CopperKind::Signal)
                } else {
                    None
                };
                LayerRole::Copper {
                    index: idx,
                    side: CopperSide::Inner,
                    kind,
                }
            };
            (1, role)
        } else if upper.contains("SOLDERMASK_TOP") {
            (
                2,
                LayerRole::SolderMask {
                    side: Side::Top,
                    index: 1,
                },
            )
        } else if upper.contains("SOLDERMASK_BOTTOM") {
            (
                2,
                LayerRole::SolderMask {
                    side: Side::Bottom,
                    index: 1,
                },
            )
        } else if upper.contains("PASTEMASK_TOP") || upper.contains("PASTE_TOP") {
            (2, LayerRole::Paste { side: Side::Top })
        } else if upper.contains("PASTEMASK_BOTTOM") || upper.contains("PASTE_BOT") {
            (2, LayerRole::Paste { side: Side::Bottom })
        } else if upper.contains("SILKSCREEN_TOP") {
            (
                2,
                LayerRole::Silkscreen {
                    side: Side::Top,
                    index: 1,
                },
            )
        } else if upper.contains("SILKSCREEN_BOTTOM") {
            (
                2,
                LayerRole::Silkscreen {
                    side: Side::Bottom,
                    index: 1,
                },
            )
        } else if upper.contains("ASSEMBLY_TOP") || upper.contains("ASSEMBLY_BOTTOM") {
            (3, LayerRole::Drawing(DrawingKind::Assembly))
        } else if upper.contains("FABRICATION") || upper.contains("FAB") {
            (3, LayerRole::Drawing(DrawingKind::Fabrication))
        } else if upper.contains("NCLEGEND") || upper.contains("DRILL") {
            (4, LayerRole::Drawing(DrawingKind::DrillMap))
        } else if upper.contains("Z-CTRL")
            || upper.contains("ZCTRL")
            || upper.contains("IMPEDANCE")
            || upper.contains("STACKUP_FIGURE")
            || upper.contains("DIMENSION")
            || upper.contains("ASSEMBLY_DETAIL")
            || upper.contains("ASSEMBLY_NOTES")
            || upper.contains("DRAWING")
            || upper.starts_with("MANUFACTURING/")
        {
            (5, LayerRole::Drawing(DrawingKind::Mechanical))
        } else if upper.contains("DESIGN_OUTLINE") || upper.contains("BOARD GEOMETRY/OUTLINE") {
            (6, LayerRole::Outline { edge_plated: false })
        } else if upper.contains("BOARD GEOMETRY/CUTOUT") {
            (7, LayerRole::Cutout)
        } else if upper.contains("ROUTE KEEPOUT")
            || upper.contains("PACKAGE KEEPOUT")
            || upper.contains("KEEPOUT")
        {
            (7, LayerRole::KeepOut)
        } else {
            continue;
        };

        if rank < best_rank {
            best_rank = rank;
            best_role = Some(role);
        }
    }

    // Refine drawing vs outline using Film Name when no physical imaging layer (rank <= 2) matched.
    if best_rank >= 4
        && let Some(film) = &hdr.film_name
    {
        let u = film.to_ascii_uppercase();
        if u.contains("PASTE_TOP") || u.contains("PASTEMASK_TOP") {
            best_role = Some(LayerRole::Paste { side: Side::Top });
        } else if u.contains("PASTE_BOT") || u.contains("PASTEMASK_BOT") {
            best_role = Some(LayerRole::Paste { side: Side::Bottom });
        } else if u == "OUTLINE" || u == "BOARD_OUTLINE" || u == "BOARD-OUTLINE" {
            best_role = Some(LayerRole::Outline { edge_plated: false });
        } else if best_rank >= 6 && (u.contains("CUTOUT") || u == "NCROUTE") {
            best_role = Some(LayerRole::Cutout);
        } else if best_rank >= 6
            && (u.contains("KEEPOUT") || u.contains("KEEP_OUT") || u.contains("KEEP-OUT"))
        {
            best_role = Some(LayerRole::KeepOut);
        } else if u.contains("PANEL") {
            best_role = Some(LayerRole::Drawing(DrawingKind::Array));
        } else if u.starts_with("FAB")
            || u.ends_with("_FAB")
            || u.ends_with("-FAB")
            || u.contains("FABDWG")
            || u.contains("FABRICATION")
        {
            best_role = Some(LayerRole::Drawing(DrawingKind::Fabrication));
        } else if u.starts_with("ASSY") || u.contains("ASSEMBLY") {
            best_role = Some(LayerRole::Drawing(DrawingKind::Assembly));
        } else if best_rank >= 6
            && (u.contains("MASTERDRAWING")
                || u.contains("Z-CTRL")
                || u.contains("ZCTRL")
                || u.contains("IMPEDANCE")
                || u.contains("MECH")
                || u.contains("DRAWING"))
        {
            best_role = Some(LayerRole::Drawing(DrawingKind::Mechanical));
        }
    }

    let role = best_role?;
    let pol = if matches!(role, LayerRole::SolderMask { .. }) {
        // Allegro SOLDERMASK films contain mask openings (PIN/VIA SOLDERMASK_*):
        // `Mode: Positive` plots openings as dark -> semantic FilePolarity::Negative (absence of resist).
        // `Mode: Negative` inverts the plot -> semantic FilePolarity::Positive (presence of resist).
        match hdr.mode {
            Some(FilePolarity::Negative) => FilePolarity::Positive,
            Some(FilePolarity::Positive) | None => FilePolarity::Negative,
        }
    } else {
        hdr.mode.unwrap_or(FilePolarity::Positive)
    };
    Some((role, pol))
}

/// Optional IPC-D-356A header hint (e.g., total copper layer count from `BOARD LAYER INFORMATION`).
pub fn parse_ipc356_copper_count(bytes: &[u8]) -> Option<u16> {
    let text = String::from_utf8_lossy(&bytes[..bytes.len().min(32_768)]);
    let mut max_layer: u16 = 0;
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("C  ") {
            // Common Allegro IPC-D-356A comment: "C  LAYER 1 = TOP" or "C  1  TOP"
            let upper = rest.to_ascii_uppercase();
            if upper.contains("ETCH") || upper.contains("LAYER") {
                for tok in upper.split_whitespace() {
                    if let Ok(n) = tok.parse::<u16>()
                        && (1..=64).contains(&n)
                    {
                        max_layer = max_layer.max(n);
                    }
                }
            }
        }
    }
    (max_layer > 0).then_some(max_layer)
}

/// Extract leading layer number from Allegro `ETCH/` sublayer names like `L2_GROUND`,
/// `L10_SIGNAL`, `LAYER3`, `LYR4_PWR`.
fn extract_leading_layer_number(s: &str) -> Option<u16> {
    for pfx in [
        "LAYER_", "LAYER-", "LAYER", "LYR_", "LYR-", "LYR", "L_", "L-", "L",
    ] {
        if let Some(rest) = s.strip_prefix(pfx) {
            let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
            if !digits.is_empty()
                && let Ok(n) = digits.parse::<u16>()
                && (1..=64).contains(&n)
            {
                return Some(n);
            }
        }
    }
    None
}

/// Extract layer number from Allegro `Film Name:` such as `L3-POWER`, `MAINB_L4`, `05_PWR`.
fn extract_film_layer_number(film_upper: &str) -> Option<u16> {
    if let Some(n) = extract_leading_layer_number(film_upper) {
        return Some(n);
    }
    for tok in film_upper.split(['_', '-', ' ']) {
        if let Some(n) = extract_leading_layer_number(tok) {
            return Some(n);
        }
    }
    None
}

fn extract_trailing_number(s: &str) -> Option<u16> {
    let digits: String = s
        .chars()
        .rev()
        .take_while(|c| c.is_ascii_digit())
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    if digits.is_empty() {
        None
    } else {
        digits.parse::<u16>().ok()
    }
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

    #[test]
    fn allegro_assembly_ranks_above_design_outline() {
        let hdr = AllegroG04Header {
            layers: vec![
                "PACKAGE GEOMETRY/ASSEMBLY_BOTTOM".into(),
                "BOARD GEOMETRY/DESIGN_OUTLINE".into(),
            ],
            mode: Some(FilePolarity::Positive),
            ..Default::default()
        };
        let (role, pol) = classify_allegro_g04(&hdr).unwrap();
        assert_eq!(role, LayerRole::Drawing(DrawingKind::Assembly));
        assert_eq!(pol, FilePolarity::Positive);
    }

    #[test]
    fn parses_nc_param_3_5_metric_no_suppression() {
        let sample = b"INTEGER-PLACES 3\nDECIMAL-PLACES 5\nOUTPUT-UNITS METRIC\nSUPPRESS-LEAD-ZEROES NO\nSUPPRESS-TRAIL-ZEROES NO\n";
        let p = parse_nc_param(sample);
        let fmt = p.to_excellon_format().unwrap();
        assert_eq!(fmt.units, Units::Millimeters);
        assert_eq!(fmt.integer_digits, 3);
        assert_eq!(fmt.decimal_digits, 5);
        assert_eq!(fmt.zero_suppression, ZeroSuppression::None);
    }

    #[test]
    fn allegro_soldermask_positive_mode_maps_to_semantic_negative_polarity() {
        let pos_film = AllegroG04Header {
            film_name: Some("SOLDERMASK_TOP".into()),
            layers: vec![
                "PIN/SOLDERMASK_TOP".into(),
                "VIA CLASS/SOLDERMASK_TOP".into(),
            ],
            mode: Some(FilePolarity::Positive),
            ..Default::default()
        };
        let (role, pol) = classify_allegro_g04(&pos_film).unwrap();
        assert_eq!(
            role,
            LayerRole::SolderMask {
                side: Side::Top,
                index: 1
            }
        );
        assert_eq!(pol, FilePolarity::Negative);

        let neg_film = AllegroG04Header {
            mode: Some(FilePolarity::Negative),
            ..pos_film
        };
        let (_, pol_neg) = classify_allegro_g04(&neg_film).unwrap();
        assert_eq!(pol_neg, FilePolarity::Positive);
    }

    #[test]
    fn parse_nc_tools_auto_english_mils_scales_to_mils_not_inches() {
        let english_mils =
            b"10.00 P T01 0.00 0.00\n40.00 P T02 1.00 1.00\n52.00 P T03 0.00 0.00\n125.00 N T04 2.00 2.00\n";
        let tools = parse_nc_tools_auto(english_mils, Units::Inches);
        assert_eq!(tools.len(), 4);
        assert_eq!(tools[&1].diameter_nm, 254_000); // 10 mil = 0.254 mm
        assert_eq!(tools[&1].plated, Some(true));
        assert_eq!(tools[&2].diameter_nm, 1_016_000); // 40 mil = 1.016 mm
        assert_eq!(tools[&2].tol_plus_nm, Some(25_400)); // 1 mil
        assert_eq!(tools[&2].tol_minus_nm, Some(25_400));
        assert_eq!(tools[&3].diameter_nm, 1_320_800); // 52 mil = 1.3208 mm
        assert_eq!(tools[&4].diameter_nm, 3_175_000); // 125 mil = 3.175 mm
        assert_eq!(tools[&4].plated, Some(false));
        assert_eq!(tools[&4].tol_plus_nm, Some(50_800)); // 2 mil

        // Small inch values stay in inches
        let english_inches = b"0.010 P T01 0.001 0.001\n0.125 N T02 0.002 0.002\n";
        let inch_tools = parse_nc_tools_auto(english_inches, Units::Inches);
        assert_eq!(inch_tools[&1].diameter_nm, 254_000);
        assert_eq!(inch_tools[&2].diameter_nm, 3_175_000);

        // Metric values stay in millimeters (even >= 2.0 mm)
        let metric = b"0.300 P T01 0.05 0.05\n3.200 N T02 0.10 0.10\n";
        let mm_tools = parse_nc_tools_auto(metric, Units::Millimeters);
        assert_eq!(mm_tools[&1].diameter_nm, 300_000);
        assert_eq!(mm_tools[&2].diameter_nm, 3_200_000);
    }
}
