use std::sync::atomic::AtomicBool;

use pcb_ir::{
    ApertureDef, ApertureId, ApertureShape, ApertureTransform, Board, CapStyle, Contour,
    ContourSegment, CopperSide, DrillLayerKind, Layer, LayerId, LayerRole, LayerSpan, MetaId,
    PhysicalNetId, PhysicalNetlist, PointNm, Polarity, Primitive, PrimitiveKind,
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

fn via_pad_board(drill_d: i64) -> Board {
    let mut b = Board::new("via_pads");
    for k in 1..=4u16 {
        let mut prims = vec![prim(
            Polarity::Dark,
            PrimitiveKind::Flash {
                aperture_id: ApertureId(0),
                position: p(0, 0),
                transform: ApertureTransform::default(),
            },
        )];
        if k == 1 || (k == 4 && drill_d < 500_000) {
            prims.push(trace(p(0, 0), p(5 * MM, 0), 200_000));
        }
        copper(&mut b, k, 4, prims);
        b.layers.last_mut().unwrap().apertures.push(ApertureDef {
            id: ApertureId(0),
            d_code: 10,
            shape: ApertureShape::Circle {
                diameter_nm: drill_d + 300_000,
                hole_diameter_nm: None,
            },
            meta_id: MetaId::NONE,
        });
    }
    drill_layer(
        &mut b,
        true,
        vec![drill(p(0, 0), drill_d, true, LayerSpan::ThroughHole, false)],
    );
    b
}

#[test]
fn via_pads_on_inner_layers_are_not_routed() {
    let nl = run(&via_pad_board(300_000));
    assert_eq!(nl.nets.len(), 1);
    assert_eq!(nl.nets[0].copper_layers, vec![1, 2, 3, 4]);
    assert_eq!(nl.nets[0].routed_layers, vec![1, 4]);
}

#[test]
fn outer_tht_pin_counts_as_routed() {
    let nl = run(&via_pad_board(800_000));
    assert_eq!(nl.nets.len(), 1);
    assert_eq!(nl.nets[0].copper_layers, vec![1, 2, 3, 4]);
    assert_eq!(nl.nets[0].routed_layers, vec![1, 4]);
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

// ---------------------------------------------------------------------------
// Verification (PF021–PF023)
// ---------------------------------------------------------------------------

mod verification {
    use pcb_ir::{
        FeatureMeta, LogicalNet, LogicalNetlist, NetKind, NetRef, NetlistPadPoint, NetlistPadShape,
        NetlistPadstack, NetlistSourceKind, ResolvedLayer,
    };

    use super::*;
    use crate::{PreflightFinding, PreflightRuleId, PreflightSeverity};

    fn rect(x0: i64, x1: i64) -> Primitive {
        rect_region(Polarity::Dark, x0, -MM, x1, MM)
    }

    fn tagged(board: &mut Board, mut prim: Primitive, nets: NetRef) -> Primitive {
        prim.meta_id = board.meta.insert(FeatureMeta {
            nets,
            ..FeatureMeta::default()
        });
        prim
    }

    fn named(board: &mut Board, names: &[&str]) -> NetRef {
        NetRef::Nets(
            names
                .iter()
                .map(|n| board.interner.intern(n))
                .collect::<Vec<_>>()
                .into(),
        )
    }

    /// Attach an IPC-D-356 netlist with top-side pads `(net_name, x)`; `"N/C"` is unconnected.
    fn ipc(board: &mut Board, pads: &[(&str, i64)]) {
        let mut nl = LogicalNetlist::default();
        let mut names: Vec<&str> = Vec::new();
        for &(name, x) in pads {
            let net_idx = match names.iter().position(|n| *n == name && name != "N/C") {
                Some(i) => i,
                None => {
                    names.push(name);
                    nl.nets.push(LogicalNet {
                        name: board.interner.intern(name),
                        file_name: None,
                        alias_key: None,
                        net_class: None,
                        kind: if name == "N/C" {
                            NetKind::Unconnected
                        } else {
                            NetKind::Named
                        },
                        padstack_indices: Vec::new(),
                        possibly_truncated: false,
                        tail_truncated: false,
                    });
                    names.len() - 1
                }
            };
            nl.nets[net_idx]
                .padstack_indices
                .push(nl.padstacks.len() as u32);
            nl.padstacks.push(NetlistPadstack {
                net_idx: net_idx as u32,
                component: None,
                pin: None,
                is_via: false,
                is_midpoint: false,
                position_nm: p(x, 0),
                hole: None,
                span: None,
                points: vec![NetlistPadPoint {
                    resolved_layer: ResolvedLayer::Top,
                    pad_shape: NetlistPadShape::Circle {
                        diameter_nm: 500_000,
                    },
                    rotation_udeg: None,
                    rotation_sense_known: true,
                    solder_mask_open: None,
                    format_meta_idx: None,
                }]
                .into(),
                feature_refs: Default::default(),
            });
        }
        board.netlist = Some(nl);
    }

    /// Two isolated top-copper rects at x=0..2 mm and x=10..12 mm.
    fn two_islands() -> Board {
        let mut b = Board::new("t");
        copper(&mut b, 1, 1, vec![rect(0, 2 * MM), rect(10 * MM, 12 * MM)]);
        b
    }

    /// One continuous top-copper rect spanning x=0..12 mm.
    fn one_island() -> Board {
        let mut b = Board::new("t");
        copper(&mut b, 1, 1, vec![rect(0, 12 * MM)]);
        b
    }

    fn verify(b: &Board, target: NetlistVerifyTarget, misaligned: bool) -> Vec<PreflightFinding> {
        verify_netlists(b, &run(b), target, misaligned)
    }

    fn rules(fs: &[PreflightFinding]) -> Vec<PreflightRuleId> {
        fs.iter().map(|f| f.rule_id).collect()
    }

    #[test]
    fn ipc_clean_board_has_no_findings() {
        let mut b = two_islands();
        ipc(&mut b, &[("GND", MM), ("VCC", 11 * MM)]);
        assert!(verify(&b, NetlistVerifyTarget::Auto, false).is_empty());
    }

    #[test]
    fn ipc_open_reports_pf021() {
        let mut b = two_islands();
        ipc(&mut b, &[("GND", MM), ("GND", 11 * MM)]);
        let fs = verify(&b, NetlistVerifyTarget::Ipc356Only, false);
        assert_eq!(rules(&fs), vec![PreflightRuleId::PF021NetlistOpen]);
        assert_eq!(fs[0].severity, PreflightSeverity::Error);
        assert_eq!(fs[0].physical_nets.len(), 2);
        assert!(fs[0].detail.contains("GND") && fs[0].detail.contains("IPC-D-356"));
    }

    #[test]
    fn ipc_short_reports_pf022() {
        let mut b = one_island();
        ipc(&mut b, &[("GND", MM), ("VCC", 11 * MM)]);
        let fs = verify(&b, NetlistVerifyTarget::Auto, false);
        assert_eq!(rules(&fs), vec![PreflightRuleId::PF022NetlistShort]);
        assert_eq!(fs[0].physical_nets.len(), 1);
        assert!(fs[0].title.contains("GND") && fs[0].title.contains("VCC"));
    }

    #[test]
    fn ipc_nc_pad_touching_gnd_does_not_report_pf022() {
        let mut b = one_island();
        ipc(&mut b, &[("GND", MM), ("N/C", 11 * MM)]);
        let fs = verify(&b, NetlistVerifyTarget::Auto, false);
        assert!(
            !rules(&fs).contains(&PreflightRuleId::PF022NetlistShort),
            "N/C pad touching GND pour must not fire PF022: {fs:?}"
        );
    }

    #[test]
    fn ipc_isolated_nc_pad_is_clean() {
        let mut b = two_islands();
        ipc(&mut b, &[("GND", MM), ("N/C", 11 * MM)]);
        assert!(verify(&b, NetlistVerifyTarget::Auto, false).is_empty());
    }

    #[test]
    fn ipc_pad_off_copper_reports_pf023_or_summary() {
        let mut b = two_islands();
        ipc(&mut b, &[("GND", MM), ("VCC", 50 * MM), ("SIG", 60 * MM)]);
        let fs = verify(&b, NetlistVerifyTarget::Auto, false);
        assert_eq!(
            rules(&fs),
            vec![PreflightRuleId::PF023UnmatchedNetlistPad; 2]
        );
        assert!(fs.iter().all(|f| f.severity == PreflightSeverity::Warning));

        let fs = verify(&b, NetlistVerifyTarget::Auto, true);
        assert_eq!(rules(&fs), vec![PreflightRuleId::PF023UnmatchedNetlistPad]);
        assert_eq!(fs[0].severity, PreflightSeverity::Info);
    }

    #[test]
    fn ipc_pad_radius_fallback_matches_near_copper() {
        let mut b = two_islands();
        // Pad center 0.1 mm off the island edge, within its 0.25 mm radius.
        ipc(&mut b, &[("GND", 2 * MM + 100_000)]);
        assert!(verify(&b, NetlistVerifyTarget::Auto, false).is_empty());
    }

    #[test]
    fn x2_open_reports_pf021() {
        let mut b = Board::new("t");
        let gnd = named(&mut b, &["GND"]);
        let prims = vec![
            tagged(&mut b, rect(0, 2 * MM), gnd.clone()),
            tagged(&mut b, rect(10 * MM, 12 * MM), gnd),
        ];
        copper(&mut b, 1, 1, prims);
        let fs = verify(&b, NetlistVerifyTarget::GerberX2Only, false);
        assert_eq!(rules(&fs), vec![PreflightRuleId::PF021NetlistOpen]);
        assert_eq!(fs[0].affected_features.len(), 2);
        assert!(fs[0].detail.contains("Gerber X2"));
    }

    #[test]
    fn x2_short_reports_pf022() {
        let mut b = Board::new("t");
        let gnd = named(&mut b, &["GND"]);
        let vcc = named(&mut b, &["VCC"]);
        let prims = vec![
            tagged(&mut b, rect(0, 6 * MM), gnd),
            tagged(&mut b, rect(5 * MM, 12 * MM), vcc),
        ];
        copper(&mut b, 1, 1, prims);
        let fs = verify(&b, NetlistVerifyTarget::Auto, false);
        assert_eq!(rules(&fs), vec![PreflightRuleId::PF022NetlistShort]);
        assert!(fs[0].title.contains("GND") && fs[0].title.contains("VCC"));
    }

    #[test]
    fn x2_no_connect_short_reports_pf022() {
        let mut b = Board::new("t");
        let gnd = named(&mut b, &["GND"]);
        let prims = vec![
            tagged(&mut b, rect(0, 6 * MM), gnd),
            tagged(&mut b, rect(5 * MM, 12 * MM), NetRef::NoConnect),
        ];
        copper(&mut b, 1, 1, prims);
        let fs = verify(&b, NetlistVerifyTarget::Auto, false);
        assert_eq!(rules(&fs), vec![PreflightRuleId::PF022NetlistShort]);
        assert!(fs[0].title.contains("N/C"));
    }

    #[test]
    fn x2_net_tie_is_not_a_short() {
        let mut b = Board::new("t");
        let gnd = named(&mut b, &["GND"]);
        let agnd = named(&mut b, &["AGND"]);
        let tie = named(&mut b, &["GND", "AGND"]);
        let prims = vec![
            tagged(&mut b, rect(0, 4 * MM), gnd),
            tagged(&mut b, rect(8 * MM, 12 * MM), agnd),
            tagged(&mut b, rect(3 * MM, 9 * MM), tie),
        ];
        copper(&mut b, 1, 1, prims);
        assert!(verify(&b, NetlistVerifyTarget::Auto, false).is_empty());
    }

    #[test]
    fn detects_both_sources_and_all_runs_both() {
        let mut b = Board::new("t");
        let gnd = named(&mut b, &["GND"]);
        let prims = vec![
            tagged(&mut b, rect(0, 2 * MM), gnd.clone()),
            tagged(&mut b, rect(10 * MM, 12 * MM), gnd),
        ];
        copper(&mut b, 1, 1, prims);
        ipc(&mut b, &[("GND", MM), ("GND", 11 * MM)]);

        let detected = detect_logical_sources(&b);
        assert_eq!(
            detected,
            vec![
                DetectedNetlistSource {
                    source: LogicalNetlistSource::Ipc356,
                    net_count: 1
                },
                DetectedNetlistSource {
                    source: LogicalNetlistSource::GerberX2,
                    net_count: 1
                },
            ]
        );

        let all = verify(&b, NetlistVerifyTarget::All, false);
        assert_eq!(all.len(), 2);
        assert!(all[0].title.starts_with("[IPC-D-356]"));
        assert!(all[1].title.starts_with("[Gerber X2]"));

        let auto = verify(&b, NetlistVerifyTarget::Auto, false);
        assert_eq!(auto.len(), 1);
        assert!(!auto[0].title.starts_with('['));
    }

    #[test]
    fn ipc_multiple_nc_pads_on_one_island_are_not_a_short() {
        let mut b = one_island();
        ipc(&mut b, &[("N/C", MM), ("N/C", 11 * MM)]);
        let nl = b.netlist.as_ref().unwrap();
        assert_eq!(nl.nets.len(), 2, "each N/C pad gets its own $NC_n net");
        let fs = verify(&b, NetlistVerifyTarget::Auto, false);
        assert!(
            !rules(&fs).contains(&PreflightRuleId::PF022NetlistShort),
            "{fs:?}"
        );

        // Two distinct Named nets on the same island with an N/C pad still report PF022
        // for the 2 connected nets only (N/C is excluded from the short).
        let mut b = one_island();
        ipc(&mut b, &[("N/C", MM), ("GND", 5 * MM), ("VCC", 11 * MM)]);
        let fs = verify(&b, NetlistVerifyTarget::Auto, false);
        assert_eq!(rules(&fs), vec![PreflightRuleId::PF022NetlistShort]);
        assert!(fs[0].title.contains("GND") && fs[0].title.contains("VCC"));
        assert!(!fs[0].title.contains("N/C"), "{}", fs[0].title);
        assert!(fs[0].detail.contains("connects 2 "), "{}", fs[0].detail);
        assert!(!fs[0].detail.contains("N/C"), "{}", fs[0].detail);
    }

    #[test]
    fn odbpp_source_label_used_in_pf021_pf022_pf023_and_all_tag() {
        // PF021 (open)
        let mut b = two_islands();
        ipc(&mut b, &[("GND", MM), ("GND", 11 * MM)]);
        b.netlist.as_mut().unwrap().source_kind = Some(NetlistSourceKind::OdbPP);
        let fs = verify(&b, NetlistVerifyTarget::Auto, false);
        assert_eq!(rules(&fs), vec![PreflightRuleId::PF021NetlistOpen]);
        assert!(fs[0].detail.contains("ODB++"), "{}", fs[0].detail);
        assert!(!fs[0].detail.contains("IPC-D-356"), "{}", fs[0].detail);

        // PF022 (short)
        let mut b = one_island();
        ipc(&mut b, &[("GND", MM), ("VCC", 11 * MM)]);
        b.netlist.as_mut().unwrap().source_kind = Some(NetlistSourceKind::OdbPP);
        let fs = verify(&b, NetlistVerifyTarget::Auto, false);
        assert_eq!(rules(&fs), vec![PreflightRuleId::PF022NetlistShort]);
        assert!(fs[0].detail.contains("ODB++"), "{}", fs[0].detail);
        assert!(!fs[0].detail.contains("IPC-D-356"), "{}", fs[0].detail);

        // PF023 (unmatched pad — both individual warning and misaligned summary)
        let mut b = two_islands();
        ipc(&mut b, &[("GND", MM), ("VCC", 50 * MM)]);
        b.netlist.as_mut().unwrap().source_kind = Some(NetlistSourceKind::OdbPP);
        let fs = verify(&b, NetlistVerifyTarget::Auto, false);
        assert_eq!(rules(&fs), vec![PreflightRuleId::PF023UnmatchedNetlistPad]);
        assert!(fs[0].detail.contains("ODB++"), "{}", fs[0].detail);
        assert!(!fs[0].detail.contains("IPC-D-356"), "{}", fs[0].detail);

        let fs = verify(&b, NetlistVerifyTarget::Auto, true);
        assert_eq!(rules(&fs), vec![PreflightRuleId::PF023UnmatchedNetlistPad]);
        assert!(fs[0].detail.contains("ODB++"), "{}", fs[0].detail);
        assert!(!fs[0].detail.contains("IPC-D-356"), "{}", fs[0].detail);

        // NetlistVerifyTarget::All tag with Gerber X2 present
        let mut b = Board::new("t");
        let gnd = named(&mut b, &["GND"]);
        let prims = vec![
            tagged(&mut b, rect(0, 2 * MM), gnd.clone()),
            tagged(&mut b, rect(10 * MM, 12 * MM), gnd),
        ];
        copper(&mut b, 1, 1, prims);
        ipc(&mut b, &[("GND", MM), ("GND", 11 * MM)]);
        b.netlist.as_mut().unwrap().source_kind = Some(NetlistSourceKind::OdbPP);
        let all = verify(&b, NetlistVerifyTarget::All, false);
        assert_eq!(all.len(), 2);
        assert!(all[0].title.starts_with("[ODB++]"), "{}", all[0].title);
        assert!(all[1].title.starts_with("[Gerber X2]"), "{}", all[1].title);
    }

    #[test]
    fn ipc_non_identity_registration_is_applied() {
        // File-space pads at (1, 0) and (11, 0) mm -> 90° CW -> (0, -1) / (0, -11) mm
        // -> offset (+5, +5) mm -> board-space (5, 4) / (5, -6) mm.
        let mut b = Board::new("t");
        copper(
            &mut b,
            1,
            1,
            vec![
                rect_region(Polarity::Dark, 4 * MM, 3 * MM, 6 * MM, 5 * MM),
                rect_region(Polarity::Dark, 4 * MM, -7 * MM, 6 * MM, -5 * MM),
            ],
        );
        let registration = pcb_ir::NetlistRegistration {
            offset_nm: p(5 * MM, 5 * MM),
            rotation_cw_deg: 90,
            ..pcb_ir::NetlistRegistration::identity()
        };

        ipc(&mut b, &[("GND", MM), ("VCC", 11 * MM)]);
        b.netlist.as_mut().unwrap().registration = registration;
        assert!(verify(&b, NetlistVerifyTarget::Auto, false).is_empty());

        ipc(&mut b, &[("GND", MM), ("GND", 11 * MM)]);
        b.netlist.as_mut().unwrap().registration = registration;
        let fs = verify(&b, NetlistVerifyTarget::Auto, false);
        assert_eq!(rules(&fs), vec![PreflightRuleId::PF021NetlistOpen]);

        // Without registration the pads miss the copper entirely.
        b.netlist.as_mut().unwrap().registration = pcb_ir::NetlistRegistration::identity();
        let fs = verify(&b, NetlistVerifyTarget::Auto, false);
        assert_eq!(
            rules(&fs),
            vec![PreflightRuleId::PF023UnmatchedNetlistPad; 2]
        );
    }

    #[test]
    fn pf022_names_are_capped_in_title_and_detail() {
        let mut b = one_island();
        let names: Vec<String> = (0..25).map(|i| format!("N{i:02}")).collect();
        let pads: Vec<(&str, i64)> = names
            .iter()
            .enumerate()
            .map(|(i, n)| (n.as_str(), MM / 2 + i as i64 * 400_000))
            .collect();
        ipc(&mut b, &pads);
        let fs = verify(&b, NetlistVerifyTarget::Auto, false);
        assert_eq!(rules(&fs), vec![PreflightRuleId::PF022NetlistShort]);
        let f = &fs[0];
        assert!(
            f.title.contains("N00, N01, N02, N03, … (+21 more)"),
            "{}",
            f.title
        );
        assert!(!f.title.contains("N04"));
        assert!(f.detail.contains("N19, … (+5 more)"), "{}", f.detail);
        assert!(!f.detail.contains("N20"));
        assert!(f.detail.contains("connects 25"));
    }

    #[test]
    fn x2_trace_split_by_npth_reports_pf021() {
        let mut b = Board::new("t");
        let gnd = named(&mut b, &["GND"]);
        let t = tagged(&mut b, trace(p(0, 0), p(10 * MM, 0), 200_000), gnd);
        copper(&mut b, 1, 1, vec![t]);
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
        let fs = verify(&b, NetlistVerifyTarget::GerberX2Only, false);
        assert_eq!(rules(&fs), vec![PreflightRuleId::PF021NetlistOpen]);
        assert_eq!(fs[0].physical_nets.len(), 2);
    }

    #[test]
    fn all_target_with_single_source_has_no_prefix() {
        let mut b = two_islands();
        ipc(&mut b, &[("GND", MM), ("GND", 11 * MM)]);
        let fs = verify(&b, NetlistVerifyTarget::All, false);
        assert_eq!(rules(&fs), vec![PreflightRuleId::PF021NetlistOpen]);
        assert!(!fs[0].title.starts_with('['), "{}", fs[0].title);
    }

    #[test]
    fn net_at_copper_layer_falls_back_to_plated_bridge() {
        // Annular rings (copper removed inside r = 0.2 mm) bridged by a 0.6 mm plated hole.
        let mut b = Board::new("t");
        for k in 1..=2 {
            copper(
                &mut b,
                k,
                2,
                vec![
                    rect_region(Polarity::Dark, -MM, -MM, MM, MM),
                    rect_region(Polarity::Clear, -200_000, -200_000, 200_000, 200_000),
                ],
            );
        }
        drill_layer(
            &mut b,
            true,
            vec![drill(p(0, 0), 600_000, true, LayerSpan::ThroughHole, false)],
        );
        ipc(&mut b, &[("GND", 0)]);
        let nl = run(&b);
        assert_eq!(nl.nets.len(), 1);
        let bridge_net = nl.bridge_to_net[0].expect("bridge connected");

        let li = 0;
        assert_eq!(nl.net_at_point(li, p(0, 0)), None);
        assert_eq!(nl.net_at_copper_layer(li, 1, p(0, 0)), Some(bridge_net));
        assert_eq!(nl.net_at_copper_layer(1, 2, p(0, 0)), Some(bridge_net));
        // Outside the hole and the copper ring.
        assert_eq!(nl.net_at_copper_layer(li, 1, p(5 * MM, 0)), None);
        // Name resolution uses the bridge fallback for the IPC-D-356 pad inside the hole.
        assert_eq!(nl.nets[0].resolved_name.as_deref(), Some("GND"));
    }

    #[test]
    fn gap_50um_with_1um_tolerance_stays_separate() {
        // Regression test: segment_to_segment_closest returns linear distance_nm (not squared),
        // so a 50 µm gap must NEVER merge under a 1 µm (1_000 nm) tolerance.
        let mut b = Board::new("linear_tol");
        copper(
            &mut b,
            1,
            1,
            vec![
                rect_region(Polarity::Dark, 0, 0, MM, MM),
                rect_region(Polarity::Dark, MM + 50_000, 0, 2 * MM + 50_000, MM),
            ],
        );
        let nl = extract_physical_netlist(
            &b,
            ExtractionConfig {
                arc_tol_nm: 1_000,
                touch_tolerance_nm: 1_000,
            },
            &AtomicBool::new(false),
            |_| {},
        )
        .unwrap();
        assert_eq!(nl.nets.len(), 2, "50 µm gap must remain two separate nets");
    }

    #[test]
    fn inner_via_pad_inside_plane_antipad_is_not_routed() {
        // Regression test: an inner-layer plane drawn as Dark Region -> Clear anti-pad Flash
        // -> Dark via-pad Flash must NOT attribute the plane Region to the via-pad island.
        let mut b = Board::new("plane_antipad");
        copper(&mut b, 1, 3, vec![trace(p(0, 0), p(2 * MM, 0), 200_000)]);
        copper(
            &mut b,
            2,
            3,
            vec![
                rect_region(Polarity::Dark, -5 * MM, -5 * MM, 5 * MM, 5 * MM),
                prim(
                    Polarity::Clear,
                    PrimitiveKind::Flash {
                        position: p(0, 0),
                        aperture_id: ApertureId(0),
                        transform: ApertureTransform::IDENTITY,
                    },
                ),
                prim(
                    Polarity::Dark,
                    PrimitiveKind::Flash {
                        position: p(0, 0),
                        aperture_id: ApertureId(1),
                        transform: ApertureTransform::IDENTITY,
                    },
                ),
            ],
        );
        b.layers[1].apertures.push(ApertureDef {
            id: ApertureId(0),
            d_code: 10,
            shape: ApertureShape::Circle {
                diameter_nm: 900_000,
                hole_diameter_nm: None,
            },
            meta_id: MetaId::NONE,
        });
        b.layers[1].apertures.push(ApertureDef {
            id: ApertureId(1),
            d_code: 11,
            shape: ApertureShape::Circle {
                diameter_nm: 400_000,
                hole_diameter_nm: None,
            },
            meta_id: MetaId::NONE,
        });
        copper(&mut b, 3, 3, vec![trace(p(0, 0), p(0, 2 * MM), 200_000)]);
        drill_layer(
            &mut b,
            true,
            vec![drill(p(0, 0), 200_000, true, LayerSpan::ThroughHole, false)],
        );

        let nl = extract_physical_netlist(
            &b,
            ExtractionConfig::default(),
            &AtomicBool::new(false),
            |_| {},
        )
        .unwrap();
        let via_net = nl
            .nets
            .iter()
            .find(|n| !n.bridge_indices.is_empty())
            .expect("via net");
        assert_eq!(via_net.copper_layers, vec![1, 2, 3]);
        assert_eq!(via_net.routed_layers, vec![1, 3]);
    }
}
