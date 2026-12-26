//! Unit tests for solder mask expansion and exposure checks (`DRC020`–`DRC022`).

use std::sync::atomic::AtomicBool;

use pcb_ir::{
    AperFunction, ApertureDef, ApertureId, ApertureShape, ApertureTransform, Board, CapStyle,
    CopperSide, DrillLayerKind, FeatureMeta, FilePolarity, Layer, LayerId, LayerRole, LayerSpan,
    MetaId, PointNm, Polarity, Primitive, PrimitiveKind, Side,
};

use crate::drc::{DrcRuleId, run_drc};
use crate::rules::DrcRuleDeck;

fn mask_only_deck() -> DrcRuleDeck {
    let mut deck = DrcRuleDeck::default();
    deck.copper.min_clearance.enabled = false;
    deck.copper.to_board_edge.enabled = false;
    deck.copper.to_cutout.enabled = false;
    deck.drills.min_pth_annular_ring.enabled = false;
    deck.drills.min_via_annular_ring.enabled = false;
    deck.drills.min_hole_size.enabled = false;
    deck.drills.max_aspect_ratio.enabled = false;
    deck.drills.pth_to_copper.enabled = false;
    deck.drills.npth_to_copper.enabled = false;
    deck.drills.drill_to_drill.enabled = false;
    deck.drills.drill_to_board_edge.enabled = false;
    deck.drills.backdrill_to_copper.enabled = false;
    deck.silkscreen.to_pad.enabled = false;
    deck.silkscreen.to_drill.enabled = false;
    deck.silkscreen.to_board_edge.enabled = false;
    deck.board.min_slot_width.enabled = false;
    deck.board.copper_to_vscore.enabled = false;
    deck.solder_mask.min_mask_expansion.enabled = false;
    deck.solder_mask.max_mask_expansion.enabled = false;
    deck.solder_mask.exposed_non_pad_copper.enabled = false;
    deck
}

fn push_rect_flash(layer: &mut Layer, ap_id: u32, w: i64, h: i64, pos: PointNm, meta_id: MetaId) {
    layer.apertures.push(ApertureDef {
        id: ApertureId(ap_id),
        d_code: 10 + ap_id as i32,
        shape: ApertureShape::Rectangle {
            width_nm: w,
            height_nm: h,
            hole_diameter_nm: None,
        },
        meta_id,
    });
    layer.primitives.push(Primitive {
        polarity: Polarity::Dark,
        draw_order: ap_id,
        meta_id,
        kind: PrimitiveKind::Flash {
            aperture_id: ApertureId(ap_id),
            position: pos,
            transform: ApertureTransform::IDENTITY,
        },
    });
}

