//! Clean-room unit tests for copper and board/profile rules (`DRC001`–`DRC003`, `DRC040`–`DRC041`).

use std::sync::atomic::AtomicBool;

use pcb_ir::{
    ApertureDef, ApertureId, ApertureShape, BBoxNm, Board, BoardProfile, CapStyle, Contour,
    ContourSegment, CopperIsland, CopperSide, DrillLayerKind, Layer, LayerId, LayerRole, LayerSpan,
    MetaId, PhysicalNetId, PhysicalNetlist, PointNm, Polarity, Primitive, PrimitiveKind,
};

use crate::drc::tests::{
    copper_layer_with_rects, empty_deck, make_copper_layer, make_drill_layer, push_circle_flash,
    push_drill_hit, push_drill_slot, push_region_rect, push_trace, rect_contour, rect_poly,
    rect_profile, run_ok,
};
use crate::drc::{DrcRuleId, dist_nm_i64, run_drc};
use crate::netlist::{ExtractionConfig, extract_physical_netlist};
use crate::rules::DrcRuleDeck;

#[test]
fn drc001_exact_boundary_passes_and_1nm_under_fails() {
    let mut board = Board::new("clearance_test");
    board.layers.push(copper_layer_with_rects(
        0,
        1,
        CopperSide::Top,
        &[
            (0, 0, 1_000_000, 1_000_000),
            (1_150_000, 0, 2_150_000, 1_000_000),
            (2_299_999, 0, 3_299_999, 1_000_000),
        ],
    ));
    let mut deck = DrcRuleDeck::default();
    deck.copper.min_clearance.value_nm = 150_000;
    deck.copper.to_board_edge.enabled = false;
    deck.copper.to_cutout.enabled = false;
    deck.board.min_slot_width.enabled = false;
    deck.board.copper_to_vscore.enabled = false;

    let cancel = AtomicBool::new(false);
    let report = run_drc(&board, None, &deck, &cancel, |_| {}).expect("drc ok");
    assert_eq!(report.violations.len(), 1);
    let v = &report.violations[0];
    assert_eq!(v.rule_id, DrcRuleId::Drc001CopperClearance);
    assert_eq!(v.measured_nm, Some(149_999));
    assert_eq!(v.required_nm, Some(150_000));
    assert!(v.witness_segment_nm.is_some());
    assert_eq!(v.layer_name.as_deref(), Some("L1"));
    assert_eq!(v.fingerprint.len(), 16);
}

#[test]
fn drc001_outer_vs_inner_threshold_and_same_net_filtering() {
    let mut board = Board::new("inner_and_net");
    board.layers.push(copper_layer_with_rects(
        0,
        1,
        CopperSide::Top,
        &[
            (0, 0, 1_000_000, 1_000_000),
            (1_140_000, 0, 2_140_000, 1_000_000),
        ],
    ));
    board.layers.push(copper_layer_with_rects(
        1,
        2,
        CopperSide::Inner,
        &[
            (0, 0, 1_000_000, 1_000_000),
            (1_140_000, 0, 2_140_000, 1_000_000),
        ],
    ));
    let mut deck = DrcRuleDeck::default();
    deck.copper.min_clearance.value_nm = 150_000;
    deck.copper.min_clearance.inner_value_nm = Some(125_000);

    let cancel = AtomicBool::new(false);
    let report = run_drc(&board, None, &deck, &cancel, |_| {}).expect("drc ok");
    assert_eq!(report.violations.len(), 1);
    assert_eq!(report.violations[0].layer_idx, Some(0));

    let mut nl = PhysicalNetlist::default();
    let isl0 = CopperIsland {
        layer_idx: 0,
        copper_layer_index: 1,
        polygon: rect_poly(0, 0, 1_000_000, 1_000_000),
        bbox: BBoxNm::new(PointNm::new(0, 0), PointNm::new(1_000_000, 1_000_000)),
        source_primitives: vec![0],
    };
    let isl1 = CopperIsland {
        layer_idx: 0,
        copper_layer_index: 1,
        polygon: rect_poly(1_140_000, 0, 2_140_000, 1_000_000),
        bbox: BBoxNm::new(
            PointNm::new(1_140_000, 0),
            PointNm::new(2_140_000, 1_000_000),
        ),
        source_primitives: vec![1],
    };
    nl.islands = vec![isl0, isl1];
    nl.island_to_net = vec![PhysicalNetId(0), PhysicalNetId(0)];

    let report_same_net = run_drc(&board, Some(&nl), &deck, &cancel, |_| {}).expect("drc ok");
    assert!(report_same_net.violations.is_empty());

    deck.options.same_net_filtering = false;
    let report_no_filter = run_drc(&board, Some(&nl), &deck, &cancel, |_| {}).expect("drc ok");
    assert_eq!(report_no_filter.violations.len(), 1);
    assert_eq!(
        report_no_filter.violations[0].affected_features,
        vec![(0, 0), (0, 1)]
    );
}

