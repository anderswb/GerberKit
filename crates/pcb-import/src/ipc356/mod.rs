//! Tolerant IPC-D-356 / IPC-D-356A / IPC-D-356B bare-board electrical test netlist importer.
//!
//! Implements `docs/IPC356_SPEC.md`:
//! - 3-level test-record parser (Level 1 fixed columns -> Level 2 `A\d\d X` anchor fallback -> Level 3 raw).
//! - All 5 real-world `P  NNAME` alias conventions + `C  ` comment aliases + multi-line continuations.
//! - Multi-line `017`/`027`/`067` complex padstack grouping, `307` blind/buried vias, `099` probes,
//!   `309` stepped images, `378`/`078` conductors, `379`/`079` adjacencies, `389`/`089` outlines,
//!   `370`/`380` passives, and `390` non-test features.
//! - Real-world EDA quirk handling (Cadence Allegro 23.1 `S0`-`S3` mask-opening inversion & stackup
//!   comments, KiCad `arrayDim`/negated rotation/clamping, CAM350 blank-for-zero & `X=Y` round pads,
//!   EAGLE column shifts, trimmed lines, unterminated 80-byte card images, UTF-8/Windows-1252).

use std::collections::HashMap;

use pcb_ir::{
    BBoxNm, LogicalNetlist, MaterialStackupEntry, NetlistSourceKind, ParseWarning, SymbolInterner,
    WarningCategory, WarningSeverity,
};

use crate::Units;

mod pass1;
mod pass2;
mod pass3;
mod records;
#[cfg(test)]
mod tests;

use pass1::run_pass1;
use records::decode_lines;

/// Options controlling IPC-D-356 parsing behavior.
#[derive(Debug, Clone)]
pub struct Ipc356ParseOptions {
    /// Manual unit override (overrides `P  UNITS` when `Some`).
    pub units_override: Option<Units>,
    /// Parse `378`/`078` conductor geometry (set `false` for fast lightweight loads on 100+ MB files).
    pub load_conductors: bool,
    /// Promote tolerant warnings (`W-*`) to errors and check strict 80-col compliance.
    pub strict: bool,
}

impl Default for Ipc356ParseOptions {
    fn default() -> Self {
        Self {
            units_override: None,
            load_conductors: true,
            strict: false,
        }
    }
}

/// Lightweight header summary extracted during staging (`loader.rs` / Import Review Dialog).
#[derive(Debug, Clone, Default)]
pub struct Ipc356HeaderSummary {
    pub declared_revision: Option<NetlistSourceKind>,
    pub inferred_revision: Option<NetlistSourceKind>,
    pub units: Option<Units>,
    pub units_inferred: bool,
    pub writer: Option<String>,
    pub writer_evidence: Option<String>,
    pub job: Option<String>,
    pub title: Option<String>,
    pub rev: Option<String>,
    pub copper_layer_count: Option<u16>,
    pub total_thickness_nm: Option<i64>,
    pub material_stackup: Vec<MaterialStackupEntry>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum UnitsMode {
    Cust0InchDeg, // 0.0001 in = 2540 nm, degrees
    Cust1MmDeg,   // 0.001 mm = 1000 nm, degrees
    Cust2InchRad, // 0.0001 in = 2540 nm, radians
    SiMmDeg,      // 0.001 mm = 1000 nm, degrees
    SiMmRad,      // 0.001 mm = 1000 nm, radians
}

impl UnitsMode {
    pub(super) fn nm_per_count(self) -> i64 {
        match self {
            Self::Cust0InchDeg | Self::Cust2InchRad => 2_540,
            Self::Cust1MmDeg | Self::SiMmDeg | Self::SiMmRad => 1_000,
        }
    }

    fn base_units(self) -> Units {
        match self {
            Self::Cust0InchDeg | Self::Cust2InchRad => Units::Inches,
            Self::Cust1MmDeg | Self::SiMmDeg | Self::SiMmRad => Units::Millimeters,
        }
    }

    pub(super) fn is_radians(self) -> bool {
        matches!(self, Self::Cust2InchRad | Self::SiMmRad)
    }

