//! Clean-room synthetic geometric DRC test suite covering all 20 Milestone 3a rules
//! (`DRC001`–`DRC041`) plus orchestrator invariants.
//!
//! Every board is constructed purely in Rust using exact integer nanometer coordinates
//! (`1 mm = 1_000_000 nm`, `1 µm = 1_000 nm`). Each test isolates its rule deck to the
//! rule(s) under test so assertions remain crisp and deterministic.

use std::sync::Mutex;
use std::sync::atomic::AtomicBool;

use pcb_ir::{
    AperFunction, ApertureDef, ApertureId, ApertureShape, ApertureTransform, Board, BoardProfile,
    BoardSpecs, CapStyle, Contour, ContourSegment, CopperSide, DrillLayerKind, FeatureMeta,
    FilePolarity, Layer, LayerId, LayerRole, LayerSpan, MetaId, PointNm, Polarity, Primitive,
    PrimitiveKind, Side,
};

use crate::drc::{
    DrcError, DrcProgress, DrcRuleId, DrcViolation, dist_nm_i64, run_drc, sort_violations,
};
use crate::netlist::{ExtractionConfig, extract_physical_netlist};
use crate::rules::{DrcCategory, DrcRuleDeck, DrcSeverity};

// ---------------------------------------------------------------------------
// Synthetic board & deck builders
// ---------------------------------------------------------------------------

fn empty_deck() -> DrcRuleDeck {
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
    deck.solder_mask.min_mask_expansion.enabled = false;
    deck.solder_mask.max_mask_expansion.enabled = false;
    deck.solder_mask.exposed_non_pad_copper.enabled = false;
    deck.silkscreen.to_pad.enabled = false;
    deck.silkscreen.to_drill.enabled = false;
    deck.silkscreen.to_board_edge.enabled = false;
    deck.board.min_slot_width.enabled = false;
    deck.board.copper_to_vscore.enabled = false;
    deck
}

fn rect_contour(x0: i64, y0: i64, x1: i64, y1: i64) -> Contour {
    let p0 = PointNm::new(x0, y0);
    let p1 = PointNm::new(x1, y0);
    let p2 = PointNm::new(x1, y1);
    let p3 = PointNm::new(x0, y1);
    Contour {
        segments: vec![
            ContourSegment::Line { start: p0, end: p1 },
            ContourSegment::Line { start: p1, end: p2 },
            ContourSegment::Line { start: p2, end: p3 },
            ContourSegment::Line { start: p3, end: p0 },
        ],
    }
}

fn rect_profile(w: i64, h: i64, cutouts: Vec<Contour>) -> BoardProfile {
    BoardProfile {
        outer: rect_contour(0, 0, w, h),
        cutouts,
        is_closed: true,
    }
}

fn make_copper_layer(id: u32, cu_index: u16, side: CopperSide, name: &str) -> Layer {
    Layer::new(
        LayerId(id),
        name.to_owned(),
        format!("{name}.gbr"),
        LayerRole::Copper {
            index: cu_index,
            side,
            kind: None,
        },
    )
}

fn push_region_rect(layer: &mut Layer, x0: i64, y0: i64, x1: i64, y1: i64) {
    let order = layer.primitives.len() as u32;
    layer.primitives.push(Primitive {
        polarity: Polarity::Dark,
        draw_order: order,
        meta_id: MetaId::NONE,
        kind: PrimitiveKind::Region {
            contours: vec![rect_contour(x0, y0, x1, y1)],
        },
    });
}

fn push_rect_flash(layer: &mut Layer, w: i64, h: i64, pos: PointNm, meta_id: MetaId) {
    let ap_id = layer.apertures.len() as u32;
    let order = layer.primitives.len() as u32;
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
        draw_order: order,
        meta_id,
        kind: PrimitiveKind::Flash {
            aperture_id: ApertureId(ap_id),
            position: pos,
            transform: ApertureTransform::IDENTITY,
        },
    });
}

fn push_circle_flash(layer: &mut Layer, diam_nm: i64, pos: PointNm, meta_id: MetaId) {
    let ap_id = layer.apertures.len() as u32;
    let order = layer.primitives.len() as u32;
    layer.apertures.push(ApertureDef {
        id: ApertureId(ap_id),
        d_code: 10 + ap_id as i32,
        shape: ApertureShape::Circle {
            diameter_nm: diam_nm,
            hole_diameter_nm: None,
        },
        meta_id,
    });
    layer.primitives.push(Primitive {
        polarity: Polarity::Dark,
        draw_order: order,
        meta_id,
        kind: PrimitiveKind::Flash {
            aperture_id: ApertureId(ap_id),
            position: pos,
            transform: ApertureTransform::IDENTITY,
        },
    });
}

