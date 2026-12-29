use super::*;
use pcb_geom::LayerSpatialIndex;
use pcb_ir::{
    ApertureDef, ApertureId, ApertureShape, ApertureTransform, BBoxNm, Board, BoardProfile,
    CapStyle, Contour, ContourSegment, CopperSide, DrillLayerKind, FilePolarity, Layer, LayerId,
    LayerRole, LayerSpan, MM_NM, MetaId, ParseWarning, PointNm, Polarity, Primitive, PrimitiveKind,
    Side, WarningCategory, WarningSeverity,
};

fn rect_contour(w_mm: i64, h_mm: i64) -> Contour {
    let p0 = PointNm::new(0, 0);
    let p1 = PointNm::new(w_mm * MM_NM, 0);
    let p2 = PointNm::new(w_mm * MM_NM, h_mm * MM_NM);
    let p3 = PointNm::new(0, h_mm * MM_NM);
    Contour {
        segments: vec![
            ContourSegment::Line { start: p0, end: p1 },
            ContourSegment::Line { start: p1, end: p2 },
            ContourSegment::Line { start: p2, end: p3 },
            ContourSegment::Line { start: p3, end: p0 },
        ],
    }
}

fn make_valid_2layer_board() -> Board {
    let mut board = Board::new("TestBoard");
    board.profile = Some(BoardProfile {
        outer: rect_contour(50, 40),
        cutouts: Vec::new(),
        is_closed: true,
        ..Default::default()
    });

    let mut top_cu = Layer::new(
        LayerId(0),
        "Top Copper".into(),
        "top.gtl".into(),
        LayerRole::Copper {
            index: 1,
            side: CopperSide::Top,
            kind: None,
        },
    );
    top_cu.primitives.push(Primitive {
        polarity: Polarity::Dark,
        draw_order: 0,
        meta_id: MetaId::NONE,
        kind: PrimitiveKind::TraceSegment {
            start: PointNm::new(5 * MM_NM, 5 * MM_NM),
            end: PointNm::new(45 * MM_NM, 35 * MM_NM),
            width_nm: 250_000,
            cap_style: CapStyle::Round,
        },
    });
    top_cu.bbox = pcb_geom::compute_layer_bbox(&top_cu);

    let mut bot_cu = Layer::new(
        LayerId(1),
        "Bottom Copper".into(),
        "bot.gbl".into(),
        LayerRole::Copper {
            index: 2,
            side: CopperSide::Bottom,
            kind: None,
        },
    );
    bot_cu.primitives.push(Primitive {
        polarity: Polarity::Dark,
        draw_order: 0,
        meta_id: MetaId::NONE,
        kind: PrimitiveKind::TraceSegment {
            start: PointNm::new(5 * MM_NM, 35 * MM_NM),
            end: PointNm::new(45 * MM_NM, 5 * MM_NM),
            width_nm: 250_000,
            cap_style: CapStyle::Round,
        },
    });
    bot_cu.bbox = pcb_geom::compute_layer_bbox(&bot_cu);

    let mut top_sm = Layer::new(
        LayerId(2),
        "Top Mask".into(),
        "top.gts".into(),
        LayerRole::SolderMask {
            side: Side::Top,
            index: 0,
        },
    );
    top_sm.apertures.push(ApertureDef {
        id: ApertureId(0),
        d_code: 10,
        shape: ApertureShape::Circle {
            diameter_nm: 1_000_000,
            hole_diameter_nm: None,
        },
        meta_id: MetaId::NONE,
    });
    top_sm.primitives.push(Primitive {
        polarity: Polarity::Dark,
        draw_order: 0,
        meta_id: MetaId::NONE,
        kind: PrimitiveKind::Flash {
            aperture_id: ApertureId(0),
            position: PointNm::new(10 * MM_NM, 10 * MM_NM),
            transform: ApertureTransform::IDENTITY,
        },
    });
    top_sm.bbox = pcb_geom::compute_layer_bbox(&top_sm);

    let mut bot_sm = Layer::new(
        LayerId(3),
        "Bottom Mask".into(),
        "bot.gbs".into(),
        LayerRole::SolderMask {
            side: Side::Bottom,
            index: 0,
        },
    );
    bot_sm.apertures = top_sm.apertures.clone();
    bot_sm.primitives = top_sm.primitives.clone();
    bot_sm.bbox = pcb_geom::compute_layer_bbox(&bot_sm);

    let mut outline = Layer::new(
        LayerId(4),
        "Outline".into(),
        "board.gm1".into(),
        LayerRole::Outline { edge_plated: false },
    );
    outline.primitives.push(Primitive {
        polarity: Polarity::Dark,
        draw_order: 0,
        meta_id: MetaId::NONE,
        kind: PrimitiveKind::TraceSegment {
            start: PointNm::new(0, 0),
            end: PointNm::new(50 * MM_NM, 0),
            width_nm: 100_000,
            cap_style: CapStyle::Round,
        },
    });
    outline.bbox = Some(BBoxNm::new(
        PointNm::new(0, 0),
        PointNm::new(50 * MM_NM, 40 * MM_NM),
    ));

    let mut drill = Layer::new(
        LayerId(5),
        "Drills".into(),
        "board.drl".into(),
        LayerRole::Drill {
            plated: true,
            mixed_plating: false,
            span: LayerSpan::ThroughHole,
            kind: DrillLayerKind::Drill,
        },
    );
    for i in 0..12 {
        drill.primitives.push(Primitive {
            polarity: Polarity::Dark,
            draw_order: i,
            meta_id: MetaId::NONE,
            kind: PrimitiveKind::DrillHit {
                center: PointNm::new(
                    (5 + i as i64 * 3) * MM_NM,
                    (10 + (i as i64 % 3) * 8) * MM_NM,
                ),
                finished_diameter_nm: 800_000,
                plated: true,
                span: LayerSpan::ThroughHole,
                is_backdrill: false,
                tool_number: Some(1),
            },
        });
    }
    drill.bbox = pcb_geom::compute_layer_bbox(&drill);

    board.layers = vec![top_cu, bot_cu, top_sm, bot_sm, outline, drill];
    board.recompute_bounds();
    board
}

