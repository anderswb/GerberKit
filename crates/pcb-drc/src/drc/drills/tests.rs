//! Unit tests for drill, annular ring, aspect ratio, and backdrill rules (`DRC010`–`DRC018`).

use std::sync::atomic::AtomicBool;

use pcb_ir::{
    AperFunction, Board, BoardProfile, BoardSpecs, Contour, ContourSegment, CopperIsland,
    CopperSide, DrillLayerKind, FeatureMeta, Layer, LayerId, LayerRole, LayerSpan, MetaId,
    PhysicalNetId, PhysicalNetlist, PointNm, Polarity, PolygonNm, Primitive, PrimitiveKind,
};

use crate::drc::{DrcRuleId, run_drc};
use crate::rules::{DrcRuleDeck, DrcSeverity};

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

fn copper_layer(id: u32, index: u16, side: CopperSide, rects: &[(i64, i64, i64, i64)]) -> Layer {
    let mut layer = Layer::new(
        LayerId(id),
        format!("L{index}"),
        format!("l{index}.gbr"),
        LayerRole::Copper {
            index,
            side,
            kind: None,
        },
    );
    for (i, &(x0, y0, x1, y1)) in rects.iter().enumerate() {
        layer.primitives.push(Primitive {
            polarity: Polarity::Dark,
            draw_order: i as u32,
            meta_id: MetaId::NONE,
            kind: PrimitiveKind::Region {
                contours: vec![rect_contour(x0, y0, x1, y1)],
            },
        });
    }
    layer
}

fn drill_layer(id: u32, name: &str, plated: bool, span: LayerSpan) -> Layer {
    Layer::new(
        LayerId(id),
        name.to_owned(),
        format!("{name}.xln"),
        LayerRole::Drill {
            plated,
            mixed_plating: false,
            span,
            kind: DrillLayerKind::Drill,
        },
    )
}

fn drill_hit(
    center: PointNm,
    diameter_nm: i64,
    plated: bool,
    span: LayerSpan,
    is_backdrill: bool,
    meta_id: MetaId,
) -> Primitive {
    Primitive {
        polarity: Polarity::Dark,
        draw_order: 0,
        meta_id,
        kind: PrimitiveKind::DrillHit {
            center,
            finished_diameter_nm: diameter_nm,
            plated,
            span,
            is_backdrill,
            tool_number: Some(1),
        },
    }
}

fn drills_only_deck() -> DrcRuleDeck {
    let mut deck = DrcRuleDeck::default();
    deck.copper.min_clearance.enabled = false;
    deck.copper.to_board_edge.enabled = false;
    deck.copper.to_cutout.enabled = false;
    deck.solder_mask.min_mask_expansion.enabled = false;
    deck.solder_mask.max_mask_expansion.enabled = false;
    deck.solder_mask.exposed_non_pad_copper.enabled = false;
    deck.silkscreen.to_pad.enabled = false;
    deck.silkscreen.to_drill.enabled = false;
    deck.silkscreen.to_board_edge.enabled = false;
    deck.board.min_slot_width.enabled = false;
    deck.board.copper_to_vscore.enabled = false;
    deck.drills.min_pth_annular_ring.enabled = false;
    deck.drills.min_via_annular_ring.enabled = false;
    deck.drills.min_hole_size.enabled = false;
    deck.drills.max_aspect_ratio.enabled = false;
    deck.drills.pth_to_copper.enabled = false;
    deck.drills.npth_to_copper.enabled = false;
    deck.drills.drill_to_drill.enabled = false;
    deck.drills.drill_to_board_edge.enabled = false;
    deck.drills.backdrill_to_copper.enabled = false;
    deck
}

