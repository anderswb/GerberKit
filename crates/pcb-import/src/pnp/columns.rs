//! Multi-EDA Pick-and-Place column header mapping, positional layout inference, and side/mount parsers.

use pcb_ir::{MountType, Side};

use super::tokenize::Delimiter;
use super::units::{PnpUnit, extract_header_unit, parse_coord_nm, parse_rotation_udeg};

#[derive(Debug, Clone, Default)]
pub(super) struct ColumnMap {
    pub refdes: usize,
    pub mid_x: usize,
    pub mid_y: usize,
    pub ref_x: Option<usize>,
    pub ref_y: Option<usize>,
    pub pad_x: Option<usize>,
    pub pad_y: Option<usize>,
    pub rotation: Option<usize>,
    pub side: Option<usize>,
    pub side_is_mirror: bool,
    pub footprint: Option<usize>,
    pub value: Option<usize>,
    pub comment: Option<usize>,
    pub mpn: Option<usize>,
    pub mount: Option<usize>,
    pub height: Option<usize>,
    /// Join unquoted whitespace tokens in the trailing Value/Comment column (Allegro/Altium `.txt`).
    pub join_trailing_value_from: Option<usize>,
    /// Eagle `.mnt`/`.mnb` positional rows where middle tokens `4..len-1` form Value and `len-1` is Package.
    pub eagle_trailing_package: bool,
}

pub(super) fn extract_value_or_comment(tokens: &[String], cmap: &ColumnMap) -> Option<String> {
    if let Some(join_from) = cmap.join_trailing_value_from
        && join_from < tokens.len()
    {
        let joined = tokens[join_from..].join(" ");
        let trimmed = joined.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_owned());
        }
    }
    if let Some(vi) = cmap.value
        && let Some(v) = tokens.get(vi).map(|s| s.trim())
        && !v.is_empty()
    {
        return Some(v.to_owned());
    }
    if let Some(ci) = cmap.comment
        && let Some(c) = tokens.get(ci).map(|s| s.trim())
        && !c.is_empty()
    {
        return Some(c.to_owned());
    }
    None
}

pub(super) fn is_comment_line(trimmed: &str, delim: Delimiter) -> bool {
    if trimmed.starts_with('#') || trimmed.starts_with('*') || trimmed.starts_with("//") {
        return true;
    }
    if delim != Delimiter::Semicolon && trimmed.starts_with(';') {
        return true;
    }
    if delim == Delimiter::Bang && (trimmed.starts_with("J!") || trimmed.starts_with("j!")) {
        return true;
    }
    false
}

