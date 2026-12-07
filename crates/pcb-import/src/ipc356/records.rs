//! Level-1 fixed-column and Level-2 anchor-fallback record parsers, coordinate decoders, and line normalizers.

use pcb_ir::coords::{inch_to_nm, mm_to_nm};
use pcb_ir::{
    AssignedProbe, Ipc356RecordKind, Ipc356TestAccess, NetlistHole, NetlistPadShape,
    PanelImageTransform, PointNm, SolderMaskCode, SymbolInterner, WarningCategory, WarningSeverity,
};

use crate::Units;

use super::{DiagCollector, UnitsMode};

pub(super) struct ParsedTestRecord {
    pub(super) raw_net: String,
    pub(super) component: Option<String>,
    pub(super) pin: Option<String>,
    pub(super) is_via: bool,
    pub(super) is_midpoint: bool,
    pub(super) position_nm: PointNm,
    pub(super) hole: Option<NetlistHole>,
    pub(super) access: Ipc356TestAccess,
    pub(super) span: Option<(u16, u16)>,
    pub(super) pad_shape: NetlistPadShape,
    pub(super) rotation_udeg: Option<i32>,
    pub(super) solder_mask: Option<SolderMaskCode>,
    pub(super) parse_level: u8,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn parse_test_record(
    line: &str,
    opcode: u16,
    kind: Ipc356RecordKind,
    units: UnitsMode,
    is_rev_b: bool,
    force_level2: bool,
    line_no: u32,
    interner: &mut SymbolInterner,
    diag: &mut DiagCollector<'_>,
) -> Option<ParsedTestRecord> {
    if !force_level2
        && let Some(rec) =
            try_parse_level1(line, opcode, kind, units, is_rev_b, line_no, interner, diag)
    {
        return Some(rec);
    }

    if let Some((rec, shift)) = try_parse_level2(line, opcode, kind, units, line_no, diag) {
        diag.emit(
            "W-SHIFT",
            WarningSeverity::Warning,
            WarningCategory::Syntax,
            Some(line_no),
            format!("Record required Level 2 anchor parse (column shift {shift:+})"),
        );
        return Some(rec);
    }

    diag.emit(
        "E-RECORD",
        WarningSeverity::Error,
        WarningCategory::Syntax,
        Some(line_no),
        "Unable to recover access and coordinates from test record".into(),
    );
    None
}

#[allow(clippy::too_many_arguments)]
fn try_parse_level1(
    line: &str,
    opcode: u16,
    kind: Ipc356RecordKind,
    units: UnitsMode,
    is_rev_b: bool,
    line_no: u32,
    interner: &mut SymbolInterner,
    diag: &mut DiagCollector<'_>,
) -> Option<ParsedTestRecord> {
    // Validate Level 1 anchors (§12): col 39 = 'A' + 2 digits, col 42 = 'X', col 50 = 'Y', col 33 = 'D' or ' '
    let col33 = slice_cols(line, 33, 33);
    if !col33.is_empty() && col33 != " " && !col33.eq_ignore_ascii_case("D") {
        return None;
    }
    if !slice_cols(line, 39, 39).eq_ignore_ascii_case("A") {
        return None;
    }
    let acc_digits = slice_cols(line, 40, 41);
    let acc_num: u16 = acc_digits.trim().parse().ok()?;
    if acc_digits.len() != 2 || !acc_digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if !slice_cols(line, 42, 42).eq_ignore_ascii_case("X")
        || !slice_cols(line, 50, 50).eq_ignore_ascii_case("Y")
    {
        return None;
    }

    let (x_nm, x_clamped) = parse_coord_field(slice_cols(line, 43, 49), units)?;
    let (y_nm, y_clamped) = parse_coord_field(slice_cols(line, 51, 57), units)?;
    if x_clamped || y_clamped {
        diag.emit(
            "W-CLAMP",
            WarningSeverity::Warning,
            WarningCategory::Syntax,
            Some(line_no),
            "Coordinate hit 6-digit clamp (±999999)".into(),
        );
    }

    let raw_net = slice_cols(line, 4, 17).trim().to_owned();
    let ref_raw = slice_cols(line, 21, 26).trim();
    let pin_raw = slice_cols(line, 28, 31).trim();
    let is_via = ref_raw.eq_ignore_ascii_case("VIA");
    let component = clean_ref_or_pin(ref_raw);
    let pin = clean_ref_or_pin(pin_raw);
    let is_midpoint = slice_cols(line, 32, 32).eq_ignore_ascii_case("M");

    // Hole (cols 33-38)
    let hole = if col33.eq_ignore_ascii_case("D") {
        let (dia_nm, clamped) = parse_size_field(slice_cols(line, 34, 37), units)?;
        if clamped {
            diag.emit(
                "W-CLAMP",
                WarningSeverity::Warning,
                WarningCategory::Syntax,
                Some(line_no),
                "Hole diameter hit 4-digit clamp (9999)".into(),
            );
        }
        let plating = match slice_cols(line, 38, 38)
            .trim()
            .to_ascii_uppercase()
            .as_str()
        {
            "P" => true,
            "U" => false,
            _ => !matches!(kind, Ipc356RecordKind::ToolingHole),
        };
        Some(NetlistHole {
            diameter_nm: dia_nm,
            plated: plating,
            clamped_max: clamped,
        })
    } else {
        None
    };

    // Optional feature size / rotation / soldermask (cols 58-74)
    let tail_58 = slice_from(line, 58);
    let (pad_shape, rotation_udeg, solder_mask) =
        parse_feature_tail(line, tail_58, units, is_rev_b, line_no, interner, diag);

    // 307 blind/buried via span (cols 75-80: LnnLnn)
    let span = if opcode == 307 {
        parse_layer_span(slice_cols(line, 75, 80))
    } else {
        None
    };

    let access = if let Some((from, to)) = span {
        Ipc356TestAccess::Span { from, to }
    } else if acc_num == 0 {
        Ipc356TestAccess::BothSides
    } else {
        Ipc356TestAccess::Layer(acc_num)
    };

    Some(ParsedTestRecord {
        raw_net,
        component,
        pin,
        is_via,
        is_midpoint,
        position_nm: PointNm::new(x_nm, y_nm),
        hole,
        access,
        span,
        pad_shape,
        rotation_udeg,
        solder_mask,
        parse_level: 1,
    })
}

fn try_parse_level2(
    line: &str,
    opcode: u16,
    kind: Ipc356RecordKind,
    units: UnitsMode,
    line_no: u32,
    diag: &mut DiagCollector<'_>,
) -> Option<(ParsedTestRecord, isize)> {
    let bytes = line.as_bytes();
    // Search for `A\d\d\s*X[ +-]?\s*\d` starting around column 18 (0-based 17)
    let search_start = 17.min(bytes.len());
    let mut anchor_pos = None;
    for i in search_start..bytes.len() {
        if (bytes[i] == b'A' || bytes[i] == b'a')
            && i + 3 < bytes.len()
            && bytes[i + 1].is_ascii_digit()
            && bytes[i + 2].is_ascii_digit()
        {
            let mut j = i + 3;
            while j < bytes.len() && (bytes[j] == b' ' || bytes[j] == b'\t') {
                j += 1;
            }
            if j < bytes.len() && (bytes[j] == b'X' || bytes[j] == b'x') {
                let mut k = j + 1;
                while k < bytes.len() && (bytes[k] == b' ' || bytes[k] == b'\t') {
                    k += 1;
                }
                if k < bytes.len() && matches!(bytes[k], b'+' | b'-') {
                    k += 1;
                }
                while k < bytes.len() && (bytes[k] == b' ' || bytes[k] == b'\t') {
                    k += 1;
                }
                if k < bytes.len() && bytes[k].is_ascii_digit() {
                    anchor_pos = Some(i);
                    break;
                }
            }
        }
    }
    let anchor = anchor_pos?;
    let shift = (anchor as isize + 1) - 39;

    // Check for hole prefix `D[ \d]{1,5}[PU ]?` immediately before anchor
    let mut head_end = anchor;
    let mut hole: Option<NetlistHole> = None;
    let prefix = &line[..anchor];
    if let Some(d_pos) = prefix.rfind(['D', 'd'])
        && d_pos >= 4
        && anchor - d_pos <= 8
    {
        let hole_slice = &prefix[d_pos + 1..];
        let trimmed = hole_slice.trim();
        let (num_part, plate_ch) = if let Some(last) = trimmed.chars().last()
            && matches!(last, 'P' | 'p' | 'U' | 'u')
        {
            (
                &trimmed[..trimmed.len() - 1],
                Some(last.to_ascii_uppercase()),
            )
        } else {
            (trimmed, None)
        };
        if let Some((dia_nm, clamped)) = parse_size_field(num_part, units) {
            let plated = match plate_ch {
                Some('P') => true,
                Some('U') => false,
                _ => !matches!(kind, Ipc356RecordKind::ToolingHole),
            };
            hole = Some(NetlistHole {
                diameter_nm: dia_nm,
                plated,
                clamped_max: clamped,
            });
            head_end = d_pos;
        }
    }

    // Parse head (cols 4..head_end): net, refdes, pin, optional trailing M
    let head = if head_end > 3 { &line[3..head_end] } else { "" };
    let head_trimmed = head.trim_end();
    let (head_no_m, is_midpoint) = if let Some(stripped) = head_trimmed.strip_suffix(['M', 'm'])
        && (stripped.is_empty()
            || stripped.ends_with(char::is_whitespace)
            || head_end == anchor && head.ends_with(['M', 'm']) && stripped.ends_with([' ', '-']))
    {
        (stripped.trim(), true)
    } else {
        (head_trimmed.trim(), false)
    };

    let mut head_parts = head_no_m.splitn(2, char::is_whitespace);
    let raw_net = head_parts.next().unwrap_or("").trim().to_owned();
    let rest_head = head_parts.next().unwrap_or("").trim();
    let (ref_raw, pin_raw) = if let Some((r, p)) = rest_head.rsplit_once('-') {
        (r.trim(), p.trim())
    } else {
        (rest_head, "")
    };
    let is_via = ref_raw.eq_ignore_ascii_case("VIA");
    let component = clean_ref_or_pin(ref_raw);
    let pin = clean_ref_or_pin(pin_raw);

    // Parse tail starting at anchor: A## X[+-]###### Y?[+-]###### [X#### [Y####] [R###]] [S#] [L##L##]
    let acc_num: u16 = line[anchor + 1..anchor + 3].parse().ok()?;
    let mut cur = &line[anchor + 3..];
    cur = cur.trim_start();
    cur = cur.strip_prefix(['X', 'x'])?;
    let (x_nm, x_clamped, rest_after_x) = consume_coord(cur, units)?;
    cur = rest_after_x.trim_start();
    // Optional Y marker (handles missing Y marker like `X+009750+062880`)
    if let Some(after_y) = cur.strip_prefix(['Y', 'y']) {
        cur = after_y;
    }
    let (y_nm, y_clamped, rest_after_y) = consume_coord(cur, units)?;
    if x_clamped || y_clamped {
        diag.emit(
            "W-CLAMP",
            WarningSeverity::Warning,
            WarningCategory::Syntax,
            Some(line_no),
            "Coordinate hit 6-digit clamp (±999999)".into(),
        );
    }

    // Parse optional pad size / rotation / soldermask / span from rest_after_y
    let mut pad_x: Option<i64> = None;
    let mut pad_y: Option<i64> = None;
    let mut rotation_udeg: Option<i32> = None;
    let mut solder_mask: Option<SolderMaskCode> = None;
    let mut span: Option<(u16, u16)> = None;

    let mut tail = rest_after_y.trim_start();
    if let Some(r) = tail.strip_prefix(['X', 'x'])
        && let Some((v, _, next)) = consume_unsigned_size(r, units)
    {
        pad_x = Some(v);
        tail = next.trim_start();
    }
    if let Some(r) = tail.strip_prefix(['Y', 'y']) {
        if let Some((v, _, next)) = consume_unsigned_size(r, units) {
            pad_y = Some(v);
            tail = next.trim_start();
        } else {
            tail = r.trim_start();
        }
    }
    if let Some(r) = tail.strip_prefix(['R', 'r'])
        && let Some((deg, next)) = consume_uint(r, 3)
    {
        rotation_udeg = Some(decode_rotation_udeg(deg, units, line_no, diag));
        tail = next.trim_start();
    }
    if let Some(r) = tail.strip_prefix(['S', 's'])
        && let Some(ch) = r.chars().next()
    {
        solder_mask = parse_mask_char(ch);
        if solder_mask.is_some() {
            tail = r[1..].trim_start();
        }
    }
    if opcode == 307 {
        span = parse_layer_span(tail);
    }

    let pad_shape = classify_pad_shape(pad_x, pad_y);
    let access = if let Some((from, to)) = span {
        Ipc356TestAccess::Span { from, to }
    } else if acc_num == 0 {
        Ipc356TestAccess::BothSides
    } else {
        Ipc356TestAccess::Layer(acc_num)
    };

    Some((
        ParsedTestRecord {
            raw_net,
            component,
            pin,
            is_via,
            is_midpoint,
            position_nm: PointNm::new(x_nm, y_nm),
            hole,
            access,
            span,
            pad_shape,
            rotation_udeg,
            solder_mask,
            parse_level: 2,
        },
        shift,
    ))
}

fn parse_feature_tail(
    line: &str,
    tail_58: &str,
    units: UnitsMode,
    is_rev_b: bool,
    line_no: u32,
    interner: &mut SymbolInterner,
    diag: &mut DiagCollector<'_>,
) -> (NetlistPadShape, Option<i32>, Option<SolderMaskCode>) {
    if tail_58.trim().is_empty() {
        return (NetlistPadShape::Unknown, None, None);
    }

    let x_mark = slice_cols(line, 58, 58);
    let y_mark = slice_cols(line, 63, 63);
    let r_mark = slice_cols(line, 68, 68);
    let s_mark = slice_cols(line, 73, 73);

    // Check if fixed columns look like standard 356/356A
    let looks_fixed = (x_mark.is_empty() || x_mark == " " || x_mark.eq_ignore_ascii_case("X"))
        && (y_mark.is_empty() || y_mark == " " || y_mark.eq_ignore_ascii_case("Y"))
        && (r_mark.is_empty() || r_mark == " " || r_mark.eq_ignore_ascii_case("R"));

    if !looks_fixed && is_rev_b {
        return (
            NetlistPadShape::RawB(interner.intern(tail_58.trim())),
            None,
            None,
        );
    }

    let mut pad_x = None;
    let mut pad_y = None;
    if x_mark.eq_ignore_ascii_case("X")
        && let Some((v, clamped)) = parse_size_field(slice_cols(line, 59, 62), units)
    {
        if clamped {
            diag.emit(
                "W-CLAMP",
                WarningSeverity::Warning,
                WarningCategory::Syntax,
                Some(line_no),
                "Pad X size hit 4-digit clamp (9999)".into(),
            );
        }
        pad_x = Some(v);
    }
    if y_mark.eq_ignore_ascii_case("Y")
        && let Some((v, clamped)) = parse_size_field(slice_cols(line, 64, 67), units)
    {
        if clamped {
            diag.emit(
                "W-CLAMP",
                WarningSeverity::Warning,
                WarningCategory::Syntax,
                Some(line_no),
                "Pad Y size hit 4-digit clamp (9999)".into(),
            );
        }
        pad_y = Some(v);
    }

    let rotation_udeg = if r_mark.eq_ignore_ascii_case("R") {
        let r_str: String = slice_cols(line, 69, 71)
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        r_str
            .parse::<i32>()
            .ok()
            .map(|deg| decode_rotation_udeg(deg, units, line_no, diag))
    } else {
        None
    };

    let solder_mask = if s_mark.eq_ignore_ascii_case("S") {
        slice_cols(line, 74, 74)
            .chars()
            .next()
            .and_then(parse_mask_char)
    } else {
        None
    };

    (classify_pad_shape(pad_x, pad_y), rotation_udeg, solder_mask)
}

fn classify_pad_shape(pad_x: Option<i64>, pad_y: Option<i64>) -> NetlistPadShape {
    match (pad_x, pad_y) {
        (Some(x), None | Some(0)) if x > 0 => NetlistPadShape::Circle { diameter_nm: x },
        (Some(x), Some(y)) if x > 0 && y > 0 && x == y => {
            NetlistPadShape::RoundOrSquare { size_nm: x }
        }
        (Some(x), Some(y)) if x > 0 && y > 0 => NetlistPadShape::Rectangle {
            width_nm: x,
            height_nm: y,
        },
        _ => NetlistPadShape::Unknown,
    }
}

fn decode_rotation_udeg(
    deg: i32,
    units: UnitsMode,
    line_no: u32,
    diag: &mut DiagCollector<'_>,
) -> i32 {
    if units.is_radians() && (0..=360).contains(&deg) {
        diag.emit(
            "I-ANGLE",
            WarningSeverity::Info,
            WarningCategory::Syntax,
            Some(line_no),
            format!("Integer rotation {deg} under radian UNITS interpreted as degrees"),
        );
    }
    (deg % 360) * 1_000_000
}

// ---------------------------------------------------------------------------
// Extended record parsers (099, 309, 378/078, 389/089, 390)
// ---------------------------------------------------------------------------

pub(super) fn parse_099_probe(line: &str, units: UnitsMode) -> Option<AssignedProbe> {
    let tester_field_raw = slice_cols(line, 22, 37).trim().to_owned();
    let tester_side = slice_cols(line, 39, 41)
        .trim()
        .strip_prefix(['T', 't'])
        .and_then(|d| d.parse::<u16>().ok())
        .unwrap_or(0);
    let position_nm = parse_xy_pair(slice_cols(line, 42, 57), units)?;
    let z_depth_nm = slice_cols(line, 59, 66)
        .trim()
        .strip_prefix(['Z', 'z'])
        .and_then(|s| parse_coord_field(s, units))
        .map(|(v, _)| v);
    let image_number = slice_cols(line, 68, 72)
        .trim()
        .strip_prefix(['I', 'i'])
        .and_then(|d| d.parse::<u16>().ok());
    Some(AssignedProbe {
        tester_side,
        position_nm,
        z_depth_nm,
        image_number,
        tester_field_raw,
    })
}

pub(super) fn parse_309_step(
    line: &str,
    image_number: u16,
    units: UnitsMode,
) -> Option<PanelImageTransform> {
    let mirror_x = slice_cols(line, 5, 6).trim().eq_ignore_ascii_case("MY");
    let rot_str = slice_cols(line, 8, 11).trim();
    let rotation_cw_deg = rot_str
        .strip_prefix(['R', 'r'])
        .and_then(|d| d.trim().parse::<u16>().ok())
        .unwrap_or(0);
    let x_str = slice_cols(line, 13, 20).trim();
    let y_str = slice_cols(line, 21, 28).trim();
    let x_nm = x_str
        .strip_prefix(['X', 'x'])
        .and_then(|s| parse_coord_field(s, units))
        .map(|(v, _)| v)?;
    let y_nm = y_str
        .strip_prefix(['Y', 'y'])
        .and_then(|s| parse_coord_field(s, units))
        .map(|(v, _)| v)?;
    Some(PanelImageTransform {
        image_number,
        mirror_x,
        rotation_cw_deg,
        offset_nm: PointNm::new(x_nm, y_nm),
    })
}

/// Parse `378`/`078`/`389`/`089` modal coordinate token stream.
/// Returns `true` if an unrecognised token was encountered.
#[allow(clippy::too_many_arguments)]
pub(super) fn parse_conductor_tokens(
    input: &str,
    expect_aperture: bool,
    units: UnitsMode,
    aperture_x_nm: &mut i64,
    aperture_y_nm: &mut Option<i64>,
    chains: &mut Vec<Vec<PointNm>>,
    modal_x: &mut i64,
    modal_y: &mut i64,
) -> bool {
    let mut need_aperture = expect_aperture;
    let mut start_new_chain = expect_aperture || chains.is_empty();

    for raw_tok in input.split_whitespace() {
        // An asterisk '*' inside or at the edge of a token lifts the pen (starts a new chain)
        let sub_parts: Vec<&str> = raw_tok.split('*').collect();
        for (si, part) in sub_parts.iter().enumerate() {
            if si > 0 {
                start_new_chain = true;
            }
            let tok = part.trim();
            if tok.is_empty() {
                continue;
            }
            if need_aperture {
                need_aperture = false;
                if let Some((ax, ay)) = parse_aperture_token(tok, units) {
                    *aperture_x_nm = ax;
                    *aperture_y_nm = ay;
                    continue;
                }
                return true;
            }
            if let Some((nx, ny)) = parse_modal_xy_token(tok, *modal_x, *modal_y, units) {
                *modal_x = nx;
                *modal_y = ny;
                let pt = PointNm::new(nx, ny);
                if start_new_chain || chains.is_empty() {
                    chains.push(vec![pt]);
                    start_new_chain = false;
                } else if let Some(last) = chains.last_mut() {
                    last.push(pt);
                }
            } else {
                return true;
            }
        }
    }
    false
}

fn parse_aperture_token(tok: &str, units: UnitsMode) -> Option<(i64, Option<i64>)> {
    let rest = tok.strip_prefix(['X', 'x'])?;
    if let Some((x_part, y_part)) = rest.split_once(['Y', 'y']) {
        let (ax, _) = parse_size_field(x_part, units)?;
        let (ay, _) = parse_size_field(y_part, units)?;
        Some((ax, Some(ay)))
    } else {
        let (ax, _) = parse_size_field(rest, units)?;
        Some((ax, None))
    }
}

fn parse_modal_xy_token(
    tok: &str,
    prev_x: i64,
    prev_y: i64,
    units: UnitsMode,
) -> Option<(i64, i64)> {
    let mut x = prev_x;
    let mut y = prev_y;
    let mut matched = false;
    if let Some(after_x) = tok.strip_prefix(['X', 'x']) {
        if let Some((x_part, y_part)) = after_x.split_once(['Y', 'y']) {
            x = parse_coord_field(x_part, units)?.0;
            y = parse_coord_field(y_part, units)?.0;
            matched = true;
        } else {
            x = parse_coord_field(after_x, units)?.0;
            matched = true;
        }
    } else if let Some(after_y) = tok.strip_prefix(['Y', 'y']) {
        y = parse_coord_field(after_y, units)?.0;
        matched = true;
    }
    matched.then_some((x, y))
}

pub(super) fn parse_xy_pair(s: &str, units: UnitsMode) -> Option<PointNm> {
    let t = s.trim();
    let after_x = t.strip_prefix(['X', 'x'])?;
    let (x_nm, _, rest) = consume_coord(after_x, units)?;
    let rest = rest.trim_start();
    let rest = rest.strip_prefix(['Y', 'y']).unwrap_or(rest);
    let (y_nm, _, _) = consume_coord(rest, units)?;
    Some(PointNm::new(x_nm, y_nm))
}

pub(super) fn parse_390_size(s: &str, units: UnitsMode) -> Option<(i64, i64)> {
    let t = s.trim();
    let after_x = t.strip_prefix(['X', 'x'])?;
    let (sx, _, rest) = consume_unsigned_size(after_x, units)?;
    let rest = rest.trim_start();
    // Spec notes Y marker in col 45 is sometimes printed as 'X'
    let sy = if let Some(r) = rest.strip_prefix(['Y', 'y', 'X', 'x']) {
        consume_unsigned_size(r, units)
            .map(|(v, _, _)| v)
            .unwrap_or(sx)
    } else {
        sx
    };
    Some((sx, sy))
}

// ---------------------------------------------------------------------------
// Helpers: decoding, slicing, numeric parsing, conventions, diagnostics
// ---------------------------------------------------------------------------

pub(super) fn decode_lines(bytes: &[u8]) -> Vec<String> {
    // Strip UTF-8 BOM
    let mut slice = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    // Drop trailing Ctrl-Z
    while slice.ends_with(&[0x1A]) {
        slice = &slice[..slice.len() - 1];
    }
    if slice.is_empty() {
        return Vec::new();
    }

    // Unterminated 80-byte card-image heritage (§3)
    let has_line_break = slice.iter().any(|&b| b == b'\n' || b == b'\r');
    if !has_line_break && slice.len() >= 80 && slice.len().is_multiple_of(80) {
        return slice
            .as_chunks::<80>()
            .0
            .iter()
            .map(|chunk| decode_line_bytes(chunk))
            .collect();
    }

    let mut out = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < slice.len() {
        if slice[i] == b'\r' {
            out.push(decode_line_bytes(&slice[start..i]));
            if i + 1 < slice.len() && slice[i + 1] == b'\n' {
                i += 2;
            } else {
                i += 1;
            }
            start = i;
        } else if slice[i] == b'\n' {
            out.push(decode_line_bytes(&slice[start..i]));
            i += 1;
            start = i;
        } else {
            i += 1;
        }
    }
    if start < slice.len() {
        out.push(decode_line_bytes(&slice[start..]));
    }
    out
}

fn decode_line_bytes(raw: &[u8]) -> String {
    if let Ok(s) = std::str::from_utf8(raw) {
        return s.to_owned();
    }
    // Windows-1252 / Latin-1 fallback (never fails)
    raw.iter().map(|&b| b as char).collect()
}

/// 1-based inclusive column slice on ASCII/UTF-8 line (safe on short lines).
#[inline]
pub(super) fn slice_cols(line: &str, start_1: usize, end_1: usize) -> &str {
    let b = line.as_bytes();
    let s = start_1.saturating_sub(1);
    if s >= b.len() {
        return "";
    }
    let e = end_1.min(b.len());
    if e <= s {
        return "";
    }
    // Ensure UTF-8 char boundaries when comments/lines contain multi-byte chars
    if line.is_char_boundary(s) && line.is_char_boundary(e) {
        &line[s..e]
    } else {
        ""
    }
}

#[inline]
pub(super) fn slice_from(line: &str, start_1: usize) -> &str {
    let s = start_1.saturating_sub(1);
    if s >= line.len() || !line.is_char_boundary(s) {
        ""
    } else {
        &line[s..]
    }
}

pub(super) fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let n = prefix.len();
    if s.len() >= n
        && s.is_char_boundary(n)
        && s.as_bytes()[..n].eq_ignore_ascii_case(prefix.as_bytes())
    {
        Some(&s[n..])
    } else {
        None
    }
}

