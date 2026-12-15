use std::sync::atomic::AtomicBool;

use pcb_ir::{
    Board, CapStyle, Contour, ContourSegment, CopperSide, DrillLayerKind, Layer, LayerId,
    LayerRole, LayerSpan, MetaId, PhysicalNetId, PhysicalNetlist, PointNm, Polarity, Primitive,
    PrimitiveKind,
};

use super::*;

const MM: i64 = 1_000_000;

fn p(x: i64, y: i64) -> PointNm {
    PointNm::new(x, y)
}

fn prim(polarity: Polarity, kind: PrimitiveKind) -> Primitive {
    Primitive {
        polarity,
        draw_order: 0,
        meta_id: MetaId::NONE,
        kind,
    }
}

fn trace(a: PointNm, b: PointNm, w: i64) -> Primitive {
    prim(
        Polarity::Dark,
        PrimitiveKind::TraceSegment {
            start: a,
            end: b,
            width_nm: w,
            cap_style: CapStyle::Square,
        },
    )
}

fn rect_region(polarity: Polarity, x0: i64, y0: i64, x1: i64, y1: i64) -> Primitive {
    let pts = [p(x0, y0), p(x1, y0), p(x1, y1), p(x0, y1)];
    let segments = (0..4)
        .map(|i| ContourSegment::Line {
            start: pts[i],
            end: pts[(i + 1) % 4],
        })
        .collect();
    prim(
        polarity,
        PrimitiveKind::Region {
            contours: vec![Contour { segments }],
        },
    )
}

fn drill(center: PointNm, d: i64, plated: bool, span: LayerSpan, backdrill: bool) -> Primitive {
    prim(
        Polarity::Dark,
        PrimitiveKind::DrillHit {
            center,
            finished_diameter_nm: d,
            plated,
            span,
            is_backdrill: backdrill,
            tool_number: None,
        },
    )
}

fn copper(board: &mut Board, index: u16, n: u16, prims: Vec<Primitive>) {
    let side = match index {
        1 => CopperSide::Top,
        i if i == n => CopperSide::Bottom,
        _ => CopperSide::Inner,
    };
    let id = board.layers.len() as u32;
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
    layer.primitives = prims;
    board.layers.push(layer);
}

fn drill_layer(board: &mut Board, plated: bool, prims: Vec<Primitive>) {
    let id = board.layers.len() as u32;
    let mut layer = Layer::new(
        LayerId(id),
        "drill".into(),
        "drill.drl".into(),
        LayerRole::Drill {
            plated,
            mixed_plating: false,
            span: LayerSpan::ThroughHole,
            kind: DrillLayerKind::Drill,
        },
    );
    layer.primitives = prims;
    board.layers.push(layer);
}

fn run(board: &Board) -> PhysicalNetlist {
    extract_physical_netlist(
        board,
        ExtractionConfig::default(),
        &AtomicBool::new(false),
        |_| {},
    )
    .expect("extraction")
}

/// Net of the island on copper layer `cu` containing `pt`.
fn net_at(nl: &PhysicalNetlist, board: &Board, cu: u16, pt: PointNm) -> PhysicalNetId {
    let li = board
        .layers
        .iter()
        .position(|l| matches!(l.role, LayerRole::Copper { index, .. } if index == cu))
        .unwrap();
    nl.net_at_point(li, pt).expect("copper at point")
}

#[test]
fn overlapping_traces_form_one_net() {
    let mut b = Board::new("t");
    copper(
        &mut b,
        1,
        1,
        vec![
            trace(p(0, 0), p(5 * MM, 0), 200_000),
            trace(p(4 * MM, 0), p(10 * MM, 0), 200_000),
        ],
    );
    let nl = run(&b);
    assert_eq!(nl.nets.len(), 1);
    assert_eq!(nl.net_for_primitive(0, 0), nl.net_for_primitive(0, 1));
    assert!(nl.net_for_primitive(0, 0).is_some());
}

#[test]
fn touch_tolerance_controls_gap_merging() {
    let w = 200_000;
    let build = |gap: i64| {
        let mut b = Board::new("t");
        copper(
            &mut b,
            1,
            1,
            vec![
                trace(p(0, 0), p(5 * MM, 0), w),
                // Square caps extend w/2 beyond the endpoints.
                trace(p(5 * MM + w + gap, 0), p(10 * MM, 0), w),
            ],
        );
        b
    };
    assert_eq!(run(&build(5_000)).nets.len(), 2, "gap > tolerance");
    assert_eq!(run(&build(800)).nets.len(), 1, "gap <= tolerance");
}

#[test]
fn clear_cutout_splits_pour() {
    let mut b = Board::new("t");
    copper(
        &mut b,
        1,
        1,
        vec![
            rect_region(Polarity::Dark, 0, 0, 10 * MM, 10 * MM),
            rect_region(Polarity::Clear, 4 * MM, -MM, 6 * MM, 11 * MM),
        ],
    );
    let nl = run(&b);
    assert_eq!(nl.nets.len(), 2);
    assert_ne!(
        net_at(&nl, &b, 1, p(MM, 5 * MM)),
        net_at(&nl, &b, 1, p(9 * MM, 5 * MM))
    );
}

