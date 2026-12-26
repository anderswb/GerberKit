//! Clean-room unit tests for solder mask (`DRC020`–`DRC022`) and silkscreen (`DRC030`–`DRC032`) rules.

use pcb_ir::{
    AperFunction, Board, CopperSide, DrillLayerKind, FeatureMeta, LayerSpan, MetaId, PointNm, Side,
};

use crate::drc::DrcRuleId;
use crate::drc::tests::{
    empty_deck, make_copper_layer, make_drill_layer, make_mask_layer, make_silk_layer,
    push_drill_hit, push_rect_flash, push_region_rect, push_trace, rect_profile, run_ok,
};

#[test]
fn drc020_min_mask_expansion_fail_pass_boundary_smdef_and_tented_via() {
    let mut board = Board::new("drc020");
    let sm_def = board.meta.insert(FeatureMeta {
        aper_function: Some(AperFunction::SmdPadSmDef),
        ..FeatureMeta::default()
    });
    let mut l1 = make_copper_layer(0, 1, CopperSide::Top, "L1");
    let mut mask = make_mask_layer(1, Side::Top, "TopMask");
    let mut drill = make_drill_layer(
        2,
        "Via",
        true,
        LayerSpan::ThroughHole,
        DrillLayerKind::Drill,
    );

    push_rect_flash(
        &mut l1,
        1_000_000,
        1_000_000,
        PointNm::new(1_000_000, 0),
        MetaId::NONE,
    );
    push_rect_flash(
        &mut mask,
        1_099_998,
        1_099_998,
        PointNm::new(1_000_000, 0),
        MetaId::NONE,
    );

    push_rect_flash(
        &mut l1,
        1_000_000,
        1_000_000,
        PointNm::new(4_000_000, 0),
        MetaId::NONE,
    );
    push_rect_flash(
        &mut mask,
        1_100_000,
        1_100_000,
        PointNm::new(4_000_000, 0),
        MetaId::NONE,
    );

    push_rect_flash(
        &mut l1,
        1_000_000,
        1_000_000,
        PointNm::new(7_000_000, 0),
        sm_def,
    );
    push_rect_flash(
        &mut mask,
        900_000,
        900_000,
        PointNm::new(7_000_000, 0),
        MetaId::NONE,
    );

    push_rect_flash(
        &mut l1,
        600_000,
        600_000,
        PointNm::new(10_000_000, 0),
        MetaId::NONE,
    );
    push_drill_hit(
        &mut drill,
        PointNm::new(10_000_000, 0),
        300_000,
        true,
        LayerSpan::ThroughHole,
        false,
        MetaId::NONE,
    );

    board.layers.push(l1);
    board.layers.push(mask);
    board.layers.push(drill);

    let mut deck = empty_deck();
    deck.solder_mask.min_mask_expansion.enabled = true;
    deck.solder_mask.min_mask_expansion.value_nm = 50_000;
    deck.solder_mask.ignore_tented_vias = true;

    let r = run_ok(&board, &deck);
    assert_eq!(r.violations.len(), 1);
    assert_eq!(r.violations[0].rule_id, DrcRuleId::Drc020MinMaskExpansion);
    assert_eq!(r.violations[0].measured_nm, Some(49_999));

    deck.solder_mask.ignore_tented_vias = false;
    let r2 = run_ok(&board, &deck);
    assert_eq!(r2.violations.len(), 2);
}

#[test]
fn drc021_max_mask_expansion_fail_pass_and_boundary() {
    let mut board = Board::new("drc021");
    let mut l1 = make_copper_layer(0, 1, CopperSide::Top, "L1");
    let mut mask = make_mask_layer(1, Side::Top, "TopMask");

    push_rect_flash(
        &mut l1,
        1_000_000,
        1_000_000,
        PointNm::new(2_000_000, 0),
        MetaId::NONE,
    );
    push_rect_flash(
        &mut mask,
        1_400_002,
        1_400_002,
        PointNm::new(2_000_000, 0),
        MetaId::NONE,
    );

    push_rect_flash(
        &mut l1,
        1_000_000,
        1_000_000,
        PointNm::new(6_000_000, 0),
        MetaId::NONE,
    );
    push_rect_flash(
        &mut mask,
        1_400_000,
        1_400_000,
        PointNm::new(6_000_000, 0),
        MetaId::NONE,
    );

    push_rect_flash(
        &mut l1,
        1_000_000,
        1_000_000,
        PointNm::new(10_000_000, 0),
        MetaId::NONE,
    );
    push_rect_flash(
        &mut mask,
        1_200_000,
        1_200_000,
        PointNm::new(10_000_000, 0),
        MetaId::NONE,
    );

    board.layers.push(l1);
    board.layers.push(mask);

    let mut deck = empty_deck();
    deck.solder_mask.max_mask_expansion.enabled = true;
    deck.solder_mask.max_mask_expansion.value_nm = 200_000;

    let r = run_ok(&board, &deck);
    assert_eq!(r.violations.len(), 1);
    assert_eq!(r.violations[0].rule_id, DrcRuleId::Drc021MaxMaskExpansion);
    assert_eq!(r.violations[0].measured_nm, Some(200_001));
}