fn run_with_indices(board: &Board) -> PreflightReport {
    let indices: Vec<LayerSpatialIndex> = board
        .layers
        .iter()
        .map(LayerSpatialIndex::from_layer)
        .collect();
    run_preflight(board, &indices)
}

#[test]
fn clean_valid_board_produces_zero_findings() {
    let board = make_valid_2layer_board();
    let report = run_with_indices(&board);
    assert!(
        report.findings.is_empty(),
        "Unexpected findings: {:?}",
        report.findings
    );
    assert!(report.is_clean());
    assert_eq!(report.checks_run, 20);
}

#[test]
fn empty_board_suppresses_pf001() {
    let board = Board::new("Empty");
    let report = run_preflight(&board, &[]);
    assert_eq!(report.checks_run, 16);
    assert!(report.findings.is_empty());
}

#[test]
fn single_file_guard_suppresses_pf001_pf007_pf008() {
    let mut board = Board::new("SingleGerber");
    let mut cu = Layer::new(
        LayerId(0),
        "Top".into(),
        "top.gtl".into(),
        LayerRole::Copper {
            index: 1,
            side: CopperSide::Top,
            kind: None,
        },
    );
    cu.primitives.push(Primitive {
        polarity: Polarity::Dark,
        draw_order: 0,
        meta_id: MetaId::NONE,
        kind: PrimitiveKind::TraceSegment {
            start: PointNm::new(0, 0),
            end: PointNm::new(10 * MM_NM, 0),
            width_nm: 200_000,
            cap_style: CapStyle::Round,
        },
    });
    cu.bbox = pcb_geom::compute_layer_bbox(&cu);
    board.layers.push(cu);

    let report = run_with_indices(&board);
    assert_eq!(report.checks_run, 16);
    assert!(!report.findings.iter().any(|f| matches!(
        f.rule_id,
        PreflightRuleId::PF001MissingOutline
            | PreflightRuleId::PF007MissingSolderMask
            | PreflightRuleId::PF008MissingDrillsOnMultilayer
    )));
}

#[test]
fn pf001_missing_outline() {
    let mut board = make_valid_2layer_board();
    board.profile = None;
    board
        .layers
        .retain(|l| !matches!(l.role, LayerRole::Outline { .. }));
    let report = run_with_indices(&board);
    assert!(report.findings.iter().any(|f| {
        f.rule_id == PreflightRuleId::PF001MissingOutline && f.severity == PreflightSeverity::Error
    }));
}

#[test]
fn pf002_unclosed_outline_captures_gap_location() {
    let mut board = make_valid_2layer_board();
    board.profile = Some(BoardProfile {
        outer: rect_contour(50, 40),
        cutouts: Vec::new(),
        is_closed: false,
        ..Default::default()
    });
    let gap_pt = PointNm::new(50 * MM_NM, 20 * MM_NM);
    board.warnings.push(ParseWarning {
        file: "board.gm1".into(),
        line: None,
        severity: WarningSeverity::Warning,
        category: WarningCategory::ProfileGap,
        message: "Gap in outline".into(),
        location_nm: Some(gap_pt),
    });
    let report = run_with_indices(&board);
    let f = report
        .findings
        .iter()
        .find(|f| f.rule_id == PreflightRuleId::PF002UnclosedOutline)
        .expect("PF002 expected");
    assert_eq!(f.severity, PreflightSeverity::Error);
    assert_eq!(f.location_nm, Some(gap_pt));
}