#[test]
fn drc020_min_expansion_smdef_skip_and_tented_via_toggle() {
    let mut board = Board::new("mask_min");
    let sm_def_meta = board.meta.insert(FeatureMeta {
        aper_function: Some(AperFunction::SmdPadSmDef),
        ..FeatureMeta::default()
    });

    let mut cu = Layer::new(
        LayerId(0),
        "TopCopper".into(),
        "top.gtl".into(),
        LayerRole::Copper {
            index: 1,
            side: CopperSide::Top,
            kind: None,
        },
    );
    push_rect_flash(
        &mut cu,
        0,
        1_000_000,
        1_000_000,
        PointNm::new(1_000_000, 0),
        MetaId::NONE,
    );
    push_rect_flash(
        &mut cu,
        1,
        1_000_000,
        1_000_000,
        PointNm::new(4_000_000, 0),
        MetaId::NONE,
    );
    push_rect_flash(
        &mut cu,
        2,
        1_000_000,
        1_000_000,
        PointNm::new(7_000_000, 0),
        sm_def_meta,
    );
    push_rect_flash(
        &mut cu,
        3,
        600_000,
        600_000,
        PointNm::new(10_000_000, 0),
        MetaId::NONE,
    );
    board.layers.push(cu);

    let mut mask = Layer::new(
        LayerId(1),
        "TopMask".into(),
        "top.gts".into(),
        LayerRole::SolderMask {
            side: Side::Top,
            index: 1,
        },
    );
    mask.file_polarity = FilePolarity::Negative;
    push_rect_flash(
        &mut mask,
        0,
        1_100_000,
        1_100_000,
        PointNm::new(1_000_000, 0),
        MetaId::NONE,
    );
    push_rect_flash(
        &mut mask,
        1,
        1_099_998,
        1_099_998,
        PointNm::new(4_000_000, 0),
        MetaId::NONE,
    );
    push_rect_flash(
        &mut mask,
        2,
        900_000,
        900_000,
        PointNm::new(7_000_000, 0),
        MetaId::NONE,
    );
    board.layers.push(mask);

    let mut drill = Layer::new(
        LayerId(2),
        "ViaDrill".into(),
        "via.xln".into(),
        LayerRole::Drill {
            plated: true,
            mixed_plating: false,
            span: LayerSpan::ThroughHole,
            kind: DrillLayerKind::Drill,
        },
    );
    drill.primitives.push(Primitive {
        polarity: Polarity::Dark,
        draw_order: 0,
        meta_id: MetaId::NONE,
        kind: PrimitiveKind::DrillHit {
            center: PointNm::new(10_000_000, 0),
            finished_diameter_nm: 300_000,
            plated: true,
            span: LayerSpan::ThroughHole,
            is_backdrill: false,
            tool_number: Some(1),
        },
    });
    board.layers.push(drill);

    let mut deck = mask_only_deck();
    deck.solder_mask.min_mask_expansion.enabled = true;
    deck.solder_mask.min_mask_expansion.value_nm = 50_000;
    deck.solder_mask.ignore_tented_vias = true;

    let cancel = AtomicBool::new(false);
    let r = run_drc(&board, None, &deck, &cancel, |_| {}).expect("drc ok");
    assert_eq!(r.violations.len(), 1);
    assert_eq!(r.violations[0].rule_id, DrcRuleId::Drc020MinMaskExpansion);
    assert_eq!(r.violations[0].measured_nm, Some(49_999));

    deck.solder_mask.ignore_tented_vias = false;
    let r2 = run_drc(&board, None, &deck, &cancel, |_| {}).expect("drc ok");
    assert_eq!(r2.violations.len(), 2);
}

#[test]
fn drc021_max_expansion_exact_square_passes_and_oversized_fails() {
    let mut board = Board::new("mask_max");
    let mut cu = Layer::new(
        LayerId(0),
        "TopCopper".into(),
        "top.gtl".into(),
        LayerRole::Copper {
            index: 1,
            side: CopperSide::Top,
            kind: None,
        },
    );
    push_rect_flash(
        &mut cu,
        0,
        1_000_000,
        1_000_000,
        PointNm::new(2_000_000, 0),
        MetaId::NONE,
    );
    push_rect_flash(
        &mut cu,
        1,
        1_000_000,
        1_000_000,
        PointNm::new(6_000_000, 0),
        MetaId::NONE,
    );
    board.layers.push(cu);

    let mut mask = Layer::new(
        LayerId(1),
        "TopMask".into(),
        "top.gts".into(),
        LayerRole::SolderMask {
            side: Side::Top,
            index: 1,
        },
    );
    mask.file_polarity = FilePolarity::Negative;
    push_rect_flash(
        &mut mask,
        0,
        1_400_000,
        1_400_000,
        PointNm::new(2_000_000, 0),
        MetaId::NONE,
    );
    push_rect_flash(
        &mut mask,
        1,
        1_400_002,
        1_400_002,
        PointNm::new(6_000_000, 0),
        MetaId::NONE,
    );
    board.layers.push(mask);

    let mut deck = mask_only_deck();
    deck.solder_mask.max_mask_expansion.enabled = true;
    deck.solder_mask.max_mask_expansion.value_nm = 200_000;

    let cancel = AtomicBool::new(false);
    let r = run_drc(&board, None, &deck, &cancel, |_| {}).expect("drc ok");
    assert_eq!(r.violations.len(), 1);
    assert_eq!(r.violations[0].rule_id, DrcRuleId::Drc021MaxMaskExpansion);
    assert_eq!(r.violations[0].measured_nm, Some(200_001));
}

