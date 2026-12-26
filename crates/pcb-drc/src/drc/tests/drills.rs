//! Clean-room unit tests for drill, annular ring, hole size, aspect ratio, and backdrill rules
//! (`DRC010`–`DRC018`).

use pcb_ir::{
    AperFunction, Board, BoardSpecs, CopperSide, DrillLayerKind, FeatureMeta, LayerSpan, MetaId,
    PointNm,
};

use crate::drc::DrcRuleId;
use crate::drc::tests::{
    empty_deck, make_copper_layer, make_drill_layer, push_drill_hit, push_rect_flash,
    push_region_rect, rect_contour, rect_profile, run_ok,
};
use crate::rules::DrcSeverity;

#[test]
fn drc010_pth_annular_ring_fail_pass_boundary_split_and_missing_pad() {
    let mut deck = empty_deck();
    deck.drills.min_pth_annular_ring.enabled = true;
    deck.drills.min_pth_annular_ring.value_nm = 125_000;
    deck.drills.min_pth_annular_ring.inner_value_nm = Some(100_000);
    deck.drills.min_via_annular_ring.enabled = true;

    let mut board = Board::new("drc010");
    let pth_meta = board.meta.insert(FeatureMeta {
        aper_function: Some(AperFunction::ComponentDrill),
        ..FeatureMeta::default()
    });

    let mut top = make_copper_layer(0, 1, CopperSide::Top, "L1");
    let mut inner = make_copper_layer(1, 2, CopperSide::Inner, "L2");
    let mut drill = make_drill_layer(
        2,
        "PTH",
        true,
        LayerSpan::ThroughHole,
        DrillLayerKind::Drill,
    );

    push_rect_flash(
        &mut top,
        1_249_998,
        1_249_998,
        PointNm::new(2_000_000, 2_000_000),
        MetaId::NONE,
    );
    push_rect_flash(
        &mut inner,
        1_249_998,
        1_249_998,
        PointNm::new(2_000_000, 2_000_000),
        MetaId::NONE,
    );
    push_drill_hit(
        &mut drill,
        PointNm::new(2_000_000, 2_000_000),
        1_000_000,
        true,
        LayerSpan::ThroughHole,
        false,
        pth_meta,
    );

    push_rect_flash(
        &mut top,
        1_250_000,
        1_250_000,
        PointNm::new(5_000_000, 2_000_000),
        MetaId::NONE,
    );
    push_drill_hit(
        &mut drill,
        PointNm::new(5_000_000, 2_000_000),
        1_000_000,
        true,
        LayerSpan::ThroughHole,
        false,
        pth_meta,
    );

    push_rect_flash(
        &mut top,
        1_400_000,
        1_400_000,
        PointNm::new(8_000_000, 2_000_000),
        MetaId::NONE,
    );
    push_drill_hit(
        &mut drill,
        PointNm::new(8_000_000, 2_000_000),
        1_000_000,
        true,
        LayerSpan::ThroughHole,
        false,
        pth_meta,
    );

    push_drill_hit(
        &mut drill,
        PointNm::new(11_000_000, 2_000_000),
        1_000_000,
        true,
        LayerSpan::ThroughHole,
        false,
        pth_meta,
    );

    board.layers.push(top);
    board.layers.push(inner);
    board.layers.push(drill);

    let r = run_ok(&board, &deck);
    assert_eq!(r.violations.len(), 2);
    assert!(
        r.violations
            .iter()
            .all(|v| v.rule_id == DrcRuleId::Drc010PthAnnularRing && v.layer_idx == Some(0))
    );
    assert!(r.violations.iter().any(|v| v.measured_nm == Some(124_999)));
    assert!(
        r.violations
            .iter()
            .any(|v| v.measured_nm == Some(0) && v.title.contains("Missing PTH pad"))
    );
}