#[test]
fn npth_slices_trace_and_does_not_bridge() {
    let mut b = Board::new("t");
    copper(&mut b, 1, 2, vec![trace(p(0, 0), p(10 * MM, 0), 200_000)]);
    copper(&mut b, 2, 2, vec![trace(p(0, 0), p(10 * MM, 0), 200_000)]);
    drill_layer(
        &mut b,
        false,
        vec![drill(
            p(5 * MM, 0),
            MM,
            false,
            LayerSpan::ThroughHole,
            false,
        )],
    );
    let nl = run(&b);
    assert_eq!(nl.nets.len(), 4);
    assert!(nl.bridges.is_empty());
    assert_ne!(
        net_at(&nl, &b, 1, p(MM, 0)),
        net_at(&nl, &b, 1, p(9 * MM, 0))
    );
    assert_ne!(net_at(&nl, &b, 1, p(MM, 0)), net_at(&nl, &b, 2, p(MM, 0)));
}

#[test]
fn npth_slot_slices_trace() {
    let mut b = Board::new("t");
    copper(&mut b, 1, 1, vec![trace(p(0, 0), p(10 * MM, 0), 200_000)]);
    drill_layer(
        &mut b,
        false,
        vec![prim(
            Polarity::Dark,
            PrimitiveKind::DrillSlot {
                path: vec![ContourSegment::Line {
                    start: p(5 * MM, -MM),
                    end: p(5 * MM, MM),
                }],
                width_nm: 500_000,
                plated: false,
                span: LayerSpan::ThroughHole,
                tool_number: None,
            },
        )],
    );
    assert_eq!(run(&b).nets.len(), 2);
}

/// Four-layer board with an isolated pad at (0,0) on every layer plus one drill `d`.
fn four_layer_with(drills: Vec<Primitive>) -> Board {
    let mut b = Board::new("t");
    for k in 1..=4 {
        copper(
            &mut b,
            k,
            4,
            vec![rect_region(Polarity::Dark, -MM, -MM, MM, MM)],
        );
    }
    drill_layer(&mut b, true, drills);
    b
}

fn layers_of_bridge(nl: &PhysicalNetlist) -> Vec<u16> {
    let net = nl.bridge_to_net[0].expect("bridge connected");
    nl.nets[net.0 as usize].copper_layers.clone()
}

#[test]
fn pth_via_bridges_two_layers() {
    let mut b = Board::new("t");
    copper(
        &mut b,
        1,
        2,
        vec![rect_region(Polarity::Dark, -MM, -MM, MM, MM)],
    );
    copper(
        &mut b,
        2,
        2,
        vec![rect_region(Polarity::Dark, -MM, -MM, MM, MM)],
    );
    drill_layer(
        &mut b,
        true,
        vec![drill(p(0, 0), 300_000, true, LayerSpan::ThroughHole, false)],
    );
    let nl = run(&b);
    assert_eq!(nl.nets.len(), 1);
    assert_eq!(nl.nets[0].copper_layers, vec![1, 2]);
    assert_eq!(nl.bridges[0].effective_span, (1, 2));
}

#[test]
fn blind_via_bridges_only_its_span() {
    let b = four_layer_with(vec![drill(
        p(0, 0),
        300_000,
        true,
        LayerSpan::Blind { from: 1, to: 2 },
        false,
    )]);
    let nl = run(&b);
    assert_eq!(layers_of_bridge(&nl), vec![1, 2]);
    assert_eq!(nl.nets.len(), 3);
}

#[test]
fn buried_via_bridges_only_its_span() {
    let b = four_layer_with(vec![drill(
        p(0, 0),
        300_000,
        true,
        LayerSpan::Buried { from: 2, to: 3 },
        false,
    )]);
    let nl = run(&b);
    assert_eq!(layers_of_bridge(&nl), vec![2, 3]);
    assert_eq!(nl.nets.len(), 3);
}

#[test]
fn backdrill_trims_through_via() {
    let b = four_layer_with(vec![
        drill(p(0, 0), 300_000, true, LayerSpan::ThroughHole, false),
        drill(
            p(0, 0),
            500_000,
            false,
            LayerSpan::Backdrill { from: 3, to: 4 },
            true,
        ),
    ]);
    let nl = run(&b);
    assert_eq!(nl.bridges.len(), 1);
    assert_eq!(nl.bridges[0].effective_span, (1, 2));
    assert_eq!(layers_of_bridge(&nl), vec![1, 2]);
    assert_eq!(nl.nets.len(), 3);
}

#[test]
fn cancellation_returns_cancelled() {
    let mut b = Board::new("t");
    copper(&mut b, 1, 1, vec![trace(p(0, 0), p(MM, 0), 100_000)]);
    let res = extract_physical_netlist(
        &b,
        ExtractionConfig::default(),
        &AtomicBool::new(true),
        |_| {},
    );
    assert!(matches!(res, Err(ExtractionError::Cancelled)));
}