    fn from_override(u: Units) -> Self {
        match u {
            Units::Inches => Self::Cust0InchDeg,
            Units::Millimeters => Self::Cust1MmDeg,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ImageSection {
    Primary,
    Stepped(u16),
    Panel,
}

/// Content sniffer per `IPC356_SPEC.md` §11:
/// accepts when >= 90% of the first 200 non-blank lines start with `C`/`P`/3-digits
/// and at least one line starts with `317`, `327`, or `999`.
pub fn is_ipc356_content(bytes: &[u8]) -> bool {
    let lines = decode_lines(bytes);
    let mut non_blank = 0usize;
    let mut valid_prefix = 0usize;
    let mut has_marker = false;

    for raw in &lines {
        if raw.trim().is_empty() {
            continue;
        }
        non_blank += 1;
        let b = raw.as_bytes();
        let is_cp =
            matches!(b.first(), Some(b'C' | b'c' | b'P' | b'p')) && (b.len() == 1 || b[1] == b' ');
        let is_3dig =
            b.len() >= 3 && b[0].is_ascii_digit() && b[1].is_ascii_digit() && b[2].is_ascii_digit();
        if is_cp || is_3dig {
            valid_prefix += 1;
        }
        if raw.starts_with("317") || raw.starts_with("327") || raw.starts_with("999") {
            has_marker = true;
        }
        if non_blank >= 200 && has_marker {
            break;
        }
    }

    if non_blank == 0 {
        return false;
    }

    // If first 200 lines were all comments/headers (common in Allegro with 160+ header lines),
    // scan further for a 317/327/999 marker.
    if !has_marker {
        for raw in lines.iter().skip(200) {
            if raw.starts_with("317") || raw.starts_with("327") || raw.starts_with("999") {
                has_marker = true;
                break;
            }
        }
    }

    has_marker && (valid_prefix * 10 >= non_blank * 9)
}

/// Fast header & stackup scanner used during staging (`loader.rs`).
pub fn scan_ipc356_header(bytes: &[u8]) -> Ipc356HeaderSummary {
    let lines = decode_lines(bytes);
    let pass1 = run_pass1(&lines, None, "", false, &mut Vec::new());
    Ipc356HeaderSummary {
        declared_revision: pass1.declared_rev,
        inferred_revision: Some(pass1.inferred_rev),
        units: pass1
            .units_mode
            .map(UnitsMode::base_units)
            .or(pass1.comment_units),
        units_inferred: pass1.units_mode.is_none(),
        writer: pass1.writer,
        writer_evidence: pass1.writer_evidence,
        job: pass1.job,
        title: pass1.title,
        rev: pass1.rev,
        copper_layer_count: pass1.allegro_copper_count.or(pass1.secondary_side_layer),
        total_thickness_nm: pass1.allegro_thickness_nm,
        material_stackup: pass1.allegro_stackup,
    }
}

/// Parse a complete IPC-D-356 / 356A / 356B file into a canonical [`LogicalNetlist`].
#[allow(clippy::too_many_arguments)]
pub fn parse_ipc356(
    bytes: &[u8],
    source_filename: String,
    options: &Ipc356ParseOptions,
    ref_bbox: Option<BBoxNm>,
    copper_layer_hint: Option<u16>,
    interner: &mut SymbolInterner,
    warnings: &mut Vec<ParseWarning>,
) -> Result<LogicalNetlist, String> {
    if !is_ipc356_content(bytes) {
        return Err(format!(
            "E-NOT356: '{source_filename}' does not appear to be an IPC-D-356 netlist"
        ));
    }

    let lines = decode_lines(bytes);
    let mut diag = DiagCollector::new(&source_filename, options.strict);

    // Pass 1: Parameters, comments, aliases, fingerprints, revision detection
    let pass1 = run_pass1(
        &lines,
        options.units_override,
        &source_filename,
        options.strict,
        warnings,
    );

    let rev = pass1.declared_rev.unwrap_or(pass1.inferred_rev);
    if let Some(decl) = pass1.declared_rev
        && decl != pass1.inferred_rev
    {
        diag.emit(
            "I-REVMISMATCH",
            WarningSeverity::Info,
            WarningCategory::Syntax,
            None,
            format!(
                "Declared revision {:?} differs from inferred {:?}",
                decl, pass1.inferred_rev
            ),
        );
    }

    // Determine effective units
    let units_mode = if let Some(u) = options.units_override {
        UnitsMode::from_override(u)
    } else if let Some(m) = pass1.units_mode {
        m
    } else if let Some(cu) = pass1.comment_units {
        diag.emit(
            "W-NOUNITS",
            WarningSeverity::Warning,
            WarningCategory::InferredFormat,
            None,
            format!(
                "No P  UNITS directive; inferred {:?} from comment header",
                cu
            ),
        );
        UnitsMode::from_override(cu)
    } else {
        diag.emit(
            "W-NOUNITS",
            WarningSeverity::Warning,
            WarningCategory::InferredFormat,
            None,
            "No P  UNITS directive found; assuming CUST 0 (0.0001 in)".into(),
        );
        UnitsMode::Cust0InchDeg
    };

    let is_rev_b = rev == NetlistSourceKind::IpcD356B;
    let is_kicad = pass1
        .writer
        .as_deref()
        .is_some_and(|w| w.eq_ignore_ascii_case("KiCad"));

    let pass2 = pass2::run_pass2(&lines, options, units_mode, is_rev_b, interner, &mut diag);
    pass3::finalize_netlist(
        &source_filename,
        pass1,
        pass2,
        rev,
        is_kicad,
        ref_bbox,
        copper_layer_hint,
        interner,
        diag,
        warnings,
    )
}

pub(super) struct DiagCollector<'a> {
    file: &'a str,
    strict: bool,
    counts: HashMap<&'static str, usize>,
    items: Vec<ParseWarning>,
}

impl<'a> DiagCollector<'a> {
    pub(super) fn new(file: &'a str, strict: bool) -> Self {
        Self {
            file,
            strict,
            counts: HashMap::new(),
            items: Vec::new(),
        }
    }

    pub(super) fn emit(
        &mut self,
        code: &'static str,
        severity: WarningSeverity,
        category: WarningCategory,
        line: Option<u32>,
        message: String,
    ) {
        let count = self.counts.entry(code).or_insert(0);
        *count += 1;
        if *count <= 20 {
            let sev = if self.strict && code.starts_with("W-") {
                WarningSeverity::Error
            } else {
                severity
            };
            self.items.push(ParseWarning {
                file: self.file.to_owned(),
                line,
                severity: sev,
                category,
                message: format!("[{code}] {message}"),
                location_nm: None,
            });
        }
    }

    pub(super) fn flush_into(mut self, out: &mut Vec<ParseWarning>) {
        for (code, count) in &self.counts {
            if *count > 20 {
                self.items.push(ParseWarning {
                    file: self.file.to_owned(),
                    line: None,
                    severity: WarningSeverity::Info,
                    category: WarningCategory::Syntax,
                    message: format!("[{code}] ... and {} more occurrences", count - 20),
                    location_nm: None,
                });
            }
        }
        out.extend(self.items);
    }
}