#[test]
fn drc011_via_annular_ring_modes_and_fallback() {
    let mut board = Board::new("drc011");
    let via_meta = board.meta.insert(FeatureMeta {
        aper_function: Some(AperFunction::ViaDrill),
        ..FeatureMeta::default()
    });
    let mut top = make_copper_layer(0, 1, CopperSide::Top, "L1");
    let mut drill = make_drill_layer(
        1,
        "Via",
        true,
        LayerSpan::ThroughHole,
        DrillLayerKind::Drill,
    );

    push_rect_flash(
        &mut top,
        499_998,
        499_998,
        PointNm::new(2_000_000, 2_000_000),
        MetaId::NONE,
    );
    push_drill_hit(
        &mut drill,
        PointNm::new(2_000_000, 2_000_000),
        300_000,
        true,
        LayerSpan::ThroughHole,
        false,
        via_meta,
    );

    push_rect_flash(
        &mut top,
        500_000,
        500_000,
        PointNm::new(5_000_000, 2_000_000),
        MetaId::NONE,
    );
    push_drill_hit(
        &mut drill,
        PointNm::new(5_000_000, 2_000_000),
        300_000,
        true,
        LayerSpan::ThroughHole,
        false,
        MetaId::NONE,
    );

    push_rect_flash(
        &mut top,
        460_000,
        460_000,
        PointNm::new(8_000_000, 2_000_000),
        MetaId::NONE,
    );
    push_drill_hit(
        &mut drill,
        PointNm::new(8_000_000, 2_000_000),
        300_000,
        true,
        LayerSpan::ThroughHole,
        false,
        MetaId::NONE,
    );

    push_rect_flash(
        &mut top,
        600_000,
        600_000,
        PointNm::new(11_000_000, 2_000_000),
        MetaId::NONE,
    );
    push_drill_hit(
        &mut drill,
        PointNm::new(11_000_000, 2_000_000),
        300_000,
        true,
        LayerSpan::ThroughHole,
        false,
        MetaId::NONE,
    );

    board.layers.push(top);
    board.layers.push(drill);

    let mut deck = empty_deck();
    deck.drills.min_via_annular_ring.enabled = true;
    deck.drills.min_via_annular_ring.value_nm = 100_000;
    deck.options.via_max_drill_nm = 450_000;

    let r = run_ok(&board, &deck);
    assert_eq!(r.violations.len(), 2);
    assert!(
        r.violations
            .iter()
            .all(|v| v.rule_id == DrcRuleId::Drc011ViaAnnularRing)
    );
    assert_eq!(r.violations[0].measured_nm, Some(80_000));
    assert_eq!(r.violations[1].measured_nm, Some(99_999));

    deck.drills.min_via_annular_ring.enabled = false;
    deck.drills.min_pth_annular_ring.enabled = true;
    deck.drills.min_pth_annular_ring.value_nm = 125_000;
    let r_fb = run_ok(&board, &deck);
    assert_eq!(r_fb.violations.len(), 3);
    assert!(
        r_fb.violations
            .iter()
            .all(|v| v.rule_id == DrcRuleId::Drc010PthAnnularRing)
    );
}

#[test]
fn drc012_min_hole_size_fail_pass_and_boundary() {
    let mut board = Board::new("drc012");
    let mut drill = make_drill_layer(
        0,
        "Drill",
        true,
        LayerSpan::ThroughHole,
        DrillLayerKind::Drill,
    );
    push_drill_hit(
        &mut drill,
        PointNm::new(1_000_000, 0),
        199_999,
        true,
        LayerSpan::ThroughHole,
        false,
        MetaId::NONE,
    );
    push_drill_hit(
        &mut drill,
        PointNm::new(3_000_000, 0),
        200_000,
        true,
        LayerSpan::ThroughHole,
        false,
        MetaId::NONE,
    );
    push_drill_hit(
        &mut drill,
        PointNm::new(5_000_000, 0),
        300_000,
        true,
        LayerSpan::ThroughHole,
        false,
        MetaId::NONE,
    );
    board.layers.push(drill);

    let mut deck = empty_deck();
    deck.drills.min_hole_size.enabled = true;
    deck.drills.min_hole_size.value_nm = 200_000;

    let r = run_ok(&board, &deck);
    assert_eq!(r.violations.len(), 1);
    assert_eq!(r.violations[0].rule_id, DrcRuleId::Drc012MinHoleSize);
    assert_eq!(r.violations[0].measured_nm, Some(199_999));
}