#[test]
fn drc002_edge_drc003_cutout_drc040_slot_drc041_vscore() {
    let mut board = Board::new("board_checks");
    board.profile = Some(BoardProfile {
        outer: rect_contour(0, 0, 20_000_000, 20_000_000),
        cutouts: vec![rect_contour(10_000_000, 10_000_000, 15_000_000, 10_500_000)],
        is_closed: true,
        ..Default::default()
    });
    board.layers.push(copper_layer_with_rects(
        0,
        1,
        CopperSide::Top,
        &[
            (200_000, 5_000_000, 1_200_000, 6_000_000),
            (10_000_000, 9_400_000, 11_000_000, 9_900_000),
            (5_000_000, 17_000_000, 6_000_000, 17_750_000),
        ],
    ));

    let mut drill = Layer::new(
        LayerId(1),
        "Drill".into(),
        "drill.xln".into(),
        LayerRole::Drill {
            plated: false,
            mixed_plating: false,
            span: LayerSpan::ThroughHole,
            kind: DrillLayerKind::Rout,
        },
    );
    drill.primitives.push(Primitive {
        polarity: Polarity::Dark,
        draw_order: 0,
        meta_id: MetaId::NONE,
        kind: PrimitiveKind::DrillSlot {
            path: vec![ContourSegment::Line {
                start: PointNm::new(3_000_000, 3_000_000),
                end: PointNm::new(5_000_000, 3_000_000),
            }],
            width_nm: 600_000,
            plated: false,
            span: LayerSpan::ThroughHole,
            tool_number: Some(1),
        },
    });
    board.layers.push(drill);

    let mut vscore = Layer::new(
        LayerId(2),
        "VScore".into(),
        "vscore.gbr".into(),
        LayerRole::VScore { side: None },
    );
    vscore.apertures.push(ApertureDef {
        id: ApertureId(0),
        d_code: 10,
        shape: ApertureShape::Circle {
            diameter_nm: 0,
            hole_diameter_nm: None,
        },
        meta_id: MetaId::NONE,
    });
    vscore.primitives.push(Primitive {
        polarity: Polarity::Dark,
        draw_order: 0,
        meta_id: MetaId::NONE,
        kind: PrimitiveKind::TraceSegment {
            start: PointNm::new(0, 18_000_000),
            end: PointNm::new(20_000_000, 18_000_000),
            width_nm: 0,
            cap_style: CapStyle::Round,
        },
    });
    board.layers.push(vscore);

    let deck = DrcRuleDeck::default();
    let cancel = AtomicBool::new(false);
    let report = run_drc(&board, None, &deck, &cancel, |_| {}).expect("drc ok");

    let has_rule = |id: DrcRuleId| report.violations.iter().any(|v| v.rule_id == id);
    assert!(has_rule(DrcRuleId::Drc002CopperToBoardEdge));
    assert!(has_rule(DrcRuleId::Drc003CopperToCutout));
    assert!(has_rule(DrcRuleId::Drc041CopperToVScore));
    let slot_violations: Vec<_> = report
        .violations
        .iter()
        .filter(|v| v.rule_id == DrcRuleId::Drc040MinSlotWidth)
        .collect();
    assert_eq!(slot_violations.len(), 2);
    assert_eq!(slot_violations[0].layer_idx, Some(1));
    assert_eq!(slot_violations[0].measured_nm, Some(600_000));
    assert_eq!(slot_violations[1].layer_idx, None);
    assert_eq!(slot_violations[1].measured_nm, Some(500_000));
}