#[test]
fn pf003_catches_disjoint_oversized_and_undersized_drills() {
    // (a) Far-shifted drills
    let mut b_shift = make_valid_2layer_board();
    b_shift.layers[5].bbox = Some(BBoxNm::new(
        PointNm::new(200 * MM_NM, 200 * MM_NM),
        PointNm::new(220 * MM_NM, 220 * MM_NM),
    ));
    let r_shift = run_with_indices(&b_shift);
    let f_shift = r_shift
        .findings
        .iter()
        .find(|f| f.rule_id == PreflightRuleId::PF003DrillRegistrationMismatch)
        .expect("PF003 disjoint expected");
    assert_eq!(
        f_shift.quick_action,
        Some(PreflightQuickAction::OpenExcellonFormatOverride { layer_idx: 5 })
    );

    // (b) 25.4x inch/mm blowup
    let mut b_big = make_valid_2layer_board();
    b_big.layers[5].bbox = Some(BBoxNm::new(
        PointNm::new(0, 0),
        PointNm::new(1270 * MM_NM, 1016 * MM_NM),
    ));
    let r_big = run_with_indices(&b_big);
    assert!(
        r_big
            .findings
            .iter()
            .any(|f| f.rule_id == PreflightRuleId::PF003DrillRegistrationMismatch)
    );

    // (c) 10x shrunk drills with >= 10 hits
    let mut b_small = make_valid_2layer_board();
    b_small.layers[5].bbox = Some(BBoxNm::new(
        PointNm::new(10 * MM_NM, 10 * MM_NM),
        PointNm::new(13 * MM_NM, 12 * MM_NM),
    ));
    let r_small = run_with_indices(&b_small);
    assert!(
        r_small
            .findings
            .iter()
            .any(|f| f.rule_id == PreflightRuleId::PF003DrillRegistrationMismatch)
    );
}

#[test]
fn pf004_layer_extents_outside_profile() {
    let mut board = make_valid_2layer_board();
    board.layers[0].bbox = Some(BBoxNm::new(
        PointNm::new(0, 0),
        PointNm::new(60 * MM_NM, 40 * MM_NM),
    ));
    let report = run_with_indices(&board);
    let f = report
        .findings
        .iter()
        .find(|f| f.rule_id == PreflightRuleId::PF004LayerExtentsOutsideProfile)
        .expect("PF004 expected");
    assert_eq!(f.severity, PreflightSeverity::Warning);
    assert_eq!(f.layer_idx, Some(0));
    assert_eq!(f.location_nm, Some(PointNm::new(60 * MM_NM, 40 * MM_NM)));
}

#[test]
fn pf005_same_coordinates_mismatch() {
    let mut board = make_valid_2layer_board();
    let g1 = board.interner.intern("GUID-AAA");
    let g2 = board.interner.intern("GUID-BBB");
    board.layers[0].same_coordinates_id = Some(g1);
    board.layers[1].same_coordinates_id = Some(g2);
    let report = run_with_indices(&board);
    assert!(
        report
            .findings
            .iter()
            .any(|f| f.rule_id == PreflightRuleId::PF005SameCoordinatesMismatch)
    );

    // Matching GUIDs should NOT trigger PF005
    board.layers[1].same_coordinates_id = Some(g1);
    let report_ok = run_with_indices(&board);
    assert!(
        !report_ok
            .findings
            .iter()
            .any(|f| f.rule_id == PreflightRuleId::PF005SameCoordinatesMismatch)
    );
}

#[test]
fn pf006_negative_copper_without_closed_profile() {
    let mut board = make_valid_2layer_board();
    board.profile = None;
    board.layers[1].file_polarity = FilePolarity::Negative;
    let report = run_with_indices(&board);
    assert!(report.findings.iter().any(|f| {
        f.rule_id == PreflightRuleId::PF006NegativeCopperWithoutProfile
            && f.severity == PreflightSeverity::Error
            && f.layer_idx == Some(1)
    }));
}

#[test]
fn pf007_missing_solder_mask() {
    let mut board = make_valid_2layer_board();
    board.layers.retain(|l| {
        !matches!(
            l.role,
            LayerRole::SolderMask {
                side: Side::Bottom,
                ..
            }
        )
    });
    let report = run_with_indices(&board);
    assert!(report.findings.iter().any(
        |f| f.rule_id == PreflightRuleId::PF007MissingSolderMask && f.title.contains("Bottom")
    ));
}

