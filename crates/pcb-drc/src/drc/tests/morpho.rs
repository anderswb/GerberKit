//! Clean-room synthetic geometric DRC tests for Milestone 3b morphological & offsetting rules
//! (`DRC050`–`DRC054`):
//! - `DRC050`: `min_trace_width` (outer/inner split, explicit traces, clear-cutout necks,
//!   non-false-positives on corners/pads/text/cosmetic 0-width)
//! - `DRC051`: `min_copper_sliver` (clear-cutout webs, islands, boundary, non-false-positives on
//!   90°/45°/circular pads)
//! - `DRC052`: `acid_trap_angle_deg` (acute trace junctions & notches, 90°/135° pass,
//!   circular pad/arc/antipad non-false-positives)
//! - `DRC053`: `min_mask_bridge` (exact dam width, boundary, merged/ganged non-false-positive,
//!   clear-cutout split)
//! - `DRC054`: `min_silk_line_width` (strokes, arcs, regions, clear-cutout notches, cosmetic
//!   0-width skip)

use std::sync::Mutex;
use std::sync::atomic::AtomicBool;

use pcb_ir::{
    ApertureDef, ApertureId, ApertureShape, ApertureTransform, Board, CapStyle, Contour,
    ContourSegment, CopperSide, FeatureKind, FeatureMeta, Layer, MetaId, PointNm, Polarity,
    Primitive, PrimitiveKind, Side,
};

use crate::drc::tests::{
    empty_deck, make_copper_layer, make_mask_layer, make_silk_layer, push_circle_flash,
    push_rect_flash, push_region_rect, push_trace, rect_contour, run_ok,
};
use crate::drc::{
    DrcProgress, DrcRuleId, DrcViolation, dist_nm_i64, run_drc, violation_fingerprint,
};
use crate::rules::{CopperDistanceRule, DistanceRule, DrcCategory, DrcRuleDeck, DrcSeverity};

fn push_clear_rect(layer: &mut Layer, x0: i64, y0: i64, x1: i64, y1: i64) {
    let order = layer.primitives.len() as u32;
    layer.primitives.push(Primitive {
        polarity: Polarity::Clear,
        draw_order: order,
        meta_id: MetaId::NONE,
        kind: PrimitiveKind::Region {
            contours: vec![rect_contour(x0, y0, x1, y1)],
        },
    });
}

fn push_trace_with_meta(
    layer: &mut Layer,
    start: PointNm,
    end: PointNm,
    width_nm: i64,
    cap_style: CapStyle,
    meta_id: MetaId,
) {
    let order = layer.primitives.len() as u32;
    layer.primitives.push(Primitive {
        polarity: Polarity::Dark,
        draw_order: order,
        meta_id,
        kind: PrimitiveKind::TraceSegment {
            start,
            end,
            width_nm,
            cap_style,
        },
    });
}

fn push_trace_arc(
    layer: &mut Layer,
    start: PointNm,
    end: PointNm,
    center: PointNm,
    clockwise: bool,
    full_circle: bool,
    width_nm: i64,
) {
    let order = layer.primitives.len() as u32;
    layer.primitives.push(Primitive {
        polarity: Polarity::Dark,
        draw_order: order,
        meta_id: MetaId::NONE,
        kind: PrimitiveKind::TraceArc {
            start,
            end,
            center,
            clockwise,
            full_circle,
            width_nm,
        },
    });
}

fn poly_contour(pts: &[PointNm]) -> Contour {
    let n = pts.len();
    let mut segments = Vec::with_capacity(n);
    for i in 0..n {
        segments.push(ContourSegment::Line {
            start: pts[i],
            end: pts[(i + 1) % n],
        });
    }
    Contour { segments }
}

// ---------------------------------------------------------------------------
// DRC050: Minimum copper trace / conductor width
// ---------------------------------------------------------------------------