#[test]
fn drc040_rotated_narrow_cutout_and_large_circle_cutout() {
    let rotated_narrow = Contour {
        segments: vec![
            ContourSegment::Line {
                start: PointNm::new(2_000_000, 2_000_000),
                end: PointNm::new(5_000_000, 5_000_000),
            },
            ContourSegment::Line {
                start: PointNm::new(5_000_000, 5_000_000),
                end: PointNm::new(4_717_157, 5_282_843),
            },
            ContourSegment::Line {
                start: PointNm::new(4_717_157, 5_282_843),
                end: PointNm::new(1_717_157, 2_282_843),
            },
            ContourSegment::Line {
                start: PointNm::new(1_717_157, 2_282_843),
                end: PointNm::new(2_000_000, 2_000_000),
            },
        ],
    };
    let large_circle = Contour {
        segments: vec![ContourSegment::Arc {
            start: PointNm::new(11_500_000, 10_000_000),
            end: PointNm::new(11_500_000, 10_000_000),
            center: PointNm::new(10_000_000, 10_000_000),
            clockwise: false,
            full_circle: true,
        }],
    };

    let mut board = Board::new("rotated_cutouts");
    board.profile = Some(BoardProfile {
        outer: rect_contour(0, 0, 20_000_000, 20_000_000),
        cutouts: vec![rotated_narrow, large_circle],
        is_closed: true,
        ..Default::default()
    });
    let deck = DrcRuleDeck::default();
    let cancel = AtomicBool::new(false);
    let report = run_drc(&board, None, &deck, &cancel, |_| {}).expect("drc ok");
    assert_eq!(report.violations.len(), 1);
    assert_eq!(report.violations[0].rule_id, DrcRuleId::Drc040MinSlotWidth);
    let measured = report.violations[0].measured_nm.unwrap();
    assert!(
        (395_000..=405_000).contains(&measured),
        "measured={measured}"
    );
}

#[test]
fn drc001_copper_clearance_fail_pass_boundary_and_witness() {
    let mut deck = empty_deck();
    deck.copper.min_clearance.enabled = true;
    deck.copper.min_clearance.value_nm = 150_000;

    let mut fail_board = Board::new("drc001_fail");
    let mut cu = make_copper_layer(0, 1, CopperSide::Top, "L1");
    push_region_rect(&mut cu, 0, 0, 1_000_000, 1_000_000);
    push_region_rect(&mut cu, 1_149_999, 0, 2_149_999, 1_000_000);
    fail_board.layers.push(cu);
    let r_fail = run_ok(&fail_board, &deck);
    assert_eq!(r_fail.violations.len(), 1);
    let v = &r_fail.violations[0];
    assert_eq!(v.rule_id, DrcRuleId::Drc001CopperClearance);
    assert_eq!(v.measured_nm, Some(149_999));
    assert_eq!(v.required_nm, Some(150_000));
    let (wa, wb) = v.witness_segment_nm.expect("witness segment expected");
    assert_eq!(dist_nm_i64(wa, wb), 149_999);

    let mut eq_board = Board::new("drc001_eq");
    let mut cu_eq = make_copper_layer(0, 1, CopperSide::Top, "L1");
    push_region_rect(&mut cu_eq, 0, 0, 1_000_000, 1_000_000);
    push_region_rect(&mut cu_eq, 1_150_000, 0, 2_150_000, 1_000_000);
    eq_board.layers.push(cu_eq);
    assert!(run_ok(&eq_board, &deck).violations.is_empty());

    let mut pass_board = Board::new("drc001_pass");
    let mut cu_pass = make_copper_layer(0, 1, CopperSide::Top, "L1");
    push_region_rect(&mut cu_pass, 0, 0, 1_000_000, 1_000_000);
    push_region_rect(&mut cu_pass, 1_250_000, 0, 2_250_000, 1_000_000);
    pass_board.layers.push(cu_pass);
    assert!(run_ok(&pass_board, &deck).violations.is_empty());
}