pub(super) fn try_map_header_row(
    tokens: &[String],
    delim: Delimiter,
) -> Option<(ColumnMap, Option<PnpUnit>)> {
    if tokens.len() < 3 {
        return None;
    }

    let mut refdes: Option<usize> = None;
    let mut fallback_refdes: Option<usize> = None;
    let mut mid_x: Option<usize> = None;
    let mut mid_y: Option<usize> = None;
    let mut ref_x: Option<usize> = None;
    let mut ref_y: Option<usize> = None;
    let mut pad_x: Option<usize> = None;
    let mut pad_y: Option<usize> = None;
    let mut rotation: Option<usize> = None;
    let mut side: Option<usize> = None;
    let mut side_is_mirror = false;
    let mut footprint: Option<usize> = None;
    let mut fallback_footprint: Option<usize> = None;
    let mut value: Option<usize> = None;
    let mut comment: Option<usize> = None;
    let mut mpn: Option<usize> = None;
    let mut mount: Option<usize> = None;
    let mut height: Option<usize> = None;
    let mut header_unit: Option<PnpUnit> = None;

    for (idx, cell) in tokens.iter().enumerate() {
        let (base, col_unit) = extract_header_unit(cell);
        let norm: String = base
            .chars()
            .filter(char::is_ascii_alphanumeric)
            .map(|c| c.to_ascii_lowercase())
            .collect();
        if norm.is_empty() {
            continue;
        }

        match norm.as_str() {
            "designator" | "refdes" | "ref" | "reference" | "compname" | "partref"
                if refdes.is_none() =>
            {
                refdes = Some(idx);
            }
            "part" | "component" | "comp" | "name" if fallback_refdes.is_none() => {
                fallback_refdes = Some(idx);
            }
            "midx" | "posx" | "centerx" | "centrex" | "x" | "xcoord" | "xcoordinate"
            | "xposition" | "xloc" | "xlocation" | "symcenterx" | "symx" | "originx"
            | "locationx" | "coordx"
                if mid_x.is_none() =>
            {
                mid_x = Some(idx);
                if header_unit.is_none() {
                    header_unit = col_unit;
                }
            }
            "midy" | "posy" | "centery" | "centrey" | "y" | "ycoord" | "ycoordinate"
            | "yposition" | "yloc" | "ylocation" | "symcentery" | "symy" | "originy"
            | "locationy" | "coordy"
                if mid_y.is_none() =>
            {
                mid_y = Some(idx);
                if header_unit.is_none() {
                    header_unit = col_unit;
                }
            }
            "refx" | "referencex" => ref_x = Some(idx),
            "refy" | "referencey" => ref_y = Some(idx),
            "padx" | "pad1x" | "pin1x" => pad_x = Some(idx),
            "pady" | "pad1y" | "pin1y" => pad_y = Some(idx),
            "rotation" | "rot" | "angle" | "orientation" | "orient" | "symrotate" | "deg"
            | "degrees"
                if rotation.is_none() =>
            {
                rotation = Some(idx);
            }
            "layer" | "side" | "tb" | "topbottom" | "boardside" => {
                side = Some(idx);
                side_is_mirror = false;
            }
            "mirror" | "symmirror" | "mirrored" | "flipped" if side.is_none() => {
                side = Some(idx);
                side_is_mirror = true;
            }
            "footprint" | "package" | "pkg" | "pattern" | "symname" | "symbol" | "decal"
            | "cell"
                if footprint.is_none() =>
            {
                footprint = Some(idx);
            }
            "description" | "desc" if fallback_footprint.is_none() => {
                fallback_footprint = Some(idx);
            }
            "value" | "val" | "compvalue" | "partvalue" if value.is_none() => {
                value = Some(idx);
            }
            "comment" | "comments" if comment.is_none() => {
                comment = Some(idx);
            }
            "mpn" | "partnumber" | "mfgpart" | "manufacturerpartnumber" | "pn" if mpn.is_none() => {
                mpn = Some(idx);
            }
            "mount" | "type" | "smd" | "technology" | "mounttype" if mount.is_none() => {
                mount = Some(idx);
            }
            "height" | "standoff" if height.is_none() => {
                height = Some(idx);
            }
            _ => {}
        }
    }

    let refdes_idx = refdes.or(fallback_refdes)?;
    let mx_idx = mid_x?;
    let my_idx = mid_y?;
    if refdes_idx == mx_idx || refdes_idx == my_idx || mx_idx == my_idx {
        return None;
    }

    let final_footprint = footprint.or(fallback_footprint);
    let max_mapped = [
        Some(refdes_idx),
        Some(mx_idx),
        Some(my_idx),
        ref_x,
        ref_y,
        pad_x,
        pad_y,
        rotation,
        side,
        final_footprint,
        value,
        comment,
        mpn,
        mount,
        height,
    ]
    .into_iter()
    .flatten()
    .max()
    .unwrap_or(0);

    let join_trailing_value_from = (delim == Delimiter::Whitespace
        && max_mapped + 1 == tokens.len()
        && (value == Some(max_mapped) || comment == Some(max_mapped)))
    .then_some(max_mapped);

    Some((
        ColumnMap {
            refdes: refdes_idx,
            mid_x: mx_idx,
            mid_y: my_idx,
            ref_x,
            ref_y,
            pad_x,
            pad_y,
            rotation,
            side,
            side_is_mirror,
            footprint: final_footprint,
            value,
            comment,
            mpn,
            mount,
            height,
            join_trailing_value_from,
            eagle_trailing_package: false,
        },
        header_unit,
    ))
}