fn parse_coord_field(s: &str, units: UnitsMode) -> Option<(i64, bool)> {
    let compact: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    if compact.is_empty() {
        return None;
    }
    if compact.contains('.') {
        let v: f64 = compact.parse().ok()?;
        let nm = match units.base_units() {
            Units::Millimeters => mm_to_nm(v),
            Units::Inches => inch_to_nm(v),
        };
        return Some((nm, false));
    }
    let v: i64 = compact.parse().ok()?;
    let clamped = v == 999_999 || v == -999_999;
    Some((v.saturating_mul(units.nm_per_count()), clamped))
}

fn parse_size_field(s: &str, units: UnitsMode) -> Option<(i64, bool)> {
    let compact: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    if compact.is_empty() {
        return None;
    }
    if compact.contains('.') {
        let v: f64 = compact.parse().ok()?;
        let nm = match units.base_units() {
            Units::Millimeters => mm_to_nm(v),
            Units::Inches => inch_to_nm(v),
        };
        return Some((nm, false));
    }
    let v: i64 = compact.parse().ok()?;
    let clamped = v == 9_999;
    Some((v.saturating_mul(units.nm_per_count()), clamped))
}

fn consume_coord(s: &str, units: UnitsMode) -> Option<(i64, bool, &str)> {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() && (bytes[i] == b' ' || bytes[i] == b'\t') {
        i += 1;
    }
    let start = i;
    if i < bytes.len() && matches!(bytes[i], b'+' | b'-') {
        i += 1;
    }
    let mut digits = 0usize;
    let mut seen_dot = false;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            digits += 1;
            i += 1;
            if !seen_dot && digits == 7 {
                break;
            }
        } else if bytes[i] == b'.' && !seen_dot {
            seen_dot = true;
            i += 1;
        } else if bytes[i] == b' ' && digits == 0 {
            i += 1;
        } else {
            break;
        }
    }
    if digits == 0 {
        return None;
    }
    let (nm, clamped) = parse_coord_field(&s[start..i], units)?;
    Some((nm, clamped, &s[i..]))
}

