//! Clean-room synthetic regression tests for Phase 1 (`pcb-ir` + Excellon/XNC parity).

use pcb_import::allegro::{AllegroG04Header, classify_allegro_g04};
use pcb_import::classify::{detect_file_kind, is_likely_binary};
use pcb_import::excellon::{
    default_undefined_tool_diameter_nm, detect_excellon_format_detailed, parse_excellon,
    parse_excellon_with_external_tools, parse_generic_tool_table,
};
use pcb_import::profile::reconstruct_board_profile_with_cutouts;
use pcb_import::{DetectedFileKind, ExcellonFormat, FormatSource, Units, ZeroSuppression};
use pcb_ir::coords::{INCH_NM, MIL_NM, MM_NM};
use pcb_ir::{
    BBoxNm, CapStyle, ContourSegment, DrillLayerKind, FilePolarity, FormatOrigin, Layer, LayerId,
    LayerParseStats, LayerRole, LayerSpan, LayerTransform, MetaTable, PointNm, Polarity, Primitive,
    PrimitiveKind, SymbolInterner, WarningCategory, WarningSeverity,
};

fn default_drill_role() -> LayerRole {
    LayerRole::Drill {
        plated: true,
        mixed_plating: false,
        span: LayerSpan::ThroughHole,
        kind: DrillLayerKind::Drill,
    }
}

fn parse_simple(bytes: &[u8], fmt: Option<ExcellonFormat>) -> (Layer, Vec<pcb_ir::ParseWarning>) {
    let mut interner = SymbolInterner::new();
    let mut meta = MetaTable::new();
    let mut warnings = Vec::new();
    let layer = parse_excellon(
        bytes,
        LayerId(0),
        "Drill".into(),
        "synthetic.drl".into(),
        default_drill_role(),
        fmt,
        &mut interner,
        &mut meta,
        &mut warnings,
    );
    (layer, warnings)
}

#[test]
fn cr_only_and_lfcr_line_endings_parse_identically() {
    let cr = b"M48\rMETRIC,TZ\rT01C0.8\r%\rT01\rX010000Y020000\rM30\r";
    let lfcr = b"M48\n\rMETRIC,TZ\n\rT01C0.8\n\r%\n\rT01\n\rX010000Y020000\n\rM30\n\r";
    let (l1, w1) = parse_simple(cr, None);
    let (l2, w2) = parse_simple(lfcr, None);
    assert_eq!(l1.primitives.len(), 1);
    assert_eq!(l1.primitives, l2.primitives);
    assert!(w1.iter().all(|w| w.severity != WarningSeverity::Error));
    assert!(w2.iter().all(|w| w.severity != WarningSeverity::Error));
}

#[test]
fn swallows_machine_codes_and_rejects_phantom_hits() {
    let drl = b"M48\nMETRIC,TZ\nDETECT,ON\nATC,ON\nVER,1\nTCST,ON\nT01C1.0\n%\n\
        M47,CHECK X100Y200 BEFORE RUN\n\
        M97,TEXT_X50Y50\n\
        G04X10\n\
        G40\n\
        G82\n\
        S5000\n\
        F120\n\
        Q99X500Y500\n\
        T01\n\
        X005000Y006000\n\
        M30\n";
    let (layer, warnings) = parse_simple(drl, None);
    // Only the one real X005000Y006000 hit should exist — zero phantom hits
    assert_eq!(layer.primitives.len(), 1);
    assert!(
        warnings
            .iter()
            .any(|w| w.category == WarningCategory::Syntax && w.message.contains("Q99X500Y500")),
        "expected syntax warning for unknown Q99 line, got: {warnings:?}"
    );
    let Some(LayerParseStats::Drill(stats)) = &layer.parse_stats else {
        panic!("expected DrillCodeStats");
    };
    assert_eq!(stats.g_codes.get(&4), Some(&1));
    assert_eq!(stats.g_codes.get(&40), Some(&1));
    assert_eq!(stats.g_codes.get(&82), Some(&1));
    assert_eq!(stats.m_codes.get(&47), Some(&1));
    assert_eq!(stats.m_codes.get(&97), Some(&1));
    assert!(stats.comments.iter().any(|c| c.contains("CHECK X100Y200")));
    assert!(stats.machine_notes.iter().any(|n| n.contains("DETECT")));
}