fn push_trace(layer: &mut Layer, start: PointNm, end: PointNm, width_nm: i64) {
    let order = layer.primitives.len() as u32;
    layer.primitives.push(Primitive {
        polarity: Polarity::Dark,
        draw_order: order,
        meta_id: MetaId::NONE,
        kind: PrimitiveKind::TraceSegment {
            start,
            end,
            width_nm,
            cap_style: CapStyle::Round,
        },
    });
}

fn make_drill_layer(
    id: u32,
    name: &str,
    plated: bool,
    span: LayerSpan,
    kind: DrillLayerKind,
) -> Layer {
    Layer::new(
        LayerId(id),
        name.to_owned(),
        format!("{name}.xln"),
        LayerRole::Drill {
            plated,
            mixed_plating: false,
            span,
            kind,
        },
    )
}

fn push_drill_hit(
    layer: &mut Layer,
    center: PointNm,
    diam_nm: i64,
    plated: bool,
    span: LayerSpan,
    is_backdrill: bool,
    meta_id: MetaId,
) {
    let order = layer.primitives.len() as u32;
    let tool = order + 1;
    layer.primitives.push(Primitive {
        polarity: Polarity::Dark,
        draw_order: order,
        meta_id,
        kind: PrimitiveKind::DrillHit {
            center,
            finished_diameter_nm: diam_nm,
            plated,
            span,
            is_backdrill,
            tool_number: Some(tool),
        },
    });
}

fn push_drill_slot(
    layer: &mut Layer,
    start: PointNm,
    end: PointNm,
    width_nm: i64,
    plated: bool,
    span: LayerSpan,
) {
    let order = layer.primitives.len() as u32;
    layer.primitives.push(Primitive {
        polarity: Polarity::Dark,
        draw_order: order,
        meta_id: MetaId::NONE,
        kind: PrimitiveKind::DrillSlot {
            path: vec![ContourSegment::Line { start, end }],
            width_nm,
            plated,
            span,
            tool_number: Some(order + 1),
        },
    });
}

fn make_mask_layer(id: u32, side: Side, name: &str) -> Layer {
    let mut mask = Layer::new(
        LayerId(id),
        name.to_owned(),
        format!("{name}.gts"),
        LayerRole::SolderMask { side, index: 1 },
    );
    mask.file_polarity = FilePolarity::Negative;
    mask
}

fn make_silk_layer(id: u32, side: Side, name: &str) -> Layer {
    Layer::new(
        LayerId(id),
        name.to_owned(),
        format!("{name}.gto"),
        LayerRole::Silkscreen { side, index: 1 },
    )
}

fn run_ok(board: &Board, deck: &DrcRuleDeck) -> crate::drc::DrcReport {
    let cancel = AtomicBool::new(false);
    run_drc(board, None, deck, &cancel, |_| {}).expect("run_drc should succeed")
}

// ---------------------------------------------------------------------------
// DRC001: Copper-to-copper clearance
// ---------------------------------------------------------------------------

#[test]
fn drc001_copper_clearance_fail_pass_boundary_and_witness() {
    let mut deck = empty_deck();
    deck.copper.min_clearance.enabled = true;
    deck.copper.min_clearance.value_nm = 150_000;

    // Fail: 149_999 nm gap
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

    // Exact boundary: 150_000 nm gap -> PASS
    let mut eq_board = Board::new("drc001_eq");
    let mut cu_eq = make_copper_layer(0, 1, CopperSide::Top, "L1");
    push_region_rect(&mut cu_eq, 0, 0, 1_000_000, 1_000_000);
    push_region_rect(&mut cu_eq, 1_150_000, 0, 2_150_000, 1_000_000);
    eq_board.layers.push(cu_eq);
    assert!(run_ok(&eq_board, &deck).violations.is_empty());

    // Pass: 250_000 nm gap -> PASS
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
    // Both layers have a 120 um gap.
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
    deck.copper.min_clearance.value_nm = 150_000; // outer fails (120 < 150)
    deck.copper.min_clearance.inner_value_nm = Some(100_000); // inner passes (120 >= 100)

    let report = run_ok(&board, &deck);
    assert_eq!(report.violations.len(), 1);
    assert_eq!(report.violations[0].layer_idx, Some(0));
    assert_eq!(report.violations[0].required_nm, Some(150_000));
}