#[test]
fn pf008_missing_drills_on_multilayer() {
    let mut board = make_valid_2layer_board();
    board
        .layers
        .retain(|l| !matches!(l.role, LayerRole::Drill { .. }));
    let report = run_with_indices(&board);
    assert!(
        report
            .findings
            .iter()
            .any(|f| f.rule_id == PreflightRuleId::PF008MissingDrillsOnMultilayer)
    );
}

#[test]
fn pf009_pf010_pf011_synthesize_parse_warnings() {
    let mut board = make_valid_2layer_board();
    board.warnings.push(ParseWarning {
        file: "top.gtl".into(),
        line: Some(99),
        severity: WarningSeverity::Warning,
        category: WarningCategory::Truncation,
        message: "Missing M02*".into(),
        location_nm: None,
    });
    board.warnings.push(ParseWarning {
        file: "top.gtl".into(),
        line: Some(12),
        severity: WarningSeverity::Warning,
        category: WarningCategory::ZeroSizeAperture,
        message: "Zero-size D10".into(),
        location_nm: Some(PointNm::new(10 * MM_NM, 10 * MM_NM)),
    });
    board.warnings.push(ParseWarning {
        file: "bot.gbl".into(),
        line: Some(40),
        severity: WarningSeverity::Warning,
        category: WarningCategory::SelfIntersectingCutIn,
        message: "Self-intersecting cut-in".into(),
        location_nm: Some(PointNm::new(20 * MM_NM, 20 * MM_NM)),
    });

    let report = run_with_indices(&board);
    assert!(report.findings.iter().any(|f| {
        f.rule_id == PreflightRuleId::PF009TruncatedFile
            && f.severity == PreflightSeverity::Error
            && f.layer_idx == Some(0)
    }));
    assert!(report.findings.iter().any(|f| {
        f.rule_id == PreflightRuleId::PF010ZeroSizePhysicalAperture
            && f.location_nm == Some(PointNm::new(10 * MM_NM, 10 * MM_NM))
    }));
    assert!(report.findings.iter().any(|f| {
        f.rule_id == PreflightRuleId::PF011SelfIntersectingCutIn
            && f.location_nm == Some(PointNm::new(20 * MM_NM, 20 * MM_NM))
    }));
}

#[test]
fn pf012_detects_painted_pad_overlapping_solder_mask() {
    let mut board = make_valid_2layer_board();
    // Add 5 overlapping parallel strokes (width 100 um, pitch 80 um) at (10mm, 10mm) overlapping the top mask flash
    for i in 0..5 {
        let y = 10 * MM_NM + (i - 2) * 80_000;
        board.layers[0].primitives.push(Primitive {
            polarity: Polarity::Dark,
            draw_order: 10 + i as u32,
            meta_id: MetaId::NONE,
            kind: PrimitiveKind::TraceSegment {
                start: PointNm::new(9_500_000, y),
                end: PointNm::new(10_500_000, y),
                width_nm: 100_000,
                cap_style: CapStyle::Round,
            },
        });
    }
    board.layers[0].bbox = pcb_geom::compute_layer_bbox(&board.layers[0]);

    let report = run_with_indices(&board);
    let f = report
        .findings
        .iter()
        .find(|f| f.rule_id == PreflightRuleId::PF012PaintedPadsDetected)
        .expect("PF012 expected");
    assert_eq!(f.severity, PreflightSeverity::Info);
    assert_eq!(f.layer_idx, Some(0));
    assert_eq!(f.affected_features.len(), 5);

    // Negative case: 5 parallel bus traces with a full air gap (pitch = 200 um > width 100 um)
    let mut bus_board = make_valid_2layer_board();
    for i in 0..5 {
        let y = 10 * MM_NM + (i - 2) * 200_000;
        bus_board.layers[0].primitives.push(Primitive {
            polarity: Polarity::Dark,
            draw_order: 10 + i as u32,
            meta_id: MetaId::NONE,
            kind: PrimitiveKind::TraceSegment {
                start: PointNm::new(9_500_000, y),
                end: PointNm::new(10_500_000, y),
                width_nm: 100_000,
                cap_style: CapStyle::Round,
            },
        });
    }
    bus_board.layers[0].bbox = pcb_geom::compute_layer_bbox(&bus_board.layers[0]);
    let bus_report = run_with_indices(&bus_board);
    assert!(
        !bus_report
            .findings
            .iter()
            .any(|f| f.rule_id == PreflightRuleId::PF012PaintedPadsDetected)
    );
}