#[test]
fn drc010_and_drc011_annular_ring_boundary_via_classification_and_fallback() {
    let mut board = Board::new("annular_ring");
    let via_meta = board.meta.insert(FeatureMeta {
        aper_function: Some(AperFunction::ViaDrill),
        ..FeatureMeta::default()
    });
    board.layers.push(copper_layer(
        0,
        1,
        CopperSide::Top,
        &[
            (1_000_000 - 625_000, -625_000, 1_000_000 + 625_000, 625_000),
            (5_000_000 - 624_999, -624_999, 5_000_000 + 624_999, 624_999),
            (9_000_000 - 399_999, -399_999, 9_000_000 + 399_999, 399_999),
            (
                13_000_000 - 250_000,
                -250_000,
                13_000_000 + 250_000,
                250_000,
            ),
        ],
    ));
    let mut dl = drill_layer(1, "PTH", true, LayerSpan::ThroughHole);
    dl.primitives.push(drill_hit(
        PointNm::new(1_000_000, 0),
        1_000_000,
        true,
        LayerSpan::ThroughHole,
        false,
        MetaId::NONE,
    ));
    dl.primitives.push(drill_hit(
        PointNm::new(5_000_000, 0),
        1_000_000,
        true,
        LayerSpan::ThroughHole,
        false,
        MetaId::NONE,
    ));
    dl.primitives.push(drill_hit(
        PointNm::new(9_000_000, 0),
        600_000,
        true,
        LayerSpan::ThroughHole,
        false,
        via_meta,
    ));
    dl.primitives.push(drill_hit(
        PointNm::new(13_000_000, 0),
        300_000,
        true,
        LayerSpan::ThroughHole,
        false,
        MetaId::NONE,
    ));
    board.layers.push(dl);

    let mut deck = drills_only_deck();
    deck.drills.min_pth_annular_ring.enabled = true;
    deck.drills.min_pth_annular_ring.value_nm = 125_000;
    deck.drills.min_via_annular_ring.enabled = true;
    deck.drills.min_via_annular_ring.value_nm = 100_000;

    let cancel = AtomicBool::new(false);
    let report = run_drc(&board, None, &deck, &cancel, |_| {}).expect("drc ok");
    assert_eq!(report.violations.len(), 2);
    assert_eq!(
        report.violations[0].rule_id,
        DrcRuleId::Drc010PthAnnularRing
    );
    assert_eq!(report.violations[0].measured_nm, Some(124_999));
    assert_eq!(
        report.violations[1].rule_id,
        DrcRuleId::Drc011ViaAnnularRing
    );
    assert_eq!(report.violations[1].measured_nm, Some(99_999));

    deck.drills.min_via_annular_ring.enabled = false;
    let report_fb = run_drc(&board, None, &deck, &cancel, |_| {}).expect("drc ok");
    assert_eq!(report_fb.violations.len(), 3);
    assert!(
        report_fb
            .violations
            .iter()
            .all(|v| v.rule_id == DrcRuleId::Drc010PthAnnularRing)
    );
}

#[test]
fn drc012_min_hole_size_and_drc013_aspect_ratio() {
    let mut board = Board::new("hole_and_aspect");
    let mut dl = drill_layer(0, "Drills", true, LayerSpan::ThroughHole);
    dl.primitives.push(drill_hit(
        PointNm::new(1_000_000, 0),
        200_000,
        true,
        LayerSpan::ThroughHole,
        false,
        MetaId::NONE,
    ));
    dl.primitives.push(drill_hit(
        PointNm::new(3_000_000, 0),
        199_999,
        true,
        LayerSpan::ThroughHole,
        false,
        MetaId::NONE,
    ));
    dl.primitives.push(drill_hit(
        PointNm::new(5_000_000, 0),
        240_000,
        true,
        LayerSpan::ThroughHole,
        false,
        MetaId::NONE,
    ));
    board.layers.push(dl);

    let mut deck = drills_only_deck();
    deck.drills.min_hole_size.enabled = true;
    deck.drills.min_hole_size.value_nm = 200_000;
    deck.drills.max_aspect_ratio.enabled = true;
    deck.drills.max_aspect_ratio.max_ratio = 10.0;

    let cancel = AtomicBool::new(false);
    let r_no_thick = run_drc(&board, None, &deck, &cancel, |_| {}).expect("drc ok");
    assert_eq!(
        r_no_thick
            .violations
            .iter()
            .filter(|v| v.rule_id == DrcRuleId::Drc012MinHoleSize)
            .count(),
        1
    );
    let ar_info: Vec<_> = r_no_thick
        .violations
        .iter()
        .filter(|v| v.rule_id == DrcRuleId::Drc013MaxAspectRatio)
        .collect();
    assert_eq!(ar_info.len(), 1);
    assert_eq!(ar_info[0].severity, DrcSeverity::Info);

    board.specs = Some(BoardSpecs {
        total_thickness_nm: Some(2_400_000),
        ..BoardSpecs::default()
    });
    let r_thick = run_drc(&board, None, &deck, &cancel, |_| {}).expect("drc ok");
    let ar_viols: Vec<_> = r_thick
        .violations
        .iter()
        .filter(|v| v.rule_id == DrcRuleId::Drc013MaxAspectRatio)
        .collect();
    assert_eq!(ar_viols.len(), 2);
    assert_eq!(ar_viols[0].location_nm, PointNm::new(3_000_000, 0));
    assert_eq!(ar_viols[1].location_nm, PointNm::new(1_000_000, 0));
}