#[test]
fn drc050_min_trace_width_pass_fail_boundary_and_outer_inner_split() {
    let mut board = Board::new("drc050_split");
    let mut top = make_copper_layer(0, 1, CopperSide::Top, "TopCu");
    let mut inner = make_copper_layer(1, 2, CopperSide::Inner, "InnerCu");

    // Outer threshold = 150um: 149_999 nm fails, 150_000 nm passes, 120_000 nm arc fails.
    push_trace(
        &mut top,
        PointNm::new(0, 0),
        PointNm::new(2_000_000, 0),
        149_999,
    );
    push_trace(
        &mut top,
        PointNm::new(0, 1_000_000),
        PointNm::new(2_000_000, 1_000_000),
        150_000,
    );
    push_trace_arc(
        &mut top,
        PointNm::new(5_000_000, 0),
        PointNm::new(4_000_000, 1_000_000),
        PointNm::new(4_000_000, 0),
        false,
        false,
        120_000,
    );

    // Inner threshold = 100um: 120_000 nm passes, 100_000 nm passes, 99_999 nm fails.
    push_trace(
        &mut inner,
        PointNm::new(0, 0),
        PointNm::new(2_000_000, 0),
        120_000,
    );
    push_trace(
        &mut inner,
        PointNm::new(0, 1_000_000),
        PointNm::new(2_000_000, 1_000_000),
        100_000,
    );
    push_trace(
        &mut inner,
        PointNm::new(0, 2_000_000),
        PointNm::new(2_000_000, 2_000_000),
        99_999,
    );

    board.layers.push(top);
    board.layers.push(inner);

    let mut deck = empty_deck();
    deck.copper.min_trace_width = Some(CopperDistanceRule {
        enabled: true,
        severity: DrcSeverity::Error,
        value_nm: 150_000,
        inner_value_nm: Some(100_000),
    });

    let report = run_ok(&board, &deck);
    assert_eq!(report.violations.len(), 3, "{:?}", report.violations);
    assert!(
        report
            .violations
            .iter()
            .all(|v| v.rule_id == DrcRuleId::Drc050MinTraceWidth)
    );

    let top_viols: Vec<&DrcViolation> = report
        .violations
        .iter()
        .filter(|v| v.layer_idx == Some(0))
        .collect();
    assert_eq!(top_viols.len(), 2);
    // Worst shortfall first: 120um (shortfall 30um), then 149.999um (shortfall 1nm).
    assert_eq!(top_viols[0].measured_nm, Some(120_000));
    assert_eq!(top_viols[0].required_nm, Some(150_000));
    assert_eq!(top_viols[0].layer_name.as_deref(), Some("TopCu"));
    assert!(!top_viols[0].fingerprint.is_empty());
    assert!(top_viols[0].witness_segment_nm.is_some());
    assert_eq!(top_viols[1].measured_nm, Some(149_999));

    let inner_viols: Vec<&DrcViolation> = report
        .violations
        .iter()
        .filter(|v| v.layer_idx == Some(1))
        .collect();
    assert_eq!(inner_viols.len(), 1);
    assert_eq!(inner_viols[0].measured_nm, Some(99_999));
    assert_eq!(inner_viols[0].required_nm, Some(100_000));
    assert_eq!(inner_viols[0].layer_name.as_deref(), Some("InnerCu"));
}

#[test]
fn drc050_clear_cutout_neck_detected_and_non_false_positives_pass() {
    let mut board = Board::new("drc050_clear_and_clean");
    let text_meta = board.meta.insert(FeatureMeta {
        kind: Some(FeatureKind::Text),
        ..FeatureMeta::default()
    });
    let mut l1 = make_copper_layer(0, 1, CopperSide::Top, "TopCu");

    // 1. Wide 200um trace notched down to 60um by a Clear cutout -> MUST FAIL with 60_000 nm!
    push_region_rect(&mut l1, 0, 0, 3_000_000, 200_000);
    push_clear_rect(&mut l1, 1_000_000, 60_000, 2_000_000, 250_000);

    // 2. Narrow 70um trace completely erased by Clear cutout -> MUST NOT FLAG!
    push_trace(
        &mut l1,
        PointNm::new(0, 2_000_000),
        PointNm::new(2_000_000, 2_000_000),
        70_000,
    );
    push_clear_rect(&mut l1, -200_000, 1_800_000, 2_200_000, 2_200_000);

    // 3. Narrow 70um trace buried inside a wide 1mm pour -> MUST NOT FLAG!
    push_region_rect(&mut l1, 0, 4_000_000, 2_000_000, 5_000_000);
    push_trace(
        &mut l1,
        PointNm::new(200_000, 4_500_000),
        PointNm::new(1_800_000, 4_500_000),
        70_000,
    );

    // 4. Standard 90° rectangular pad, circular pad, L-bend trace, copper text, cosmetic 0-width -> MUST NOT FLAG!
    push_rect_flash(
        &mut l1,
        800_000,
        800_000,
        PointNm::new(5_000_000, 5_000_000),
        MetaId::NONE,
    );
    push_circle_flash(
        &mut l1,
        600_000,
        PointNm::new(7_000_000, 5_000_000),
        MetaId::NONE,
    );
    push_trace(
        &mut l1,
        PointNm::new(5_000_000, 0),
        PointNm::new(7_000_000, 0),
        200_000,
    );
    push_trace(
        &mut l1,
        PointNm::new(7_000_000, 0),
        PointNm::new(7_000_000, 2_000_000),
        200_000,
    );
    push_trace_with_meta(
        &mut l1,
        PointNm::new(5_000_000, 8_000_000),
        PointNm::new(6_000_000, 8_000_000),
        60_000,
        CapStyle::Round,
        text_meta,
    );
    push_trace(
        &mut l1,
        PointNm::new(5_000_000, 9_000_000),
        PointNm::new(6_000_000, 9_000_000),
        0,
    );

    board.layers.push(l1);

    let mut deck = empty_deck();
    deck.copper.min_trace_width = Some(CopperDistanceRule {
        enabled: true,
        severity: DrcSeverity::Error,
        value_nm: 100_000,
        inner_value_nm: None,
    });

    let report = run_ok(&board, &deck);
    assert_eq!(report.violations.len(), 1, "{:?}", report.violations);
    let v = &report.violations[0];
    assert_eq!(v.rule_id, DrcRuleId::Drc050MinTraceWidth);
    assert_eq!(v.measured_nm, Some(60_000));
    assert_eq!(v.required_nm, Some(100_000));
    let (pa, pb) = v.witness_segment_nm.expect("witness segment");
    assert_eq!(dist_nm_i64(pa, pb), 60_000);
}