pub(super) fn infer_positional_map(
    tokens: &[String],
    is_geda_xy: bool,
    is_eagle_mnt: bool,
    unit: PnpUnit,
    comma_dec: bool,
) -> Option<ColumnMap> {
    if tokens.len() < 4 || !is_plausible_refdes(&tokens[0]) {
        return None;
    }

    // 1. Header-less Altium 11-column: Designator, Footprint, MidX, MidY, RefX, RefY, PadX, PadY, Layer, Rot[, Comment]
    if tokens.len() >= 10
        && parse_coord_nm(&tokens[2], unit, comma_dec).is_some()
        && parse_coord_nm(&tokens[3], unit, comma_dec).is_some()
        && parse_side_strict(&tokens[8]).is_some()
    {
        return Some(ColumnMap {
            refdes: 0,
            footprint: Some(1),
            mid_x: 2,
            mid_y: 3,
            ref_x: Some(4),
            ref_y: Some(5),
            pad_x: Some(6),
            pad_y: Some(7),
            side: Some(8),
            rotation: Some(9),
            comment: (tokens.len() > 10).then_some(10),
            ..ColumnMap::default()
        });
    }

    // 2. Header-less gEDA `.xy` or KiCad 7-column (`Ref, <1>, <2>, X, Y, Rot, Side`)
    if tokens.len() >= 7
        && parse_coord_nm(&tokens[3], unit, comma_dec).is_some()
        && parse_coord_nm(&tokens[4], unit, comma_dec).is_some()
        && (parse_side_strict(&tokens[6]).is_some()
            || parse_rotation_udeg(&tokens[5], comma_dec).is_some())
    {
        let (footprint, value) = if is_geda_xy {
            (Some(1), Some(2))
        } else {
            (Some(2), Some(1))
        };
        return Some(ColumnMap {
            refdes: 0,
            mid_x: 3,
            mid_y: 4,
            rotation: Some(5),
            side: parse_side_strict(&tokens[6]).map(|_| 6),
            footprint,
            value,
            ..ColumnMap::default()
        });
    }

    // 3. `Ref, X, Y, ...` (Eagle `.mnt`/`.mnb` `Ref X Y Rot Value Package`, JLCPCB 5-col, generic)
    if parse_coord_nm(&tokens[1], unit, comma_dec).is_some()
        && parse_coord_nm(&tokens[2], unit, comma_dec).is_some()
    {
        if tokens.len() == 5
            && parse_side_strict(&tokens[3]).is_some()
            && parse_rotation_udeg(&tokens[4], comma_dec).is_some()
        {
            return Some(ColumnMap {
                refdes: 0,
                mid_x: 1,
                mid_y: 2,
                side: Some(3),
                rotation: Some(4),
                ..ColumnMap::default()
            });
        }
        parse_rotation_udeg(&tokens[3], comma_dec)?;
        return Some(match tokens.len() {
            4 => ColumnMap {
                refdes: 0,
                mid_x: 1,
                mid_y: 2,
                rotation: Some(3),
                ..ColumnMap::default()
            },
            5 => {
                if parse_side_strict(&tokens[4]).is_some() {
                    ColumnMap {
                        refdes: 0,
                        mid_x: 1,
                        mid_y: 2,
                        rotation: Some(3),
                        side: Some(4),
                        ..ColumnMap::default()
                    }
                } else {
                    ColumnMap {
                        refdes: 0,
                        mid_x: 1,
                        mid_y: 2,
                        rotation: Some(3),
                        footprint: Some(4),
                        ..ColumnMap::default()
                    }
                }
            }
            6 => {
                if parse_side_strict(&tokens[5]).is_some() {
                    ColumnMap {
                        refdes: 0,
                        mid_x: 1,
                        mid_y: 2,
                        rotation: Some(3),
                        footprint: Some(4),
                        side: Some(5),
                        ..ColumnMap::default()
                    }
                } else {
                    // Eagle `.mnt`/`.mnb`: `Ref X Y Rot Value Package`
                    ColumnMap {
                        refdes: 0,
                        mid_x: 1,
                        mid_y: 2,
                        rotation: Some(3),
                        value: Some(4),
                        footprint: Some(5),
                        eagle_trailing_package: is_eagle_mnt,
                        ..ColumnMap::default()
                    }
                }
            }
            _ => {
                if parse_side_strict(&tokens[6]).is_some() {
                    ColumnMap {
                        refdes: 0,
                        mid_x: 1,
                        mid_y: 2,
                        rotation: Some(3),
                        value: Some(4),
                        footprint: Some(5),
                        side: Some(6),
                        ..ColumnMap::default()
                    }
                } else {
                    ColumnMap {
                        refdes: 0,
                        mid_x: 1,
                        mid_y: 2,
                        rotation: Some(3),
                        value: Some(4),
                        footprint: Some(tokens.len() - 1),
                        eagle_trailing_package: true,
                        ..ColumnMap::default()
                    }
                }
            }
        });
    }

    None
}