#[test]
fn drc001_copper_clearance_outer_vs_inner_split() {
    let mut board = Board::new("drc001_split");
    let mut top = make_copper_layer(0, 1, CopperSide::Top, "L1_Top");
    push_region_rect(&mut top, 0, 0, 1_000_000, 1_000_000);
    push_region_rect(&mut top, 1_120_000, 0, 2_120_000, 1_000_000);
    board.layers.push(top);

    let mut inner = make_copper_layer(1, 2, CopperSide::Inner, "L2_Inner");
    push_region_rect(&mut inner, 0, 0, 1_000_000, 1_000_000);
    push_region_rect(&mut inner, 1_120_000, 0, 2_120_000, 1_000_000);
    board.layers.push(inner);

    let mut deck = empty_deck();
    deck.copper.min_clearance.enabled = true;
    deck.copper.min_clearance.value_nm = 150_000;
    deck.copper.min_clearance.inner_value_nm = Some(100_000);

    let report = run_ok(&board, &deck);
    assert_eq!(report.violations.len(), 1);
    assert_eq!(report.violations[0].layer_idx, Some(0));
    assert_eq!(report.violations[0].required_nm, Some(150_000));
}

#[test]
fn drc001_copper_clearance_same_net_filtering() {
    let mut board = Board::new("drc001_samenet");
    let mut l1 = make_copper_layer(0, 1, CopperSide::Top, "L1");
    push_region_rect(&mut l1, 0, 0, 1_000_000, 1_000_000);
    push_region_rect(&mut l1, 1_100_000, 0, 2_100_000, 1_000_000);
    board.layers.push(l1);

    let mut l2 = make_copper_layer(1, 2, CopperSide::Bottom, "L2");
    push_region_rect(&mut l2, 0, 0, 2_100_000, 1_000_000);
    board.layers.push(l2);

    let mut drill = make_drill_layer(
        2,
        "Via",
        true,
        LayerSpan::ThroughHole,
        DrillLayerKind::Drill,
    );
    push_drill_hit(
        &mut drill,
        PointNm::new(500_000, 500_000),
        300_000,
        true,
        LayerSpan::ThroughHole,
        false,
        MetaId::NONE,
    );
    push_drill_hit(
        &mut drill,
        PointNm::new(1_600_000, 500_000),
        300_000,
        true,
        LayerSpan::ThroughHole,
        false,
        MetaId::NONE,
    );
    board.layers.push(drill);

    let cancel = AtomicBool::new(false);
    let nl = extract_physical_netlist(&board, ExtractionConfig::default(), &cancel, |_| {})
        .expect("netlist extraction ok");

    let mut deck = empty_deck();
    deck.copper.min_clearance.enabled = true;
    deck.copper.min_clearance.value_nm = 150_000;
    deck.options.same_net_filtering = true;

    let r_filtered = run_drc(&board, Some(&nl), &deck, &cancel, |_| {}).expect("drc ok");
    assert!(
        r_filtered.violations.is_empty(),
        "same-net islands should be skipped"
    );

    deck.options.same_net_filtering = false;
    let r_unfiltered = run_drc(&board, Some(&nl), &deck, &cancel, |_| {}).expect("drc ok");
    assert_eq!(r_unfiltered.violations.len(), 1);
    assert_eq!(
        r_unfiltered.violations[0].rule_id,
        DrcRuleId::Drc001CopperClearance
    );
}