#[test]
fn drc013_max_aspect_ratio_fail_pass_boundary_and_missing_thickness_info() {
    let mut deck = empty_deck();
    deck.drills.max_aspect_ratio.enabled = true;
    deck.drills.max_aspect_ratio.max_ratio = 8.0;

    let mut board = Board::new("drc013");
    let mut drill = make_drill_layer(
        0,
        "Drill",
        true,
        LayerSpan::ThroughHole,
        DrillLayerKind::Drill,
    );
    push_drill_hit(
        &mut drill,
        PointNm::new(1_000_000, 0),
        199_999,
        true,
        LayerSpan::ThroughHole,
        false,
        MetaId::NONE,
    );
    push_drill_hit(
        &mut drill,
        PointNm::new(3_000_000, 0),
        200_000,
        true,
        LayerSpan::ThroughHole,
        false,
        MetaId::NONE,
    );
    push_drill_hit(
        &mut drill,
        PointNm::new(5_000_000, 0),
        400_000,
        true,
        LayerSpan::ThroughHole,
        false,
        MetaId::NONE,
    );
    board.layers.push(drill);

    let r_skip = run_ok(&board, &deck);
    assert_eq!(r_skip.violations.len(), 1);
    assert_eq!(
        r_skip.violations[0].rule_id,
        DrcRuleId::Drc013MaxAspectRatio
    );
    assert_eq!(r_skip.violations[0].severity, DrcSeverity::Info);
    assert_eq!(r_skip.violations[0].measured_nm, None);

    board.specs = Some(BoardSpecs {
        total_thickness_nm: Some(1_600_000),
        ..BoardSpecs::default()
    });
    let r = run_ok(&board, &deck);
    assert_eq!(r.violations.len(), 1);
    assert_eq!(r.violations[0].rule_id, DrcRuleId::Drc013MaxAspectRatio);
    assert_eq!(
        r.violations[0].severity,
        deck.drills.max_aspect_ratio.severity
    );
    assert_eq!(r.violations[0].measured_nm, Some(1_600_000));
    assert_eq!(r.violations[0].required_nm, Some(1_599_992));
}

#[test]
fn drc014_pth_to_copper_fail_pass_boundary_split_and_backdrill_trim() {
    let mut deck = empty_deck();
    deck.drills.pth_to_copper.enabled = true;
    deck.drills.pth_to_copper.value_nm = 250_000;
    deck.drills.pth_to_copper.inner_value_nm = Some(200_000);

    let mut board = Board::new("drc014");
    let mut l1 = make_copper_layer(0, 1, CopperSide::Top, "L1");
    let mut l2 = make_copper_layer(1, 2, CopperSide::Inner, "L2");
    let mut l3 = make_copper_layer(2, 3, CopperSide::Bottom, "L3");
    let mut drill = make_drill_layer(
        3,
        "PTH",
        true,
        LayerSpan::ThroughHole,
        DrillLayerKind::Drill,
    );
    let mut bd = make_drill_layer(
        4,
        "BD_L3",
        false,
        LayerSpan::Backdrill { from: 3, to: 3 },
        DrillLayerKind::Drill,
    );

    push_drill_hit(
        &mut drill,
        PointNm::new(2_000_000, 2_000_000),
        1_000_000,
        true,
        LayerSpan::ThroughHole,
        false,
        MetaId::NONE,
    );
    push_region_rect(&mut l1, 2_749_999, 1_500_000, 3_500_000, 2_500_000);
    push_region_rect(&mut l2, 2_720_000, 1_500_000, 3_500_000, 2_500_000);
    push_region_rect(&mut l3, 2_600_000, 1_500_000, 3_500_000, 2_500_000);
    push_drill_hit(
        &mut bd,
        PointNm::new(2_000_000, 2_000_000),
        1_200_000,
        false,
        LayerSpan::Backdrill { from: 3, to: 3 },
        true,
        MetaId::NONE,
    );

    push_drill_hit(
        &mut drill,
        PointNm::new(2_000_000, 6_000_000),
        1_000_000,
        true,
        LayerSpan::ThroughHole,
        false,
        MetaId::NONE,
    );
    push_region_rect(&mut l1, 2_750_000, 5_500_000, 3_500_000, 6_500_000);

    push_drill_hit(
        &mut drill,
        PointNm::new(2_000_000, 10_000_000),
        1_000_000,
        true,
        LayerSpan::ThroughHole,
        false,
        MetaId::NONE,
    );
    push_region_rect(&mut l1, 2_900_000, 9_500_000, 3_500_000, 10_500_000);

    board.layers.push(l1);
    board.layers.push(l2);
    board.layers.push(l3);
    board.layers.push(drill);
    board.layers.push(bd);

    let r = run_ok(&board, &deck);
    assert_eq!(r.violations.len(), 1);
    assert_eq!(r.violations[0].rule_id, DrcRuleId::Drc014PthToCopper);
    assert_eq!(r.violations[0].layer_idx, Some(0));
    assert_eq!(r.violations[0].measured_nm, Some(249_999));
}