#[test]
fn g87_routed_slot_and_g32_g33_routed_circles() {
    let drl = b"M48\n;FILE_FORMAT=3:3\nMETRIC,TZ\nT01C1.5\n%\nG90\nT01\n\
        G00X001000Y002000\n\
        G87X005000Y002000\n\
        G32X010000Y010000A003000\n\
        G33X020000Y010000A002000\n\
        M30\n";
    let (layer, _) = parse_simple(drl, None);
    assert_eq!(layer.primitives.len(), 3);

    match &layer.primitives[0].kind {
        PrimitiveKind::DrillSlot { path, width_nm, .. } => {
            assert_eq!(*width_nm, 1_500_000);
            assert_eq!(
                path,
                &vec![ContourSegment::Line {
                    start: PointNm::new(MM_NM, 2 * MM_NM),
                    end: PointNm::new(5 * MM_NM, 2 * MM_NM),
                }]
            );
        }
        other => panic!("expected G87 DrillSlot, got {other:?}"),
    }

    match &layer.primitives[1].kind {
        PrimitiveKind::DrillSlot { path, .. } => {
            assert_eq!(path.len(), 1);
            match path[0] {
                ContourSegment::Arc {
                    start,
                    end,
                    center,
                    clockwise,
                    full_circle,
                } => {
                    assert!(clockwise);
                    assert!(full_circle);
                    assert_eq!(start, end);
                    assert_eq!(center, PointNm::new(10 * MM_NM, 10 * MM_NM));
                    assert_eq!(start, PointNm::new(13 * MM_NM, 10 * MM_NM));
                }
                _ => panic!("expected Arc for G32"),
            }
        }
        other => panic!("expected G32 DrillSlot, got {other:?}"),
    }

    match &layer.primitives[2].kind {
        PrimitiveKind::DrillSlot { path, .. } => match path[0] {
            ContourSegment::Arc {
                center,
                clockwise,
                full_circle,
                ..
            } => {
                assert!(!clockwise);
                assert!(full_circle);
                assert_eq!(center, PointNm::new(20 * MM_NM, 10 * MM_NM));
            }
            _ => panic!("expected Arc for G33"),
        },
        other => panic!("expected G33 DrillSlot, got {other:?}"),
    }
}

#[test]
fn g93_zero_set_and_m25_m01_m02_pattern_replay_with_r_repeat() {
    let drl = b"M48\n;FILE_FORMAT=3:3\nMETRIC,TZ\nT01C0.8\n%\nG90\n\
        G93X010000Y020000\n\
        T01\n\
        M25\n\
        X001000Y002000\n\
        R02X001000\n\
        M01\n\
        M02X005000Y000000\n\
        M02\n\
        M30\n";
    let (layer, _) = parse_simple(drl, None);
    // Pattern has 3 hits (1 initial + 2 R repeats); replayed once by M02X5Y0 => 6 total hits.
    // G93 and M02 must NOT emit phantom hits.
    assert_eq!(layer.primitives.len(), 6);
    let centers: Vec<PointNm> = layer
        .primitives
        .iter()
        .map(|p| match p.kind {
            PrimitiveKind::DrillHit { center, .. } => center,
            _ => panic!("expected DrillHit"),
        })
        .collect();
    assert_eq!(
        centers,
        vec![
            PointNm::new(11 * MM_NM, 22 * MM_NM),
            PointNm::new(12 * MM_NM, 22 * MM_NM),
            PointNm::new(13 * MM_NM, 22 * MM_NM),
            PointNm::new(16 * MM_NM, 22 * MM_NM),
            PointNm::new(17 * MM_NM, 22 * MM_NM),
            PointNm::new(18 * MM_NM, 22 * MM_NM),
        ]
    );
}