// ---------------------------------------------------------------------------
// DRC051: Minimum copper sliver / pour web width
// ---------------------------------------------------------------------------

#[test]
fn drc051_min_copper_sliver_cutout_web_island_boundary_and_clean_pads() {
    let mut board = Board::new("drc051");
    let mut l1 = make_copper_layer(0, 1, CopperSide::Top, "L1");

    // 1. Copper pour with two Clear antipads leaving a 55um web between them -> FAIL (55_000 nm).
    push_region_rect(&mut l1, 0, 0, 4_000_000, 3_000_000);
    push_clear_rect(&mut l1, 800_000, 800_000, 1_900_000, 2_200_000);
    push_clear_rect(&mut l1, 1_955_000, 800_000, 3_100_000, 2_200_000);

    // 2. Isolated 99_999 nm boundary sliver -> FAIL (99_999 nm).
    push_region_rect(&mut l1, 6_000_000, 0, 6_099_999, 1_000_000);

    // 3. Exact boundary 100_000 nm bar -> PASS.
    push_region_rect(&mut l1, 7_000_000, 0, 7_100_000, 1_000_000);

    // 4. Clean pads (square 90°, chamfered 45° octagon, 600um circle) -> ZERO false positives.
    push_rect_flash(
        &mut l1,
        1_000_000,
        1_000_000,
        PointNm::new(10_000_000, 1_000_000),
        MetaId::NONE,
    );
    push_circle_flash(
        &mut l1,
        600_000,
        PointNm::new(12_000_000, 1_000_000),
        MetaId::NONE,
    );
    let oct = [
        PointNm::new(14_200_000, 500_000),
        PointNm::new(14_800_000, 500_000),
        PointNm::new(15_000_000, 700_000),
        PointNm::new(15_000_000, 1_300_000),
        PointNm::new(14_800_000, 1_500_000),
        PointNm::new(14_200_000, 1_500_000),
        PointNm::new(14_000_000, 1_300_000),
        PointNm::new(14_000_000, 700_000),
    ];
    l1.primitives.push(Primitive {
        polarity: Polarity::Dark,
        draw_order: l1.primitives.len() as u32,
        meta_id: MetaId::NONE,
        kind: PrimitiveKind::Region {
            contours: vec![poly_contour(&oct)],
        },
    });

    board.layers.push(l1);

    let mut deck = empty_deck();
    deck.copper.min_copper_sliver = Some(DistanceRule {
        enabled: true,
        severity: DrcSeverity::Warning,
        value_nm: 100_000,
    });

    let report = run_ok(&board, &deck);
    assert_eq!(report.violations.len(), 2, "{:?}", report.violations);
    assert!(
        report
            .violations
            .iter()
            .all(|v| v.rule_id == DrcRuleId::Drc051CopperSliver)
    );
    // Worst shortfall first: 55um web, then 99.999um island.
    assert_eq!(report.violations[0].measured_nm, Some(55_000));
    assert_eq!(report.violations[0].required_nm, Some(100_000));
    let (pa, pb) = report.violations[0].witness_segment_nm.expect("witness");
    assert_eq!(dist_nm_i64(pa, pb), 55_000);
    assert_eq!(report.violations[1].measured_nm, Some(99_999));
}

// ---------------------------------------------------------------------------
// DRC052: Acid trap acute junction angles
// ---------------------------------------------------------------------------