#[test]
fn pf013_duplicate_layer_role() {
    let mut board = make_valid_2layer_board();
    let mut dup = board.layers[0].clone();
    dup.id = LayerId(99);
    dup.source_filename = "top_copy.gtl".into();
    board.layers.push(dup);

    let report = run_with_indices(&board);
    assert!(
        report
            .findings
            .iter()
            .any(|f| f.rule_id == PreflightRuleId::PF013DuplicateLayerRole)
    );
}

#[test]
fn pf014_empty_physical_layer() {
    let mut board = make_valid_2layer_board();
    board.layers[0].primitives.clear();
    board.layers[0].bbox = None;
    let report = run_with_indices(&board);
    assert!(report.findings.iter().any(|f| {
        f.rule_id == PreflightRuleId::PF014EmptyPhysicalLayer
            && f.severity == PreflightSeverity::Info
            && f.layer_idx == Some(0)
    }));
}

#[test]
fn pf015_implicit_drill_tools() {
    let mut board = make_valid_2layer_board();
    board.warnings.push(ParseWarning {
        file: "board.drl".into(),
        line: None,
        severity: WarningSeverity::Warning,
        category: WarningCategory::ImplicitDrillTools,
        message: "Drill file relies on comment-only tool definitions".into(),
        location_nm: None,
    });
    let report = run_with_indices(&board);
    assert!(report.findings.iter().any(|f| {
        f.rule_id == PreflightRuleId::PF015ImplicitDrillTools
            && f.severity == PreflightSeverity::Warning
            && f.file.as_deref() == Some("board.drl")
    }));
}

#[test]
fn pf016_zero_diameter_drill_tool() {
    let mut board = make_valid_2layer_board();
    let drill = board
        .layers
        .iter_mut()
        .find(|l| matches!(l.role, LayerRole::Drill { .. }))
        .unwrap();
    drill.primitives.push(Primitive {
        polarity: Polarity::Dark,
        draw_order: 99,
        meta_id: MetaId::NONE,
        kind: PrimitiveKind::DrillHit {
            center: PointNm::new(15 * MM_NM, 15 * MM_NM),
            finished_diameter_nm: 0,
            plated: true,
            span: LayerSpan::ThroughHole,
            is_backdrill: false,
            tool_number: Some(9),
        },
    });
    let report = run_with_indices(&board);
    assert!(report.findings.iter().any(|f| {
        f.rule_id == PreflightRuleId::PF016ZeroDiameterDrillTool
            && f.severity == PreflightSeverity::Warning
            && f.location_nm == Some(PointNm::new(15 * MM_NM, 15 * MM_NM))
    }));
}

#[test]
fn pf017_inferred_excellon_format() {
    let mut board = make_valid_2layer_board();
    board.warnings.push(ParseWarning {
        file: "board.drl".into(),
        line: None,
        severity: WarningSeverity::Info,
        category: WarningCategory::InferredFormat,
        message: "Inferred Excellon format: Millimeters 3:3 Trailing".into(),
        location_nm: None,
    });
    let report = run_with_indices(&board);
    assert!(report.findings.iter().any(|f| {
        f.rule_id == PreflightRuleId::PF017InferredExcellonFormat
            && f.severity == PreflightSeverity::Warning
            && matches!(
                f.quick_action,
                Some(PreflightQuickAction::OpenExcellonFormatOverride { .. })
            )
    }));
}

#[test]
fn pf018_unclassified_layer_is_info() {
    let mut board = make_valid_2layer_board();
    let mut unk = Layer::new(
        LayerId(50),
        "mystery.ger".into(),
        "mystery.ger".into(),
        LayerRole::Unknown,
    );
    unk.primitives.push(Primitive {
        polarity: Polarity::Dark,
        draw_order: 0,
        meta_id: MetaId::NONE,
        kind: PrimitiveKind::TraceSegment {
            start: PointNm::new(5 * MM_NM, 5 * MM_NM),
            end: PointNm::new(10 * MM_NM, 5 * MM_NM),
            width_nm: 200_000,
            cap_style: CapStyle::Round,
        },
    });
    board.layers.push(unk);
    let report = run_with_indices(&board);
    assert!(report.findings.iter().any(|f| {
        f.rule_id == PreflightRuleId::PF018UnclassifiedLayer
            && f.severity == PreflightSeverity::Info
    }));
}

#[test]
fn pf019_legacy_negative_image_polarity() {
    let mut board = make_valid_2layer_board();
    board.layers[0].image_polarity = Polarity::Clear;
    let report = run_with_indices(&board);
    assert!(report.findings.iter().any(|f| {
        f.rule_id == PreflightRuleId::PF019LegacyNegativeImagePolarity
            && f.severity == PreflightSeverity::Warning
            && f.layer_idx == Some(0)
    }));
}

