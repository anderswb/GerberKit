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

use std::collections::{HashMap, HashSet};

use pcb_ir::{
    AssignedProbe, BBoxNm, Ipc356Conductor, Ipc356Extras, Ipc356NonTestFeature, Ipc356Outline,
    Ipc356PointMeta, Ipc356RecordKind, Ipc356TestAccess, LogicalNet, LogicalNetlist,
    MaterialStackupEntry, NetKind, NetlistExtras, NetlistHole, NetlistPadPoint, NetlistPadShape,
    NetlistPadstack, NetlistPassive, NetlistRegistration, NetlistSourceKind, PanelImageTransform,
    ParseWarning, PointNm, RawNetlistRecord, ResolvedLayer, SolderMaskCode, SolderMaskConvention,
    SymbolInterner, WarningCategory, WarningSeverity,
};
use smallvec::SmallVec;

use crate::Units;

mod pass1;
mod records;
#[cfg(test)]
mod tests;

use pass1::run_pass1;
use records::{
    decode_lines, is_3x7_or_307, parse_099_probe, parse_309_step, parse_390_size,
    parse_conductor_tokens, parse_test_record, parse_xy_pair, record_kind_for_opcode, slice_cols,
    slice_from, strip_prefix_ci,
};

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
    fn nm_per_count(self) -> i64 {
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

    fn is_radians(self) -> bool {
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
enum ImageSection {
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

    // Pass 2: Stream data records
    let mut section = ImageSection::Primary;
    let mut saw_eof = false;
    let mut trailing_reported = false;

    struct RawPadstackDraft {
        raw_net: String,
        component: Option<String>,
        pin: Option<String>,
        is_via: bool,
        is_midpoint: bool,
        position_nm: PointNm,
        hole: Option<NetlistHole>,
        span: Option<(u16, u16)>,
        points: SmallVec<[RawPointDraft; 1]>,
        in_panel: bool,
    }

    struct RawPointDraft {
        opcode: u16,
        kind: Ipc356RecordKind,
        access: Ipc356TestAccess,
        pad_shape: NetlistPadShape,
        rotation_udeg: Option<i32>,
        solder_mask: Option<SolderMaskCode>,
        probe: Option<AssignedProbe>,
        parse_level: u8,
        source_line: u32,
    }

    struct RawConductorDraft {
        raw_net: String,
        layer: u16,
        aperture_x_nm: i64,
        aperture_y_nm: Option<i64>,
        chains: Vec<Vec<PointNm>>,
        modal_x: i64,
        modal_y: i64,
        source_line: u32,
    }

    struct RawOutlineDraft {
        outline_type: String,
        data_tag: Option<String>,
        aperture_nm: i64,
        chains: Vec<Vec<PointNm>>,
        modal_x: i64,
        modal_y: i64,
        in_panel_section: bool,
        source_line: u32,
    }

    struct RawPassiveDraft {
        kind: char,
        name: String,
        layer: u16,
        net1: String,
        pos1: PointNm,
        net2: Option<String>,
        pos2: Option<PointNm>,
        raw_values: String,
        source_line: u32,
    }

    let mut padstacks_draft: Vec<RawPadstackDraft> = Vec::new();
    let mut conductors_draft: Vec<RawConductorDraft> = Vec::new();
    let mut outlines_draft: Vec<RawOutlineDraft> = Vec::new();
    let mut adjacencies_raw: Vec<(String, String)> = Vec::new();
    let mut passives_draft: Vec<RawPassiveDraft> = Vec::new();
    let mut non_test_features: Vec<Ipc356NonTestFeature> = Vec::new();
    let mut panel_images: Vec<PanelImageTransform> = Vec::new();
    let mut raw_records: Vec<RawNetlistRecord> = Vec::new();

    let mut last_primary_padstack: Option<usize> = None;
    let mut last_adj_subject: Option<String> = None;
    let mut last_primary_line: Option<u32> = None;
    let mut unknown_opcodes_seen: HashSet<String> = HashSet::new();
    let mut condtok_warned = false;
    let mut max_layer_seen: u16 = 0;

    for (idx, line) in lines.iter().enumerate() {
        let line_no = (idx + 1) as u32;
        if line.trim().is_empty() {
            continue;
        }
        if saw_eof {
            if !trailing_reported {
                trailing_reported = true;
                diag.emit(
                    "W-TRAILING",
                    WarningSeverity::Warning,
                    WarningCategory::Syntax,
                    Some(line_no),
                    "Non-blank text found after 999 end-of-job record".into(),
                );
            }
            continue;
        }

        if options.strict && line.len() != 80 && !line.starts_with("999") {
            diag.emit(
                "W-LINELEN",
                WarningSeverity::Warning,
                WarningCategory::Syntax,
                Some(line_no),
                format!("Strict mode: line length is {} (expected 80)", line.len()),
            );
        }

        let first = line.as_bytes()[0];
        if matches!(first, b'C' | b'c') && (line.len() == 1 || line.as_bytes()[1] == b' ') {
            // Comments do not break continuation attachment!
            continue;
        }
        if matches!(first, b'P' | b'p') && (line.len() == 1 || line.as_bytes()[1] == b' ') {
            // Track IMAGE section transitions
            let rest = slice_from(line, 4).trim();
            if let Some(img_val) = strip_prefix_ci(rest, "IMAGE") {
                let v = img_val.trim();
                if v.eq_ignore_ascii_case("PRIMARY") {
                    section = ImageSection::Primary;
                } else if v.eq_ignore_ascii_case("PANEL") {
                    section = ImageSection::Panel;
                } else if let Ok(n) = v.parse::<u16>() {
                    section = ImageSection::Stepped(n);
                }
            }
            continue;
        }

        let op = slice_cols(line, 1, 3).trim();
        if op == "999" {
            saw_eof = true;
            continue;
        }

        let has_tab = line.contains('\t');
        if has_tab {
            diag.emit(
                "W-TAB",
                WarningSeverity::Warning,
                WarningCategory::Syntax,
                Some(line_no),
                "Tab character found in data record; using Level 2 token parser".into(),
            );
        }

        match op {
            // Primary test records: 307, 317, 327, 337, 347, 357, 367, 377, or any 3x7
            s if is_3x7_or_307(s) => {
                let opcode: u16 = s.parse().unwrap_or(317);
                let kind = record_kind_for_opcode(opcode);
                match parse_test_record(
                    line, opcode, kind, units_mode, is_rev_b, has_tab, line_no, interner, &mut diag,
                ) {
                    Some(parsed) => {
                        record_layer_max(&mut max_layer_seen, parsed.access, parsed.span);
                        let pt = RawPointDraft {
                            opcode,
                            kind,
                            access: parsed.access,
                            pad_shape: parsed.pad_shape,
                            rotation_udeg: parsed.rotation_udeg,
                            solder_mask: parsed.solder_mask,
                            probe: None,
                            parse_level: parsed.parse_level,
                            source_line: line_no,
                        };
                        let ps = RawPadstackDraft {
                            raw_net: parsed.raw_net,
                            component: parsed.component,
                            pin: parsed.pin,
                            is_via: parsed.is_via,
                            is_midpoint: parsed.is_midpoint,
                            position_nm: parsed.position_nm,
                            hole: parsed.hole,
                            span: parsed.span,
                            points: smallvec::smallvec![pt],
                            in_panel: section == ImageSection::Panel,
                        };
                        padstacks_draft.push(ps);
                        last_primary_padstack = Some(padstacks_draft.len() - 1);
                        last_primary_line = Some(line_no);
                    }
                    None => {
                        raw_records.push(RawNetlistRecord {
                            opcode: s.to_owned(),
                            text: line.clone(),
                            line: line_no,
                            parent_line: None,
                        });
                        last_primary_padstack = None;
                        last_primary_line = Some(line_no);
                    }
                }
            }

            // Feature continuations: 017, 027, 067
            "017" | "027" | "067" => {
                let opcode: u16 = op.parse().unwrap_or(17);
                let kind = match opcode {
                    27 => Ipc356RecordKind::SmdPad,
                    67 => Ipc356RecordKind::ToolingHole,
                    _ => Ipc356RecordKind::ThroughHole,
                };
                if let Some(parsed) = parse_test_record(
                    line, opcode, kind, units_mode, is_rev_b, has_tab, line_no, interner, &mut diag,
                ) {
                    record_layer_max(&mut max_layer_seen, parsed.access, parsed.span);
                    if let Some(pidx) = last_primary_padstack {
                        let parent = &mut padstacks_draft[pidx];
                        if parent.hole.is_none() && parsed.hole.is_some() {
                            parent.hole = parsed.hole;
                        }
                        if parent.span.is_none() && parsed.span.is_some() {
                            parent.span = parsed.span;
                        }
                        if parent.component.is_none() && parsed.component.is_some() {
                            parent.component = parsed.component;
                        }
                        if parent.pin.is_none() && parsed.pin.is_some() {
                            parent.pin = parsed.pin;
                        }
                        // Only append as an extra surface point if it carries a pad shape,
                        // specific surface layer, or mask (avoid duplicating drill-only 017 lines
                        // when parent already has surface pads).
                        let has_surface_info = parsed.pad_shape != NetlistPadShape::Unknown
                            || !matches!(
                                parsed.access,
                                Ipc356TestAccess::BothSides | Ipc356TestAccess::Unknown
                            )
                            || parsed.solder_mask.is_some();
                        if has_surface_info {
                            parent.points.push(RawPointDraft {
                                opcode,
                                kind,
                                access: parsed.access,
                                pad_shape: parsed.pad_shape,
                                rotation_udeg: parsed.rotation_udeg,
                                solder_mask: parsed.solder_mask,
                                probe: None,
                                parse_level: parsed.parse_level,
                                source_line: line_no,
                            });
                        }
                    } else {
                        diag.emit(
                            "W-ORPHAN",
                            WarningSeverity::Warning,
                            WarningCategory::Syntax,
                            Some(line_no),
                            format!("Orphan {op} continuation with no preceding primary record; parsed standalone"),
                        );
                        let pt = RawPointDraft {
                            opcode,
                            kind,
                            access: parsed.access,
                            pad_shape: parsed.pad_shape,
                            rotation_udeg: parsed.rotation_udeg,
                            solder_mask: parsed.solder_mask,
                            probe: None,
                            parse_level: parsed.parse_level,
                            source_line: line_no,
                        };
                        padstacks_draft.push(RawPadstackDraft {
                            raw_net: parsed.raw_net,
                            component: parsed.component,
                            pin: parsed.pin,
                            is_via: parsed.is_via,
                            is_midpoint: parsed.is_midpoint,
                            position_nm: parsed.position_nm,
                            hole: parsed.hole,
                            span: parsed.span,
                            points: smallvec::smallvec![pt],
                            in_panel: section == ImageSection::Panel,
                        });
                    }
                } else {
                    raw_records.push(RawNetlistRecord {
                        opcode: op.to_owned(),
                        text: line.clone(),
                        line: line_no,
                        parent_line: last_primary_line,
                    });
                }
            }

            // 099: Assigned test-point location
            "099" => {
                if let Some(probe) = parse_099_probe(line, units_mode) {
                    if let Some(pidx) = last_primary_padstack
                        && let Some(pt) = padstacks_draft[pidx].points.last_mut()
                    {
                        pt.probe = Some(probe);
                    } else {
                        diag.emit(
                            "W-ORPHAN",
                            WarningSeverity::Warning,
                            WarningCategory::Syntax,
                            Some(line_no),
                            "Orphan 099 assigned test-point record".into(),
                        );
                    }
                } else {
                    raw_records.push(RawNetlistRecord {
                        opcode: "099".into(),
                        text: line.clone(),
                        line: line_no,
                        parent_line: last_primary_line,
                    });
                }
            }

            // 088: Soldermask clearance (keep raw)
            "088" => {
                raw_records.push(RawNetlistRecord {
                    opcode: "088".into(),
                    text: line.clone(),
                    line: line_no,
                    parent_line: last_primary_line,
                });
            }

            // 309: Stepped-image translation
            "309" => {
                let img_num = match section {
                    ImageSection::Stepped(n) => n,
                    _ => (panel_images.len() as u16) + 2,
                };
                if let Some(step) = parse_309_step(line, img_num, units_mode) {
                    panel_images.push(step);
                } else {
                    raw_records.push(RawNetlistRecord {
                        opcode: "309".into(),
                        text: line.clone(),
                        line: line_no,
                        parent_line: None,
                    });
                }
                last_primary_line = Some(line_no);
            }

            // 378 / 078: Conductors (optional lazy load)
            "378" => {
                last_primary_line = Some(line_no);
                if !options.load_conductors {
                    continue;
                }
                let raw_net = slice_cols(line, 4, 17).trim().to_owned();
                let layer_str = slice_cols(line, 19, 21).trim();
                let layer = layer_str
                    .strip_prefix(['L', 'l'])
                    .and_then(|d| d.trim().parse::<u16>().ok())
                    .unwrap_or(1);
                if layer > max_layer_seen {
                    max_layer_seen = layer;
                }
                let tokens_str = slice_from(line, 23);
                let mut draft = RawConductorDraft {
                    raw_net,
                    layer,
                    aperture_x_nm: 0,
                    aperture_y_nm: None,
                    chains: Vec::new(),
                    modal_x: 0,
                    modal_y: 0,
                    source_line: line_no,
                };
                let unknown = parse_conductor_tokens(
                    tokens_str,
                    true,
                    units_mode,
                    &mut draft.aperture_x_nm,
                    &mut draft.aperture_y_nm,
                    &mut draft.chains,
                    &mut draft.modal_x,
                    &mut draft.modal_y,
                );
                if unknown && !condtok_warned {
                    condtok_warned = true;
                    diag.emit(
                        "W-CONDTOK",
                        WarningSeverity::Warning,
                        WarningCategory::Syntax,
                        Some(line_no),
                        "Unrecognised token in 378/078 conductor stream (ending current chain)"
                            .into(),
                    );
                }
                conductors_draft.push(draft);
            }
            "078" => {
                if !options.load_conductors {
                    continue;
                }
                if let Some(draft) = conductors_draft.last_mut() {
                    let tokens_str = slice_from(line, 23);
                    let tokens_str = if tokens_str.trim().is_empty() {
                        slice_from(line, 4)
                    } else {
                        tokens_str
                    };
                    let mut dummy_x = draft.aperture_x_nm;
                    let mut dummy_y = draft.aperture_y_nm;
                    let unknown = parse_conductor_tokens(
                        tokens_str,
                        false,
                        units_mode,
                        &mut dummy_x,
                        &mut dummy_y,
                        &mut draft.chains,
                        &mut draft.modal_x,
                        &mut draft.modal_y,
                    );
                    if unknown && !condtok_warned {
                        condtok_warned = true;
                        diag.emit(
                            "W-CONDTOK",
                            WarningSeverity::Warning,
                            WarningCategory::Syntax,
                            Some(line_no),
                            "Unrecognised token in 078 conductor continuation".into(),
                        );
                    }
                } else {
                    diag.emit(
                        "W-ORPHAN",
                        WarningSeverity::Warning,
                        WarningCategory::Syntax,
                        Some(line_no),
                        "Orphan 078 conductor continuation".into(),
                    );
                }
            }

            // 379 / 079: Net adjacency
            "379" => {
                let mut iter = slice_from(line, 4).split_whitespace();
                if let Some(subj) = iter.next() {
                    let subj_s = subj.to_owned();
                    for adj in iter {
                        adjacencies_raw.push((subj_s.clone(), adj.to_owned()));
                    }
                    last_adj_subject = Some(subj_s);
                }
                last_primary_line = Some(line_no);
            }
            "079" => {
                if let Some(subj) = &last_adj_subject {
                    for adj in slice_from(line, 4).split_whitespace() {
                        adjacencies_raw.push((subj.clone(), adj.to_owned()));
                    }
                } else {
                    diag.emit(
                        "W-ORPHAN",
                        WarningSeverity::Warning,
                        WarningCategory::Syntax,
                        Some(line_no),
                        "Orphan 079 adjacency continuation".into(),
                    );
                }
            }

            // 389 / 089: Board / panel outline
            "389" => {
                let outline_type = slice_cols(line, 4, 17).trim().to_owned();
                let data_tag_s = slice_cols(line, 19, 21).trim();
                let data_tag = (!data_tag_s.is_empty()).then(|| data_tag_s.to_owned());
                let tokens_str = slice_from(line, 23);
                let mut draft = RawOutlineDraft {
                    outline_type: if outline_type.is_empty() {
                        "BOARD_EDGE".into()
                    } else {
                        outline_type
                    },
                    data_tag,
                    aperture_nm: 0,
                    chains: Vec::new(),
                    modal_x: 0,
                    modal_y: 0,
                    in_panel_section: section == ImageSection::Panel,
                    source_line: line_no,
                };
                let mut dummy_y = None;
                let unknown = parse_conductor_tokens(
                    tokens_str,
                    true,
                    units_mode,
                    &mut draft.aperture_nm,
                    &mut dummy_y,
                    &mut draft.chains,
                    &mut draft.modal_x,
                    &mut draft.modal_y,
                );
                if unknown && !condtok_warned {
                    condtok_warned = true;
                    diag.emit(
                        "W-CONDTOK",
                        WarningSeverity::Warning,
                        WarningCategory::Syntax,
                        Some(line_no),
                        "Unrecognised token in 389 outline stream".into(),
                    );
                }
                outlines_draft.push(draft);
                last_primary_line = Some(line_no);
            }
            "089" => {
                if let Some(draft) = outlines_draft.last_mut() {
                    let tokens_str = slice_from(line, 23);
                    let tokens_str = if tokens_str.trim().is_empty() {
                        slice_from(line, 4)
                    } else {
                        tokens_str
                    };
                    let mut dummy_x = draft.aperture_nm;
                    let mut dummy_y = None;
                    parse_conductor_tokens(
                        tokens_str,
                        false,
                        units_mode,
                        &mut dummy_x,
                        &mut dummy_y,
                        &mut draft.chains,
                        &mut draft.modal_x,
                        &mut draft.modal_y,
                    );
                } else {
                    diag.emit(
                        "W-ORPHAN",
                        WarningSeverity::Warning,
                        WarningCategory::Syntax,
                        Some(line_no),
                        "Orphan 089 outline continuation".into(),
                    );
                }
            }

            // 370/070 & 380/080: Embedded / on-board passives
            "370" | "380" => {
                let net1 = slice_cols(line, 4, 17).trim().to_owned();
                let layer = slice_cols(line, 19, 21)
                    .trim()
                    .strip_prefix(['A', 'a', 'L', 'l'])
                    .and_then(|d| d.parse::<u16>().ok())
                    .unwrap_or(1);
                let pos1 =
                    parse_xy_pair(slice_cols(line, 23, 38), units_mode).unwrap_or(PointNm::ZERO);
                let kind = slice_cols(line, 40, 40)
                    .chars()
                    .next()
                    .unwrap_or('R')
                    .to_ascii_uppercase();
                let raw_values = slice_cols(line, 42, 64).trim().to_owned();
                let name = slice_cols(line, 66, 79).trim().to_owned();
                passives_draft.push(RawPassiveDraft {
                    kind,
                    name,
                    layer,
                    net1,
                    pos1,
                    net2: None,
                    pos2: None,
                    raw_values,
                    source_line: line_no,
                });
                last_primary_line = Some(line_no);
            }
            "070" | "080" => {
                if let Some(p) = passives_draft.last_mut() {
                    let net2 = slice_cols(line, 4, 17).trim().to_owned();
                    let pos2 = parse_xy_pair(slice_cols(line, 23, 38), units_mode)
                        .unwrap_or(PointNm::ZERO);
                    if let Some(l) = slice_cols(line, 68, 70)
                        .trim()
                        .strip_prefix(['L', 'l'])
                        .and_then(|d| d.parse::<u16>().ok())
                    {
                        p.layer = l;
                    }
                    p.net2 = Some(net2);
                    p.pos2 = Some(pos2);
                } else {
                    diag.emit(
                        "W-ORPHAN",
                        WarningSeverity::Warning,
                        WarningCategory::Syntax,
                        Some(line_no),
                        format!("Orphan {op} passive continuation"),
                    );
                }
            }

            // 390 / 090: Non-test features
            "390" => {
                let ftype = slice_cols(line, 4, 17).trim();
                let layer = slice_cols(line, 19, 21)
                    .trim()
                    .strip_prefix(['L', 'l'])
                    .and_then(|d| d.parse::<u16>().ok())
                    .unwrap_or(0);
                let position_nm =
                    parse_xy_pair(slice_cols(line, 23, 38), units_mode).unwrap_or(PointNm::ZERO);
                let size_nm = parse_390_size(slice_cols(line, 40, 49), units_mode);
                let raw_tail = slice_from(line, 50).trim().to_owned();
                non_test_features.push(Ipc356NonTestFeature {
                    feature_type: interner.intern(if ftype.is_empty() {
                        "NON_TEST"
                    } else {
                        ftype
                    }),
                    layer,
                    position_nm,
                    size_nm,
                    raw_tail,
                    source_line: line_no,
                });
                last_primary_line = Some(line_no);
            }
            "090" | "350" | "050" | "051" | "371" | "071" | "381" | "081" => {
                raw_records.push(RawNetlistRecord {
                    opcode: op.to_owned(),
                    text: line.clone(),
                    line: line_no,
                    parent_line: if op.starts_with('0') {
                        last_primary_line
                    } else {
                        None
                    },
                });
            }

            other => {
                if unknown_opcodes_seen.insert(other.to_owned()) {
                    let (code, sev) = if is_rev_b {
                        ("I-OPCODE-B", WarningSeverity::Info)
                    } else {
                        ("W-OPCODE", WarningSeverity::Warning)
                    };
                    diag.emit(
                        code,
                        sev,
                        WarningCategory::Syntax,
                        Some(line_no),
                        format!("Unknown IPC-D-356 op-code '{other}'; stored raw"),
                    );
                }
                raw_records.push(RawNetlistRecord {
                    opcode: other.to_owned(),
                    text: line.clone(),
                    line: line_no,
                    parent_line: if other.starts_with('0') {
                        last_primary_line
                    } else {
                        None
                    },
                });
            }
        }
    }

    if !saw_eof {
        diag.emit(
            "W-NOEOF",
            WarningSeverity::Warning,
            WarningCategory::Truncation,
            None,
            "Missing 999 end-of-job record (file may be truncated)".into(),
        );
    }

    // -----------------------------------------------------------------------
    // Pass 3: Resolve aliases, bottom layer, solder-mask convention, nets & bbox
    // -----------------------------------------------------------------------

    // Check whether the file uses full `NNAME<suffix>` keys directly in data records;
    // if so, avoid letting a bare suffix accidentally shadow an unrelated net with the same text.
    let mut used_full_alias_keys: HashSet<String> = HashSet::new();
    for ps in &padstacks_draft {
        if pass1.aliases_full.contains_key(&ps.raw_net) {
            used_full_alias_keys.insert(ps.raw_net.clone());
        }
    }

    let resolve_net_name = |raw: &str| -> (String, Option<String>) {
        if let Some(full) = pass1.aliases_full.get(raw) {
            return (full.clone(), Some(raw.to_owned()));
        }
        if let Some(full) = pass1.aliases_bare.get(raw) {
            let full_key = format!("NNAME{raw}");
            if !used_full_alias_keys.contains(&full_key) {
                return (full.clone(), Some(raw.to_owned()));
            }
        }
        if let Some(full) = pass1.comment_aliases.get(raw) {
            return (full.clone(), Some(raw.to_owned()));
        }
        (raw.to_owned(), None)
    };

    // Determine bottom copper layer number (§7 priority order)
    let bottom_layer = pass1
        .secondary_side_layer
        .or(copper_layer_hint)
        .or(pass1.allegro_copper_count)
        .or((max_layer_seen >= 2).then_some(max_layer_seen));

    // Check W-ACCESS ambiguity (only A00/A01/A02 seen on test records while 378 has layers > 2)
    let max_test_layer = padstacks_draft
        .iter()
        .flat_map(|ps| ps.points.iter())
        .filter_map(|pt| match pt.access {
            Ipc356TestAccess::Layer(n) => Some(n),
            _ => None,
        })
        .max()
        .unwrap_or(0);
    let max_cond_layer = conductors_draft.iter().map(|c| c.layer).max().unwrap_or(0);
    if max_test_layer == 2 && max_cond_layer > 2 && pass1.secondary_side_layer.is_none() {
        diag.emit(
            "W-ACCESS",
            WarningSeverity::Warning,
            WarningCategory::Classification,
            None,
            format!(
                "Ambiguous bottom-side access code: test records only use A00/A01/A02 while 378 conductors reach layer {max_cond_layer}"
            ),
        );
    }

    // Auto-detect solder mask convention (`MaskOpening` vs `MaskPresence`) from 327 top SMD pads
    let mask_convention = {
        let mut top_smd_s1 = 0usize;
        let mut top_smd_s0_or_s2 = 0usize;
        for ps in &padstacks_draft {
            for pt in &ps.points {
                if pt.kind == Ipc356RecordKind::SmdPad && pt.access == Ipc356TestAccess::Layer(1) {
                    match pt.solder_mask {
                        Some(SolderMaskCode::S1) => top_smd_s1 += 1,
                        Some(SolderMaskCode::S0 | SolderMaskCode::S2) => top_smd_s0_or_s2 += 1,
                        _ => {}
                    }
                }
            }
        }
        if top_smd_s1 == 0 && top_smd_s0_or_s2 == 0 {
            SolderMaskConvention::Unknown
        } else if top_smd_s1 > top_smd_s0_or_s2 * 2 {
            SolderMaskConvention::MaskOpening
        } else {
            SolderMaskConvention::MaskPresence
        }
    };

    // Check if netlist is anonymous CAM-extracted (all named nets match ^\$?[A-Za-z]*\d+$ & no refdes)
    let any_refdes = padstacks_draft
        .iter()
        .any(|ps| ps.component.is_some() && !ps.is_via);
    let mut all_named_look_anonymous = !any_refdes;
    let mut any_named_net = false;
    let mut any_14_char_net = false;

    for ps in &padstacks_draft {
        if !is_unconnected_net(&ps.raw_net) {
            any_named_net = true;
            if ps.raw_net.len() == 14 {
                any_14_char_net = true;
            }
            let (resolved, _) = resolve_net_name(&ps.raw_net);
            if !looks_anonymous_net(&resolved) {
                all_named_look_anonymous = false;
            }
        }
    }

    let has_any_alias = !pass1.aliases_full.is_empty() || !pass1.comment_aliases.is_empty();
    if !has_any_alias && any_14_char_net {
        diag.emit(
            "W-TRUNC",
            WarningSeverity::Warning,
            WarningCategory::Syntax,
            None,
            "No NNAME aliases present and at least one net name fills all 14 columns (possible silent truncation)".into(),
        );
    }

    // Build canonical LogicalNet, NetlistPadstack, and Ipc356PointMeta vectors
    let mut nets: Vec<LogicalNet> = Vec::new();
    let mut net_name_to_idx: HashMap<String, u32> = HashMap::new();
    let mut net_lower_to_idx: HashMap<String, u32> = HashMap::new();
    let mut padstacks: Vec<NetlistPadstack> = Vec::with_capacity(padstacks_draft.len());
    let mut point_meta: Vec<Ipc356PointMeta> = Vec::new();
    let mut bbox: Option<BBoxNm> = None;
    let mut unconnected_counter = 0u32;

    // Duplicate-point check: (pos, resolved_layer) -> net_idx
    let mut seen_points: HashMap<(PointNm, ResolvedLayer), u32> = HashMap::new();

    for ps in padstacks_draft {
        if ps.in_panel {
            // Panel section padstacks are kept out of primary single-board netlist
            continue;
        }

        let net_idx = if is_unconnected_net(&ps.raw_net) {
            unconnected_counter += 1;
            let synth = format!("$NC_{unconnected_counter}");
            let idx = nets.len() as u32;
            nets.push(LogicalNet {
                name: interner.intern(&synth),
                file_name: (!ps.raw_net.is_empty()).then(|| interner.intern(&ps.raw_net)),
                alias_key: None,
                net_class: None,
                kind: NetKind::Unconnected,
                padstack_indices: Vec::new(),
                possibly_truncated: false,
                tail_truncated: false,
            });
            idx
        } else {
            let (resolved, alias_used) = resolve_net_name(&ps.raw_net);
            if let Some(&existing) = net_name_to_idx.get(&resolved) {
                existing
            } else {
                let idx = nets.len() as u32;
                let kind = if any_named_net && all_named_look_anonymous {
                    NetKind::Anonymous
                } else {
                    NetKind::Named
                };
                let file_name_sym = (ps.raw_net != resolved).then(|| interner.intern(&ps.raw_net));
                let alias_sym = alias_used.as_deref().map(|a| interner.intern(a));
                nets.push(LogicalNet {
                    name: interner.intern(&resolved),
                    file_name: file_name_sym,
                    alias_key: alias_sym,
                    net_class: None,
                    kind,
                    padstack_indices: Vec::new(),
                    possibly_truncated: !has_any_alias && ps.raw_net.len() == 14,
                    tail_truncated: is_kicad && alias_used.is_some() && resolved.len() == 58,
                });
                net_name_to_idx.insert(resolved.clone(), idx);
                net_lower_to_idx
                    .entry(resolved.to_ascii_lowercase())
                    .or_insert(idx);
                idx
            }
        };

        let mut points: SmallVec<[NetlistPadPoint; 1]> = SmallVec::with_capacity(ps.points.len());
        for pt in ps.points {
            let resolved_layer = resolve_layer(pt.access, ps.span, bottom_layer);
            let solder_mask_open =
                resolve_solder_mask_open(pt.solder_mask, resolved_layer, mask_convention);

            if nets[net_idx as usize].kind != NetKind::Unconnected {
                if let Some(&prev_net) = seen_points.get(&(ps.position_nm, resolved_layer))
                    && prev_net != net_idx
                {
                    diag.emit(
                        "W-DUPPOINT",
                        WarningSeverity::Warning,
                        WarningCategory::Syntax,
                        Some(pt.source_line),
                        "Two test points at identical location and layer belong to different nets"
                            .into(),
                    );
                } else {
                    seen_points.insert((ps.position_nm, resolved_layer), net_idx);
                }
            }

            let meta_idx = point_meta.len() as u32;
            point_meta.push(Ipc356PointMeta {
                opcode: pt.opcode,
                kind: pt.kind,
                access: pt.access,
                solder_mask: pt.solder_mask,
                probe: pt.probe,
                parse_level: pt.parse_level,
                source_line: pt.source_line,
            });
            points.push(NetlistPadPoint {
                resolved_layer,
                pad_shape: pt.pad_shape,
                rotation_udeg: pt.rotation_udeg,
                rotation_sense_known: !is_kicad && pt.rotation_udeg.is_some(),
                solder_mask_open,
                format_meta_idx: Some(meta_idx),
            });
        }

        let ps_idx = padstacks.len() as u32;
        nets[net_idx as usize].padstack_indices.push(ps_idx);

        // Resolve optional CNAME/PNAME/C PIN aliases
        let comp_resolved = ps
            .component
            .map(|c| pass1.cname_aliases.get(&c).cloned().unwrap_or(c));
        let pin_resolved = ps.pin.map(|p| {
            if let Some(ref c) = comp_resolved
                && let Some(real_p) = pass1.pin_aliases.get(&(c.clone(), p.clone()))
            {
                return real_p.clone();
            }
            pass1.pname_aliases.get(&p).cloned().unwrap_or(p)
        });

        let pt_bb = BBoxNm::from_point(ps.position_nm);
        bbox = Some(match bbox {
            Some(acc) => acc.union(pt_bb),
            None => pt_bb,
        });

        padstacks.push(NetlistPadstack {
            net_idx,
            component: comp_resolved.as_deref().map(|s| interner.intern(s)),
            pin: pin_resolved.as_deref().map(|s| interner.intern(s)),
            is_via: ps.is_via,
            is_midpoint: ps.is_midpoint,
            position_nm: ps.position_nm,
            hole: ps.hole,
            span: ps.span,
            points,
            feature_refs: SmallVec::new(),
        });
    }

    // Resolve internal net lookup helper for 378 / 379 / 370 / 380
    let mut netcase_warned = false;
    let mut lookup_or_create_net =
        |raw: &str, line_no: u32, interner: &mut SymbolInterner| -> u32 {
            let (resolved, alias_used) = resolve_net_name(raw);
            if let Some(&idx) = net_name_to_idx.get(&resolved) {
                return idx;
            }
            if let Some(&idx) = net_lower_to_idx.get(&resolved.to_ascii_lowercase()) {
                if !netcase_warned {
                    netcase_warned = true;
                    diag.emit(
                        "I-NETCASE",
                        WarningSeverity::Info,
                        WarningCategory::Syntax,
                        Some(line_no),
                        format!("Internal 378/379 net '{resolved}' matched case-insensitively"),
                    );
                }
                return idx;
            }
            let idx = nets.len() as u32;
            nets.push(LogicalNet {
                name: interner.intern(&resolved),
                file_name: (raw != resolved).then(|| interner.intern(raw)),
                alias_key: alias_used.as_deref().map(|a| interner.intern(a)),
                net_class: None,
                kind: NetKind::Named,
                padstack_indices: Vec::new(),
                possibly_truncated: false,
                tail_truncated: false,
            });
            net_name_to_idx.insert(resolved.clone(), idx);
            net_lower_to_idx.insert(resolved.to_ascii_lowercase(), idx);
            idx
        };

    // Finalize 378 conductors
    let mut conductors = Vec::with_capacity(conductors_draft.len());
    for c in conductors_draft {
        let net_idx = lookup_or_create_net(&c.raw_net, c.source_line, interner);
        conductors.push(Ipc356Conductor {
            net_idx,
            layer: c.layer,
            aperture_x_nm: c.aperture_x_nm,
            aperture_y_nm: c.aperture_y_nm,
            chains: c.chains,
            source_line: c.source_line,
        });
    }

    // Finalize 379 symmetric adjacencies
    let mut adj_set: HashSet<(u32, u32)> = HashSet::new();
    let mut adjacencies: Vec<(u32, u32)> = Vec::new();
    for (a, b) in adjacencies_raw {
        let na = lookup_or_create_net(&a, 0, interner);
        let nb = lookup_or_create_net(&b, 0, interner);
        if na == nb {
            continue;
        }
        if adj_set.insert((na, nb)) {
            adjacencies.push((na, nb));
        }
        if adj_set.insert((nb, na)) {
            adjacencies.push((nb, na));
        }
    }

    // Finalize 389 outlines
    let outlines: Vec<Ipc356Outline> = outlines_draft
        .into_iter()
        .map(|o| Ipc356Outline {
            outline_type: interner.intern(&o.outline_type),
            data_tag: o.data_tag.as_deref().map(|t| interner.intern(t)),
            aperture_nm: o.aperture_nm,
            chains: o.chains,
            in_panel_section: o.in_panel_section,
            source_line: o.source_line,
        })
        .collect();

    // Finalize 370/380 passives
    let mut passives = Vec::with_capacity(passives_draft.len());
    for p in passives_draft {
        let n1 = lookup_or_create_net(&p.net1, p.source_line, interner);
        let n2 = p
            .net2
            .as_deref()
            .map(|n| lookup_or_create_net(n, p.source_line, interner))
            .unwrap_or(n1);
        passives.push(NetlistPassive {
            kind: p.kind,
            name: interner.intern(if p.name.is_empty() {
                "PASSIVE"
            } else {
                &p.name
            }),
            layer: p.layer,
            terminals: [(n1, p.pos1), (n2, p.pos2.unwrap_or(p.pos1))],
            raw_values: p.raw_values,
        });
    }

    // Validate scale against Gerber/profile reference bbox (§9)
    if let (Some(nbb), Some(rbb)) = (bbox, ref_bbox)
        && let Some(factor) = detect_scale_mismatch(nbb, rbb)
    {
        diag.emit(
            "W-SCALE",
            WarningSeverity::Warning,
            WarningCategory::InferredFormat,
            None,
            format!(
                "IPC-D-356 extents disagree with board geometry; scale factor ~{factor:.4}x would align them (check units override)"
            ),
        );
    }

    diag.flush_into(warnings);

    Ok(LogicalNetlist {
        source_filename,
        source_kind: Some(rev),
        copper_layer_count: pass1
            .allegro_copper_count
            .or(pass1.secondary_side_layer)
            .or(bottom_layer),
        registration: NetlistRegistration::identity(),
        nets,
        padstacks,
        adjacencies,
        passives,
        bbox,
        extras: Some(NetlistExtras::Ipc356(Box::new(Ipc356Extras {
            declared_revision: pass1.declared_rev,
            inferred_revision: Some(pass1.inferred_rev),
            writer: pass1.writer,
            writer_evidence: pass1.writer_evidence,
            bottom_layer,
            mask_convention,
            point_meta,
            conductors,
            outlines,
            non_test_features,
            panel_images,
            raw_records,
        }))),
    })
}

fn is_unconnected_net(raw: &str) -> bool {
    raw.is_empty() || raw.eq_ignore_ascii_case("N/C")
}

fn looks_anonymous_net(name: &str) -> bool {
    let s = name.strip_prefix('$').unwrap_or(name);
    let mut seen_digit = false;
    let mut in_digits = false;
    for c in s.chars() {
        if c.is_ascii_digit() {
            seen_digit = true;
            in_digits = true;
        } else if c.is_ascii_alphabetic() && !in_digits {
            continue;
        } else {
            return false;
        }
    }
    seen_digit
}

fn record_layer_max(max_layer: &mut u16, access: Ipc356TestAccess, span: Option<(u16, u16)>) {
    match access {
        Ipc356TestAccess::Layer(n) if n > *max_layer => *max_layer = n,
        Ipc356TestAccess::Span { from, to } => {
            *max_layer = (*max_layer).max(from).max(to);
        }
        _ => {}
    }
    if let Some((a, b)) = span {
        *max_layer = (*max_layer).max(a).max(b);
    }
}

fn resolve_layer(
    access: Ipc356TestAccess,
    span: Option<(u16, u16)>,
    bottom_layer: Option<u16>,
) -> ResolvedLayer {
    if let Some((from, to)) = span {
        return ResolvedLayer::Span { from, to };
    }
    match access {
        Ipc356TestAccess::BothSides => ResolvedLayer::Both,
        Ipc356TestAccess::Layer(1) => ResolvedLayer::Top,
        Ipc356TestAccess::Layer(n) if bottom_layer == Some(n) => ResolvedLayer::Bottom,
        Ipc356TestAccess::Layer(n) => ResolvedLayer::Inner(n),
        Ipc356TestAccess::Span { from, to } => ResolvedLayer::Span { from, to },
        Ipc356TestAccess::Unknown => ResolvedLayer::Unknown,
    }
}

fn resolve_solder_mask_open(
    code: Option<SolderMaskCode>,
    layer: ResolvedLayer,
    conv: SolderMaskConvention,
) -> Option<bool> {
    let code = code?;
    match conv {
        SolderMaskConvention::MaskOpening => Some(match (layer, code) {
            (_, SolderMaskCode::S0) => false,
            (_, SolderMaskCode::S3) => true,
            (ResolvedLayer::Top, SolderMaskCode::S1) => true,
            (ResolvedLayer::Top, SolderMaskCode::S2) => false,
            (ResolvedLayer::Bottom, SolderMaskCode::S2) => true,
            (ResolvedLayer::Bottom, SolderMaskCode::S1) => false,
            _ => code != SolderMaskCode::S0,
        }),
        SolderMaskConvention::MaskPresence | SolderMaskConvention::Unknown => {
            Some(match (layer, code) {
                (_, SolderMaskCode::S0) => true,
                (_, SolderMaskCode::S3) => false,
                (ResolvedLayer::Top, SolderMaskCode::S1) => false,
                (ResolvedLayer::Top, SolderMaskCode::S2) => true,
                (ResolvedLayer::Bottom, SolderMaskCode::S2) => false,
                (ResolvedLayer::Bottom, SolderMaskCode::S1) => true,
                _ => code != SolderMaskCode::S3,
            })
        }
    }
}

fn detect_scale_mismatch(net_bb: BBoxNm, ref_bb: BBoxNm) -> Option<f64> {
    let nw = net_bb.width() as f64;
    let nh = net_bb.height() as f64;
    let rw = ref_bb.width() as f64;
    let rh = ref_bb.height() as f64;
    if nw < 1.0 || nh < 1.0 || rw < 1.0 || rh < 1.0 {
        return None;
    }
    let ratio_w = rw / nw;
    let ratio_h = rh / nh;
    // Within 2% -> OK
    if (ratio_w - 1.0).abs() <= 0.02 && (ratio_h - 1.0).abs() <= 0.02 {
        return None;
    }
    // Check known scale factors (§9)
    let candidates = [25.4, 1.0 / 25.4, 10.0, 0.1, 254.0, 1.0 / 254.0];
    let mut matched = None;
    for f in candidates {
        if ((ratio_w / f) - 1.0).abs() <= 0.05 && ((ratio_h / f) - 1.0).abs() <= 0.05 {
            if matched.is_some() {
                return None;
            }
            matched = Some(f);
        }
    }
    matched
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