#[test]
fn drc015_npth_to_copper_fail_pass_and_boundary() {
    let mut deck = empty_deck();
    deck.drills.npth_to_copper.enabled = true;
    deck.drills.npth_to_copper.value_nm = 300_000;

    let mut board = Board::new("drc015");
    let mut l1 = make_copper_layer(0, 1, CopperSide::Top, "L1");
    let mut npth = make_drill_layer(
        1,
        "NPTH",
        false,
        LayerSpan::ThroughHole,
        DrillLayerKind::Drill,
    );

    push_drill_hit(
        &mut npth,
        PointNm::new(2_000_000, 2_000_000),
        1_000_000,
        false,
        LayerSpan::ThroughHole,
        false,
        MetaId::NONE,
    );
    push_region_rect(&mut l1, 2_799_999, 1_500_000, 3_500_000, 2_500_000);

    push_drill_hit(
        &mut npth,
        PointNm::new(2_000_000, 6_000_000),
        1_000_000,
        false,
        LayerSpan::ThroughHole,
        false,
        MetaId::NONE,
    );
    push_region_rect(&mut l1, 2_800_000, 5_500_000, 3_500_000, 6_500_000);

    push_drill_hit(
        &mut npth,
        PointNm::new(2_000_000, 10_000_000),
        1_000_000,
        false,
        LayerSpan::ThroughHole,
        false,
        MetaId::NONE,
    );
    push_region_rect(&mut l1, 3_000_000, 9_500_000, 3_500_000, 10_500_000);

    board.layers.push(l1);
    board.layers.push(npth);

    let r = run_ok(&board, &deck);
    assert_eq!(r.violations.len(), 1);
    assert_eq!(r.violations[0].rule_id, DrcRuleId::Drc015NpthToCopper);
    assert_eq!(r.violations[0].measured_nm, Some(299_999));
}

#[test]
fn drc016_drill_to_drill_fail_pass_boundary_spans_and_backdrill_host() {
    let mut deck = empty_deck();
    deck.drills.drill_to_drill.enabled = true;
    deck.drills.drill_to_drill.value_nm = 250_000;

    let mut board = Board::new("drc016");
    board
        .layers
        .push(make_copper_layer(0, 1, CopperSide::Top, "L1"));
    board
        .layers
        .push(make_copper_layer(1, 2, CopperSide::Inner, "L2"));
    board
        .layers
        .push(make_copper_layer(2, 3, CopperSide::Inner, "L3"));
    board
        .layers
        .push(make_copper_layer(3, 4, CopperSide::Bottom, "L4"));

    let mut drill = make_drill_layer(
        4,
        "Drill",
        true,
        LayerSpan::ThroughHole,
        DrillLayerKind::Drill,
    );

    push_drill_hit(
        &mut drill,
        PointNm::new(0, 0),
        1_000_000,
        true,
        LayerSpan::ThroughHole,
        false,
        MetaId::NONE,
    );
    push_drill_hit(
        &mut drill,
        PointNm::new(1_249_999, 0),
        1_000_000,
        true,
        LayerSpan::ThroughHole,
        false,
        MetaId::NONE,
    );

    push_drill_hit(
        &mut drill,
        PointNm::new(0, 5_000_000),
        1_000_000,
        true,
        LayerSpan::ThroughHole,
        false,
        MetaId::NONE,
    );
    push_drill_hit(
        &mut drill,
        PointNm::new(1_250_000, 5_000_000),
        1_000_000,
        true,
        LayerSpan::ThroughHole,
        false,
        MetaId::NONE,
    );

    push_drill_hit(
        &mut drill,
        PointNm::new(5_000_000, 0),
        500_000,
        true,
        LayerSpan::Blind { from: 1, to: 2 },
        false,
        MetaId::NONE,
    );
    push_drill_hit(
        &mut drill,
        PointNm::new(5_100_000, 0),
        500_000,
        true,
        LayerSpan::Blind { from: 3, to: 4 },
        false,
        MetaId::NONE,
    );

    push_drill_hit(
        &mut drill,
        PointNm::new(8_000_000, 0),
        500_000,
        true,
        LayerSpan::ThroughHole,
        false,
        MetaId::NONE,
    );
    let mut bd = make_drill_layer(
        5,
        "BD",
        false,
        LayerSpan::Backdrill { from: 4, to: 4 },
        DrillLayerKind::Drill,
    );
    push_drill_hit(
        &mut bd,
        PointNm::new(8_000_000, 0),
        800_000,
        false,
        LayerSpan::Backdrill { from: 4, to: 4 },
        true,
        MetaId::NONE,
    );

    board.layers.push(drill);
    board.layers.push(bd);

    let r = run_ok(&board, &deck);
    assert_eq!(r.violations.len(), 1);
    assert_eq!(r.violations[0].rule_id, DrcRuleId::Drc016DrillToDrill);
    assert_eq!(r.violations[0].measured_nm, Some(249_999));
}