#[test]
fn drc052_acid_trap_detects_acute_junctions_and_ignores_arcs_and_90_deg() {
    let mut board = Board::new("drc052");
    let mut l1 = make_copper_layer(0, 1, CopperSide::Top, "TopCu");

    // 1. Acute 45° concave V-pocket (acid trap!) in a copper polygon -> FAIL (~45.0°).
    // Outer CCW contour with a 45° V-notch biting into the top edge at apex (1_000_000, 500_000).
    let acute_trap = [
        PointNm::new(0, 0),
        PointNm::new(2_000_000, 0),
        PointNm::new(2_000_000, 1_500_000),
        PointNm::new(1_000_000, 1_500_000),
        // Vertical arm down to apex (1_000_000, 500_000), then 45° arm up-left to (0, 1_500_000)?
        // Wait: (1_000_000, 1_500_000) -> (1_000_000, 500_000) -> (0, 1_500_000):
        // u = (0, +1_000_000), w = (-1_000_000, +1_000_000) -> cross < 0 (concave), angle = 45°!
        PointNm::new(1_000_000, 500_000),
        PointNm::new(0, 1_500_000),
    ];
    l1.primitives.push(Primitive {
        polarity: Polarity::Dark,
        draw_order: l1.primitives.len() as u32,
        meta_id: MetaId::NONE,
        kind: PrimitiveKind::Region {
            contours: vec![poly_contour(&acute_trap)],
        },
    });

    // 2. Standard 90° L-bend trace (concave angle == 90°) -> PASS at threshold 90°.
    push_trace_with_meta(
        &mut l1,
        PointNm::new(4_000_000, 0),
        PointNm::new(6_000_000, 0),
        200_000,
        CapStyle::Square,
        MetaId::NONE,
    );
    push_trace_with_meta(
        &mut l1,
        PointNm::new(6_000_000, 0),
        PointNm::new(6_000_000, 2_000_000),
        200_000,
        CapStyle::Square,
        MetaId::NONE,
    );

    // 3. Standard 45° chamfered trace bend (concave angle == 135°) -> PASS.
    push_trace(
        &mut l1,
        PointNm::new(8_000_000, 0),
        PointNm::new(9_000_000, 0),
        200_000,
    );
    push_trace(
        &mut l1,
        PointNm::new(9_000_000, 0),
        PointNm::new(10_000_000, 1_000_000),
        200_000,
    );

    // 4. Circular pads, trace exiting a circular pad, overlapping circular pads,
    //    curved TraceArc, and circular antipad hole in a pour -> ZERO false positives!
    push_circle_flash(&mut l1, 1_000_000, PointNm::new(0, 5_000_000), MetaId::NONE);
    // Trace leaving a circular pad at an offset (creates a curved-to-straight junction).
    push_circle_flash(
        &mut l1,
        1_000_000,
        PointNm::new(3_000_000, 5_000_000),
        MetaId::NONE,
    );
    push_trace(
        &mut l1,
        PointNm::new(3_000_000, 5_000_000),
        PointNm::new(5_000_000, 5_000_000),
        300_000,
    );
    // Two overlapping circular pads ("snowman").
    push_circle_flash(
        &mut l1,
        800_000,
        PointNm::new(7_000_000, 5_000_000),
        MetaId::NONE,
    );
    push_circle_flash(
        &mut l1,
        800_000,
        PointNm::new(7_600_000, 5_000_000),
        MetaId::NONE,
    );
    // Curved TraceArc.
    push_trace_arc(
        &mut l1,
        PointNm::new(11_000_000, 5_000_000),
        PointNm::new(10_000_000, 6_000_000),
        PointNm::new(10_000_000, 5_000_000),
        false,
        false,
        200_000,
    );
    // Copper pour with a circular clear antipad hole.
    push_region_rect(&mut l1, 0, 8_000_000, 3_000_000, 11_000_000);
    let antipad_ap = l1.apertures.len() as u32;
    l1.apertures.push(ApertureDef {
        id: ApertureId(antipad_ap),
        d_code: 50,
        shape: ApertureShape::Circle {
            diameter_nm: 1_000_000,
            hole_diameter_nm: None,
        },
        meta_id: MetaId::NONE,
    });
    l1.primitives.push(Primitive {
        polarity: Polarity::Clear,
        draw_order: l1.primitives.len() as u32,
        meta_id: MetaId::NONE,
        kind: PrimitiveKind::Flash {
            aperture_id: ApertureId(antipad_ap),
            position: PointNm::new(1_500_000, 9_500_000),
            transform: ApertureTransform::IDENTITY,
        },
    });

    board.layers.push(l1);

    let mut deck = empty_deck();
    deck.copper.acid_trap_angle_deg = Some(90.0);

    let report = run_ok(&board, &deck);
    assert_eq!(report.violations.len(), 1, "{:?}", report.violations);
    let v = &report.violations[0];
    assert_eq!(v.rule_id, DrcRuleId::Drc052AcidTrap);
    assert_eq!(v.location_nm, PointNm::new(1_000_000, 500_000));
    assert_eq!(v.measured_nm, Some(45_000));
    assert_eq!(v.required_nm, Some(90_000));
    assert!(v.witness_segment_nm.is_some());

    // Lowering threshold to 45.0° makes the exact 45.0° corner pass (strict `<`).
    deck.copper.acid_trap_angle_deg = Some(45.0);
    let report_boundary = run_ok(&board, &deck);
    assert!(
        report_boundary.violations.is_empty(),
        "exact 45° boundary should pass: {:?}",
        report_boundary.violations
    );
}