fn consume_unsigned_size(s: &str, units: UnitsMode) -> Option<(i64, bool, &str)> {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() && (bytes[i] == b' ' || bytes[i] == b'\t') {
        i += 1;
    }
    let start = i;
    let mut digits = 0usize;
    let mut seen_dot = false;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            digits += 1;
            i += 1;
            if !seen_dot && digits == 5 {
                break;
            }
        } else if bytes[i] == b'.' && !seen_dot {
            seen_dot = true;
            i += 1;
        } else {
            break;
        }
    }
    if digits == 0 {
        return None;
    }
    let (nm, clamped) = parse_size_field(&s[start..i], units)?;
    Some((nm, clamped, &s[i..]))
}

fn consume_uint(s: &str, max_digits: usize) -> Option<(i32, &str)> {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() && (bytes[i] == b' ' || bytes[i] == b'\t') {
        i += 1;
    }
    let start = i;
    let mut digits = 0usize;
    while i < bytes.len() && bytes[i].is_ascii_digit() && digits < max_digits {
        digits += 1;
        i += 1;
    }
    if digits == 0 {
        return None;
    }
    let v: i32 = s[start..i].parse().ok()?;
    Some((v, &s[i..]))
}

fn parse_mask_char(c: char) -> Option<SolderMaskCode> {
    match c {
        '0' => Some(SolderMaskCode::S0),
        '1' => Some(SolderMaskCode::S1),
        '2' => Some(SolderMaskCode::S2),
        '3' => Some(SolderMaskCode::S3),
        _ => None,
    }
}