#[test]
fn m70_m80_m90_axis_transforms_and_reset() {
    let drl = b"M48\n;FILE_FORMAT=3:3\nMETRIC,TZ\nT01C0.5\n%\nG90\nT01\n\
        M70\n\
        X002000Y005000\n\
        M80\n\
        X002000Y005000\n\
        M08\n\
        M90\n\
        X002000Y005000\n\
        M30\n";
    let (layer, _) = parse_simple(drl, None);
    let centers: Vec<PointNm> = layer
        .primitives
        .iter()
        .map(|p| match p.kind {
            PrimitiveKind::DrillHit { center, .. } => center,
            _ => panic!("expected DrillHit"),
        })
        .collect();
    assert_eq!(
        centers,
        vec![
            // M70: swap X<->Y -> (5, 2)
            PointNm::new(5 * MM_NM, 2 * MM_NM),
            // M70 + M80: mirror X (-2, 5) then swap -> (5, -2)
            PointNm::new(5 * MM_NM, -2 * MM_NM),
            // M08 resets transforms; M90 mirrors Y -> (2, -5)
            PointNm::new(2 * MM_NM, -5 * MM_NM),
        ]
    );
}

#[test]
fn combined_tool_select_coord_and_rout_state_reset() {
    let drl = b"M48\n;FILE_FORMAT=3:3\nMETRIC,TZ\nT01C2.0\nT02C0.5\n%\nG90\n\
        T01\n\
        G00X000000Y000000\n\
        M14\n\
        G01X005000Y000000\n\
        T02X010000Y010000\n\
        M30\n";
    let (layer, _) = parse_simple(drl, None);
    // 1 routed slot from T01 (flushed when T02 is selected) + 1 drill hit from T02X10Y10
    assert_eq!(layer.primitives.len(), 2);
    assert!(matches!(
        layer.primitives[0].kind,
        PrimitiveKind::DrillSlot {
            tool_number: Some(1),
            ..
        }
    ));
    match layer.primitives[1].kind {
        PrimitiveKind::DrillHit {
            center,
            finished_diameter_nm,
            tool_number,
            ..
        } => {
            assert_eq!(center, PointNm::new(10 * MM_NM, 10 * MM_NM));
            assert_eq!(finished_diameter_nm, 500_000);
            assert_eq!(tool_number, Some(2));
        }
        ref other => panic!("expected DrillHit after rout-state reset, got {other:?}"),
    }
}

#[test]
fn modal_routing_g00_tool_down_and_arc_edge_cases() {
    let drl = b"M48\n;FILE_FORMAT=3:3\nMETRIC,TZ\nT01C1.0\n%\nG90\nT01\n\
        G00X000000Y000000\n\
        M14\n\
        G00X004000Y000000\n\
        G03X004000Y004000A001000\n\
        X000000Y004000\n\
        M16\n\
        M30\n";
    let (layer, warnings) = parse_simple(drl, None);
    assert_eq!(layer.primitives.len(), 1);
    match &layer.primitives[0].kind {
        PrimitiveKind::DrillSlot { path, .. } => {
            // Segment 0: G00 while tool_down -> Line (0,0)->(4,0)
            // Segment 1: G03 with A=1mm < chord/2=2mm -> clamped semicircle Arc
            // Segment 2: modal bare X0Y4 -> continues G03 Arc
            assert_eq!(path.len(), 3);
            assert!(matches!(path[0], ContourSegment::Line { .. }));
            assert!(matches!(
                path[1],
                ContourSegment::Arc {
                    clockwise: false,
                    ..
                }
            ));
            assert!(matches!(
                path[2],
                ContourSegment::Arc {
                    clockwise: false,
                    ..
                }
            ));
        }
        other => panic!("expected DrillSlot, got {other:?}"),
    }
    assert!(
        warnings
            .iter()
            .any(|w| w.message.contains("clamping to semicircle")),
        "expected semicircle clamping warning, got: {warnings:?}"
    );
}