// ---------------------------------------------------------------------------
// DRC053: Minimum solder mask bridge / dam width
// ---------------------------------------------------------------------------

#[test]
fn drc053_min_mask_bridge_fail_pass_boundary_merged_and_clear_split() {
    let mut board = Board::new("drc053");
    let mut mask = make_mask_layer(0, Side::Top, "TopMask");

    // 1. Two distinct openings separated by 79_999 nm (< 80um) -> FAIL with exact 79_999 nm!
    push_rect_flash(
        &mut mask,
        1_000_000,
        1_000_000,
        PointNm::new(500_000, 500_000),
        MetaId::NONE,
    );
    push_rect_flash(
        &mut mask,
        1_000_000,
        1_000_000,
        PointNm::new(1_579_999, 500_000),
        MetaId::NONE,
    );

    // 2. Exact boundary 80_000 nm dam -> PASS!
    push_rect_flash(
        &mut mask,
        1_000_000,
        1_000_000,
        PointNm::new(500_000, 3_000_000),
        MetaId::NONE,
    );
    push_rect_flash(
        &mut mask,
        1_000_000,
        1_000_000,
        PointNm::new(1_580_000, 3_000_000),
        MetaId::NONE,
    );

    // 3. Intentionally merged / ganged openings (overlapping AND touching with gap == 0) -> PASS!
    push_rect_flash(
        &mut mask,
        1_000_000,
        1_000_000,
        PointNm::new(500_000, 6_000_000),
        MetaId::NONE,
    );
    push_rect_flash(
        &mut mask,
        1_000_000,
        1_000_000,
        PointNm::new(1_200_000, 6_000_000),
        MetaId::NONE,
    );
    // Touching edge-to-edge (gap == 0):
    push_rect_flash(
        &mut mask,
        1_000_000,
        1_000_000,
        PointNm::new(4_500_000, 6_000_000),
        MetaId::NONE,
    );
    push_rect_flash(
        &mut mask,
        1_000_000,
        1_000_000,
        PointNm::new(5_500_000, 6_000_000),
        MetaId::NONE,
    );

    // 4. Clear cutout splitting a dark opening into two halves with a 50um mask dam -> FAIL (50_000 nm)!
    push_region_rect(&mut mask, 5_000_000, 0, 7_000_000, 1_000_000);
    push_clear_rect(&mut mask, 6_000_000, -100_000, 6_050_000, 1_100_000);

    board.layers.push(mask);

    let mut deck = empty_deck();
    deck.solder_mask.min_mask_bridge = Some(DistanceRule {
        enabled: true,
        severity: DrcSeverity::Warning,
        value_nm: 80_000,
    });

    let report = run_ok(&board, &deck);
    assert_eq!(report.violations.len(), 2, "{:?}", report.violations);
    assert!(
        report
            .violations
            .iter()
            .all(|v| v.rule_id == DrcRuleId::Drc053MinMaskBridge)
    );
    // Worst shortfall first: 50um dam, then 79.999um dam.
    assert_eq!(report.violations[0].measured_nm, Some(50_000));
    assert_eq!(report.violations[0].required_nm, Some(80_000));
    assert_eq!(report.violations[0].layer_name.as_deref(), Some("TopMask"));
    let (pa0, pb0) = report.violations[0].witness_segment_nm.expect("witness 0");
    assert_eq!(dist_nm_i64(pa0, pb0), 50_000);

    assert_eq!(report.violations[1].measured_nm, Some(79_999));
    let (pa1, pb1) = report.violations[1].witness_segment_nm.expect("witness 1");
    assert_eq!(dist_nm_i64(pa1, pb1), 79_999);
}

// ---------------------------------------------------------------------------
// DRC054: Minimum silkscreen line / feature width
// ---------------------------------------------------------------------------