#[test]
fn drc022_exposed_non_pad_copper_fail_and_same_net_pass() {
    let mut board = Board::new("drc022");
    let mut l1 = make_copper_layer(0, 1, CopperSide::Top, "L1");
    let mut mask = make_mask_layer(1, Side::Top, "TopMask");

    push_rect_flash(
        &mut l1,
        1_000_000,
        1_000_000,
        PointNm::new(5_000_000, 5_000_000),
        MetaId::NONE,
    );
    push_trace(
        &mut l1,
        PointNm::new(5_000_000, 5_000_000),
        PointNm::new(2_000_000, 5_000_000),
        200_000,
    );
    push_trace(
        &mut l1,
        PointNm::new(5_750_000, 3_000_000),
        PointNm::new(5_750_000, 7_000_000),
        150_000,
    );
    push_rect_flash(
        &mut mask,
        1_800_000,
        1_800_000,
        PointNm::new(5_000_000, 5_000_000),
        MetaId::NONE,
    );

    board.layers.push(l1);
    board.layers.push(mask);

    let mut deck = empty_deck();
    deck.solder_mask.exposed_non_pad_copper.enabled = true;

    let r = run_ok(&board, &deck);
    assert_eq!(r.violations.len(), 1);
    assert_eq!(
        r.violations[0].rule_id,
        DrcRuleId::Drc022ExposedNonPadCopper
    );
}

#[test]
fn drc030_silk_to_pad_fail_pass_boundary_and_mask_vs_copper_fallback() {
    let mut deck = empty_deck();
    deck.silkscreen.to_pad.enabled = true;
    deck.silkscreen.to_pad.value_nm = 100_000;

    let mut board = Board::new("drc030");
    let mut l1 = make_copper_layer(0, 1, CopperSide::Top, "L1");
    push_rect_flash(
        &mut l1,
        1_000_000,
        1_000_000,
        PointNm::new(2_000_000, 2_000_000),
        MetaId::NONE,
    );
    let mut silk = make_silk_layer(1, Side::Top, "TopSilk");
    push_region_rect(&mut silk, 2_599_999, 1_800_000, 3_000_000, 2_200_000);
    push_region_rect(&mut silk, 2_600_000, 2_300_000, 3_000_000, 2_450_000);
    board.layers.push(l1);
    board.layers.push(silk);

    let r_nomask = run_ok(&board, &deck);
    assert_eq!(r_nomask.violations.len(), 1);
    assert_eq!(r_nomask.violations[0].rule_id, DrcRuleId::Drc030SilkToPad);
    assert_eq!(r_nomask.violations[0].measured_nm, Some(99_999));

    let mut mask = make_mask_layer(2, Side::Top, "TopMask");
    push_rect_flash(
        &mut mask,
        1_100_000,
        1_100_000,
        PointNm::new(2_000_000, 2_000_000),
        MetaId::NONE,
    );
    board.layers.push(mask);

    let r_mask = run_ok(&board, &deck);
    assert_eq!(r_mask.violations.len(), 2);
}

#[test]
fn drc031_silk_to_drill_fail_pass_and_boundary() {
    let mut deck = empty_deck();
    deck.silkscreen.to_drill.enabled = true;
    deck.silkscreen.to_drill.value_nm = 100_000;

    let mut board = Board::new("drc031");
    let mut drill = make_drill_layer(
        0,
        "NPTH",
        false,
        LayerSpan::ThroughHole,
        DrillLayerKind::Drill,
    );
    push_drill_hit(
        &mut drill,
        PointNm::new(5_000_000, 5_000_000),
        1_000_000,
        false,
        LayerSpan::ThroughHole,
        false,
        MetaId::NONE,
    );
    push_drill_hit(
        &mut drill,
        PointNm::new(5_000_000, 10_000_000),
        1_000_000,
        false,
        LayerSpan::ThroughHole,
        false,
        MetaId::NONE,
    );

    let mut silk = make_silk_layer(1, Side::Top, "TopSilk");
    push_region_rect(&mut silk, 5_599_999, 4_800_000, 6_000_000, 5_200_000);
    push_region_rect(&mut silk, 5_600_000, 9_800_000, 6_000_000, 10_200_000);
    board.layers.push(drill);
    board.layers.push(silk);

    let r = run_ok(&board, &deck);
    assert_eq!(r.violations.len(), 1);
    assert_eq!(r.violations[0].rule_id, DrcRuleId::Drc031SilkToDrill);
    assert_eq!(r.violations[0].measured_nm, Some(99_999));
}

#[test]
fn drc032_silk_to_board_edge_fail_pass_and_boundary() {
    let mut deck = empty_deck();
    deck.silkscreen.to_board_edge.enabled = true;
    deck.silkscreen.to_board_edge.value_nm = 150_000;

    let mut board = Board::new("drc032");
    board.profile = Some(rect_profile(10_000_000, 10_000_000, Vec::new()));
    let mut silk = make_silk_layer(0, Side::Top, "TopSilk");
    push_region_rect(&mut silk, 149_999, 1_000_000, 1_000_000, 2_000_000);
    push_region_rect(&mut silk, 150_000, 4_000_000, 1_000_000, 5_000_000);
    push_region_rect(&mut silk, 300_000, 7_000_000, 1_000_000, 8_000_000);
    board.layers.push(silk);

    let r = run_ok(&board, &deck);
    assert_eq!(r.violations.len(), 1);
    assert_eq!(r.violations[0].rule_id, DrcRuleId::Drc032SilkToBoardEdge);
    assert_eq!(r.violations[0].measured_nm, Some(149_999));
}