#[test]
fn drc017_drill_to_board_edge_and_cutout_fail_pass_and_boundary() {
    let mut deck = empty_deck();
    deck.drills.drill_to_board_edge.enabled = true;
    deck.drills.drill_to_board_edge.value_nm = 300_000;

    let mut board = Board::new("drc017");
    board.profile = Some(rect_profile(
        20_000_000,
        20_000_000,
        vec![rect_contour(10_000_000, 10_000_000, 12_000_000, 12_000_000)],
    ));
    let mut drill = make_drill_layer(
        0,
        "Drill",
        true,
        LayerSpan::ThroughHole,
        DrillLayerKind::Drill,
    );

    push_drill_hit(
        &mut drill,
        PointNm::new(799_999, 2_000_000),
        1_000_000,
        true,
        LayerSpan::ThroughHole,
        false,
        MetaId::NONE,
    );
    push_drill_hit(
        &mut drill,
        PointNm::new(800_000, 5_000_000),
        1_000_000,
        true,
        LayerSpan::ThroughHole,
        false,
        MetaId::NONE,
    );
    push_drill_hit(
        &mut drill,
        PointNm::new(9_250_000, 11_000_000),
        1_000_000,
        true,
        LayerSpan::ThroughHole,
        false,
        MetaId::NONE,
    );
    push_drill_hit(
        &mut drill,
        PointNm::new(13_000_000, 11_000_000),
        1_000_000,
        true,
        LayerSpan::ThroughHole,
        false,
        MetaId::NONE,
    );

    board.layers.push(drill);

    let r = run_ok(&board, &deck);
    assert_eq!(r.violations.len(), 2);
    assert!(
        r.violations
            .iter()
            .all(|v| v.rule_id == DrcRuleId::Drc017DrillToBoardEdge)
    );
    assert_eq!(r.violations[0].measured_nm, Some(250_000));
    assert_eq!(r.violations[1].measured_nm, Some(299_999));
}

#[test]
fn drc018_backdrill_to_copper_fail_pass_and_boundary() {
    let mut deck = empty_deck();
    deck.drills.backdrill_to_copper.enabled = true;
    deck.drills.backdrill_to_copper.value_nm = 250_000;

    let mut board = Board::new("drc018");
    let mut l1 = make_copper_layer(0, 1, CopperSide::Top, "L1");
    let mut bd = make_drill_layer(
        1,
        "BD",
        false,
        LayerSpan::Backdrill { from: 1, to: 1 },
        DrillLayerKind::Drill,
    );

    push_drill_hit(
        &mut bd,
        PointNm::new(2_000_000, 2_000_000),
        1_000_000,
        false,
        LayerSpan::Backdrill { from: 1, to: 1 },
        true,
        MetaId::NONE,
    );
    push_region_rect(&mut l1, 2_749_999, 1_500_000, 3_500_000, 2_500_000);

    push_drill_hit(
        &mut bd,
        PointNm::new(2_000_000, 6_000_000),
        1_000_000,
        false,
        LayerSpan::Backdrill { from: 1, to: 1 },
        true,
        MetaId::NONE,
    );
    push_region_rect(&mut l1, 2_750_000, 5_500_000, 3_500_000, 6_500_000);

    push_drill_hit(
        &mut bd,
        PointNm::new(2_000_000, 10_000_000),
        1_000_000,
        false,
        LayerSpan::Backdrill { from: 1, to: 1 },
        true,
        MetaId::NONE,
    );
    push_region_rect(&mut l1, 3_000_000, 9_500_000, 3_500_000, 10_500_000);

    board.layers.push(l1);
    board.layers.push(bd);

    let r = run_ok(&board, &deck);
    assert_eq!(r.violations.len(), 1);
    assert_eq!(r.violations[0].rule_id, DrcRuleId::Drc018BackdrillToCopper);
    assert_eq!(r.violations[0].measured_nm, Some(249_999));
}