#[test]
fn drc022_exposed_non_pad_copper_flags_foreign_trace_ignores_connected_trace() {
    let mut board = Board::new("mask_exposed");
    let mut cu = Layer::new(
        LayerId(0),
        "TopCopper".into(),
        "top.gtl".into(),
        LayerRole::Copper {
            index: 1,
            side: CopperSide::Top,
            kind: None,
        },
    );
    push_rect_flash(
        &mut cu,
        0,
        1_000_000,
        1_000_000,
        PointNm::new(5_000_000, 5_000_000),
        MetaId::NONE,
    );
    cu.primitives.push(Primitive {
        polarity: Polarity::Dark,
        draw_order: 1,
        meta_id: MetaId::NONE,
        kind: PrimitiveKind::TraceSegment {
            start: PointNm::new(5_000_000, 5_000_000),
            end: PointNm::new(2_000_000, 5_000_000),
            width_nm: 200_000,
            cap_style: CapStyle::Round,
        },
    });
    cu.primitives.push(Primitive {
        polarity: Polarity::Dark,
        draw_order: 2,
        meta_id: MetaId::NONE,
        kind: PrimitiveKind::TraceSegment {
            start: PointNm::new(5_750_000, 3_000_000),
            end: PointNm::new(5_750_000, 7_000_000),
            width_nm: 150_000,
            cap_style: CapStyle::Round,
        },
    });
    board.layers.push(cu);

    let mut mask = Layer::new(
        LayerId(1),
        "TopMask".into(),
        "top.gts".into(),
        LayerRole::SolderMask {
            side: Side::Top,
            index: 1,
        },
    );
    mask.file_polarity = FilePolarity::Negative;
    push_rect_flash(
        &mut mask,
        0,
        1_800_000,
        1_800_000,
        PointNm::new(5_000_000, 5_000_000),
        MetaId::NONE,
    );
    board.layers.push(mask);

    let mut deck = mask_only_deck();
    deck.solder_mask.exposed_non_pad_copper.enabled = true;

    let cancel = AtomicBool::new(false);
    let r = run_drc(&board, None, &deck, &cancel, |_| {}).expect("drc ok");
    assert_eq!(r.violations.len(), 1);
    assert_eq!(
        r.violations[0].rule_id,
        DrcRuleId::Drc022ExposedNonPadCopper
    );
}

fn push_shaped_flash(
    layer: &mut Layer,
    ap_id: u32,
    shape: ApertureShape,
    pos: PointNm,
    transform: ApertureTransform,
    polarity: Polarity,
    draw_order: u32,
) {
    layer.apertures.push(ApertureDef {
        id: ApertureId(ap_id),
        d_code: 10 + ap_id as i32,
        shape,
        meta_id: MetaId::NONE,
    });
    layer.primitives.push(Primitive {
        polarity,
        draw_order,
        meta_id: MetaId::NONE,
        kind: PrimitiveKind::Flash {
            aperture_id: ApertureId(ap_id),
            position: pos,
            transform,
        },
    });
}