#[test]
fn drc014_pth_drc015_npth_drc016_drill_to_drill_drc017_edge_drc018_backdrill() {
    let mut board = Board::new("drill_clearances");
    board.profile = Some(BoardProfile {
        outer: rect_contour(0, 0, 20_000_000, 20_000_000),
        cutouts: vec![rect_contour(12_000_000, 12_000_000, 16_000_000, 16_000_000)],
        is_closed: true,
        ..Default::default()
    });
    board.layers.push(copper_layer(
        0,
        1,
        CopperSide::Top,
        &[
            (4_350_000, 4_350_000, 5_650_000, 5_650_000),
            (5_700_000, 4_000_000, 6_500_000, 6_000_000),
            (10_750_000, 4_000_000, 11_500_000, 6_000_000),
        ],
    ));
    board.layers.push(copper_layer(
        1,
        2,
        CopperSide::Bottom,
        &[(5_900_000, 4_000_000, 6_800_000, 6_000_000)],
    ));

    let mut pth_layer = drill_layer(2, "PTH", true, LayerSpan::ThroughHole);
    pth_layer.primitives.push(drill_hit(
        PointNm::new(5_000_000, 5_000_000),
        1_000_000,
        true,
        LayerSpan::ThroughHole,
        false,
        MetaId::NONE,
    ));
    pth_layer.primitives.push(drill_hit(
        PointNm::new(600_000, 10_000_000),
        800_000,
        true,
        LayerSpan::ThroughHole,
        false,
        MetaId::NONE,
    ));
    pth_layer.primitives.push(drill_hit(
        PointNm::new(1_600_000, 10_000_000),
        800_000,
        true,
        LayerSpan::ThroughHole,
        false,
        MetaId::NONE,
    ));
    board.layers.push(pth_layer);

    let mut npth_layer = drill_layer(3, "NPTH", false, LayerSpan::ThroughHole);
    npth_layer.primitives.push(drill_hit(
        PointNm::new(10_000_000, 5_000_000),
        1_000_000,
        false,
        LayerSpan::ThroughHole,
        false,
        MetaId::NONE,
    ));
    board.layers.push(npth_layer);

    let mut bd_layer = drill_layer(
        4,
        "Backdrill",
        false,
        LayerSpan::Backdrill { from: 2, to: 2 },
    );
    bd_layer.primitives.push(drill_hit(
        PointNm::new(5_000_000, 5_000_000),
        1_400_000,
        false,
        LayerSpan::Backdrill { from: 2, to: 2 },
        true,
        MetaId::NONE,
    ));
    board.layers.push(bd_layer);

    let mut deck = drills_only_deck();
    deck.drills.pth_to_copper.enabled = true;
    deck.drills.npth_to_copper.enabled = true;
    deck.drills.drill_to_drill.enabled = true;
    deck.drills.drill_to_board_edge.enabled = true;
    deck.drills.backdrill_to_copper.enabled = true;

    let cancel = AtomicBool::new(false);
    let report = run_drc(&board, None, &deck, &cancel, |_| {}).expect("drc ok");

    let count = |id: DrcRuleId| report.violations.iter().filter(|v| v.rule_id == id).count();
    assert_eq!(count(DrcRuleId::Drc014PthToCopper), 1);
    assert_eq!(count(DrcRuleId::Drc015NpthToCopper), 1);
    assert_eq!(count(DrcRuleId::Drc016DrillToDrill), 1);
    assert_eq!(count(DrcRuleId::Drc017DrillToBoardEdge), 1);
    assert_eq!(count(DrcRuleId::Drc018BackdrillToCopper), 1);
}

