//! Clean-room synthetic geometric DRC test suite covering all 20 Milestone 3a rules
//! (`DRC001`–`DRC041`), spatial helpers, and orchestrator invariants.
//!
//! Every board is constructed purely in Rust using exact integer nanometer coordinates
//! (`1 mm = 1_000_000 nm`, `1 µm = 1_000 nm`). Each test isolates its rule deck to the
//! rule(s) under test so assertions remain crisp and deterministic.

mod copper;
mod drills;
mod mask_silk;
mod morpho;

use std::sync::Mutex;
use std::sync::atomic::AtomicBool;

use pcb_ir::{
    ApertureDef, ApertureId, ApertureShape, ApertureTransform, Board, BoardProfile, CapStyle,
    Contour, ContourSegment, CopperSide, DrillLayerKind, FilePolarity, Layer, LayerId, LayerRole,
    LayerSpan, MetaId, PointNm, Polarity, PolygonNm, Primitive, PrimitiveKind, Side,
};

use crate::drc::{
    DrcError, DrcProgress, DrcReport, DrcRuleId, DrcViolation, dist_nm_i64,
    drill_layer_copper_span, point_to_polygon_boundary_witness, point_to_polygon_witness,
    point_to_segment_exact, polygon_to_polygon_witness, run_drc, sort_violations,
    trim_span_by_backdrill,
};
use crate::rules::{DrcCategory, DrcRuleDeck, DrcSeverity};

// ---------------------------------------------------------------------------
// Shared synthetic board & deck builders
// ---------------------------------------------------------------------------