#[test]
fn drc001_copper_clearance_same_net_filtering() {
    let mut board = Board::new("drc001_samenet");
    // Two L1 islands separated by 100 um, electrically bridged via two vias and an L2 bar.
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

// ---------------------------------------------------------------------------
// DRC002: Copper to board edge
// ---------------------------------------------------------------------------

#[test]
fn drc002_copper_to_board_edge_fail_pass_boundary_and_split() {
    let mut deck = empty_deck();
    deck.copper.to_board_edge.enabled = true;
    deck.copper.to_board_edge.value_nm = 300_000;

    let mut board = Board::new("drc002");
    board.profile = Some(rect_profile(10_000_000, 10_000_000, Vec::new()));
    let mut top = make_copper_layer(0, 1, CopperSide::Top, "L1");
    // Fail: 299_999 nm from left edge
    push_region_rect(&mut top, 299_999, 1_000_000, 1_000_000, 2_000_000);
    // Exact boundary: 300_000 nm from left edge -> PASS
    push_region_rect(&mut top, 300_000, 4_000_000, 1_000_000, 5_000_000);
    // Pass: 500_000 nm from left edge -> PASS
    push_region_rect(&mut top, 500_000, 7_000_000, 1_000_000, 8_000_000);
    board.layers.push(top);

    let r = run_ok(&board, &deck);
    assert_eq!(r.violations.len(), 1);
    assert_eq!(r.violations[0].rule_id, DrcRuleId::Drc002CopperToBoardEdge);
    assert_eq!(r.violations[0].measured_nm, Some(299_999));

    // Inner split: inner requires 200 um so 299_999 nm passes on Inner, fails on Outer.
    let mut inner = make_copper_layer(1, 2, CopperSide::Inner, "L2");
    push_region_rect(&mut inner, 299_999, 1_000_000, 1_000_000, 2_000_000);
    board.layers.push(inner);
    deck.copper.to_board_edge.inner_value_nm = Some(200_000);
    let r2 = run_ok(&board, &deck);
    assert_eq!(r2.violations.len(), 1);
    assert_eq!(r2.violations[0].layer_idx, Some(0));
}

// ---------------------------------------------------------------------------
// DRC003: Copper to cutout
// ---------------------------------------------------------------------------

#[test]
fn drc003_copper_to_cutout_fail_pass_and_boundary() {
    let mut deck = empty_deck();
    deck.copper.to_cutout.enabled = true;
    deck.copper.to_cutout.value_nm = 300_000;

    let mut board = Board::new("drc003");
    // Cutout [5mm..8mm, 5mm..8mm]
    board.profile = Some(rect_profile(
        20_000_000,
        20_000_000,
        vec![rect_contour(5_000_000, 5_000_000, 8_000_000, 8_000_000)],
    ));
    let mut top = make_copper_layer(0, 1, CopperSide::Top, "L1");
    // Fail: 299_999 nm left of cutout (max x = 4_700_001)
    push_region_rect(&mut top, 3_500_000, 5_500_000, 4_700_001, 6_500_000);
    // Exact boundary: 300_000 nm right of cutout (min x = 8_300_000) -> PASS
    push_region_rect(&mut top, 8_300_000, 5_500_000, 9_500_000, 6_500_000);
    // Pass: 500_000 nm above cutout (min y = 8_500_000) -> PASS
    push_region_rect(&mut top, 5_500_000, 8_500_000, 7_500_000, 9_500_000);
    board.layers.push(top);

    let r = run_ok(&board, &deck);
    assert_eq!(r.violations.len(), 1);
    assert_eq!(r.violations[0].rule_id, DrcRuleId::Drc003CopperToCutout);
    assert_eq!(r.violations[0].measured_nm, Some(299_999));
}

// ---------------------------------------------------------------------------
// DRC010: PTH annular ring
// ---------------------------------------------------------------------------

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

    // Drill 0: d=1.0mm (r=500um), square pad 1.249998mm -> ring = 124_999nm -> FAIL on outer, PASS on inner (100um)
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

    // Drill 1: d=1.0mm, square pad 1.250mm -> exact 125_000nm ring -> PASS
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

    // Drill 2: d=1.0mm, square pad 1.400mm -> 200_000nm ring -> PASS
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

    // Drill 3: missing outer pad -> FAIL (measured_nm = 0)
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

// ---------------------------------------------------------------------------
// DRC011: Via annular ring (AperFunction::ViaDrill + heuristic + fallback)
// ---------------------------------------------------------------------------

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

    // Via 0 (tagged ViaDrill): d=0.3mm (r=150um), pad 0.499998mm -> ring = 99_999nm -> FAIL (100um)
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

    // Via 1 (heuristic via <= via_max_drill_nm=450um): d=0.3mm, pad 0.500mm -> exact 100_000nm -> PASS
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

    // Via 2 (heuristic): d=0.3mm, pad 0.460mm -> 80_000nm -> FAIL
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

    // Via 3 (pass): d=0.3mm, pad 0.600mm -> 150_000nm -> PASS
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

    // Disable min_via_annular_ring and enable min_pth_annular_ring (125um) -> vias fall back to DRC010.
    deck.drills.min_via_annular_ring.enabled = false;
    deck.drills.min_pth_annular_ring.enabled = true;
    deck.drills.min_pth_annular_ring.value_nm = 125_000;
    let r_fb = run_ok(&board, &deck);
    assert_eq!(r_fb.violations.len(), 3); // 80um, 99_999nm, and 100um all < 125um
    assert!(
        r_fb.violations
            .iter()
            .all(|v| v.rule_id == DrcRuleId::Drc010PthAnnularRing)
    );
}