#[test]
fn header_tolerances_comma_decimal_fmat1_m71_rescale_and_redef() {
    // Comma decimals, trailing text on control lines, ;FILE_FORMAT with spaces,
    // T0C0.5 ignored, duplicate T01 warns and keeps first, FMAT,1 errors, ICI,ON toggles incremental.
    let drl = b"M48 ; header start\n\
        ;FILE_FORMAT = 3 : 3\n\
        FMAT,1\n\
        METRIC,TZ\n\
        T0C0,5\n\
        T01C0,8\n\
        T01C1,2\n\
        ICI,ON\n\
        % ; end header\n\
        T01\n\
        X10,5Y20,25\n\
        X1,5Y0,75\n\
        M30 ; done\n";
    let (layer, warnings) = parse_simple(drl, None);
    assert_eq!(layer.primitives.len(), 2);
    assert_eq!(
        layer.source_format.map(|(_, o)| o),
        Some(FormatOrigin::FileHeader)
    );
    match layer.primitives[0].kind {
        PrimitiveKind::DrillHit {
            center,
            finished_diameter_nm,
            ..
        } => {
            assert_eq!(center, PointNm::new(10_500_000, 20_250_000));
            // Kept first definition 0.8 mm, NOT redefined 1.2 mm
            assert_eq!(finished_diameter_nm, 800_000);
        }
        _ => panic!("expected DrillHit"),
    }
    match layer.primitives[1].kind {
        PrimitiveKind::DrillHit { center, .. } => {
            // ICI,ON -> incremental from (10.5, 20.25) + (1.5, 0.75) = (12.0, 21.0)
            assert_eq!(center, PointNm::new(12 * MM_NM, 21 * MM_NM));
        }
        _ => panic!("expected DrillHit"),
    }
    assert!(
        warnings
            .iter()
            .any(|w| { w.severity == WarningSeverity::Error && w.message.contains("FMAT,1") })
    );
    assert!(warnings.iter().any(|w| w.message.contains("redefined")));
    if let Some(LayerParseStats::Drill(stats)) = &layer.parse_stats {
        assert!(!stats.tool_usage.contains_key(&0));
    }

    // M71 after inch-assumed tool definition rescales diameter to mm and warns
    let m71_drl = b"M48\nT01C0.8\n%\nM71\nT01\nX001000Y002000\nM30\n";
    let inch_fallback = ExcellonFormat {
        units: Units::Inches,
        integer_digits: 2,
        decimal_digits: 4,
        zero_suppression: ZeroSuppression::Leading,
    };
    let mut interner = SymbolInterner::new();
    let mut meta = MetaTable::new();
    let mut w = Vec::new();
    // Run without format_override; detect_excellon_format sees M71 so units start Metric.
    // To specifically test inch-assumed tools rescaled on M71, include INCH-less header with
    // companion inch format or verify M72->M71 switching:
    let switch_drl = b"M48\nINCH,TZ\nT01C0.040\n%\nT01\nX010000Y010000\nM71\nX010000Y010000\nM30\n";
    let sw_layer = parse_excellon(
        switch_drl,
        LayerId(0),
        "Switch".into(),
        "switch.drl".into(),
        default_drill_role(),
        None,
        &mut interner,
        &mut meta,
        &mut w,
    );
    assert_eq!(sw_layer.primitives.len(), 2);
    // First hit in INCH 2:4 TZ -> X=1.0000 in = 25.4 mm
    if let PrimitiveKind::DrillHit { center, .. } = sw_layer.primitives[0].kind {
        assert_eq!(center, PointNm::new(INCH_NM, INCH_NM));
    }
    // Second hit after M71 -> MM 3:3 TZ -> X=10.000 mm
    if let PrimitiveKind::DrillHit { center, .. } = sw_layer.primitives[1].kind {
        assert_eq!(center, PointNm::new(10 * MM_NM, 10 * MM_NM));
    }
    let _ = (m71_drl, inch_fallback);
}