#[test]
fn drc002_copper_to_board_edge_fail_pass_boundary_and_split() {
    let mut deck = empty_deck();
    deck.copper.to_board_edge.enabled = true;
    deck.copper.to_board_edge.value_nm = 300_000;

    let mut board = Board::new("drc002");
    board.profile = Some(rect_profile(10_000_000, 10_000_000, Vec::new()));
    let mut top = make_copper_layer(0, 1, CopperSide::Top, "L1");
    push_region_rect(&mut top, 299_999, 1_000_000, 1_000_000, 2_000_000);
    push_region_rect(&mut top, 300_000, 4_000_000, 1_000_000, 5_000_000);
    push_region_rect(&mut top, 500_000, 7_000_000, 1_000_000, 8_000_000);
    board.layers.push(top);

    let r = run_ok(&board, &deck);
    assert_eq!(r.violations.len(), 1);
    assert_eq!(r.violations[0].rule_id, DrcRuleId::Drc002CopperToBoardEdge);
    assert_eq!(r.violations[0].measured_nm, Some(299_999));

    let mut inner = make_copper_layer(1, 2, CopperSide::Inner, "L2");
    push_region_rect(&mut inner, 299_999, 1_000_000, 1_000_000, 2_000_000);
    board.layers.push(inner);
    deck.copper.to_board_edge.inner_value_nm = Some(200_000);
    let r2 = run_ok(&board, &deck);
    assert_eq!(r2.violations.len(), 1);
    assert_eq!(r2.violations[0].layer_idx, Some(0));
}

#[test]
fn drc003_copper_to_cutout_fail_pass_and_boundary() {
    let mut deck = empty_deck();
    deck.copper.to_cutout.enabled = true;
    deck.copper.to_cutout.value_nm = 300_000;

    let mut board = Board::new("drc003");
    board.profile = Some(rect_profile(
        20_000_000,
        20_000_000,
        vec![rect_contour(5_000_000, 5_000_000, 8_000_000, 8_000_000)],
    ));
    let mut top = make_copper_layer(0, 1, CopperSide::Top, "L1");
    push_region_rect(&mut top, 3_500_000, 5_500_000, 4_700_001, 6_500_000);
    push_region_rect(&mut top, 8_300_000, 5_500_000, 9_500_000, 6_500_000);
    push_region_rect(&mut top, 5_500_000, 8_500_000, 7_500_000, 9_500_000);
    board.layers.push(top);

    let r = run_ok(&board, &deck);
    assert_eq!(r.violations.len(), 1);
    assert_eq!(r.violations[0].rule_id, DrcRuleId::Drc003CopperToCutout);
    assert_eq!(r.violations[0].measured_nm, Some(299_999));
}

#[test]
fn drc040_min_slot_width_drill_slot_and_cutout_fail_pass_boundary() {
    let mut deck = empty_deck();
    deck.board.min_slot_width.enabled = true;
    deck.board.min_slot_width.value_nm = 800_000;

    let mut board = Board::new("drc040");
    board.profile = Some(rect_profile(
        20_000_000,
        20_000_000,
        vec![
            rect_contour(2_000_000, 10_000_000, 6_000_000, 10_799_999),
            rect_contour(2_000_000, 12_000_000, 6_000_000, 12_800_000),
            rect_contour(2_000_000, 14_000_000, 6_000_000, 15_200_000),
        ],
    ));
    let mut rout = make_drill_layer(
        0,
        "Rout",
        false,
        LayerSpan::ThroughHole,
        DrillLayerKind::Rout,
    );
    push_drill_slot(
        &mut rout,
        PointNm::new(2_000_000, 2_000_000),
        PointNm::new(5_000_000, 2_000_000),
        799_999,
        false,
        LayerSpan::ThroughHole,
    );
    push_drill_slot(
        &mut rout,
        PointNm::new(2_000_000, 4_000_000),
        PointNm::new(5_000_000, 4_000_000),
        800_000,
        false,
        LayerSpan::ThroughHole,
    );
    push_drill_slot(
        &mut rout,
        PointNm::new(2_000_000, 6_000_000),
        PointNm::new(5_000_000, 6_000_000),
        1_000_000,
        false,
        LayerSpan::ThroughHole,
    );
    board.layers.push(rout);

    let r = run_ok(&board, &deck);
    assert_eq!(r.violations.len(), 2);
    assert!(
        r.violations
            .iter()
            .all(|v| v.rule_id == DrcRuleId::Drc040MinSlotWidth)
    );
    assert_eq!(r.violations[0].layer_idx, Some(0));
    assert_eq!(r.violations[0].measured_nm, Some(799_999));
    assert_eq!(r.violations[1].layer_idx, None);
    assert_eq!(r.violations[1].measured_nm, Some(799_999));
}