pub(super) fn empty_deck() -> DrcRuleDeck {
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

pub(super) fn rect_poly(x0: i64, y0: i64, x1: i64, y1: i64) -> PolygonNm {
    PolygonNm {
        outer: vec![
            PointNm::new(x0, y0),
            PointNm::new(x1, y0),
            PointNm::new(x1, y1),
            PointNm::new(x0, y1),
        ],
        holes: Vec::new(),
    }
}

pub(super) fn rect_contour(x0: i64, y0: i64, x1: i64, y1: i64) -> Contour {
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

pub(super) fn rect_profile(w: i64, h: i64, cutouts: Vec<Contour>) -> BoardProfile {
    BoardProfile {
        outer: rect_contour(0, 0, w, h),
        cutouts,
        is_closed: true,
        ..Default::default()
    }
}

pub(super) fn make_copper_layer(id: u32, cu_index: u16, side: CopperSide, name: &str) -> Layer {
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

pub(super) fn copper_layer_with_rects(
    id: u32,
    index: u16,
    side: CopperSide,
    rects: &[(i64, i64, i64, i64)],
) -> Layer {
    let mut layer = make_copper_layer(id, index, side, &format!("L{index}"));
    for &(x0, y0, x1, y1) in rects {
        push_region_rect(&mut layer, x0, y0, x1, y1);
    }
    layer
}

pub(super) fn push_region_rect(layer: &mut Layer, x0: i64, y0: i64, x1: i64, y1: i64) {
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

pub(super) fn push_rect_flash(layer: &mut Layer, w: i64, h: i64, pos: PointNm, meta_id: MetaId) {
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

pub(super) fn push_circle_flash(layer: &mut Layer, diam_nm: i64, pos: PointNm, meta_id: MetaId) {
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

pub(super) fn push_trace(layer: &mut Layer, start: PointNm, end: PointNm, width_nm: i64) {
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

pub(super) fn make_drill_layer(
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

pub(super) fn push_drill_hit(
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

pub(super) fn push_drill_slot(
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

pub(super) fn make_mask_layer(id: u32, side: Side, name: &str) -> Layer {
    let mut mask = Layer::new(
        LayerId(id),
        name.to_owned(),
        format!("{name}.gts"),
        LayerRole::SolderMask { side, index: 1 },
    );
    mask.file_polarity = FilePolarity::Negative;
    mask
}

pub(super) fn make_silk_layer(id: u32, side: Side, name: &str) -> Layer {
    Layer::new(
        LayerId(id),
        name.to_owned(),
        format!("{name}.gto"),
        LayerRole::Silkscreen { side, index: 1 },
    )
}

pub(super) fn run_ok(board: &Board, deck: &DrcRuleDeck) -> DrcReport {
    let cancel = AtomicBool::new(false);
    run_drc(board, None, deck, &cancel, |_| {}).expect("run_drc should succeed")
}

// ---------------------------------------------------------------------------
// Spatial & orchestrator invariant tests
// ---------------------------------------------------------------------------

#[test]
fn exact_distances_and_witnesses() {
    assert_eq!(
        dist_nm_i64(PointNm::new(0, 0), PointNm::new(300_000, 400_000)),
        500_000
    );
    let (pt, d) = point_to_segment_exact(
        PointNm::new(50_000, 150_000),
        PointNm::new(0, 0),
        PointNm::new(100_000, 0),
    );
    assert_eq!(pt, PointNm::new(50_000, 0));
    assert_eq!(d, 150_000);

    let a = rect_poly(0, 0, 1_000_000, 1_000_000);
    let b = rect_poly(1_150_000, 0, 2_150_000, 1_000_000);
    let (dist, _, _, hit) = polygon_to_polygon_witness(&a, &b);
    assert_eq!(dist, 150_000);
    assert!(!hit);
}

#[test]
fn helpers_antipad_containment_and_drill_spans() {
    let pour = PolygonNm {
        outer: vec![
            PointNm::new(0, 0),
            PointNm::new(10_000_000, 0),
            PointNm::new(10_000_000, 10_000_000),
            PointNm::new(0, 10_000_000),
        ],
        holes: vec![vec![
            PointNm::new(3_000_000, 3_000_000),
            PointNm::new(3_000_000, 7_000_000),
            PointNm::new(7_000_000, 7_000_000),
            PointNm::new(7_000_000, 3_000_000),
        ]],
    };
    let inner_pad = rect_poly(4_000_000, 4_000_000, 6_000_000, 6_000_000);
    let (d, _, _, hit) = polygon_to_polygon_witness(&pour, &inner_pad);
    assert_eq!(d, 1_000_000);
    assert!(!hit);

    let (d_solid, _, inside) =
        point_to_polygon_witness(PointNm::new(5_000_000, 5_000_000), &inner_pad);
    assert_eq!(d_solid, 0);
    assert!(inside);
    let (d_bound, _) =
        point_to_polygon_boundary_witness(PointNm::new(5_000_000, 5_000_000), &inner_pad).unwrap();
    assert_eq!(d_bound, 1_000_000);

    let cu = [1u16, 2, 3, 4];
    assert_eq!(drill_layer_copper_span(LayerSpan::ThroughHole, &cu), (1, 4));
    assert_eq!(
        drill_layer_copper_span(LayerSpan::Blind { from: 4, to: 2 }, &cu),
        (2, 4)
    );
    assert_eq!(trim_span_by_backdrill((1, 4), (3, 4)), Some((1, 2)));
    assert_eq!(trim_span_by_backdrill((1, 4), (1, 2)), Some((3, 4)));
    assert_eq!(trim_span_by_backdrill((1, 4), (1, 4)), None);
}

#[test]
fn cancellation_returns_cancelled_error() {
    let board = Board::new("cancel");
    let deck = DrcRuleDeck::default();
    let cancel = AtomicBool::new(true);
    let err = run_drc(&board, None, &deck, &cancel, |_| {}).unwrap_err();
    assert!(matches!(err, DrcError::Cancelled));
}

#[test]
fn violation_cap_records_capped_rule() {
    let mut board = Board::new("cap_test");
    let mut rects = Vec::new();
    for i in 0..5 {
        let x0 = i * 1_050_000;
        rects.push((x0, 0, x0 + 1_000_000, 1_000_000));
    }
    board
        .layers
        .push(copper_layer_with_rects(0, 1, CopperSide::Top, &rects));

    let mut deck = DrcRuleDeck::default();
    deck.options.max_violations_per_rule = 2;
    let cancel = AtomicBool::new(false);
    let report = run_drc(&board, None, &deck, &cancel, |_| {}).expect("drc ok");
    assert_eq!(report.violations.len(), 2);
    assert_eq!(report.capped_rules, vec![DrcRuleId::Drc001CopperClearance]);
}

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
        DrcViolation::new(
            rule,
            DrcCategory::Copper,
            sev,
            "t".to_owned(),
            "d".to_owned(),
            Some(meas),
            Some(req),
            layer,
            PointNm::ZERO,
            None,
            Vec::new(),
        )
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
        ),
        mk(
            DrcSeverity::Error,
            DrcRuleId::Drc001CopperClearance,
            Some(0),
            20,
            100,
        ),
    ];
    sort_violations(&mut vs);

    assert_eq!(vs[0].severity, DrcSeverity::Error);
    assert_eq!(vs[0].rule_id, DrcRuleId::Drc001CopperClearance);
    assert_eq!(vs[0].layer_idx, Some(0));
    assert_eq!(vs[0].measured_nm, Some(20));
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

#[test]
fn orchestrator_progress_emits_checking_stage_before_checked_completion() {
    let board = Board::new("progress_stage_order_test");
    let mut deck = empty_deck();
    deck.copper.min_clearance.enabled = true;
    deck.drills.min_pth_annular_ring.enabled = true;
    deck.solder_mask.min_mask_expansion.enabled = true;
    deck.copper.min_trace_width = Some(crate::rules::CopperDistanceRule {
        enabled: true,
        severity: DrcSeverity::Error,
        value_nm: 150_000,
        inner_value_nm: None,
    });

    let cancel = AtomicBool::new(false);
    let events: Mutex<Vec<(usize, usize, String)>> = Mutex::new(Vec::new());

    let _ = run_drc(&board, None, &deck, &cancel, |p| {
        events
            .lock()
            .unwrap()
            .push((p.completed_checks, p.total_checks, p.current_stage));
    })
    .expect("drc ok");

    let snaps = events.into_inner().unwrap();
    let expected = [
        (0, 4, "Preparing copper and board geometry"),
        (0, 4, "Checking copper clearance"),
        (1, 4, "Checked copper clearance"),
        (1, 4, "Checking PTH annular ring"),
        (2, 4, "Checked PTH annular ring"),
        (2, 4, "Preparing solder mask geometry"),
        (2, 4, "Checking minimum solder mask expansion"),
        (3, 4, "Checked minimum solder mask expansion"),
        (3, 4, "Checking minimum trace width"),
        (4, 4, "Checked minimum trace width"),
    ];

    assert_eq!(snaps.len(), expected.len());
    for (actual, &(exp_completed, exp_total, exp_stage)) in snaps.iter().zip(expected.iter()) {
        assert_eq!(actual.0, exp_completed);
        assert_eq!(actual.1, exp_total);
        assert_eq!(actual.2, exp_stage);
    }
    assert_eq!(snaps.last().unwrap().0, snaps.last().unwrap().1);
}

#[test]
fn drc_rule_id_parses_codes_variants_and_snake_case() {
    for id in DrcRuleId::ALL {
        assert_eq!(DrcRuleId::parse_id(id.code()), Some(id));
        assert_eq!(
            DrcRuleId::parse_id(&id.code().to_ascii_lowercase()),
            Some(id)
        );
        assert_eq!(DrcRuleId::parse_id(id.variant_name()), Some(id));
    }
    assert_eq!(
        DrcRuleId::parse_id("DRC-001"),
        Some(DrcRuleId::Drc001CopperClearance)
    );
    assert_eq!(
        DrcRuleId::parse_id("drc018_backdrill_to_copper"),
        Some(DrcRuleId::Drc018BackdrillToCopper)
    );
    assert_eq!(DrcRuleId::parse_id("unknown_rule"), None);
}
