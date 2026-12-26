//! Streaming RFC-4180 CSV / semicolon / tab / `!` / whitespace tokenizer & ISO-8859-1 decoder.

use std::borrow::Cow;

use super::units::{PnpUnit, is_pure_number};
use crate::lines::normalized_lines;

/// Decode raw PnP bytes as UTF-8 first, falling back to lossless 1:1 ISO-8859-1 (`Latin-1`)
/// codepoint mapping on `Utf8Error` so `µ` (`0xB5`), `±` (`0xB1`), `°` (`0xB0`), etc. are preserved.
pub fn decode_pnp_text(bytes: &[u8]) -> Cow<'_, str> {
    let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    match std::str::from_utf8(bytes) {
        Ok(s) => Cow::Borrowed(s),
        Err(_) => Cow::Owned(bytes.iter().map(|&b| b as char).collect()),
    }
}

/// Auto-detected field delimiter for a Pick-and-Place file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delimiter {
    Comma,
    Semicolon,
    Tab,
    Bang,
    Whitespace,
}

impl Delimiter {
    #[inline]
    pub const fn allow_comma_decimal(self) -> bool {
        matches!(self, Self::Semicolon | Self::Tab | Self::Bang)
    }
}

/// Returns `true` for horizontal rule separator lines (`----`, `====`, `****`).
pub fn is_separator_line(trimmed: &str) -> bool {
    trimmed.len() >= 3
        && trimmed
            .bytes()
            .all(|b| matches!(b, b'-' | b'=' | b'*' | b'_' | b' ' | b'\t'))
        && trimmed.bytes().any(|b| matches!(b, b'-' | b'=' | b'*'))
}

/// Count occurrences of `target` outside RFC-4180 double-quoted fields on a single line.
fn count_unquoted(line: &str, target: u8) -> usize {
    let bytes = line.as_bytes();
    let mut i = 0;
    let mut in_quotes = false;
    let mut count = 0;
    let mut at_field_start = true;

    while i < bytes.len() {
        let b = bytes[i];
        if in_quotes {
            if b == b'"' {
                if i + 1 < bytes.len() && bytes[i + 1] == b'"' {
                    i += 2;
                    continue;
                }
                in_quotes = false;
            }
            i += 1;
            continue;
        }
        if at_field_start && (b == b' ' || (b == b'\t' && target != b'\t')) {
            i += 1;
            continue;
        }
        if at_field_start && b == b'"' {
            in_quotes = true;
            at_field_start = false;
            i += 1;
            continue;
        }
        if b == target {
            count += 1;
            at_field_start = true;
        } else {
            at_field_start = false;
        }
        i += 1;
    }
    count
}