#[test]
fn drc054_min_silk_width_strokes_arcs_regions_clear_notch_and_cosmetic_skip() {
    let mut board = Board::new("drc054");
    let mut silk = make_silk_layer(0, Side::Top, "TopSilk");

    // 1. Thin stroke 119_999 nm (< 120um) -> FAIL.
    push_trace(
        &mut silk,
        PointNm::new(0, 0),
        PointNm::new(2_000_000, 0),
        119_999,
    );
    // 2. Exact boundary 120_000 nm stroke -> PASS.
    push_trace(
        &mut silk,
        PointNm::new(0, 1_000_000),
        PointNm::new(2_000_000, 1_000_000),
        120_000,
    );
    // 3. Thin TraceArc 90_000 nm -> FAIL.
    push_trace_arc(
        &mut silk,
        PointNm::new(5_000_000, 0),
        PointNm::new(4_000_000, 1_000_000),
        PointNm::new(4_000_000, 0),
        false,
        false,
        90_000,
    );
    // 4. Thin Region silkscreen glyph stem (80um wide) -> FAIL (80_000 nm).
    push_region_rect(&mut silk, 0, 3_000_000, 1_000_000, 3_080_000);

    // 5. Wide 200um silkscreen block notched by Clear cutout down to 60um -> FAIL (60_000 nm).
    push_region_rect(&mut silk, 0, 5_000_000, 3_000_000, 5_200_000);
    push_clear_rect(&mut silk, 1_000_000, 5_060_000, 2_000_000, 5_250_000);

    // 6. Cosmetic 0-width reference marker stroke & zero-size C,0 flash -> PASS (skipped).
    push_trace(
        &mut silk,
        PointNm::new(0, 7_000_000),
        PointNm::new(2_000_000, 7_000_000),
        0,
    );
    push_circle_flash(
        &mut silk,
        0,
        PointNm::new(3_000_000, 7_000_000),
        MetaId::NONE,
    );

    // 7. Wide silkscreen block & circular pin-1 dot -> PASS.
    push_region_rect(&mut silk, 6_000_000, 5_000_000, 7_000_000, 6_000_000);
    push_circle_flash(
        &mut silk,
        400_000,
        PointNm::new(8_000_000, 5_500_000),
        MetaId::NONE,
    );

    board.layers.push(silk);

    let mut deck = empty_deck();
    deck.silkscreen.min_line_width = Some(DistanceRule {
        enabled: true,
        severity: DrcSeverity::Warning,
        value_nm: 120_000,
    });

    let report = run_ok(&board, &deck);
    assert_eq!(report.violations.len(), 4, "{:?}", report.violations);
    assert!(
        report
            .violations
            .iter()
            .all(|v| v.rule_id == DrcRuleId::Drc054MinSilkWidth)
    );
    let measured: Vec<Option<i64>> = report.violations.iter().map(|v| v.measured_nm).collect();
    assert_eq!(
        measured,
        vec![Some(60_000), Some(80_000), Some(90_000), Some(119_999)]
    );
    for v in &report.violations {
        assert_eq!(v.required_nm, Some(120_000));
        assert_eq!(v.layer_name.as_deref(), Some("TopSilk"));
        assert!(v.witness_segment_nm.is_some());
        assert!(!v.fingerprint.is_empty());
    }
}

// ---------------------------------------------------------------------------
// Orchestrator integration: progress counts, rule IDs & 64-bit fingerprint
// ---------------------------------------------------------------------------

#[test]
fn morpho_rules_progress_and_fingerprint_stability() {
    let board = Board::new("morpho_progress");
    let mut deck = DrcRuleDeck::default();
    deck.copper.min_trace_width = Some(CopperDistanceRule {
        enabled: true,
        severity: DrcSeverity::Error,
        value_nm: 100_000,
        inner_value_nm: None,
    });
    deck.copper.min_copper_sliver = Some(DistanceRule {
        enabled: true,
        severity: DrcSeverity::Warning,
        value_nm: 100_000,
    });
    deck.copper.acid_trap_angle_deg = Some(90.0);
    deck.solder_mask.min_mask_bridge = Some(DistanceRule {
        enabled: true,
        severity: DrcSeverity::Warning,
        value_nm: 80_000,
    });
    deck.silkscreen.min_line_width = Some(DistanceRule {
        enabled: true,
        severity: DrcSeverity::Warning,
        value_nm: 120_000,
    });

    // 19 default enabled + 5 enabled Milestone 3b rules = 24 of 25 total.
    assert_eq!(deck.enabled_counts(), (24, 25));

    let cancel = AtomicBool::new(false);
    let snaps: Mutex<Vec<DrcProgress>> = Mutex::new(Vec::new());
    let report = run_drc(&board, None, &deck, &cancel, |p| {
        snaps.lock().unwrap().push(p);
    })
    .expect("run_drc ok");
    assert_eq!(report.checks_run, 23); // V-Score absent so 24 - 1 = 23 checks run.

    let snaps = snaps.into_inner().unwrap();
    let total = snaps[0].total_checks;
    assert_eq!(total, 23);
    assert_eq!(snaps.last().unwrap().completed_checks, total);

    // Verify all 5 new rule IDs parse from short codes and variant names.
    for id in [
        DrcRuleId::Drc050MinTraceWidth,
        DrcRuleId::Drc051CopperSliver,
        DrcRuleId::Drc052AcidTrap,
        DrcRuleId::Drc053MinMaskBridge,
        DrcRuleId::Drc054MinSilkWidth,
    ] {
        assert_eq!(DrcRuleId::parse_id(id.code()), Some(id));
        assert_eq!(DrcRuleId::parse_id(id.variant_name()), Some(id));
    }

    // Verify `violation_fingerprint` uses fixed 64-bit little-endian `layer_idx` when `layer_name` is None.
    let v = DrcViolation::new(
        DrcRuleId::Drc050MinTraceWidth,
        DrcCategory::Copper,
        DrcSeverity::Error,
        "t".to_owned(),
        "d".to_owned(),
        Some(80_000),
        Some(100_000),
        Some(3),
        PointNm::new(1_000_000, 2_000_000),
        None,
        Vec::new(),
    );
    let fp = violation_fingerprint(&v);
    assert_eq!(fp.len(), 16);
    assert!(fp.chars().all(|c| c.is_ascii_hexdigit()));
    assert_eq!(fp, violation_fingerprint(&v));

    // Independently verify exact 64-bit FNV-1a encoding of `layer_idx as u64`.
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mix = |mut acc: u64, bytes: &[u8]| -> u64 {
        for &b in bytes {
            acc ^= u64::from(b);
            acc = acc.wrapping_mul(0x0100_0000_01b3);
        }
        acc ^= 0xff;
        acc.wrapping_mul(0x0100_0000_01b3)
    };
    h = mix(h, b"DRC050");
    h = mix(h, &3_u64.to_le_bytes());
    h = mix(h, &1_000_000_i64.to_le_bytes());
    h = mix(h, &2_000_000_i64.to_le_bytes());
    assert_eq!(fp, format!("{h:016x}"));
}

