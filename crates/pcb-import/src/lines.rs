//! Unified line-ending normalization for CAM parsers (`\r\n`, `\n\r`, `\r`, `\n`).

/// Zero-allocation iterator over lines of a string, normalizing:
/// - `\r\n` (CRLF) -> single newline
/// - `\n\r` (legacy LF+CR) -> single newline
/// - `\r` (classic Mac / older NC controllers) -> single newline
/// - `\n` (LF) -> single newline
///
/// Matches `str::lines()` trailing-newline behavior while preserving accurate
/// 1-based physical line numbering across all legacy CAM line-ending styles.
pub struct NormalizedLines<'a> {
    rest: &'a str,
}

impl<'a> Iterator for NormalizedLines<'a> {
    type Item = &'a str;

    fn next(&mut self) -> Option<Self::Item> {
        if self.rest.is_empty() {
            return None;
        }
        let bytes = self.rest.as_bytes();
        for (i, &b) in bytes.iter().enumerate() {
            if b == b'\r' || b == b'\n' {
                let line = &self.rest[..i];
                let next_idx = if i + 1 < bytes.len()
                    && ((b == b'\r' && bytes[i + 1] == b'\n')
                        || (b == b'\n' && bytes[i + 1] == b'\r'))
                {
                    i + 2
                } else {
                    i + 1
                };
                self.rest = &self.rest[next_idx..];
                return Some(line);
            }
        }
        let line = self.rest;
        self.rest = "";
        Some(line)
    }
}

/// Iterate lines of `text`, normalizing `\r\n`, `\n\r`, `\r`, and `\n` into single newlines.
#[inline]
pub fn normalized_lines(text: &str) -> NormalizedLines<'_> {
    NormalizedLines { rest: text }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_all_legacy_line_endings() {
        let s = "A\r\nB\n\rC\rD\nE\r\n";
        let got: Vec<&str> = normalized_lines(s).collect();
        assert_eq!(got, vec!["A", "B", "C", "D", "E"]);
    }

    #[test]
    fn preserves_blank_lines_and_cr_only_files() {
        let s = "M48\r\rMETRIC,TZ\r%\rX100Y200\rM30\r";
        let got: Vec<&str> = normalized_lines(s).collect();
        assert_eq!(got, vec!["M48", "", "METRIC,TZ", "%", "X100Y200", "M30"]);
    }
}