/// Checks whether `s` looks like a standard PCB reference designator (`R1`, `C103`, `U4`, `LED1`, `J1_A`).
pub fn is_plausible_refdes(s: &str) -> bool {
    let t = s.trim();
    if t.len() < 2 || t.len() > 16 {
        return false;
    }
    let bytes = t.as_bytes();
    if !bytes[0].is_ascii_alphabetic() {
        return false;
    }
    let has_digit = bytes.iter().any(u8::is_ascii_digit);
    let all_valid = bytes
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'));
    has_digit && all_valid
}

/// Parse per-row side identifiers (`#12`):
/// `t`/`top`/`f`/`front`/`f.cu` -> `Side::Top`; `b`/`bot`/`bottom`/`back`/`b.cu` -> `Side::Bottom`.
pub fn parse_side_strict(raw: &str) -> Option<Side> {
    let low = raw.trim().to_ascii_lowercase();
    let stripped = low
        .strip_suffix(" layer")
        .or_else(|| low.strip_suffix("_layer"))
        .or_else(|| low.strip_suffix("-layer"))
        .or_else(|| low.strip_suffix(" side"))
        .or_else(|| low.strip_suffix("_side"))
        .unwrap_or(&low)
        .trim();

    match stripped {
        "t" | "top" | "toplayer" | "f" | "front" | "f.cu" | "f_cu" | "fcu" | "topcopper"
        | "component" => Some(Side::Top),
        "b" | "bot" | "bottom" | "bottomlayer" | "back" | "b.cu" | "b_cu" | "bcu"
        | "bottomcopper" | "solder" => Some(Side::Bottom),
        _ => None,
    }
}

pub(super) fn parse_mirror_side(raw: &str) -> Option<Side> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "yes" | "y" | "true" | "1" | "m" | "mirrored" => Some(Side::Bottom),
        "no" | "n" | "false" | "0" | "" | "unmirrored" => Some(Side::Top),
        other => parse_side_strict(other),
    }
}

pub(super) fn parse_mount_token(raw: &str) -> Option<MountType> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "smd" | "smt" | "surface" | "surfacemount" => Some(MountType::Smd),
        "th" | "tht" | "thr" | "through" | "throughhole" | "through-hole" | "pth" => {
            Some(MountType::ThroughHole)
        }
        "pressfit" | "press-fit" => Some(MountType::Pressfit),
        "other" => Some(MountType::Other),
        _ => None,
    }
}