#[test]
fn drc052_acid_trap_trace_y_junction_and_large_circular_pad_filter() {
    let mut board = Board::new("drc052_y_junction");
    let mut l1 = make_copper_layer(0, 1, CopperSide::Top, "TopCu");

    // Realistic 45° trace-to-trace acute Y-junction -> MUST FAIL (~45°).
    push_trace(
        &mut l1,
        PointNm::new(0, 0),
        PointNm::new(2_500_000, 0),
        200_000,
    );
    push_trace(
        &mut l1,
        PointNm::new(1_000_000, 0),
        PointNm::new(2_500_000, 1_500_000),
        200_000,
    );

    // Large 4mm circular pad (arc chord ~40um > min_arm_nm) with trace exiting it ->
    // exercises `is_arc_chord_arm` smooth-curve filter and MUST NOT produce false positives!
    push_circle_flash(
        &mut l1,
        4_000_000,
        PointNm::new(10_000_000, 5_000_000),
        MetaId::NONE,
    );
    push_trace(
        &mut l1,
        PointNm::new(10_000_000, 5_000_000),
        PointNm::new(14_000_000, 5_000_000),
        400_000,
    );

    board.layers.push(l1);

    let mut deck = empty_deck();
    deck.copper.acid_trap_angle_deg = Some(60.0);

    let report = run_ok(&board, &deck);
    assert_eq!(report.violations.len(), 1, "{:?}", report.violations);
    let v = &report.violations[0];
    assert_eq!(v.rule_id, DrcRuleId::Drc052AcidTrap);
    let mdeg = v.measured_nm.expect("measured angle");
    assert!(
        (44_500..=45_500).contains(&mdeg),
        "expected ~45 deg (45_000 mdeg), got {mdeg}"
    );
}

#[test]
fn drc053_bottom_mask_circular_openings_and_drc054_clear_erased_silk() {
    let mut board = Board::new("drc053_drc054_extra");

    // Bottom solder mask with two 1mm circular openings separated by a 60um dam.
    let mut bot_mask = make_mask_layer(0, Side::Bottom, "BottomMask");
    push_circle_flash(&mut bot_mask, 1_000_000, PointNm::new(0, 0), MetaId::NONE);
    push_circle_flash(
        &mut bot_mask,
        1_000_000,
        PointNm::new(1_060_000, 0),
        MetaId::NONE,
    );
    board.layers.push(bot_mask);

    // Bottom silkscreen: thin 80um trace completely erased by a Clear cutout -> MUST NOT FLAG,
    // plus a thin 70um circular silk dot -> MUST FLAG!
    let mut bot_silk = make_silk_layer(1, Side::Bottom, "BottomSilk");
    push_trace(
        &mut bot_silk,
        PointNm::new(0, 0),
        PointNm::new(2_000_000, 0),
        80_000,
    );
    push_clear_rect(&mut bot_silk, -200_000, -200_000, 2_200_000, 200_000);
    push_circle_flash(
        &mut bot_silk,
        70_000,
        PointNm::new(5_000_000, 0),
        MetaId::NONE,
    );
    board.layers.push(bot_silk);

    let mut deck = empty_deck();
    deck.solder_mask.min_mask_bridge = Some(DistanceRule {
        enabled: true,
        severity: DrcSeverity::Warning,
        value_nm: 80_000,
    });
    deck.silkscreen.min_line_width = Some(DistanceRule {
        enabled: true,
        severity: DrcSeverity::Warning,
        value_nm: 100_000,
    });

    let report = run_ok(&board, &deck);
    assert_eq!(report.violations.len(), 2, "{:?}", report.violations);

    let mask_v = report
        .violations
        .iter()
        .find(|v| v.rule_id == DrcRuleId::Drc053MinMaskBridge)
        .expect("mask bridge violation");
    assert_eq!(mask_v.layer_name.as_deref(), Some("BottomMask"));
    let dam = mask_v.measured_nm.expect("measured dam");
    assert!(
        (59_800..=60_200).contains(&dam),
        "expected ~60um dam between circles, got {dam}"
    );

    let silk_v = report
        .violations
        .iter()
        .find(|v| v.rule_id == DrcRuleId::Drc054MinSilkWidth)
        .expect("silk dot violation");
    assert_eq!(silk_v.layer_name.as_deref(), Some("BottomSilk"));
    assert_eq!(silk_v.measured_nm, Some(70_000));
}

