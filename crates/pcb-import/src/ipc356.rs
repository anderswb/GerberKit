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

use pcb_ir::coords::{inch_to_nm, mm_to_nm};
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
enum UnitsMode {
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
        let is_cp = matches!(b.first(), Some(b'C' | b'c' | b'P' | b'p'))
            && (b.len() == 1 || b[1] == b' ');
        let is_3dig = b.len() >= 3
            && b[0].is_ascii_digit()
            && b[1].is_ascii_digit()
            && b[2].is_ascii_digit();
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
        units: pass1.units_mode.map(UnitsMode::base_units).or(pass1.comment_units),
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
    let pass1 = run_pass1(&lines, options.units_override, &source_filename, options.strict, warnings);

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
            format!("No P  UNITS directive; inferred {:?} from comment header", cu),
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
                    line,
                    opcode,
                    kind,
                    units_mode,
                    is_rev_b,
                    has_tab,
                    line_no,
                    interner,
                    &mut diag,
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
                    line,
                    opcode,
                    kind,
                    units_mode,
                    is_rev_b,
                    has_tab,
                    line_no,
                    interner,
                    &mut diag,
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
                            || !matches!(parsed.access, Ipc356TestAccess::BothSides | Ipc356TestAccess::Unknown)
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
                        "Unrecognised token in 378/078 conductor stream (ending current chain)".into(),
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
                let pos1 = parse_xy_pair(slice_cols(line, 23, 38), units_mode)
                    .unwrap_or(PointNm::ZERO);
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
                let position_nm = parse_xy_pair(slice_cols(line, 23, 38), units_mode)
                    .unwrap_or(PointNm::ZERO);
                let size_nm = parse_390_size(slice_cols(line, 40, 49), units_mode);
                let raw_tail = slice_from(line, 50).trim().to_owned();
                non_test_features.push(Ipc356NonTestFeature {
                    feature_type: interner.intern(if ftype.is_empty() { "NON_TEST" } else { ftype }),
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
                        "Two test points at identical location and layer belong to different nets".into(),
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
        let comp_resolved = ps.component.map(|c| {
            pass1
                .cname_aliases
                .get(&c)
                .cloned()
                .unwrap_or(c)
        });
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
            name: interner.intern(if p.name.is_empty() { "PASSIVE" } else { &p.name }),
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

// ---------------------------------------------------------------------------
// Pass 1: Parameters, comments, aliases & revision detection
// ---------------------------------------------------------------------------

struct Pass1Result {
    declared_rev: Option<NetlistSourceKind>,
    inferred_rev: NetlistSourceKind,
    units_mode: Option<UnitsMode>,
    comment_units: Option<Units>,
    writer: Option<String>,
    writer_evidence: Option<String>,
    job: Option<String>,
    title: Option<String>,
    rev: Option<String>,
    secondary_side_layer: Option<u16>,
    allegro_copper_count: Option<u16>,
    allegro_thickness_nm: Option<i64>,
    allegro_stackup: Vec<MaterialStackupEntry>,
    aliases_full: HashMap<String, String>,
    aliases_bare: HashMap<String, String>,
    comment_aliases: HashMap<String, String>,
    cname_aliases: HashMap<String, String>,
    pname_aliases: HashMap<String, String>,
    pin_aliases: HashMap<(String, String), String>,
}

fn run_pass1(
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
                    comment_aliases.entry(key.to_owned()).or_insert_with(|| full.to_owned());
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
            if trimmed.len() >= 5 && trimmed[..5].eq_ignore_ascii_case("NNAME") {
                has_rev_a_construct = true;
                let rest = &trimmed[5..];
                if let Some((full_key, bare_key, val)) = parse_nname_fields(rest, last_nname_key.as_ref()) {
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
            if trimmed.len() >= 5 && trimmed[..5].eq_ignore_ascii_case("CNAME") {
                if let Some((fk, bk, val)) = parse_nname_fields(&trimmed[5..], None) {
                    cname_aliases.insert(fk, val.clone());
                    if !bk.is_empty() {
                        cname_aliases.insert(bk, val);
                    }
                }
                continue;
            }
            if trimmed.len() >= 5 && trimmed[..5].eq_ignore_ascii_case("PNAME") {
                if let Some((fk, bk, val)) = parse_nname_fields(&trimmed[5..], None) {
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
                "CODE" => {}
                "TITLE" => title = Some(val.to_owned()),
                "NUM" => {}
                "REV" => rev = Some(val.to_owned()),
                "DIM" => {}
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

struct ParsedTestRecord {
    raw_net: String,
    component: Option<String>,
    pin: Option<String>,
    is_via: bool,
    is_midpoint: bool,
    position_nm: PointNm,
    hole: Option<NetlistHole>,
    access: Ipc356TestAccess,
    span: Option<(u16, u16)>,
    pad_shape: NetlistPadShape,
    rotation_udeg: Option<i32>,
    solder_mask: Option<SolderMaskCode>,
    parse_level: u8,
}

#[allow(clippy::too_many_arguments)]
fn parse_test_record(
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
        && let Some(rec) = try_parse_level1(line, opcode, kind, units, is_rev_b, line_no, interner, diag)
    {
        return Some(rec);
    }

    if let Some((rec, shift)) =
        try_parse_level2(line, opcode, kind, units, line_no, diag)
    {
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
        let plating = match slice_cols(line, 38, 38).trim().to_ascii_uppercase().as_str() {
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
            (&trimmed[..trimmed.len() - 1], Some(last.to_ascii_uppercase()))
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
    if let Some(r) = tail.strip_prefix(['X', 'x']) {
        if let Some((v, _, next)) = consume_unsigned_size(r, units) {
            pad_x = Some(v);
            tail = next.trim_start();
        }
    }
    if let Some(r) = tail.strip_prefix(['Y', 'y']) {
        if let Some((v, _, next)) = consume_unsigned_size(r, units) {
            pad_y = Some(v);
            tail = next.trim_start();
        } else {
            tail = r.trim_start();
        }
    }
    if let Some(r) = tail.strip_prefix(['R', 'r']) {
        if let Some((deg, next)) = consume_uint(r, 3) {
            rotation_udeg = Some(decode_rotation_udeg(deg, units, line_no, diag));
            tail = next.trim_start();
        }
    }
    if let Some(r) = tail.strip_prefix(['S', 's']) {
        if let Some(ch) = r.chars().next() {
            solder_mask = parse_mask_char(ch);
            if solder_mask.is_some() {
                tail = r[1..].trim_start();
            }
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
        (Some(x), Some(y)) if x > 0 && y > 0 && x == y => NetlistPadShape::RoundOrSquare { size_nm: x },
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

fn parse_099_probe(line: &str, units: UnitsMode) -> Option<AssignedProbe> {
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

fn parse_309_step(line: &str, image_number: u16, units: UnitsMode) -> Option<PanelImageTransform> {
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
fn parse_conductor_tokens(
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

fn parse_modal_xy_token(tok: &str, prev_x: i64, prev_y: i64, units: UnitsMode) -> Option<(i64, i64)> {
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

fn parse_xy_pair(s: &str, units: UnitsMode) -> Option<PointNm> {
    let t = s.trim();
    let after_x = t.strip_prefix(['X', 'x'])?;
    let (x_nm, _, rest) = consume_coord(after_x, units)?;
    let rest = rest.trim_start();
    let rest = rest.strip_prefix(['Y', 'y']).unwrap_or(rest);
    let (y_nm, _, _) = consume_coord(rest, units)?;
    Some(PointNm::new(x_nm, y_nm))
}

fn parse_390_size(s: &str, units: UnitsMode) -> Option<(i64, i64)> {
    let t = s.trim();
    let after_x = t.strip_prefix(['X', 'x'])?;
    let (sx, _, rest) = consume_unsigned_size(after_x, units)?;
    let rest = rest.trim_start();
    // Spec notes Y marker in col 45 is sometimes printed as 'X'
    let sy = if let Some(r) = rest.strip_prefix(['Y', 'y', 'X', 'x']) {
        consume_unsigned_size(r, units).map(|(v, _, _)| v).unwrap_or(sx)
    } else {
        sx
    };
    Some((sx, sy))
}

// ---------------------------------------------------------------------------
// Helpers: decoding, slicing, numeric parsing, conventions, diagnostics
// ---------------------------------------------------------------------------

fn decode_lines(bytes: &[u8]) -> Vec<String> {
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
        return slice.chunks_exact(80).map(decode_line_bytes).collect();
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
fn slice_cols(line: &str, start_1: usize, end_1: usize) -> &str {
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
fn slice_from(line: &str, start_1: usize) -> &str {
    let s = start_1.saturating_sub(1);
    if s >= line.len() || !line.is_char_boundary(s) {
        ""
    } else {
        &line[s..]
    }
}

fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() >= prefix.len() && s[..prefix.len()].eq_ignore_ascii_case(prefix) {
        Some(&s[prefix.len()..])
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
    let clamped = v.abs() == 999_999;
    Some((v * units.nm_per_count(), clamped))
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
    Some((v * units.nm_per_count(), clamped))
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
    let (a_str, rest) = if let Some(idx) = after_first.find(['L', 'l', '-']) {
        (&after_first[..idx], &after_first[idx + 1..])
    } else {
        return None;
    };
    let b_str = rest.trim_start_matches(['L', 'l', '-']);
    let a: u16 = a_str.trim().parse().ok()?;
    let b: u16 = b_str.trim().chars().take_while(|c| c.is_ascii_digit()).collect::<String>().parse().ok()?;
    Some((a.min(b), a.max(b)))
}

fn is_3x7_or_307(op: &str) -> bool {
    let b = op.as_bytes();
    b.len() == 3 && b[0] == b'3' && b[1].is_ascii_digit() && b[2] == b'7'
}

fn record_kind_for_opcode(opcode: u16) -> Ipc356RecordKind {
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
        SolderMaskConvention::MaskPresence | SolderMaskConvention::Unknown => Some(match (layer, code) {
            (_, SolderMaskCode::S0) => true,
            (_, SolderMaskCode::S3) => false,
            (ResolvedLayer::Top, SolderMaskCode::S1) => false,
            (ResolvedLayer::Top, SolderMaskCode::S2) => true,
            (ResolvedLayer::Bottom, SolderMaskCode::S2) => false,
            (ResolvedLayer::Bottom, SolderMaskCode::S1) => true,
            _ => code != SolderMaskCode::S3,
        }),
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

struct DiagCollector<'a> {
    file: &'a str,
    strict: bool,
    counts: HashMap<&'static str, usize>,
    items: Vec<ParseWarning>,
}

impl<'a> DiagCollector<'a> {
    fn new(file: &'a str, strict: bool) -> Self {
        Self {
            file,
            strict,
            counts: HashMap::new(),
            items: Vec::new(),
        }
    }

    fn emit(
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

    fn flush_into(mut self, out: &mut Vec<ParseWarning>) {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_str(s: &str) -> (LogicalNetlist, SymbolInterner, Vec<ParseWarning>) {
        let mut interner = SymbolInterner::new();
        let mut warnings = Vec::new();
        let nl = parse_ipc356(
            s.as_bytes(),
            "test.ipc".into(),
            &Ipc356ParseOptions::default(),
            None,
            None,
            &mut interner,
            &mut warnings,
        )
        .expect("parse should succeed");
        (nl, interner, warnings)
    }

    #[test]
    fn ref_fixed_and_short_lines_parse_identically() {
        let sample = "\
P  UNITS CUST 0
P  VER   IPC-D-356A
P  NNAME00001 DDR_CTRL_ADDRESS_STROBE_N
317GND              U12   -4    D0350PA00X+012500Y+008750X0600          S0
327VCC_3V3          C145  -1          A01X+036438Y+041688X0360Y0300R270 S0
317NNAME00001       VIA        MD0120PA00X+020000Y-001500X0240          S3
327N/C              J3    -12         A06X+005000Y+005000X0250Y0800R000 S0
367N/C                          D1250UA00X+002000Y+002000X1250          S0
307SIG23            VIA        MD0060PA01X+009750Y+062880               S0L01L02
027SIG23            VIA               A01X+009750Y+062880X0120          S0
317Clk65            U2    -5    D 400PA00X  23000Y  12000X 600Y 600
999
";
        let (nl, interner, warnings) = parse_str(sample);
        assert!(warnings.is_empty(), "unexpected warnings: {warnings:?}");
        assert_eq!(nl.source_kind, Some(NetlistSourceKind::IpcD356A));
        assert_eq!(nl.padstacks.len(), 7); // 307 + 027 merged into 1 padstack!

        // Check U12-4 on GND: (1.2500, 0.8750) in = (31_750_000, 22_225_000) nm
        let p0 = &nl.padstacks[0];
        assert_eq!(interner.resolve(nl.nets[p0.net_idx as usize].name), Some("GND"));
        assert_eq!(p0.position_nm, PointNm::new(31_750_000, 22_225_000));
        assert_eq!(p0.hole.unwrap().diameter_nm, 350 * 2_540);
        assert!(p0.hole.unwrap().plated);
        assert_eq!(p0.points[0].pad_shape, NetlistPadShape::Circle { diameter_nm: 600 * 2_540 });

        // Check aliased long net
        let p2 = &nl.padstacks[2];
        assert_eq!(
            interner.resolve(nl.nets[p2.net_idx as usize].name),
            Some("DDR_CTRL_ADDRESS_STROBE_N")
        );
        assert!(p2.is_via && p2.is_midpoint);

        // Check N/C split into distinct Unconnected nets
        assert_ne!(nl.padstacks[3].net_idx, nl.padstacks[4].net_idx);
        assert_eq!(nl.nets[nl.padstacks[3].net_idx as usize].kind, NetKind::Unconnected);
        assert_eq!(nl.nets[nl.padstacks[4].net_idx as usize].kind, NetKind::Unconnected);

        // Check blind via 307 + 027 merged
        let p5 = &nl.padstacks[5];
        assert_eq!(p5.span, Some((1, 2)));
        assert_eq!(p5.points.len(), 2);

        // Check CAM350 blank-for-zero & X=Y RoundOrSquare
        let p6 = &nl.padstacks[6];
        assert_eq!(p6.position_nm, PointNm::new(23_000 * 2_540, 12_000 * 2_540));
        assert_eq!(p6.hole.unwrap().diameter_nm, 400 * 2_540);
        assert_eq!(p6.points[0].pad_shape, NetlistPadShape::RoundOrSquare { size_nm: 600 * 2_540 });
    }

    #[test]
    fn level2_recovers_shifted_eagle_net_and_missing_y_marker() {
        let sample = "\
P  UNITS CUST 1
327VERY_LONG_EAGLE_UNTRUNCATED_NET  U12-14 A01X+010000+020000X0500Y0300R090 S1
999
";
        let (nl, interner, warnings) = parse_str(sample);
        assert!(warnings.iter().any(|w| w.message.contains("W-SHIFT")));
        assert_eq!(nl.padstacks.len(), 1);
        let p = &nl.padstacks[0];
        assert_eq!(
            interner.resolve(nl.nets[p.net_idx as usize].name),
            Some("VERY_LONG_EAGLE_UNTRUNCATED_NET")
        );
        assert_eq!(interner.resolve(p.component.unwrap()), Some("U12"));
        assert_eq!(interner.resolve(p.pin.unwrap()), Some("14"));
        assert_eq!(p.position_nm, PointNm::new(10_000_000, 20_000_000));
    }

    #[test]
    fn allegro_bare_alias_complex_017_and_mask_opening_convention() {
        let sample = "\
P  UNITS CUST 1
P  VER IPC-D-356A
C  IPC-D-356 Output File from Allegro
C  Number of etch Layers:  8
P  NNAMEm0000 FLASH_IO1_MISOX
327m0000            U29   -11         A01X+047100Y+070900X1500Y0450R090 S1
317GND              MECH1 -1   M      A01X+087600Y+052900X4800Y         S3
017GND              MECH1 -1   M      A08X+087600Y+052900X7000Y         S3
017GND                    -    MD4200PA00X+087600Y+052900
999
";
        let (nl, interner, warnings) = parse_str(sample);
        assert!(warnings.is_empty(), "warnings: {warnings:?}");
        assert_eq!(nl.padstacks.len(), 2);
        assert_eq!(
            interner.resolve(nl.nets[nl.padstacks[0].net_idx as usize].name),
            Some("FLASH_IO1_MISOX")
        );
        let ext = nl.ipc356_extras().unwrap();
        assert_eq!(ext.mask_convention, SolderMaskConvention::MaskOpening);
        assert_eq!(nl.padstacks[0].points[0].solder_mask_open, Some(true));

        // MECH1 complex 317 + 017 + 017 merged into 1 padstack with 2 surface pads + 1 hole
        let mech = &nl.padstacks[1];
        assert_eq!(mech.points.len(), 2);
        assert_eq!(mech.points[0].resolved_layer, ResolvedLayer::Top);
        assert_eq!(mech.points[1].resolved_layer, ResolvedLayer::Bottom);
        assert_eq!(mech.hole.unwrap().diameter_nm, 4_200_000);
    }

    #[test]
    fn parses_conductors_adjacency_outlines_and_stepped_images() {
        let sample = "\
P  UNITS CUST 1
P  VER IPC-D-356A
317GROUND           U1    -1    D0300PA00X+040000Y+250000X0500          S0
317VCC              U1    -2    D0300PA00X+050000Y+250000X0500          S0
378GROUND         L01 X150 X40000Y250000 Y275000 X50000*X275000Y300000 X300000
078                                                    Y310000
379GROUND VCC
389BOARD_EDGE         X100 X0Y0 X100000 Y80000 X0 Y0
P  IMAGE 2
309 MY R090 X+110000Y+000000
999
";
        let (nl, _, warnings) = parse_str(sample);
        assert!(warnings.is_empty(), "warnings: {warnings:?}");
        let ext = nl.ipc356_extras().unwrap();
        assert_eq!(ext.conductors.len(), 1);
        assert_eq!(ext.conductors[0].chains.len(), 2);
        assert_eq!(ext.conductors[0].chains[0].len(), 3);
        assert_eq!(ext.conductors[0].chains[1].len(), 3); // includes 078 Y310000
        assert_eq!(nl.adjacencies.len(), 2); // symmetric (0,1) and (1,0)
        assert_eq!(ext.outlines.len(), 1);
        assert_eq!(ext.outlines[0].chains[0].len(), 5);
        assert_eq!(ext.panel_images.len(), 1);
        assert!(ext.panel_images[0].mirror_x);
        assert_eq!(ext.panel_images[0].rotation_cw_deg, 90);
    }

    #[test]
    fn rejects_gerber_and_excellon_files_in_sniffer() {
        assert!(!is_ipc356_content(b"%FSLAX35Y35*MOMM*%\nG04 test*\nM02*\n"));
        assert!(!is_ipc356_content(b"M48\nMETRIC,TZ\nT01C0.3\n%\nM30\n"));
    }
}