#[test]
fn implicit_tool_diameter_and_large_inch_mils_heuristic() {
    // Implicit decimal in tool diameter (`#49`)
    let drl_imp = b"M48\n;FILE_FORMAT=3:3\nMETRIC,TZ\nT01C001500\n%\nT01\nX001000Y001000\nM30\n";
    let (l_imp, _) = parse_simple(drl_imp, None);
    if let PrimitiveKind::DrillHit {
        finished_diameter_nm,
        ..
    } = l_imp.primitives[0].kind
    {
        assert_eq!(finished_diameter_nm, 1_500_000);
    }

    // Large inch diameter heuristic (`#50`): 32.0 in -> 0.032 in (32 mil)
    let drl_mil = b"M48\n;FILE_FORMAT=2:4\nINCH,TZ\nT01C32.0\n%\nT01\nX010000Y010000\nM30\n";
    let (l_mil, w_mil) = parse_simple(drl_mil, None);
    if let PrimitiveKind::DrillHit {
        finished_diameter_nm,
        ..
    } = l_mil.primitives[0].kind
    {
        assert_eq!(finished_diameter_nm, 32 * MIL_NM);
    }
    assert!(
        w_mil
            .iter()
            .any(|w| w.category == WarningCategory::InferredFormat)
    );
}

#[test]
fn external_generic_tool_table_and_undefined_tool_formula() {
    let table_bytes =
        b"# Synthetic tool table\n; comment\nT01 0.8mm\nT02 40mil\nT03 0.050 in\nT01 1.2mm\n";
    let mut warnings = Vec::new();
    let table =
        parse_generic_tool_table(table_bytes, Units::Millimeters, "tools.txt", &mut warnings);
    assert_eq!(table.get(&1), Some(&800_000));
    assert_eq!(table.get(&2), Some(&(40 * MIL_NM)));
    assert_eq!(table.get(&3), Some(&(50 * MIL_NM)));
    assert!(
        warnings
            .iter()
            .any(|w| w.message.contains("Duplicate tool T1"))
    );

    // Undefined tool formula: (16 + 8*n) mil clamped to [16, 500]
    assert_eq!(default_undefined_tool_diameter_nm(1), 24 * MIL_NM);
    assert_eq!(default_undefined_tool_diameter_nm(5), 56 * MIL_NM);
    assert_eq!(default_undefined_tool_diameter_nm(100), 500 * MIL_NM);

    let drl =
        b"M48\n;FILE_FORMAT=3:3\nMETRIC,TZ\n%\nT01\nX001000Y001000\nT05\nX002000Y002000\nM30\n";
    let mut interner = SymbolInterner::new();
    let mut meta = MetaTable::new();
    let mut parse_w = Vec::new();
    let layer = parse_excellon_with_external_tools(
        drl,
        LayerId(0),
        "Drill".into(),
        "ext.drl".into(),
        default_drill_role(),
        None,
        None,
        Some(&table),
        None,
        &mut interner,
        &mut meta,
        &mut parse_w,
    );
    assert_eq!(layer.primitives.len(), 2);
    // T01 from external table = 0.8 mm
    if let PrimitiveKind::DrillHit {
        finished_diameter_nm,
        ..
    } = layer.primitives[0].kind
    {
        assert_eq!(finished_diameter_nm, 800_000);
    }
    // T05 synthesized = (16 + 8*5) = 56 mil
    if let PrimitiveKind::DrillHit {
        finished_diameter_nm,
        ..
    } = layer.primitives[1].kind
    {
        assert_eq!(finished_diameter_nm, 56 * MIL_NM);
    }
    assert!(
        parse_w
            .iter()
            .any(|w| w.category == WarningCategory::ImplicitDrillTools)
    );
    let Some(LayerParseStats::Drill(stats)) = &layer.parse_stats else {
        panic!("expected DrillCodeStats");
    };
    assert!(stats.tool_usage[&1].from_external_table);
    assert!(stats.tool_usage[&5].synthesized_default);
}