#[test]
fn drc014_respects_same_net_filtering() {
    let mut board = Board::new("pth_same_net");
    board.layers.push(copper_layer(
        0,
        1,
        CopperSide::Top,
        &[
            (4_350_000, 4_350_000, 5_650_000, 5_650_000),
            (5_700_000, 4_000_000, 6_500_000, 6_000_000),
        ],
    ));
    let mut dl = drill_layer(1, "PTH", true, LayerSpan::ThroughHole);
    dl.primitives.push(drill_hit(
        PointNm::new(5_000_000, 5_000_000),
        1_000_000,
        true,
        LayerSpan::ThroughHole,
        false,
        MetaId::NONE,
    ));
    board.layers.push(dl);

    let rect_poly = |x0, y0, x1, y1| PolygonNm {
        outer: vec![
            PointNm::new(x0, y0),
            PointNm::new(x1, y0),
            PointNm::new(x1, y1),
            PointNm::new(x0, y1),
        ],
        holes: Vec::new(),
    };
    let nl = PhysicalNetlist {
        islands: vec![
            CopperIsland {
                layer_idx: 0,
                copper_layer_index: 1,
                polygon: rect_poly(4_350_000, 4_350_000, 5_650_000, 5_650_000),
                bbox: pcb_ir::BBoxNm::new(
                    PointNm::new(4_350_000, 4_350_000),
                    PointNm::new(5_650_000, 5_650_000),
                ),
                source_primitives: vec![0],
            },
            CopperIsland {
                layer_idx: 0,
                copper_layer_index: 1,
                polygon: rect_poly(5_700_000, 4_000_000, 6_500_000, 6_000_000),
                bbox: pcb_ir::BBoxNm::new(
                    PointNm::new(5_700_000, 4_000_000),
                    PointNm::new(6_500_000, 6_000_000),
                ),
                source_primitives: vec![1],
            },
        ],
        island_to_net: vec![PhysicalNetId(0), PhysicalNetId(0)],
        ..PhysicalNetlist::default()
    };

    let mut deck = drills_only_deck();
    deck.drills.pth_to_copper.enabled = true;
    deck.options.same_net_filtering = true;

    let cancel = AtomicBool::new(false);
    let r = run_drc(&board, Some(&nl), &deck, &cancel, |_| {}).expect("drc ok");
    assert!(r.violations.is_empty());

    deck.options.same_net_filtering = false;
    let r2 = run_drc(&board, Some(&nl), &deck, &cancel, |_| {}).expect("drc ok");
    assert_eq!(r2.violations.len(), 1);
}

#[test]
fn drc016_non_overlapping_blind_vias_pass() {
    let mut board = Board::new("blind_vias");
    for i in 1..=4u16 {
        let side = match i {
            1 => CopperSide::Top,
            4 => CopperSide::Bottom,
            _ => CopperSide::Inner,
        };
        board
            .layers
            .push(copper_layer(u32::from(i - 1), i, side, &[]));
    }
    let mut d_top = drill_layer(4, "BlindTop", true, LayerSpan::Blind { from: 1, to: 2 });
    d_top.primitives.push(drill_hit(
        PointNm::new(5_000_000, 5_000_000),
        300_000,
        true,
        LayerSpan::Blind { from: 1, to: 2 },
        false,
        MetaId::NONE,
    ));
    let mut d_bot = drill_layer(5, "BlindBot", true, LayerSpan::Blind { from: 3, to: 4 });
    d_bot.primitives.push(drill_hit(
        PointNm::new(5_000_000, 5_000_000),
        300_000,
        true,
        LayerSpan::Blind { from: 3, to: 4 },
        false,
        MetaId::NONE,
    ));
    board.layers.push(d_top);
    board.layers.push(d_bot);

    let mut deck = drills_only_deck();
    deck.drills.drill_to_drill.enabled = true;
    let cancel = AtomicBool::new(false);
    let r = run_drc(&board, None, &deck, &cancel, |_| {}).expect("drc ok");
    assert!(r.violations.is_empty());
}