#[test]
fn pf020_misaligned_netlist() {
    use pcb_ir::{LogicalNetlist, NetlistPadstack, NetlistRegistration};
    let mut board = make_valid_2layer_board();
    let mut nl = LogicalNetlist {
        source_filename: "board.ipc".into(),
        registration: NetlistRegistration::identity(),
        ..Default::default()
    };
    // Place 6 padstacks far away from the 50x30 mm board
    for i in 0..6 {
        nl.padstacks.push(NetlistPadstack {
            net_idx: 0,
            component: None,
            pin: None,
            is_via: false,
            is_midpoint: false,
            position_nm: PointNm::new(500 * MM_NM + i * MM_NM, 500 * MM_NM),
            hole: None,
            span: None,
            points: Default::default(),
            feature_refs: Default::default(),
        });
    }
    board.netlist = Some(nl);
    let report = run_with_indices(&board);
    assert!(report.findings.iter().any(|f| {
        f.rule_id == PreflightRuleId::PF020MisalignedNetlist
            && f.severity == PreflightSeverity::Warning
    }));
}

#[test]
fn findings_are_sorted_error_then_warning_then_info() {
    let mut board = make_valid_2layer_board();
    // Trigger Info (PF014), Warning (PF004), and Error (PF009)
    board.layers[1].primitives.clear();
    board.layers[1].bbox = None;
    board.layers[0].bbox = Some(BBoxNm::new(
        PointNm::new(0, 0),
        PointNm::new(60 * MM_NM, 40 * MM_NM),
    ));
    board.warnings.push(ParseWarning {
        file: "top.gtl".into(),
        line: None,
        severity: WarningSeverity::Warning,
        category: WarningCategory::Truncation,
        message: "Missing M02*".into(),
        location_nm: None,
    });

    let report = run_with_indices(&board);
    assert_eq!(report.error_count, 1);
    assert_eq!(report.warning_count, 1);
    assert_eq!(report.info_count, 1);
    assert_eq!(report.findings[0].severity, PreflightSeverity::Error);
    assert_eq!(report.findings[1].severity, PreflightSeverity::Warning);
    assert_eq!(report.findings[2].severity, PreflightSeverity::Info);
}

#[test]
fn pf012_ignores_end_to_end_micro_jogged_trace() {
    let mut board = make_valid_2layer_board();
    // 4 end-to-end segments along Y with 1-4 um X micro-jogs (a single straight trace, not painted strokes)
    let segs = [
        (43_650_000, 26_230_000, 43_650_000, 25_869_300),
        (43_649_000, 25_868_300, 43_649_000, 25_516_300),
        (43_647_500, 25_514_800, 43_647_500, 25_430_900),
        (43_643_000, 25_426_400, 43_643_000, 25_411_400),
    ];
    for (i, &(x0, y0, x1, y1)) in segs.iter().enumerate() {
        board.layers[0].primitives.push(Primitive {
            polarity: Polarity::Dark,
            draw_order: 20 + i as u32,
            meta_id: MetaId::NONE,
            kind: PrimitiveKind::TraceSegment {
                start: PointNm::new(x0, y0),
                end: PointNm::new(x1, y1),
                width_nm: 78_000,
                cap_style: CapStyle::Round,
            },
        });
    }
    let sm_idx = board
        .layers
        .iter()
        .position(|l| {
            matches!(
                l.role,
                LayerRole::SolderMask {
                    side: Side::Top,
                    ..
                }
            )
        })
        .unwrap();
    board.layers[sm_idx].primitives.push(Primitive {
        polarity: Polarity::Dark,
        draw_order: 50,
        meta_id: MetaId::NONE,
        kind: PrimitiveKind::Flash {
            aperture_id: ApertureId(0),
            position: PointNm::new(43_650_000, 25_800_000),
            transform: ApertureTransform::IDENTITY,
        },
    });

    let report = run_with_indices(&board);
    assert!(
        !report
            .findings
            .iter()
            .any(|f| f.rule_id == PreflightRuleId::PF012PaintedPadsDetected),
        "End-to-end micro-jogged trace should not trigger PF012"
    );
}