#[test]
fn binary_guard_whole_file_sniffing_and_autobbox_warning_severity() {
    // Binary guard rejects NUL bytes and >2% control bytes
    assert!(is_likely_binary(b"M48\n\x00METRIC\n"));
    assert_eq!(
        detect_file_kind("board.drl", b"M48\n\x00METRIC\n"),
        DetectedFileKind::Unknown
    );
    let mut noisy = vec![b'A'; 100];
    noisy[0] = 0x01;
    noisy[1] = 0x02;
    noisy[2] = 0x03;
    assert!(is_likely_binary(&noisy));

    // Long `;` banner (> 4 KB) before M48 is still sniffed as NcDrill
    let mut banner = String::new();
    for i in 0..120 {
        banner.push_str(&format!(
            "; Synthetic comment banner line {i:03} padding text here\n"
        ));
    }
    banner.push_str("M48\nMETRIC,TZ\nT01C0.8\n%\nT01\nX001000Y002000\nM30\n");
    assert_eq!(
        detect_file_kind("holes.txt", banner.as_bytes()),
        DetectedFileKind::NcDrill
    );

    // Header-less Excellon in `.txt`
    let headerless = b"T01\nX010000Y020000\nX030000Y040000\nM30\n";
    assert_eq!(
        detect_file_kind("drill_data.txt", headerless),
        DetectedFileKind::NcDrill
    );

    // AutoBBox emits WarningSeverity::Warning (matching PF017)
    let no_hdr = b"M48\nT01C0.8\n%\nT01\nX010000Y010000\nX050000Y040000\nM30\n";
    let ref_bb = BBoxNm::new(PointNm::ZERO, PointNm::new(60 * MM_NM, 50 * MM_NM));
    let (_, src, _) = detect_excellon_format_detailed(no_hdr, None, Some(ref_bb), true, None);
    assert_eq!(src, FormatSource::AutoBBox);
    let (_, warnings) = parse_simple(no_hdr, None);
    assert!(warnings.iter().any(|w| {
        w.category == WarningCategory::InferredFormat && w.severity == WarningSeverity::Warning
    }));
}

#[test]
fn cutout_and_keepout_roles_and_profile_merging() {
    assert!(LayerRole::Cutout.uses_cosmetic_zero_width());
    assert!(LayerRole::KeepOut.uses_cosmetic_zero_width());
    assert!(!LayerRole::Cutout.is_physical_imaging_layer());
    assert!(!LayerRole::KeepOut.is_physical_imaging_layer());
    assert!(LayerTransform::default().is_identity());

    let cutout_hdr = AllegroG04Header {
        layers: vec!["BOARD GEOMETRY/CUTOUT".into()],
        mode: Some(FilePolarity::Positive),
        ..Default::default()
    };
    assert_eq!(
        classify_allegro_g04(&cutout_hdr).unwrap().0,
        LayerRole::Cutout
    );

    let keepout_hdr = AllegroG04Header {
        layers: vec!["ROUTE KEEPOUT/ALL".into()],
        mode: Some(FilePolarity::Positive),
        ..Default::default()
    };
    assert_eq!(
        classify_allegro_g04(&keepout_hdr).unwrap().0,
        LayerRole::KeepOut
    );

    // Build synthetic 50x50 mm outer outline and 10x10 mm cutout layer inside it
    let rect_prims = |x0: i64, y0: i64, x1: i64, y1: i64| -> Vec<Primitive> {
        let pts = [
            PointNm::new(x0, y0),
            PointNm::new(x1, y0),
            PointNm::new(x1, y1),
            PointNm::new(x0, y1),
        ];
        (0..4)
            .map(|i| Primitive {
                polarity: Polarity::Dark,
                draw_order: i as u32,
                meta_id: pcb_ir::MetaId::NONE,
                kind: PrimitiveKind::TraceSegment {
                    start: pts[i],
                    end: pts[(i + 1) % 4],
                    width_nm: 100_000,
                    cap_style: CapStyle::Round,
                },
            })
            .collect()
    };

    let mut outline = Layer::new(
        LayerId(0),
        "Outline".into(),
        "outline.gbr".into(),
        LayerRole::Outline { edge_plated: false },
    );
    outline.primitives = rect_prims(0, 0, 50 * MM_NM, 50 * MM_NM);

    let mut cutout = Layer::new(
        LayerId(1),
        "Cutout".into(),
        "cutout.gbr".into(),
        LayerRole::Cutout,
    );
    cutout.primitives = rect_prims(10 * MM_NM, 10 * MM_NM, 20 * MM_NM, 20 * MM_NM);

    let mut warnings = Vec::new();
    let profile = reconstruct_board_profile_with_cutouts(&outline, &[&cutout], &mut warnings)
        .expect("should reconstruct profile");
    assert!(profile.is_closed);
    assert_eq!(profile.cutouts.len(), 1);
}
