//! Exact `i64` nanometer unit conversions, per-value unit suffixes, and file-level unit directives.

use pcb_ir::CoordUnits;

/// Supported physical length units in Pick-and-Place coordinate fields and headers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PnpUnit {
    Nm,
    Um,
    Mm,
    Cm,
    Dm,
    M,
    Km,
    Cmil,
    Dmil,
    Mil,
    In,
}

impl PnpUnit {
    /// Exact integer nanometer multiplier for 1 unit (`1 cmil = 254 nm`, `1 mil = 25_400 nm`, etc.).
    #[inline]
    pub const fn scale_nm(self) -> i128 {
        match self {
            Self::Nm => 1,
            Self::Um => 1_000,
            Self::Mm => 1_000_000,
            Self::Cm => 10_000_000,
            Self::Dm => 100_000_000,
            Self::M => 1_000_000_000,
            Self::Km => 1_000_000_000_000,
            Self::Cmil => 254,
            Self::Dmil => 2_540,
            Self::Mil => 25_400,
            Self::In => 25_400_000,
        }
    }

    #[inline]
    pub const fn from_coord_units(u: CoordUnits) -> Self {
        match u {
            CoordUnits::Millimeters => Self::Mm,
            CoordUnits::Inches => Self::In,
        }
    }

    /// Match an explicit trailing unit suffix attached to a numeric coordinate value.
    pub fn from_suffix(raw: &str) -> Option<Self> {
        let s = raw.trim();
        if s == "\"" {
            return Some(Self::In);
        }
        // Handle UTF-8 micro signs before ASCII lowercasing (`µ` U+00B5, `μ` U+03BC)
        if let Some(rest) = s
            .strip_prefix('\u{00B5}')
            .or_else(|| s.strip_prefix('\u{03BC}'))
            && rest.eq_ignore_ascii_case("m")
        {
            return Some(Self::Um);
        }
        match s.to_ascii_lowercase().as_str() {
            "nm" | "nanometer" | "nanometers" => Some(Self::Nm),
            "um" | "micron" | "microns" | "micrometer" | "micrometers" => Some(Self::Um),
            "mm" | "millimeter" | "millimeters" | "millimetre" | "millimetres" => Some(Self::Mm),
            "cm" | "centimeter" | "centimeters" => Some(Self::Cm),
            "dm" | "decimeter" | "decimeters" => Some(Self::Dm),
            "m" | "meter" | "meters" | "metre" | "metres" => Some(Self::M),
            "km" | "kilometer" | "kilometers" => Some(Self::Km),
            "cmil" | "cmils" => Some(Self::Cmil),
            "dmil" | "dmils" => Some(Self::Dmil),
            "mil" | "mils" | "th" | "thou" => Some(Self::Mil),
            "in" | "inch" | "inches" => Some(Self::In),
            _ => None,
        }
    }

    /// Match a unit name in a file-level directive or column header (`# X,Y in mil`, `Mid X (mm)`).
    pub fn from_directive_token(raw: &str) -> Option<Self> {
        let trimmed = raw
            .trim()
            .trim_matches(|c: char| matches!(c, '.' | ',' | ';' | ':' | '(' | ')' | '[' | ']'));
        if trimmed.eq_ignore_ascii_case("metric") {
            return Some(Self::Mm);
        }
        if trimmed.eq_ignore_ascii_case("imperial") {
            return Some(Self::In);
        }
        Self::from_suffix(trimmed)
    }

    /// Unambiguous multi-character length unit tokens safe to coalesce in whitespace tables
    /// (`10.500 mm` -> `10.500mm`) without colliding with single-letter flags like `M` or `TH`.
    pub fn is_unambiguous_whitespace_unit(raw: &str) -> bool {
        if let Some(rest) = raw
            .strip_prefix('\u{00B5}')
            .or_else(|| raw.strip_prefix('\u{03BC}'))
        {
            return rest.eq_ignore_ascii_case("m");
        }
        matches!(
            raw.to_ascii_lowercase().as_str(),
            "nm" | "um"
                | "mm"
                | "millimeter"
                | "millimeters"
                | "cm"
                | "dm"
                | "km"
                | "cmil"
                | "dmil"
                | "mil"
                | "mils"
                | "thou"
                | "in"
                | "inch"
                | "inches"
        )
    }
}