#[test]
fn pf024_guessed_outline_and_pf001_quick_action() {
    use pcb_ir::ProfileSource;

    // 1. PF001 has OpenDefineOutline quick action.
    let mut missing = make_valid_2layer_board();
    missing.profile = None;
    missing
        .layers
        .retain(|l| !matches!(l.role, LayerRole::Outline { .. }));
    let r_missing = run_with_indices(&missing);
    let pf001 = r_missing
        .findings
        .iter()
        .find(|f| f.rule_id == PreflightRuleId::PF001MissingOutline)
        .expect("PF001 expected");
    assert_eq!(
        pf001.quick_action,
        Some(PreflightQuickAction::OpenDefineOutline)
    );

    // 2. ProfileSource::Guessed emits PF024 Warning naming the layer with OpenDefineOutline.
    let mut guessed = make_valid_2layer_board();
    guessed.profile.as_mut().unwrap().source = ProfileSource::Guessed {
        layer_name: "fab1.art".into(),
    };
    let r_guessed = run_with_indices(&guessed);
    let pf024 = r_guessed
        .findings
        .iter()
        .find(|f| f.rule_id == PreflightRuleId::PF024GuessedOutline)
        .expect("PF024 expected for Guessed profile");
    assert_eq!(pf024.severity, PreflightSeverity::Warning);
    assert!(pf024.title.contains("fab1.art"));
    assert!(pf024.detail.contains("fab1.art"));
    assert_eq!(
        pf024.quick_action,
        Some(PreflightQuickAction::OpenDefineOutline)
    );

    // 3. Auto and UserPicked do NOT emit PF024.
    let mut auto_b = make_valid_2layer_board();
    auto_b.profile.as_mut().unwrap().source = ProfileSource::Auto {
        layer_name: Some("board.gm1".into()),
    };
    assert!(
        !run_with_indices(&auto_b)
            .findings
            .iter()
            .any(|f| f.rule_id == PreflightRuleId::PF024GuessedOutline)
    );

    let mut picked_b = make_valid_2layer_board();
    picked_b.profile.as_mut().unwrap().source = ProfileSource::UserPicked {
        layer_name: Some("fab1.art".into()),
    };
    assert!(
        !run_with_indices(&picked_b)
            .findings
            .iter()
            .any(|f| f.rule_id == PreflightRuleId::PF024GuessedOutline)
    );
}

fn add_flashed_pads_on_top_copper(board: &mut Board, coords: &[PointNm]) {
    let top_cu = board
        .layers
        .iter_mut()
        .find(|l| {
            matches!(
                l.role,
                LayerRole::Copper {
                    side: CopperSide::Top,
                    ..
                }
            )
        })
        .expect("top copper");
    let ap_id = ApertureId(top_cu.apertures.len() as u32);
    top_cu.apertures.push(ApertureDef {
        id: ap_id,
        d_code: 10 + ap_id.0 as i32,
        shape: ApertureShape::Circle {
            diameter_nm: 1_500_000,
            hole_diameter_nm: None,
        },
        meta_id: MetaId::NONE,
    });
    for (i, &pos) in coords.iter().enumerate() {
        top_cu.primitives.push(Primitive {
            polarity: Polarity::Dark,
            draw_order: 100 + i as u32,
            meta_id: MetaId::NONE,
            kind: PrimitiveKind::Flash {
                aperture_id: ap_id,
                position: pos,
                transform: ApertureTransform::IDENTITY,
            },
        });
    }
    top_cu.bbox = pcb_geom::compute_layer_bbox(top_cu);
}

fn irregular_pad_coords() -> Vec<PointNm> {
    vec![
        PointNm::new(6 * MM_NM, 7 * MM_NM),
        PointNm::new(13 * MM_NM, 11 * MM_NM),
        PointNm::new(19 * MM_NM, 6 * MM_NM),
        PointNm::new(24 * MM_NM, 18 * MM_NM),
        PointNm::new(31 * MM_NM, 9 * MM_NM),
        PointNm::new(37 * MM_NM, 22 * MM_NM),
        PointNm::new(14 * MM_NM, 29 * MM_NM),
        PointNm::new(28 * MM_NM, 31 * MM_NM),
        PointNm::new(41 * MM_NM, 33 * MM_NM),
        PointNm::new(8 * MM_NM, 21 * MM_NM),
    ]
}