// ---------------------------------------------------------------------------
// DRC012: Minimum hole size
// ---------------------------------------------------------------------------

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
        199_999, // FAIL
        true,
        LayerSpan::ThroughHole,
        false,
        MetaId::NONE,
    );
    push_drill_hit(
        &mut drill,
        PointNm::new(3_000_000, 0),
        200_000, // exact boundary -> PASS
        true,
        LayerSpan::ThroughHole,
        false,
        MetaId::NONE,
    );
    push_drill_hit(
        &mut drill,
        PointNm::new(5_000_000, 0),
        300_000, // PASS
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

// ---------------------------------------------------------------------------
// DRC013: Maximum drill aspect ratio
// ---------------------------------------------------------------------------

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
    // Thickness = 1.6mm -> min drill for 8:1 is 200_000 nm
    push_drill_hit(
        &mut drill,
        PointNm::new(1_000_000, 0),
        199_999, // ratio > 8.0 -> FAIL
        true,
        LayerSpan::ThroughHole,
        false,
        MetaId::NONE,
    );
    push_drill_hit(
        &mut drill,
        PointNm::new(3_000_000, 0),
        200_000, // ratio == 8.0 -> PASS
        true,
        LayerSpan::ThroughHole,
        false,
        MetaId::NONE,
    );
    push_drill_hit(
        &mut drill,
        PointNm::new(5_000_000, 0),
        400_000, // ratio == 4.0 -> PASS
        true,
        LayerSpan::ThroughHole,
        false,
        MetaId::NONE,
    );
    board.layers.push(drill);

    // Without total_thickness_nm -> Info skip note
    let r_skip = run_ok(&board, &deck);
    assert_eq!(r_skip.violations.len(), 1);
    assert_eq!(
        r_skip.violations[0].rule_id,
        DrcRuleId::Drc013MaxAspectRatio
    );
    assert_eq!(r_skip.violations[0].severity, DrcSeverity::Info);
    assert_eq!(r_skip.violations[0].measured_nm, None);

    // With 1.6mm total_thickness_nm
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

// ---------------------------------------------------------------------------
// DRC014: PTH to copper (with Outer/Inner split + backdrill span trimming)
// ---------------------------------------------------------------------------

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

    // PTH 0 at (2mm, 2mm), d=1.0mm (wall at x=2.5mm)
    push_drill_hit(
        &mut drill,
        PointNm::new(2_000_000, 2_000_000),
        1_000_000,
        true,
        LayerSpan::ThroughHole,
        false,
        MetaId::NONE,
    );
    // L1 foreign copper at x=2_749_999 (wall gap 249_999nm < 250um -> FAIL)
    push_region_rect(&mut l1, 2_749_999, 1_500_000, 3_500_000, 2_500_000);
    // L2 foreign copper at x=2_720_000 (wall gap 220_000nm >= 200um inner -> PASS)
    push_region_rect(&mut l2, 2_720_000, 1_500_000, 3_500_000, 2_500_000);
    // L3 foreign copper at x=2_600_000 (wall gap 100um, BUT backdrill trims L3 -> PASS!)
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

    // PTH 1 at (2mm, 6mm), d=1.0mm (wall at x=2.5mm) -> exact 250_000nm -> PASS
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

    // PTH 2 at (2mm, 10mm), d=1.0mm (wall at x=2.5mm) -> 400_000nm -> PASS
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

// ---------------------------------------------------------------------------
// DRC015: NPTH to copper
// ---------------------------------------------------------------------------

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

    // NPTH 0: (2mm, 2mm), d=1mm (wall x=2.5mm), copper x=2_799_999 -> 299_999nm -> FAIL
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

    // NPTH 1: (2mm, 6mm), d=1mm, copper x=2_800_000 -> exact 300_000nm -> PASS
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

    // NPTH 2: (2mm, 10mm), d=1mm, copper x=3_000_000 -> 500_000nm -> PASS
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

// ---------------------------------------------------------------------------
// DRC016: Drill to drill (blind/buried + backdrill host skip)
// ---------------------------------------------------------------------------

#[test]
fn drc016_drill_to_drill_fail_pass_boundary_spans_and_backdrill_host() {
    let mut deck = empty_deck();
    deck.drills.drill_to_drill.enabled = true;
    deck.drills.drill_to_drill.value_nm = 250_000;

    let mut board = Board::new("drc016");
    // 4-layer stackup so blind/buried spans are evaluated.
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

    // Pair A (FAIL): d=1.0mm each, centers 1_249_999 nm apart -> wall gap 249_999 nm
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

    // Pair B (exact boundary -> PASS): wall gap 250_000 nm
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

    // Pair C (non-overlapping blind spans L1..L2 and L3..L4, overlapping XY -> SKIP!)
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

    // Pair D (host PTH + coaxial backdrill -> SKIP!)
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

// ---------------------------------------------------------------------------
// DRC017: Drill to board edge & cutout
// ---------------------------------------------------------------------------

#[test]
fn drc017_drill_to_board_edge_and_cutout_fail_pass_and_boundary() {
    let mut deck = empty_deck();
    deck.drills.drill_to_board_edge.enabled = true;
    deck.drills.drill_to_board_edge.value_nm = 300_000;

    let mut board = Board::new("drc017");
    // Cutout [10mm..12mm, 10mm..12mm]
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

    // Outer edge FAIL: d=1.0mm (r=500um), center x=799_999 -> wall 299_999nm
    push_drill_hit(
        &mut drill,
        PointNm::new(799_999, 2_000_000),
        1_000_000,
        true,
        LayerSpan::ThroughHole,
        false,
        MetaId::NONE,
    );
    // Outer edge exact boundary PASS: center x=800_000 -> wall 300_000nm
    push_drill_hit(
        &mut drill,
        PointNm::new(800_000, 5_000_000),
        1_000_000,
        true,
        LayerSpan::ThroughHole,
        false,
        MetaId::NONE,
    );
    // Cutout FAIL: d=1.0mm (r=500um), center x=9_250_000 -> wall 250_000nm from x=10mm
    push_drill_hit(
        &mut drill,
        PointNm::new(9_250_000, 11_000_000),
        1_000_000,
        true,
        LayerSpan::ThroughHole,
        false,
        MetaId::NONE,
    );
    // Cutout PASS: center x=13_000_000 -> wall 500_000nm from x=12mm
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
    assert_eq!(r.violations[0].measured_nm, Some(250_000)); // worse shortfall first
    assert_eq!(r.violations[1].measured_nm, Some(299_999));
}

// ---------------------------------------------------------------------------
// DRC018: Backdrill to copper
// ---------------------------------------------------------------------------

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

    // Backdrill 0: (2mm, 2mm), d=1.0mm (r=500um, wall x=2.5mm), copper x=2_749_999 -> FAIL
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

    // Backdrill 1: (2mm, 6mm), d=1.0mm, copper x=2_750_000 -> exact 250_000nm -> PASS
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

    // Backdrill 2: (2mm, 10mm), d=1.0mm, copper x=3_000_000 -> 500_000nm -> PASS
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

// ---------------------------------------------------------------------------
// DRC020: Minimum mask expansion (SMDef auto-skip + tented via toggle)
// ---------------------------------------------------------------------------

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

    // Pad 0: 1.0mm sq, opening 1.099998mm -> 49_999nm -> FAIL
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

    // Pad 1: 1.0mm sq, opening 1.100000mm -> exact 50_000nm -> PASS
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

    // Pad 2: 1.0mm sq SmdPadSmDef, smaller mask 0.9mm -> auto-SKIP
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

    // Pad 3: via pad with no mask opening -> tented via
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

// ---------------------------------------------------------------------------
// DRC021: Maximum mask expansion
// ---------------------------------------------------------------------------

#[test]
fn drc021_max_mask_expansion_fail_pass_and_boundary() {
    let mut board = Board::new("drc021");
    let mut l1 = make_copper_layer(0, 1, CopperSide::Top, "L1");
    let mut mask = make_mask_layer(1, Side::Top, "TopMask");

    // Pad 0: 1.0mm sq, opening 1.400002mm -> 200_001nm -> FAIL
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

    // Pad 1: 1.0mm sq, opening 1.400000mm -> exact 200_000nm -> PASS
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

    // Pad 2: 1.0mm sq, opening 1.200000mm -> 100_000nm -> PASS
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

// ---------------------------------------------------------------------------
// DRC022: Exposed non-pad copper
// ---------------------------------------------------------------------------

#[test]
fn drc022_exposed_non_pad_copper_fail_and_same_net_pass() {
    let mut board = Board::new("drc022");
    let mut l1 = make_copper_layer(0, 1, CopperSide::Top, "L1");
    let mut mask = make_mask_layer(1, Side::Top, "TopMask");

    // Pad at (5mm, 5mm), 1mm sq + connected trace (same island -> PASS)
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
    // Foreign trace inside mask opening [4.1mm..5.9mm] -> FAIL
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

// ---------------------------------------------------------------------------
// DRC030: Silkscreen to pad (mask opening preferred, copper fallback)
// ---------------------------------------------------------------------------

#[test]
fn drc030_silk_to_pad_fail_pass_boundary_and_mask_vs_copper_fallback() {
    let mut deck = empty_deck();
    deck.silkscreen.to_pad.enabled = true;
    deck.silkscreen.to_pad.value_nm = 100_000;

    let mut board = Board::new("drc030");
    let mut l1 = make_copper_layer(0, 1, CopperSide::Top, "L1");
    // Pad at (2mm, 2mm), 1mm sq -> right edge x = 2.5mm
    push_rect_flash(
        &mut l1,
        1_000_000,
        1_000_000,
        PointNm::new(2_000_000, 2_000_000),
        MetaId::NONE,
    );
    let mut silk = make_silk_layer(1, Side::Top, "TopSilk");
    // Silk left edge at x = 2_599_999 (99_999nm from copper pad -> FAIL without mask)
    push_region_rect(&mut silk, 2_599_999, 1_800_000, 3_000_000, 2_200_000);
    // Silk left edge at x = 2_600_000 (exact 100_000nm from copper pad -> PASS without mask)
    push_region_rect(&mut silk, 2_600_000, 2_300_000, 3_000_000, 2_450_000);
    board.layers.push(l1);
    board.layers.push(silk);

    let r_nomask = run_ok(&board, &deck);
    assert_eq!(r_nomask.violations.len(), 1);
    assert_eq!(r_nomask.violations[0].rule_id, DrcRuleId::Drc030SilkToPad);
    assert_eq!(r_nomask.violations[0].measured_nm, Some(99_999));

    // Add 1.1mm mask opening (right edge x = 2.55mm) -> now both silk rects are < 100um from opening!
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

// ---------------------------------------------------------------------------
// DRC031: Silkscreen to drill
// ---------------------------------------------------------------------------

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
    // Drill at (5mm, 5mm), d=1.0mm (wall x=5.5mm)
    push_drill_hit(
        &mut drill,
        PointNm::new(5_000_000, 5_000_000),
        1_000_000,
        false,
        LayerSpan::ThroughHole,
        false,
        MetaId::NONE,
    );
    // Drill at (5mm, 10mm), d=1.0mm (wall x=5.5mm)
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
    // FAIL: left edge x=5_599_999 -> 99_999nm from drill 0
    push_region_rect(&mut silk, 5_599_999, 4_800_000, 6_000_000, 5_200_000);
    // Exact boundary PASS: left edge x=5_600_000 -> 100_000nm from drill 1
    push_region_rect(&mut silk, 5_600_000, 9_800_000, 6_000_000, 10_200_000);
    board.layers.push(drill);
    board.layers.push(silk);

    let r = run_ok(&board, &deck);
    assert_eq!(r.violations.len(), 1);
    assert_eq!(r.violations[0].rule_id, DrcRuleId::Drc031SilkToDrill);
    assert_eq!(r.violations[0].measured_nm, Some(99_999));
}

// ---------------------------------------------------------------------------
// DRC032: Silkscreen to board edge
// ---------------------------------------------------------------------------

#[test]
fn drc032_silk_to_board_edge_fail_pass_and_boundary() {
    let mut deck = empty_deck();
    deck.silkscreen.to_board_edge.enabled = true;
    deck.silkscreen.to_board_edge.value_nm = 150_000;

    let mut board = Board::new("drc032");
    board.profile = Some(rect_profile(10_000_000, 10_000_000, Vec::new()));
    let mut silk = make_silk_layer(0, Side::Top, "TopSilk");
    push_region_rect(&mut silk, 149_999, 1_000_000, 1_000_000, 2_000_000); // FAIL
    push_region_rect(&mut silk, 150_000, 4_000_000, 1_000_000, 5_000_000); // exact PASS
    push_region_rect(&mut silk, 300_000, 7_000_000, 1_000_000, 8_000_000); // PASS
    board.layers.push(silk);

    let r = run_ok(&board, &deck);
    assert_eq!(r.violations.len(), 1);
    assert_eq!(r.violations[0].rule_id, DrcRuleId::Drc032SilkToBoardEdge);
    assert_eq!(r.violations[0].measured_nm, Some(149_999));
}

// ---------------------------------------------------------------------------
// DRC040: Minimum slot width (DrillSlot + internal cutout)
// ---------------------------------------------------------------------------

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
            rect_contour(2_000_000, 10_000_000, 6_000_000, 10_799_999), // FAIL cutout
            rect_contour(2_000_000, 12_000_000, 6_000_000, 12_800_000), // exact PASS cutout
            rect_contour(2_000_000, 14_000_000, 6_000_000, 15_200_000), // PASS cutout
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
        799_999, // FAIL
        false,
        LayerSpan::ThroughHole,
    );
    push_drill_slot(
        &mut rout,
        PointNm::new(2_000_000, 4_000_000),
        PointNm::new(5_000_000, 4_000_000),
        800_000, // exact PASS
        false,
        LayerSpan::ThroughHole,
    );
    push_drill_slot(
        &mut rout,
        PointNm::new(2_000_000, 6_000_000),
        PointNm::new(5_000_000, 6_000_000),
        1_000_000, // PASS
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

// ---------------------------------------------------------------------------
// DRC041: Copper to V-Score
// ---------------------------------------------------------------------------

#[test]
fn drc041_copper_to_vscore_fail_pass_boundary_and_skip_without_layer() {
    let mut deck = empty_deck();
    deck.board.copper_to_vscore.enabled = true;
    deck.board.copper_to_vscore.value_nm = 400_000;

    let mut board = Board::new("drc041");
    let mut l1 = make_copper_layer(0, 1, CopperSide::Top, "L1");
    push_region_rect(&mut l1, 1_000_000, 9_000_000, 2_000_000, 9_600_001); // 399_999nm -> FAIL
    push_region_rect(&mut l1, 3_000_000, 9_000_000, 4_000_000, 9_600_000); // exact 400_000nm -> PASS
    push_region_rect(&mut l1, 5_000_000, 9_000_000, 6_000_000, 9_400_000); // 600_000nm -> PASS
    board.layers.push(l1);

    // Without V-Score layer -> skipped cleanly (checks_run == 0)
    let r_no_vs = run_ok(&board, &deck);
    assert_eq!(r_no_vs.checks_run, 0);
    assert!(r_no_vs.violations.is_empty());

    // Add V-Score line at y = 10mm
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

// ---------------------------------------------------------------------------
// Orchestrator invariants
// ---------------------------------------------------------------------------

#[test]
fn orchestrator_pre_cancelled_returns_cancelled() {
    let board = Board::new("cancel_test");
    let deck = DrcRuleDeck::default();
    let cancel = AtomicBool::new(true);
    let err = run_drc(&board, None, &deck, &cancel, |_| {}).unwrap_err();
    assert!(matches!(err, DrcError::Cancelled));
}

#[test]
fn orchestrator_cap_truncates_and_records_capped_rules() {
    let mut deck = empty_deck();
    deck.copper.min_clearance.enabled = true;
    deck.copper.min_clearance.value_nm = 200_000;
    deck.options.max_violations_per_rule = 2;

    let mut board = Board::new("cap_test");
    let mut l1 = make_copper_layer(0, 1, CopperSide::Top, "L1");
    for i in 0..5i64 {
        let x0 = i * 1_050_000;
        push_region_rect(&mut l1, x0, 0, x0 + 1_000_000, 1_000_000);
    }
    board.layers.push(l1);

    let r = run_ok(&board, &deck);
    assert_eq!(r.violations.len(), 2);
    assert_eq!(r.capped_rules, vec![DrcRuleId::Drc001CopperClearance]);
}

#[test]
fn orchestrator_sort_order_severity_rule_layer_shortfall() {
    let mk = |sev: DrcSeverity, rule: DrcRuleId, layer: Option<usize>, meas: i64, req: i64| {
        DrcViolation {
            rule_id: rule,
            category: DrcCategory::Copper,
            severity: sev,
            title: "t".to_owned(),
            detail: "d".to_owned(),
            measured_nm: Some(meas),
            required_nm: Some(req),
            layer_idx: layer,
            location_nm: PointNm::ZERO,
            witness_segment_nm: None,
            affected_features: Vec::new(),
        }
    };

    let mut vs = vec![
        mk(
            DrcSeverity::Info,
            DrcRuleId::Drc001CopperClearance,
            Some(0),
            50,
            100,
        ),
        mk(
            DrcSeverity::Warning,
            DrcRuleId::Drc001CopperClearance,
            Some(0),
            50,
            100,
        ),
        mk(
            DrcSeverity::Error,
            DrcRuleId::Drc002CopperToBoardEdge,
            Some(0),
            50,
            100,
        ),
        mk(
            DrcSeverity::Error,
            DrcRuleId::Drc001CopperClearance,
            Some(1),
            50,
            100,
        ),
        mk(
            DrcSeverity::Error,
            DrcRuleId::Drc001CopperClearance,
            Some(0),
            80,
            100,
        ), // shortfall 20
        mk(
            DrcSeverity::Error,
            DrcRuleId::Drc001CopperClearance,
            Some(0),
            20,
            100,
        ), // shortfall 80
    ];
    sort_violations(&mut vs);

    assert_eq!(vs[0].severity, DrcSeverity::Error);
    assert_eq!(vs[0].rule_id, DrcRuleId::Drc001CopperClearance);
    assert_eq!(vs[0].layer_idx, Some(0));
    assert_eq!(vs[0].measured_nm, Some(20)); // larger shortfall first
    assert_eq!(vs[1].measured_nm, Some(80));
    assert_eq!(vs[2].layer_idx, Some(1));
    assert_eq!(vs[3].rule_id, DrcRuleId::Drc002CopperToBoardEdge);
    assert_eq!(vs[4].severity, DrcSeverity::Warning);
    assert_eq!(vs[5].severity, DrcSeverity::Info);
}

#[test]
fn orchestrator_progress_is_monotonic_and_reaches_total() {
    let board = Board::new("progress_test");
    let mut deck = DrcRuleDeck::default();
    deck.solder_mask.max_mask_expansion.enabled = true;
    let cancel = AtomicBool::new(false);
    let events: Mutex<Vec<DrcProgress>> = Mutex::new(Vec::new());

    let _ = run_drc(&board, None, &deck, &cancel, |p| {
        events.lock().unwrap().push(p);
    })
    .expect("drc ok");

    let snaps = events.into_inner().unwrap();
    assert!(!snaps.is_empty());
    let total = snaps[0].total_checks;
    assert!(total > 0);
    for w in snaps.windows(2) {
        assert_eq!(w[1].total_checks, total);
        assert!(w[1].completed_checks >= w[0].completed_checks);
    }
    assert_eq!(snaps.last().unwrap().completed_checks, total);
}