/// Split a trimmed coordinate string into `(numeric_prefix, trailing_unit_suffix)`.
fn split_number_and_suffix(s: &str, allow_comma_decimal: bool) -> Option<(&str, &str)> {
    let bytes = s.as_bytes();
    let mut i = 0;
    if i < bytes.len() && matches!(bytes[i], b'+' | b'-') {
        i += 1;
    }
    let mut saw_digit = false;
    let mut saw_dot = false;
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_digit() {
            saw_digit = true;
            i += 1;
        } else if (b == b'.' || (allow_comma_decimal && b == b',')) && !saw_dot {
            saw_dot = true;
            i += 1;
        } else {
            break;
        }
    }
    if !saw_digit {
        return None;
    }
    // Optional scientific exponent `e[+-]?digits` (only consume `e`/`E` if valid digits follow,
    // so unit suffixes never get swallowed).
    if i < bytes.len() && matches!(bytes[i], b'e' | b'E') {
        let mut j = i + 1;
        if j < bytes.len() && matches!(bytes[j], b'+' | b'-') {
            j += 1;
        }
        let exp_start = j;
        while j < bytes.len() && bytes[j].is_ascii_digit() {
            j += 1;
        }
        if j > exp_start {
            i = j;
        }
    }
    Some((&s[..i], s[i..].trim()))
}

/// Convert a decimal string (`[+-]?digits(.digits)?([eE][+-]?digits)?`) multiplied by `scale`
/// into a rounded `i64` using exact `i128` decimal math (zero `f64` drift).
pub fn parse_decimal_scaled(num_str: &str, scale: i128, allow_comma_decimal: bool) -> Option<i64> {
    let s = num_str.trim();
    if s.is_empty() {
        return None;
    }
    let (mant_part, exp10): (&str, i32) = if let Some(e_pos) = s.find(['e', 'E']) {
        let exp: i32 = s[e_pos + 1..].parse().ok()?;
        (&s[..e_pos], exp)
    } else {
        (s, 0)
    };

    let bytes = mant_part.as_bytes();
    let mut idx = 0;
    let mut negative = false;
    if idx < bytes.len() {
        if bytes[idx] == b'-' {
            negative = true;
            idx += 1;
        } else if bytes[idx] == b'+' {
            idx += 1;
        }
    }

    let mut mantissa: i128 = 0;
    let mut frac_digits: i32 = 0;
    let mut in_frac = false;
    let mut saw_digit = false;

    while idx < bytes.len() {
        let b = bytes[idx];
        idx += 1;
        if b.is_ascii_digit() {
            saw_digit = true;
            if in_frac {
                if frac_digits >= 15 {
                    // Beyond picometer precision; ignore extra trailing digits to prevent overflow.
                    continue;
                }
                frac_digits += 1;
            }
            mantissa = mantissa
                .checked_mul(10)?
                .checked_add(i128::from(b - b'0'))?;
        } else if (b == b'.' || (allow_comma_decimal && b == b',')) && !in_frac {
            in_frac = true;
        } else {
            return None;
        }
    }

    if !saw_digit {
        return None;
    }

    // Effective power-of-10 shift: value = mantissa * scale * 10^(exp10 - frac_digits)
    let net_exp = exp10.checked_sub(frac_digits)?;
    if !(-18..=15).contains(&net_exp) {
        return None;
    }

    let magnitude: i128 = if net_exp >= 0 {
        let mul = 10_i128.checked_pow(net_exp as u32)?;
        mantissa.checked_mul(scale)?.checked_mul(mul)?
    } else {
        let div = 10_i128.checked_pow((-net_exp) as u32)?;
        let num = mantissa.checked_mul(scale)?;
        num.checked_add(div / 2)? / div
    };

    let signed = if negative { -magnitude } else { magnitude };
    i64::try_from(signed).ok()
}

