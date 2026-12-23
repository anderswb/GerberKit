use std::collections::HashSet;

use pcb_ir::{
    AssignedProbe, Ipc356NonTestFeature, Ipc356RecordKind, Ipc356TestAccess, NetlistHole,
    NetlistPadShape, PanelImageTransform, PointNm, RawNetlistRecord, SolderMaskCode,
    SymbolInterner, WarningCategory, WarningSeverity,
};
use smallvec::SmallVec;

use super::records::{
    is_3x7_or_307, parse_099_probe, parse_309_step, parse_390_size, parse_conductor_tokens,
    parse_test_record, parse_xy_pair, record_kind_for_opcode, slice_cols, slice_from,
    strip_prefix_ci,
};
use super::{DiagCollector, ImageSection, Ipc356ParseOptions, UnitsMode};

pub(super) struct Pass2Output {
    pub(super) padstacks_draft: Vec<RawPadstackDraft>,
    pub(super) conductors_draft: Vec<RawConductorDraft>,
    pub(super) outlines_draft: Vec<RawOutlineDraft>,
    pub(super) adjacencies_raw: Vec<(String, String)>,
    pub(super) passives_draft: Vec<RawPassiveDraft>,
    pub(super) non_test_features: Vec<Ipc356NonTestFeature>,
    pub(super) panel_images: Vec<PanelImageTransform>,
    pub(super) raw_records: Vec<RawNetlistRecord>,
    pub(super) max_layer_seen: u16,
}

pub(super) struct RawPadstackDraft {
    pub(super) raw_net: String,
    pub(super) component: Option<String>,
    pub(super) pin: Option<String>,
    pub(super) is_via: bool,
    pub(super) is_midpoint: bool,
    pub(super) position_nm: PointNm,
    pub(super) hole: Option<NetlistHole>,
    pub(super) span: Option<(u16, u16)>,
    pub(super) points: SmallVec<[RawPointDraft; 1]>,
    pub(super) in_panel: bool,
}

pub(super) struct RawPointDraft {
    pub(super) opcode: u16,
    pub(super) kind: Ipc356RecordKind,
    pub(super) access: Ipc356TestAccess,
    pub(super) pad_shape: NetlistPadShape,
    pub(super) rotation_udeg: Option<i32>,
    pub(super) solder_mask: Option<SolderMaskCode>,
    pub(super) probe: Option<AssignedProbe>,
    pub(super) parse_level: u8,
    pub(super) source_line: u32,
}

pub(super) struct RawConductorDraft {
    pub(super) raw_net: String,
    pub(super) layer: u16,
    pub(super) aperture_x_nm: i64,
    pub(super) aperture_y_nm: Option<i64>,
    pub(super) chains: Vec<Vec<PointNm>>,
    pub(super) modal_x: i64,
    pub(super) modal_y: i64,
    pub(super) source_line: u32,
}

pub(super) struct RawOutlineDraft {
    pub(super) outline_type: String,
    pub(super) data_tag: Option<String>,
    pub(super) aperture_nm: i64,
    pub(super) chains: Vec<Vec<PointNm>>,
    pub(super) modal_x: i64,
    pub(super) modal_y: i64,
    pub(super) in_panel_section: bool,
    pub(super) source_line: u32,
}

pub(super) struct RawPassiveDraft {
    pub(super) kind: char,
    pub(super) name: String,
    pub(super) layer: u16,
    pub(super) net1: String,
    pub(super) pos1: PointNm,
    pub(super) net2: Option<String>,
    pub(super) pos2: Option<PointNm>,
    pub(super) raw_values: String,
    pub(super) source_line: u32,
}

pub(super) fn run_pass2(
    lines: &[String],
    options: &Ipc356ParseOptions,
    units_mode: UnitsMode,
    is_rev_b: bool,
    interner: &mut SymbolInterner,
    diag: &mut DiagCollector<'_>,
) -> Pass2Output {
    let mut section = ImageSection::Primary;
    let mut saw_eof = false;
    let mut trailing_reported = false;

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
                    line, opcode, kind, units_mode, is_rev_b, has_tab, line_no, interner, diag,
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
                    line, opcode, kind, units_mode, is_rev_b, has_tab, line_no, interner, diag,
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

    Pass2Output {
        padstacks_draft,
        conductors_draft,
        outlines_draft,
        adjacencies_raw,
        passives_draft,
        non_test_features,
        panel_images,
        raw_records,
        max_layer_seen,
    }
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