#[test]
fn drc050_negative_copper_plane_ignores_dark_voids_and_catches_narrow_copper_web() {
    use pcb_ir::{BBoxNm, BoardProfile, FilePolarity};

    let mut board = Board::new("neg_plane_morpho");
    board.profile = Some(BoardProfile {
        outer: rect_contour(0, 0, 10_000_000, 10_000_000),
        cutouts: Vec::new(),
        is_closed: true,
        ..Default::default()
    });
    board.bbox = Some(BBoxNm::new(
        PointNm::new(0, 0),
        PointNm::new(10_000_000, 10_000_000),
    ));

    let mut plane = make_copper_layer(0, 2, CopperSide::Inner, "GND_NEG");
    plane.file_polarity = FilePolarity::Negative;

    // On a negative copper layer, Dark primitives are VOIDS:
    // 1. A narrow 80um Dark split-line void across the plane — NOT a copper trace!
    push_trace(
        &mut plane,
        PointNm::new(1_000_000, 2_000_000),
        PointNm::new(4_000_000, 2_000_000),
        80_000,
    );
    // 2. Two Dark antipad regions separated by a 60um surviving copper web (MUST FLAG).
    push_region_rect(&mut plane, 5_000_000, 4_000_000, 6_000_000, 6_000_000);
    push_region_rect(&mut plane, 6_060_000, 4_000_000, 7_060_000, 6_000_000);

    board.layers.push(plane);

    let mut deck = empty_deck();
    deck.copper.min_trace_width = Some(CopperDistanceRule {
        enabled: true,
        severity: DrcSeverity::Error,
        value_nm: 120_000,
        inner_value_nm: Some(120_000),
    });

    let report = run_ok(&board, &deck);
    assert_eq!(
        report.violations.len(),
        1,
        "expected exactly 1 narrow copper web violation (not the Dark void split line): {:?}",
        report.violations
    );
    let v = &report.violations[0];
    assert_eq!(v.rule_id, DrcRuleId::Drc050MinTraceWidth);
    let m = v.measured_nm.expect("measured web width");
    assert!(
        (59_000..=61_000).contains(&m),
        "expected ~60um surviving copper web, got {m}"
    );
}

#[test]
fn morpho_far_origin_rebasing_works_end_to_end() {
    let base = 5_000_000_000_i64; // +5,000 mm (> i32::MAX nm)
    let mut board = Board::new("far_origin_morpho");
    let mut top = make_copper_layer(0, 1, CopperSide::Top, "TopCu");

    // 80um narrow trace + 300um wide trace at +5,000 mm
    push_trace(
        &mut top,
        PointNm::new(base, base),
        PointNm::new(base + 2_000_000, base),
        80_000,
    );
    push_trace(
        &mut top,
        PointNm::new(base, base + 2_000_000),
        PointNm::new(base + 2_000_000, base + 2_000_000),
        300_000,
    );
    board.layers.push(top);

    let mut deck = empty_deck();
    deck.copper.min_trace_width = Some(CopperDistanceRule {
        enabled: true,
        severity: DrcSeverity::Error,
        value_nm: 150_000,
        inner_value_nm: None,
    });
    deck.copper.min_copper_sliver = Some(DistanceRule {
        enabled: true,
        severity: DrcSeverity::Warning,
        value_nm: 100_000,
    });

    let report = run_ok(&board, &deck);
    assert!(
        report
            .violations
            .iter()
            .any(|v| v.rule_id == DrcRuleId::Drc050MinTraceWidth && v.measured_nm == Some(80_000)),
        "expected far-origin DRC050 finding: {:?}",
        report.violations
    );
    assert!(
        report
            .violations
            .iter()
            .any(|v| v.rule_id == DrcRuleId::Drc051CopperSliver),
        "expected far-origin DRC051 finding: {:?}",
        report.violations
    );
}