/// Parse a coordinate token with optional unit suffix into exact `i64` nanometers.
pub fn parse_coord_nm(raw: &str, default_unit: PnpUnit, allow_comma_decimal: bool) -> Option<i64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (num_str, suffix) = split_number_and_suffix(trimmed, allow_comma_decimal)?;
    let unit = if suffix.is_empty() {
        default_unit
    } else {
        PnpUnit::from_suffix(suffix)?
    };
    parse_decimal_scaled(num_str, unit.scale_nm(), allow_comma_decimal)
}

/// Returns `true` if `raw` is a pure decimal number with no unit suffix.
pub fn is_pure_number(raw: &str) -> bool {
    let trimmed = raw.trim();
    !trimmed.is_empty()
        && split_number_and_suffix(trimmed, false).is_some_and(|(_, suffix)| suffix.is_empty())
}

/// Parse a rotation angle in degrees into normalized microdegrees CCW `[0, 360_000_000)`.
pub fn parse_rotation_udeg(raw: &str, allow_comma_decimal: bool) -> Option<i32> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (num_str, suffix) = split_number_and_suffix(trimmed, allow_comma_decimal)?;
    if !suffix.is_empty() {
        let s = suffix.trim_start_matches('\u{00B0}').trim();
        let is_deg_suffix = suffix == "\u{00B0}"
            || matches!(
                s.to_ascii_lowercase().as_str(),
                "" | "deg" | "degree" | "degrees"
            ) && (suffix.starts_with('\u{00B0}')
                || matches!(
                    suffix.to_ascii_lowercase().as_str(),
                    "deg" | "degree" | "degrees"
                ));
        if !is_deg_suffix {
            return None;
        }
    }
    let udeg = parse_decimal_scaled(num_str, 1_000_000, allow_comma_decimal)?;
    Some(udeg.rem_euclid(360_000_000) as i32)
}

/// Scan a comment or preamble line for file-level unit directives:
/// - `# X,Y in <unit>` (gEDA)
/// - `## Unit = <unit>` (KiCad `.pos`)
/// - `* Data units = <unit>` (Allegro)
/// - `Units used: <unit>` / `Units: <unit>` (Altium)
pub fn scan_unit_directive(line: &str) -> Option<PnpUnit> {
    let trimmed = line.trim().trim_start_matches(['#', '*', ';']).trim();
    let lower = trimmed.to_ascii_lowercase();

    for marker in [
        "x,y in ",
        "x, y in ",
        "data units =",
        "data units :",
        "data units=",
        "units used:",
        "units used =",
        "unit =",
        "unit=",
        "unit :",
        "unit:",
        "units =",
        "units=",
        "units :",
        "units:",
    ] {
        if let Some(pos) = lower.find(marker) {
            let after = trimmed[pos + marker.len()..].trim_start();
            let first_word = after
                .split(|c: char| c.is_ascii_whitespace() || matches!(c, ',' | ';' | ')'))
                .next()
                .unwrap_or("");
            if let Some(u) = PnpUnit::from_directive_token(first_word) {
                return Some(u);
            }
        }
    }
    None
}

/// Strip an optional trailing unit parenthetical/bracket from a column header cell, e.g.
/// `"Mid X (mm)"` -> `("Mid X", Some(PnpUnit::Mm))`, `"Center-X(mil)"` -> `("Center-X", Some(PnpUnit::Mil))`.
pub fn extract_header_unit(cell: &str) -> (&str, Option<PnpUnit>) {
    let trimmed = cell.trim();
    for (open, close) in [('(', ')'), ('[', ']')] {
        if let Some(inner_with_open) = trimmed.strip_suffix(close)
            && let Some((head, unit_str)) = inner_with_open.rsplit_once(open)
            && let Some(unit) = PnpUnit::from_directive_token(unit_str)
        {
            return (head.trim(), Some(unit));
        }
    }
    (trimmed, None)
}