#[test]
fn drc041_copper_to_vscore_fail_pass_boundary_and_skip_without_layer() {
    let mut deck = empty_deck();
    deck.board.copper_to_vscore.enabled = true;
    deck.board.copper_to_vscore.value_nm = 400_000;

    let mut board = Board::new("drc041");
    let mut l1 = make_copper_layer(0, 1, CopperSide::Top, "L1");
    push_region_rect(&mut l1, 1_000_000, 9_000_000, 2_000_000, 9_600_001);
    push_region_rect(&mut l1, 3_000_000, 9_000_000, 4_000_000, 9_600_000);
    push_region_rect(&mut l1, 5_000_000, 9_000_000, 6_000_000, 9_400_000);
    board.layers.push(l1);

    let r_no_vs = run_ok(&board, &deck);
    assert_eq!(r_no_vs.checks_run, 0);
    assert!(r_no_vs.violations.is_empty());

    let mut vscore = Layer::new(
        LayerId(1),
        "VScore".to_owned(),
        "vscore.gbr".to_owned(),
        LayerRole::VScore { side: None },
    );
    push_circle_flash(&mut vscore, 0, PointNm::ZERO, MetaId::NONE);
    push_trace(
        &mut vscore,
        PointNm::new(0, 10_000_000),
        PointNm::new(10_000_000, 10_000_000),
        0,
    );
    board.layers.push(vscore);

    let r = run_ok(&board, &deck);
    assert_eq!(r.checks_run, 1);
    assert_eq!(r.violations.len(), 1);
    assert_eq!(r.violations[0].rule_id, DrcRuleId::Drc041CopperToVScore);
    assert_eq!(r.violations[0].measured_nm, Some(399_999));
}