/// Auto-detect the delimiter across the first candidate lines of `text`.
pub fn detect_delimiter(text: &str) -> Delimiter {
    let mut comma_lines = 0usize;
    let mut semi_lines = 0usize;
    let mut tab_lines = 0usize;
    let mut bang_lines = 0usize;
    let mut comma_sum = 0usize;
    let mut semi_sum = 0usize;
    let mut tab_sum = 0usize;
    let mut bang_sum = 0usize;
    let mut sampled = 0usize;
    let mut comment_header_sample: Option<&str> = None;

    for raw in normalized_lines(text) {
        let t = raw.trim();
        if t.is_empty() || is_separator_line(t) {
            continue;
        }
        if t.starts_with('*') {
            continue;
        }
        if let Some(after_hash) = t.strip_prefix('#') {
            if !after_hash.starts_with('#') && comment_header_sample.is_none() {
                let candidate = after_hash.trim();
                let low = candidate.to_ascii_lowercase();
                if low.starts_with("ref") || low.starts_with("designator") {
                    comment_header_sample = Some(candidate);
                }
            }
            continue;
        }
        if t.starts_with("J!") || t.starts_with("j!") {
            bang_lines += 1;
            bang_sum += t.matches('!').count();
            continue;
        }

        let c = count_unquoted(t, b',');
        let s = count_unquoted(t, b';');
        let tb = count_unquoted(t, b'\t');
        let bg = count_unquoted(t, b'!');

        if c >= 3 {
            comma_lines += 1;
            comma_sum += c;
        }
        if s >= 3 {
            semi_lines += 1;
            semi_sum += s;
        }
        if tb >= 3 {
            tab_lines += 1;
            tab_sum += tb;
        }
        if bg >= 3 {
            bang_lines += 1;
            bang_sum += bg;
        }

        sampled += 1;
        if sampled >= 30 {
            break;
        }
    }

    let best = [
        (Delimiter::Bang, bang_lines, bang_sum),
        (Delimiter::Tab, tab_lines, tab_sum),
        (Delimiter::Semicolon, semi_lines, semi_sum),
        (Delimiter::Comma, comma_lines, comma_sum),
    ]
    .into_iter()
    .filter(|&(_, lines, _)| lines > 0 && lines * 2 >= sampled.max(1))
    .max_by_key(|&(_, lines, sum)| (lines, sum));

    if let Some((delim, _, _)) = best {
        return delim;
    }

    if sampled == 0
        && let Some(hdr) = comment_header_sample
    {
        if count_unquoted(hdr, b',') >= 3 {
            return Delimiter::Comma;
        }
        if count_unquoted(hdr, b';') >= 3 {
            return Delimiter::Semicolon;
        }
        if count_unquoted(hdr, b'\t') >= 3 {
            return Delimiter::Tab;
        }
    }

    Delimiter::Whitespace
}

/// Tokenize a single physical line using RFC-4180 quote & `""` escape rules.
pub fn tokenize_line(line: &str, delim: Delimiter) -> Vec<String> {
    match delim {
        Delimiter::Comma => tokenize_char_delimited(line, ','),
        Delimiter::Semicolon => tokenize_char_delimited(line, ';'),
        Delimiter::Tab => tokenize_char_delimited(line, '\t'),
        Delimiter::Bang => tokenize_bang_line(line),
        Delimiter::Whitespace => coalesce_whitespace_units(tokenize_whitespace(line)),
    }
}

fn tokenize_char_delimited(line: &str, sep: char) -> Vec<String> {
    let mut fields = Vec::new();
    let mut chars = line.chars().peekable();

    loop {
        // Trim leading spaces before checking for an opening RFC-4180 quote
        while let Some(&c) = chars.peek() {
            if c == ' ' || (c == '\t' && sep != '\t') {
                chars.next();
            } else {
                break;
            }
        }

        match chars.peek().copied() {
            None => {
                if !fields.is_empty() {
                    fields.push(String::new());
                }
                break;
            }
            Some('"') => {
                chars.next(); // consume opening quote
                let mut val = String::new();
                while let Some(c) = chars.next() {
                    if c == '"' {
                        if chars.peek() == Some(&'"') {
                            chars.next();
                            val.push('"');
                        } else {
                            break;
                        }
                    } else {
                        val.push(c);
                    }
                }
                // Advance to next delimiter or EOL
                let mut hit_sep = false;
                for c in chars.by_ref() {
                    if c == sep {
                        hit_sep = true;
                        break;
                    }
                }
                fields.push(val.trim().to_owned());
                if !hit_sep {
                    break;
                }
            }
            Some(_) => {
                let mut val = String::new();
                let mut hit_sep = false;
                for c in chars.by_ref() {
                    if c == sep {
                        hit_sep = true;
                        break;
                    }
                    val.push(c);
                }
                fields.push(val.trim().to_owned());
                if !hit_sep {
                    break;
                }
            }
        }
    }

    fields
}