#[test]
fn drc020_curved_and_rotated_exact_nominal_expansion_pass_while_real_shortfall_fails() {
    let mut board = Board::new("mask_chord_tol");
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
    let mut mask = Layer::new(
        LayerId(1),
        "TopMask".into(),
        "top.gts".into(),
        LayerRole::SolderMask {
            side: Side::Top,
            index: 1,
        },
    );
    mask.file_polarity = FilePolarity::Negative;

    push_shaped_flash(
        &mut cu,
        0,
        ApertureShape::Circle {
            diameter_nm: 500_000,
            hole_diameter_nm: None,
        },
        PointNm::new(1_000_000, 0),
        ApertureTransform::IDENTITY,
        Polarity::Dark,
        0,
    );
    push_shaped_flash(
        &mut mask,
        0,
        ApertureShape::Circle {
            diameter_nm: 600_000,
            hole_diameter_nm: None,
        },
        PointNm::new(1_000_000, 0),
        ApertureTransform::IDENTITY,
        Polarity::Dark,
        0,
    );

    push_shaped_flash(
        &mut cu,
        1,
        ApertureShape::Obround {
            width_nm: 500_000,
            height_nm: 1_000_000,
            hole_diameter_nm: None,
        },
        PointNm::new(3_000_000, 0),
        ApertureTransform::IDENTITY,
        Polarity::Dark,
        1,
    );
    push_shaped_flash(
        &mut mask,
        1,
        ApertureShape::Obround {
            width_nm: 600_000,
            height_nm: 1_100_000,
            hole_diameter_nm: None,
        },
        PointNm::new(3_000_000, 0),
        ApertureTransform::IDENTITY,
        Polarity::Dark,
        1,
    );

    let rot45 = ApertureTransform {
        scale_ppm: 1_000_000,
        mirror: pcb_ir::MirrorMode::None,
        rotation_udeg: 45_000_000,
    };
    push_shaped_flash(
        &mut cu,
        2,
        ApertureShape::Rectangle {
            width_nm: 500_000,
            height_nm: 1_000_000,
            hole_diameter_nm: None,
        },
        PointNm::new(5_000_000, 0),
        rot45,
        Polarity::Dark,
        2,
    );
    push_shaped_flash(
        &mut mask,
        2,
        ApertureShape::Rectangle {
            width_nm: 600_000,
            height_nm: 1_100_000,
            hole_diameter_nm: None,
        },
        PointNm::new(5_000_000, 0),
        rot45,
        Polarity::Dark,
        2,
    );

    cu.primitives.push(Primitive {
        polarity: Polarity::Dark,
        draw_order: 3,
        meta_id: MetaId::NONE,
        kind: PrimitiveKind::Flash {
            aperture_id: ApertureId(0),
            position: PointNm::new(7_000_000, 0),
            transform: ApertureTransform::IDENTITY,
        },
    });
    push_shaped_flash(
        &mut mask,
        3,
        ApertureShape::Circle {
            diameter_nm: 590_000,
            hole_diameter_nm: None,
        },
        PointNm::new(7_000_000, 0),
        ApertureTransform::IDENTITY,
        Polarity::Dark,
        3,
    );

    board.layers.push(cu);
    board.layers.push(mask);

    let mut deck = mask_only_deck();
    deck.solder_mask.min_mask_expansion.enabled = true;
    deck.solder_mask.min_mask_expansion.value_nm = 50_000;

    let cancel = AtomicBool::new(false);
    let r = run_drc(&board, None, &deck, &cancel, |_| {}).expect("drc ok");
    assert_eq!(r.violations.len(), 1);
    assert_eq!(r.violations[0].rule_id, DrcRuleId::Drc020MinMaskExpansion);
    assert!(r.violations[0].measured_nm.unwrap() <= 45_000);
}

#[test]
fn drc020_lpc_clear_erased_and_trimmed_pads_and_submicron_dummy_ignored() {
    let mut board = Board::new("mask_lpc_clear");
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
    let mut mask = Layer::new(
        LayerId(1),
        "TopMask".into(),
        "top.gts".into(),
        LayerRole::SolderMask {
            side: Side::Top,
            index: 1,
        },
    );
    mask.file_polarity = FilePolarity::Negative;

    push_rect_flash(
        &mut cu,
        0,
        500_000,
        500_000,
        PointNm::new(1_000_000, 0),
        MetaId::NONE,
    );
    push_shaped_flash(
        &mut cu,
        1,
        ApertureShape::Rectangle {
            width_nm: 600_000,
            height_nm: 600_000,
            hole_diameter_nm: None,
        },
        PointNm::new(1_000_000, 0),
        ApertureTransform::IDENTITY,
        Polarity::Clear,
        1,
    );

    push_rect_flash(
        &mut cu,
        2,
        1_000_000,
        500_000,
        PointNm::new(4_000_000, 0),
        MetaId::NONE,
    );
    push_shaped_flash(
        &mut cu,
        3,
        ApertureShape::Rectangle {
            width_nm: 600_000,
            height_nm: 600_000,
            hole_diameter_nm: None,
        },
        PointNm::new(4_300_000, 0),
        ApertureTransform::IDENTITY,
        Polarity::Clear,
        3,
    );
    push_rect_flash(
        &mut mask,
        0,
        600_000,
        600_000,
        PointNm::new(3_750_000, 0),
        MetaId::NONE,
    );

    push_shaped_flash(
        &mut cu,
        4,
        ApertureShape::Circle {
            diameter_nm: 100,
            hole_diameter_nm: None,
        },
        PointNm::new(7_000_000, 0),
        ApertureTransform::IDENTITY,
        Polarity::Dark,
        4,
    );

    board.layers.push(cu);
    board.layers.push(mask);

    let mut deck = mask_only_deck();
    deck.solder_mask.min_mask_expansion.enabled = true;
    deck.solder_mask.min_mask_expansion.value_nm = 50_000;

    let cancel = AtomicBool::new(false);
    let r = run_drc(&board, None, &deck, &cancel, |_| {}).expect("drc ok");
    assert!(
        r.violations.is_empty(),
        "expected 0 violations, got {:?}",
        r.violations
    );
}