#[test]
fn outside_profile_scoping_ignores_exterior_features_by_default_and_checks_when_enabled() {
    use crate::rules::{DistanceRule, DrcSeverity};
    use pcb_ir::Side;

    let mut board = Board::new("outside_profile_scoping");
    board.profile = Some(rect_profile(20_000_000, 20_000_000, Vec::new()));

    // Exterior copper pair (50 um gap at x = 25..27 mm, completely outside [0, 20mm]).
    let mut cu = make_copper_layer(0, 1, CopperSide::Top, "TopCu");
    push_region_rect(&mut cu, 25_000_000, 5_000_000, 26_000_000, 6_000_000);
    push_region_rect(&mut cu, 26_050_000, 5_000_000, 27_050_000, 6_000_000);
    board.layers.push(cu);

    // Exterior tiny drill hit (100 um diameter at x = 28 mm).
    let mut drill = make_drill_layer(
        1,
        "PTH",
        true,
        LayerSpan::ThroughHole,
        DrillLayerKind::Drill,
    );
    push_drill_hit(
        &mut drill,
        PointNm::new(28_000_000, 10_000_000),
        100_000,
        true,
        LayerSpan::ThroughHole,
        false,
        MetaId::NONE,
    );
    board.layers.push(drill);

    // Exterior solder mask openings (40 um bridge gap at x = 25..27 mm).
    let mut mask = Layer::new(
        LayerId(2),
        "TopMask".into(),
        "top.gts".into(),
        LayerRole::SolderMask {
            side: Side::Top,
            index: 0,
        },
    );
    push_region_rect(&mut mask, 25_000_000, 12_000_000, 26_000_000, 13_000_000);
    push_region_rect(&mut mask, 26_040_000, 12_000_000, 27_040_000, 13_000_000);
    board.layers.push(mask);

    // Exterior narrow silkscreen stroke (50 um wide at x = 25..27 mm).
    let mut silk = Layer::new(
        LayerId(3),
        "TopSilk".into(),
        "top.gto".into(),
        LayerRole::Silkscreen {
            side: Side::Top,
            index: 0,
        },
    );
    push_trace(
        &mut silk,
        PointNm::new(25_000_000, 16_000_000),
        PointNm::new(27_000_000, 16_000_000),
        50_000,
    );
    board.layers.push(silk);

    let mut deck = DrcRuleDeck::default();
    deck.solder_mask.min_mask_bridge = Some(DistanceRule {
        enabled: true,
        severity: DrcSeverity::Warning,
        value_nm: 100_000,
    });
    deck.silkscreen.min_line_width = Some(DistanceRule {
        enabled: true,
        severity: DrcSeverity::Warning,
        value_nm: 120_000,
    });

    // Default: check_outside_profile == false -> exterior features excluded, 0 violations.
    assert!(!deck.options.check_outside_profile);
    let r_filtered = run_ok(&board, &deck);
    assert!(
        r_filtered.violations.is_empty(),
        "expected no violations for exterior features, got {:?}",
        r_filtered.violations
    );
    assert!(r_filtered.excluded_outside_profile);
    assert!(
        r_filtered.excluded_outside_profile_count >= 5,
        "expected >= 5 excluded features, got {}",
        r_filtered.excluded_outside_profile_count
    );

    // Override: check_outside_profile == true -> exterior features are checked.
    deck.options.check_outside_profile = true;
    let r_all = run_ok(&board, &deck);
    assert!(!r_all.excluded_outside_profile);
    assert_eq!(r_all.excluded_outside_profile_count, 0);
    let has = |id: DrcRuleId| r_all.violations.iter().any(|v| v.rule_id == id);
    assert!(has(DrcRuleId::Drc001CopperClearance));
    assert!(has(DrcRuleId::Drc012MinHoleSize));
    assert!(has(DrcRuleId::Drc053MinMaskBridge));
    assert!(has(DrcRuleId::Drc054MinSilkWidth));
}

#[test]
fn outside_profile_scoping_retains_straddling_and_cutout_interior_features() {
    let mut board = Board::new("straddling_and_cutout");
    board.profile = Some(rect_profile(
        20_000_000,
        20_000_000,
        vec![rect_contour(8_000_000, 8_000_000, 12_000_000, 12_000_000)],
    ));

    let mut cu = make_copper_layer(0, 1, CopperSide::Top, "TopCu");
    // 1. Copper trace straddling the right board edge (x = 19.5..21.0 mm).
    push_region_rect(&mut cu, 19_500_000, 4_000_000, 21_000_000, 5_000_000);
    // 2. Copper pad completely inside the internal cutout ([9..11 mm] x [9..11 mm]).
    push_region_rect(&mut cu, 9_000_000, 9_000_000, 11_000_000, 11_000_000);
    board.layers.push(cu);

    // 3. Drill hit centered slightly outside (20.1 mm) with 0.4 mm diameter (r = 0.2 mm) straddling edge.
    let mut drill = make_drill_layer(
        1,
        "NPTH",
        false,
        LayerSpan::ThroughHole,
        DrillLayerKind::Drill,
    );
    push_drill_hit(
        &mut drill,
        PointNm::new(20_100_000, 15_000_000),
        400_000,
        false,
        LayerSpan::ThroughHole,
        false,
        MetaId::NONE,
    );
    board.layers.push(drill);

    let deck = DrcRuleDeck::default();
    assert!(!deck.options.check_outside_profile);
    let r = run_ok(&board, &deck);
    assert!(r.excluded_outside_profile);
    assert_eq!(r.excluded_outside_profile_count, 0);

    let has = |id: DrcRuleId| r.violations.iter().any(|v| v.rule_id == id);
    assert!(has(DrcRuleId::Drc002CopperToBoardEdge));
    assert!(has(DrcRuleId::Drc003CopperToCutout));
    assert!(has(DrcRuleId::Drc017DrillToBoardEdge));
}