fn parse_layer_span(s: &str) -> Option<(u16, u16)> {
    let t = s.trim();
    if t.is_empty() {
        return None;
    }
    // Format `L01L02` or `L01-02` or `L01-L02`
    let after_first = t.strip_prefix(['L', 'l'])?;
    let idx = after_first.find(['L', 'l', '-'])?;
    let (a_str, rest) = (&after_first[..idx], &after_first[idx + 1..]);
    let b_str = rest.trim_start_matches(['L', 'l', '-']);
    let a: u16 = a_str.trim().parse().ok()?;
    let b: u16 = b_str
        .trim()
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect::<String>()
        .parse()
        .ok()?;
    Some((a.min(b), a.max(b)))
}

pub(super) fn is_3x7_or_307(op: &str) -> bool {
    let b = op.as_bytes();
    b.len() == 3 && b[0] == b'3' && b[1].is_ascii_digit() && b[2] == b'7'
}

pub(super) fn record_kind_for_opcode(opcode: u16) -> Ipc356RecordKind {
    match opcode {
        307 => Ipc356RecordKind::BlindBuriedVia,
        317 => Ipc356RecordKind::ThroughHole,
        327 => Ipc356RecordKind::SmdPad,
        337 => Ipc356RecordKind::ToolingFeature,
        347 | 367 => Ipc356RecordKind::ToolingHole,
        _ => Ipc356RecordKind::SpecializedTest,
    }
}

fn clean_ref_or_pin(s: &str) -> Option<String> {
    if s.is_empty() || s.eq_ignore_ascii_case("NOREF") || s.eq_ignore_ascii_case("NPIN") {
        None
    } else {
        Some(s.to_owned())
    }
}