#[test]
fn pf003_catches_partial_overlap_and_disjoint_drill_offsets() {
    let pads = irregular_pad_coords();

    // 1. Aligned drills on flashed copper pads: zero PF003 findings.
    let mut aligned = make_valid_2layer_board();
    add_flashed_pads_on_top_copper(&mut aligned, &pads);
    {
        let drill = aligned
            .layers
            .iter_mut()
            .find(|l| matches!(l.role, LayerRole::Drill { .. }))
            .unwrap();
        drill.primitives.clear();
        for (i, &pos) in pads.iter().enumerate() {
            drill.primitives.push(Primitive {
                polarity: Polarity::Dark,
                draw_order: i as u32,
                meta_id: MetaId::NONE,
                kind: PrimitiveKind::DrillHit {
                    center: pos,
                    finished_diameter_nm: 800_000,
                    plated: true,
                    span: LayerSpan::ThroughHole,
                    is_backdrill: false,
                    tool_number: Some(1),
                },
            });
        }
        drill.bbox = pcb_geom::compute_layer_bbox(drill);
    }
    aligned.recompute_bounds();
    assert!(
        !run_with_indices(&aligned)
            .findings
            .iter()
            .any(|f| f.rule_id == PreflightRuleId::PF003DrillRegistrationMismatch),
        "Aligned drills must not trigger PF003"
    );

    // 2. Partial-overlap offset (shifted by -10 mm, -8 mm so bbox still overlaps board):
    // PF003 must fire with AutoAlignDrillLayer quick action.
    let mut partial = aligned.clone();
    {
        let drill = partial
            .layers
            .iter_mut()
            .find(|l| matches!(l.role, LayerRole::Drill { .. }))
            .unwrap();
        for p in &mut drill.primitives {
            if let PrimitiveKind::DrillHit { center, .. } = &mut p.kind {
                center.x -= 10 * MM_NM;
                center.y -= 8 * MM_NM;
            }
        }
        drill.bbox = pcb_geom::compute_layer_bbox(drill);
    }
    partial.recompute_bounds();
    let r_partial = run_with_indices(&partial);
    let f_partial = r_partial
        .findings
        .iter()
        .find(|f| f.rule_id == PreflightRuleId::PF003DrillRegistrationMismatch)
        .expect("Partial-overlap drill offset must trigger PF003");
    assert_eq!(
        f_partial.quick_action,
        Some(PreflightQuickAction::AutoAlignDrillLayer { layer_idx: 5 })
    );
    assert!(f_partial.detail.contains("origin offset"));

    // 3. Disjoint offset (shifted by -200 mm, -150 mm):
    // PF003 must fire with AutoAlignDrillLayer quick action.
    let mut disjoint = aligned.clone();
    {
        let drill = disjoint
            .layers
            .iter_mut()
            .find(|l| matches!(l.role, LayerRole::Drill { .. }))
            .unwrap();
        for p in &mut drill.primitives {
            if let PrimitiveKind::DrillHit { center, .. } = &mut p.kind {
                center.x -= 200 * MM_NM;
                center.y -= 150 * MM_NM;
            }
        }
        drill.bbox = pcb_geom::compute_layer_bbox(drill);
    }
    disjoint.recompute_bounds();
    let r_disjoint = run_with_indices(&disjoint);
    let f_disjoint = r_disjoint
        .findings
        .iter()
        .find(|f| f.rule_id == PreflightRuleId::PF003DrillRegistrationMismatch)
        .expect("Disjoint drill offset must trigger PF003");
    assert_eq!(
        f_disjoint.quick_action,
        Some(PreflightQuickAction::AutoAlignDrillLayer { layer_idx: 5 })
    );
}

#[test]
fn pf003_does_not_false_positive_on_npth_mounting_holes() {
    let pads = irregular_pad_coords();
    let mut board = make_valid_2layer_board();
    add_flashed_pads_on_top_copper(&mut board, &pads);

    // Replace drill layer with NPTH-only mounting holes inside the board outline (not on copper pads).
    let drill = board
        .layers
        .iter_mut()
        .find(|l| matches!(l.role, LayerRole::Drill { .. }))
        .unwrap();
    drill.role = LayerRole::Drill {
        plated: false,
        mixed_plating: false,
        span: LayerSpan::ThroughHole,
        kind: DrillLayerKind::Drill,
    };
    drill.primitives.clear();
    for (i, &(x, y)) in [(3, 3), (47, 3), (47, 37), (3, 37)].iter().enumerate() {
        drill.primitives.push(Primitive {
            polarity: Polarity::Dark,
            draw_order: i as u32,
            meta_id: MetaId::NONE,
            kind: PrimitiveKind::DrillHit {
                center: PointNm::new(x * MM_NM, y * MM_NM),
                finished_diameter_nm: 3_200_000,
                plated: false,
                span: LayerSpan::ThroughHole,
                is_backdrill: false,
                tool_number: Some(1),
            },
        });
    }
    drill.bbox = pcb_geom::compute_layer_bbox(drill);
    board.recompute_bounds();

    let report = run_with_indices(&board);
    assert!(
        !report
            .findings
            .iter()
            .any(|f| f.rule_id == PreflightRuleId::PF003DrillRegistrationMismatch),
        "NPTH-only mounting holes inside board outline must not trigger PF003: {:?}",
        report.findings
    );
}
