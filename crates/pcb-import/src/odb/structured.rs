//! Structured text parser for ODB++ metadata files (`matrix/matrix`, `misc/info`, `stephdr`, etc.).
//!
//! ODB++ structured text files consist of:
//! - `#` comments (ignored)
//! - Top-level `KEY=VALUE` pairs
//! - Named array sections: `SECTION_NAME { KEY=VALUE ... }`

use crate::lines::normalized_lines;

/// A single `SECTION_NAME { ... }` block inside an ODB++ structured text file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StructuredSection {
    /// Uppercased section name (e.g. `"STEP"`, `"LAYER"`, `"STEP-REPEAT"`).
    pub name: String,
    /// `(UPPERCASE_KEY, trimmed_value)` pairs in file order.
    pub fields: Vec<(String, String)>,
}

impl StructuredSection {
    /// Case-insensitive lookup for the first matching key (may return `Some("")`).
    pub fn get(&self, key: &str) -> Option<&str> {
        self.fields
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v.as_str())
    }

    /// Case-insensitive lookup returning `None` when the key is missing or empty.
    pub fn get_non_empty(&self, key: &str) -> Option<&str> {
        self.get(key).filter(|v| !v.is_empty())
    }
}

/// Parsed ODB++ structured text document.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StructuredDoc {
    /// Top-level `(UPPERCASE_KEY, trimmed_value)` pairs in file order.
    pub fields: Vec<(String, String)>,
    /// Named `SECTION { ... }` blocks in file order.
    pub sections: Vec<StructuredSection>,
}

impl StructuredDoc {
    /// Case-insensitive lookup for the first matching top-level key.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.fields
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v.as_str())
    }

    /// Case-insensitive lookup returning `None` when missing or empty.
    pub fn get_non_empty(&self, key: &str) -> Option<&str> {
        self.get(key).filter(|v| !v.is_empty())
    }

    /// Iterate over all sections matching `name` (case-insensitive).
    pub fn sections_named<'a>(
        &'a self,
        name: &'a str,
    ) -> impl Iterator<Item = &'a StructuredSection> {
        self.sections
            .iter()
            .filter(move |s| s.name.eq_ignore_ascii_case(name))
    }
}

/// Parse an ODB++ structured text file (`KEY=VAL` + `SECTION { ... }`),
/// ignoring `#` comment lines and normalizing `\r\n` / `\n\r` / `\r` / `\n`.
pub fn parse_structured(text: &str) -> StructuredDoc {
    let mut doc = StructuredDoc::default();
    let mut current_section: Option<StructuredSection> = None;
    let mut pending_section_name: Option<String> = None;

    for raw_line in normalized_lines(text) {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }

        if let Some(sec) = current_section.as_mut() {
            if line == "}" || line.starts_with('}') {
                if let Some(finished) = current_section.take() {
                    doc.sections.push(finished);
                }
                continue;
            }
            if let Some((k, v)) = split_key_value(line) {
                sec.fields.push((k, v));
            }
            continue;
        }

        // Top-level: check for opening `{` on its own line after a bare section name.
        if line == "{" {
            if let Some(name) = pending_section_name.take() {
                current_section = Some(StructuredSection {
                    name,
                    fields: Vec::new(),
                });
            }
            continue;
        }

        if let Some(before_brace) = line.strip_suffix('{') {
            let name = before_brace.trim();
            if !name.is_empty() && !name.contains('=') {
                pending_section_name = None;
                current_section = Some(StructuredSection {
                    name: name.to_ascii_uppercase(),
                    fields: Vec::new(),
                });
                continue;
            }
        }

        if let Some((k, v)) = split_key_value(line) {
            pending_section_name = None;
            doc.fields.push((k, v));
        } else {
            // Bare token might precede a `{` on the next line.
            pending_section_name = Some(line.to_ascii_uppercase());
        }
    }

    // Tolerate a truncated file whose final section was not closed with `}`.
    if let Some(finished) = current_section.take() {
        doc.sections.push(finished);
    }

    doc
}

fn split_key_value(line: &str) -> Option<(String, String)> {
    let (key, val) = line.split_once('=')?;
    let key = key.trim();
    if key.is_empty() {
        return None;
    }
    Some((key.to_ascii_uppercase(), val.trim().to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_top_level_fields_and_sections_with_comments_and_crlf() {
        let input = "\
# Header comment\r\n\
UNITS=MM\r\n\
X_DATUM = 1.25 \r\n\
Y_DATUM=0\r\n\
\r\n\
STEP-REPEAT {\r\n\
    # nested comment\r\n\
    NAME=1UP\r\n\
    X=10.5\r\n\
    EMPTY=\r\n\
}\r\n\
LAYER\r\n\
{\r\n\
    ROW=1\r\n\
    NAME=top\r\n\
}\r\n";

        let doc = parse_structured(input);
        assert_eq!(doc.get("units"), Some("MM"));
        assert_eq!(doc.get("X_DATUM"), Some("1.25"));
        assert_eq!(doc.get("Y_DATUM"), Some("0"));
        assert_eq!(doc.sections.len(), 2);

        let sr: Vec<_> = doc.sections_named("step-repeat").collect();
        assert_eq!(sr.len(), 1);
        assert_eq!(sr[0].get("NAME"), Some("1UP"));
        assert_eq!(sr[0].get("EMPTY"), Some(""));
        assert_eq!(sr[0].get_non_empty("EMPTY"), None);

        let layers: Vec<_> = doc.sections_named("LAYER").collect();
        assert_eq!(layers.len(), 1);
        assert_eq!(layers[0].get("ROW"), Some("1"));
        assert_eq!(layers[0].get("name"), Some("top"));
    }

    #[test]
    fn preserves_equals_inside_values() {
        let doc = parse_structured("ODB_SOURCE=Altium=24.1\n");
        assert_eq!(doc.get("ODB_SOURCE"), Some("Altium=24.1"));
    }
}