fn tokenize_bang_line(line: &str) -> Vec<String> {
    let trimmed = line.trim();
    // Strip Allegro extracta record prefixes (`A!` header, `S!` symbol row) and trailing `!`
    let body = if trimmed.len() >= 2
        && matches!(trimmed.as_bytes()[0], b'A' | b'a' | b'S' | b's')
        && trimmed.as_bytes()[1] == b'!'
    {
        &trimmed[2..]
    } else {
        trimmed
    };
    let body = body.strip_suffix('!').unwrap_or(body);
    tokenize_char_delimited(body, '!')
}

fn tokenize_whitespace(line: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut chars = line.chars().peekable();

    while let Some(&c) = chars.peek() {
        if c.is_ascii_whitespace() {
            chars.next();
            continue;
        }
        if c == '"' {
            chars.next();
            let mut val = String::new();
            while let Some(ch) = chars.next() {
                if ch == '"' {
                    if chars.peek() == Some(&'"') {
                        chars.next();
                        val.push('"');
                    } else {
                        break;
                    }
                } else {
                    val.push(ch);
                }
            }
            tokens.push(val.trim().to_owned());
        } else {
            let mut val = String::new();
            while let Some(&ch) = chars.peek() {
                if ch.is_ascii_whitespace() {
                    break;
                }
                val.push(ch);
                chars.next();
            }
            tokens.push(val);
        }
    }

    tokens
}

fn coalesce_whitespace_units(tokens: Vec<String>) -> Vec<String> {
    let mut out = Vec::with_capacity(tokens.len());
    let mut i = 0;
    while i < tokens.len() {
        if i + 1 < tokens.len()
            && is_pure_number(&tokens[i])
            && PnpUnit::is_unambiguous_whitespace_unit(&tokens[i + 1])
        {
            out.push(format!("{}{}", tokens[i], tokens[i + 1]));
            i += 2;
        } else {
            out.push(tokens[i].clone());
            i += 1;
        }
    }
    out
}

/// Coalesce multi-word column headers in whitespace-aligned tables, such as
/// Altium's `"Mid" "X"` -> `"Mid X"`, `"Pad" "Y"` -> `"Pad Y"`, `"PosX" "(mm)"` -> `"PosX (mm)"`.
pub fn coalesce_whitespace_headers(tokens: &[String]) -> Vec<String> {
    let mut merged = Vec::with_capacity(tokens.len());
    let mut i = 0;
    while i < tokens.len() {
        let cur_low = tokens[i].to_ascii_lowercase();
        if i + 1 < tokens.len() {
            let next_low = tokens[i + 1].to_ascii_lowercase();
            let is_two_word_xy = matches!(
                cur_low.as_str(),
                "mid" | "ref" | "pad" | "pos" | "center" | "centre" | "origin" | "location"
            ) && (next_low == "x"
                || next_low == "y"
                || next_low.starts_with("x(")
                || next_low.starts_with("y(")
                || next_low.starts_with("x[")
                || next_low.starts_with("y["));
            let is_two_word_meta = (cur_low == "part" && next_low == "number")
                || (cur_low == "top" && next_low == "bottom")
                || (cur_low == "board" && next_low == "side");
            if is_two_word_xy || is_two_word_meta {
                let mut combined = format!("{} {}", tokens[i], tokens[i + 1]);
                i += 2;
                if i < tokens.len() && is_parenthesized_unit(&tokens[i]) {
                    combined.push(' ');
                    combined.push_str(&tokens[i]);
                    i += 1;
                }
                merged.push(combined);
                continue;
            }
            if is_parenthesized_unit(&tokens[i + 1]) {
                merged.push(format!("{} {}", tokens[i], tokens[i + 1]));
                i += 2;
                continue;
            }
        }
        merged.push(tokens[i].clone());
        i += 1;
    }
    merged
}

fn is_parenthesized_unit(tok: &str) -> bool {
    let t = tok.trim();
    ((t.starts_with('(') && t.ends_with(')')) || (t.starts_with('[') && t.ends_with(']')))
        && PnpUnit::from_directive_token(&t[1..t.len() - 1]).is_some()
}
