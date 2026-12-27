use std::collections::HashMap;
use std::sync::atomic::AtomicBool;

use pcb_diff::{
    AlignmentOffset, DiffConfig, DiffRegionKind, DrillChangeKind, LayerDiffStatus, LayerPairKind,
    MatchConfidence, ProfileAlignAnchor, StagedLinkCandidate, auto_align_profile,
    compute_drill_diff, diff_boards, diff_layer_pair, match_layers, suggest_staged_links,
};
use pcb_ir::{
    ApertureDef, ApertureId, ApertureShape, ApertureTransform, BBoxNm, Board, BoardProfile,
    CapStyle, Contour, ContourSegment, CopperSide, DrillLayerKind, FilePolarity, Layer, LayerId,
    LayerRole, LayerSpan, MM_NM, MetaId, PointNm, Polarity, Primitive, PrimitiveKind,
};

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

fn make_board_with_layer(layer: Layer, profile_rect: Option<(i64, i64, i64, i64)>) -> Board {
    let mut b = Board::new("test");
    if let Some((x0, y0, x1, y1)) = profile_rect {
        let bbox = BBoxNm::new(PointNm::new(x0, y0), PointNm::new(x1, y1));
        b.profile = Some(BoardProfile {
            outer: rect_contour(x0, y0, x1, y1),
            cutouts: Vec::new(),
            is_closed: true,
            source: Default::default(),
        });
        b.bbox = Some(bbox);
    }
    b.layers.push(layer);
    b
}

#[test]
fn export_churn_invariance_is_identical() {
    let role = LayerRole::Copper {
        index: 1,
        side: CopperSide::Top,
        kind: None,
    };
    let mut la = Layer::new(LayerId(0), "L1".into(), "top_revA.gbr".into(), role);
    la.apertures.push(ApertureDef {
        id: ApertureId(0),
        d_code: 10,
        shape: ApertureShape::Circle {
            diameter_nm: MM_NM,
            hole_diameter_nm: None,
        },
        meta_id: MetaId::NONE,
    });
    // Single merged 10x4 mm pour + two pads
    la.primitives.push(Primitive {
        polarity: Polarity::Dark,
        draw_order: 0,
        meta_id: MetaId::NONE,
        kind: PrimitiveKind::Region {
            contours: vec![rect_contour(0, 0, 10 * MM_NM, 4 * MM_NM)],
        },
    });
    la.primitives.push(Primitive {
        polarity: Polarity::Dark,
        draw_order: 1,
        meta_id: MetaId::NONE,
        kind: PrimitiveKind::Flash {
            aperture_id: ApertureId(0),
            position: PointNm::new(20 * MM_NM, 2 * MM_NM),
            transform: ApertureTransform::IDENTITY,
        },
    });
    la.primitives.push(Primitive {
        polarity: Polarity::Dark,
        draw_order: 2,
        meta_id: MetaId::NONE,
        kind: PrimitiveKind::Flash {
            aperture_id: ApertureId(0),
            position: PointNm::new(25 * MM_NM, 2 * MM_NM),
            transform: ApertureTransform::IDENTITY,
        },
    });

    // Rev B: renumbered aperture D42, reversed draw order, split pour into two touching halves
    let mut lb = Layer::new(LayerId(0), "L1".into(), "top_revB.gbr".into(), role);
    lb.apertures.push(ApertureDef {
        id: ApertureId(0),
        d_code: 42,
        shape: ApertureShape::Circle {
            diameter_nm: MM_NM,
            hole_diameter_nm: None,
        },
        meta_id: MetaId::NONE,
    });
    lb.primitives.push(Primitive {
        polarity: Polarity::Dark,
        draw_order: 0,
        meta_id: MetaId::NONE,
        kind: PrimitiveKind::Flash {
            aperture_id: ApertureId(0),
            position: PointNm::new(25 * MM_NM, 2 * MM_NM),
            transform: ApertureTransform::IDENTITY,
        },
    });
    lb.primitives.push(Primitive {
        polarity: Polarity::Dark,
        draw_order: 1,
        meta_id: MetaId::NONE,
        kind: PrimitiveKind::Region {
            contours: vec![
                rect_contour(0, 0, 5 * MM_NM, 4 * MM_NM),
                rect_contour(5 * MM_NM, 0, 10 * MM_NM, 4 * MM_NM),
            ],
        },
    });
    lb.primitives.push(Primitive {
        polarity: Polarity::Dark,
        draw_order: 2,
        meta_id: MetaId::NONE,
        kind: PrimitiveKind::Flash {
            aperture_id: ApertureId(0),
            position: PointNm::new(20 * MM_NM, 2 * MM_NM),
            transform: ApertureTransform::IDENTITY,
        },
    });

    let ba = make_board_with_layer(la, None);
    let bb = make_board_with_layer(lb, None);
    let cancel = AtomicBool::new(false);
    let summary = diff_boards(
        &ba,
        &bb,
        AlignmentOffset::ZERO,
        &HashMap::new(),
        &DiffConfig::default(),
        &cancel,
    );
    assert_eq!(summary.layer_results.len(), 1);
    assert_eq!(summary.layer_results[0].status, LayerDiffStatus::Identical);
    assert!(summary.layer_results[0].regions.is_empty());
}

#[test]
fn detects_added_removed_and_modified_regions() {
    let role = LayerRole::Copper {
        index: 1,
        side: CopperSide::Top,
        kind: None,
    };
    let mut la = Layer::new(LayerId(0), "L1".into(), "L1.gbr".into(), role);
    la.apertures.push(ApertureDef {
        id: ApertureId(0),
        d_code: 10,
        shape: ApertureShape::Circle {
            diameter_nm: MM_NM,
            hole_diameter_nm: None,
        },
        meta_id: MetaId::NONE,
    });
    // Removed pad at (0, 0)
    la.primitives.push(Primitive {
        polarity: Polarity::Dark,
        draw_order: 0,
        meta_id: MetaId::NONE,
        kind: PrimitiveKind::Flash {
            aperture_id: ApertureId(0),
            position: PointNm::new(0, 0),
            transform: ApertureTransform::IDENTITY,
        },
    });
    // Via at (20mm, 0) that will move by 0.25mm
    la.primitives.push(Primitive {
        polarity: Polarity::Dark,
        draw_order: 1,
        meta_id: MetaId::NONE,
        kind: PrimitiveKind::Flash {
            aperture_id: ApertureId(0),
            position: PointNm::new(20 * MM_NM, 0),
            transform: ApertureTransform::IDENTITY,
        },
    });

    let mut lb = Layer::new(LayerId(0), "L1".into(), "L1.gbr".into(), role);
    lb.apertures = la.apertures.clone();
    // Moved via at (20.25mm, 0)
    lb.primitives.push(Primitive {
        polarity: Polarity::Dark,
        draw_order: 0,
        meta_id: MetaId::NONE,
        kind: PrimitiveKind::Flash {
            aperture_id: ApertureId(0),
            position: PointNm::new(20 * MM_NM + 250_000, 0),
            transform: ApertureTransform::IDENTITY,
        },
    });
    // Added trace far away at (40mm, 10mm) -> (45mm, 10mm)
    lb.primitives.push(Primitive {
        polarity: Polarity::Dark,
        draw_order: 1,
        meta_id: MetaId::NONE,
        kind: PrimitiveKind::TraceSegment {
            start: PointNm::new(40 * MM_NM, 10 * MM_NM),
            end: PointNm::new(45 * MM_NM, 10 * MM_NM),
            width_nm: 300_000,
            cap_style: CapStyle::Round,
        },
    });

    let ba = make_board_with_layer(la, None);
    let bb = make_board_with_layer(lb, None);
    let cancel = AtomicBool::new(false);
    let summary = diff_boards(
        &ba,
        &bb,
        AlignmentOffset::ZERO,
        &HashMap::new(),
        &DiffConfig::default(),
        &cancel,
    );
    let res = &summary.layer_results[0];
    assert_eq!(res.regions.len(), 3);
    assert!(res.regions.iter().any(|r| r.kind == DiffRegionKind::Added));
    assert!(
        res.regions
            .iter()
            .any(|r| r.kind == DiffRegionKind::Removed)
    );
    assert!(
        res.regions
            .iter()
            .any(|r| r.kind == DiffRegionKind::Modified)
    );
}

#[test]
fn negative_copper_plane_antipad_addition_reports_removed_copper() {
    let role = LayerRole::Copper {
        index: 2,
        side: CopperSide::Inner,
        kind: None,
    };
    let mut la = Layer::new(LayerId(0), "GND".into(), "gnd.gbr".into(), role);
    la.file_polarity = FilePolarity::Negative;

    let mut lb = Layer::new(LayerId(0), "GND".into(), "gnd.gbr".into(), role);
    lb.file_polarity = FilePolarity::Negative;
    lb.apertures.push(ApertureDef {
        id: ApertureId(0),
        d_code: 10,
        shape: ApertureShape::Circle {
            diameter_nm: 2 * MM_NM,
            hole_diameter_nm: None,
        },
        meta_id: MetaId::NONE,
    });
    // Adding a dark anti-pad on a negative copper plane REMOVES physical copper
    lb.primitives.push(Primitive {
        polarity: Polarity::Dark,
        draw_order: 0,
        meta_id: MetaId::NONE,
        kind: PrimitiveKind::Flash {
            aperture_id: ApertureId(0),
            position: PointNm::new(5 * MM_NM, 5 * MM_NM),
            transform: ApertureTransform::IDENTITY,
        },
    });

    let ba = make_board_with_layer(la, Some((0, 0, 10 * MM_NM, 10 * MM_NM)));
    let bb = make_board_with_layer(lb, Some((0, 0, 10 * MM_NM, 10 * MM_NM)));
    let cancel = AtomicBool::new(false);
    let summary = diff_boards(
        &ba,
        &bb,
        AlignmentOffset::ZERO,
        &HashMap::new(),
        &DiffConfig::default(),
        &cancel,
    );
    let res = &summary.layer_results[0];
    assert_eq!(res.regions.len(), 1);
    assert_eq!(res.regions[0].kind, DiffRegionKind::Removed);
    assert!(res.regions[0].removed_area_nm2 > 0);
    assert_eq!(res.regions[0].added_area_nm2, 0);
}

#[test]
fn alignment_roundtrip_recovers_shift() {
    let role = LayerRole::Copper {
        index: 1,
        side: CopperSide::Top,
        kind: None,
    };
    let dx = 12_345_000;
    let dy = -6_789_000;

    let mut la = Layer::new(LayerId(0), "L1".into(), "L1.gbr".into(), role);
    la.primitives.push(Primitive {
        polarity: Polarity::Dark,
        draw_order: 0,
        meta_id: MetaId::NONE,
        kind: PrimitiveKind::Region {
            contours: vec![rect_contour(MM_NM, MM_NM, 4 * MM_NM, 4 * MM_NM)],
        },
    });
    let mut lb = Layer::new(LayerId(0), "L1".into(), "L1.gbr".into(), role);
    lb.primitives.push(Primitive {
        polarity: Polarity::Dark,
        draw_order: 0,
        meta_id: MetaId::NONE,
        kind: PrimitiveKind::Region {
            contours: vec![rect_contour(
                MM_NM + dx,
                MM_NM + dy,
                4 * MM_NM + dx,
                4 * MM_NM + dy,
            )],
        },
    });

    let ba = make_board_with_layer(la, Some((0, 0, 20 * MM_NM, 20 * MM_NM)));
    let bb = make_board_with_layer(lb, Some((dx, dy, 20 * MM_NM + dx, 20 * MM_NM + dy)));

    let offset = auto_align_profile(&ba, &bb, ProfileAlignAnchor::BottomLeft).unwrap();
    assert_eq!(
        offset,
        AlignmentOffset {
            dx_nm: -dx,
            dy_nm: -dy
        }
    );

    let cancel = AtomicBool::new(false);
    let summary = diff_boards(
        &ba,
        &bb,
        offset,
        &HashMap::new(),
        &DiffConfig::default(),
        &cancel,
    );
    assert_eq!(summary.layer_results[0].status, LayerDiffStatus::Identical);
}

#[test]
fn drill_diff_detects_added_removed_resized_and_plating_changes() {
    let drl_pth = LayerRole::Drill {
        plated: true,
        mixed_plating: false,
        span: LayerSpan::ThroughHole,
        kind: DrillLayerKind::Drill,
    };
    let mut la = Layer::new(LayerId(0), "PTH".into(), "pth.drl".into(), drl_pth);
    // Removed hole
    la.primitives.push(Primitive {
        polarity: Polarity::Dark,
        draw_order: 0,
        meta_id: MetaId::NONE,
        kind: PrimitiveKind::DrillHit {
            center: PointNm::new(MM_NM, MM_NM),
            finished_diameter_nm: 300_000,
            plated: true,
            span: LayerSpan::ThroughHole,
            is_backdrill: false,
            tool_number: Some(1),
        },
    });
    // Resized hole 0.30 -> 0.25mm
    la.primitives.push(Primitive {
        polarity: Polarity::Dark,
        draw_order: 1,
        meta_id: MetaId::NONE,
        kind: PrimitiveKind::DrillHit {
            center: PointNm::new(5 * MM_NM, MM_NM),
            finished_diameter_nm: 300_000,
            plated: true,
            span: LayerSpan::ThroughHole,
            is_backdrill: false,
            tool_number: Some(1),
        },
    });
    // Plating changed PTH -> NPTH
    la.primitives.push(Primitive {
        polarity: Polarity::Dark,
        draw_order: 2,
        meta_id: MetaId::NONE,
        kind: PrimitiveKind::DrillHit {
            center: PointNm::new(10 * MM_NM, MM_NM),
            finished_diameter_nm: 1_000_000,
            plated: true,
            span: LayerSpan::ThroughHole,
            is_backdrill: false,
            tool_number: Some(2),
        },
    });

    let mut lb = Layer::new(LayerId(0), "PTH".into(), "pth.drl".into(), drl_pth);
    // Resized
    lb.primitives.push(Primitive {
        polarity: Polarity::Dark,
        draw_order: 0,
        meta_id: MetaId::NONE,
        kind: PrimitiveKind::DrillHit {
            center: PointNm::new(5 * MM_NM, MM_NM),
            finished_diameter_nm: 250_000,
            plated: true,
            span: LayerSpan::ThroughHole,
            is_backdrill: false,
            tool_number: Some(1),
        },
    });
    // Plating changed
    lb.primitives.push(Primitive {
        polarity: Polarity::Dark,
        draw_order: 1,
        meta_id: MetaId::NONE,
        kind: PrimitiveKind::DrillHit {
            center: PointNm::new(10 * MM_NM, MM_NM),
            finished_diameter_nm: 1_000_000,
            plated: false,
            span: LayerSpan::ThroughHole,
            is_backdrill: false,
            tool_number: Some(2),
        },
    });
    // Added
    lb.primitives.push(Primitive {
        polarity: Polarity::Dark,
        draw_order: 2,
        meta_id: MetaId::NONE,
        kind: PrimitiveKind::DrillHit {
            center: PointNm::new(15 * MM_NM, MM_NM),
            finished_diameter_nm: 400_000,
            plated: true,
            span: LayerSpan::ThroughHole,
            is_backdrill: false,
            tool_number: Some(3),
        },
    });

    let ba = make_board_with_layer(la, None);
    let bb = make_board_with_layer(lb, None);
    let summary = compute_drill_diff(&ba, &bb, AlignmentOffset::ZERO, &DiffConfig::default());
    assert_eq!(summary.added_count, 1);
    assert_eq!(summary.removed_count, 1);
    assert_eq!(summary.resized_count, 1);
    assert_eq!(summary.attribute_changed_count, 1);
    assert!(summary.items.iter().any(|it| matches!(
        it.kind,
        DrillChangeKind::Resized {
            old_diam_nm: 300_000,
            new_diam_nm: 250_000
        }
    )));
}

#[test]
fn cancellation_aborts_cleanly() {
    let role = LayerRole::Copper {
        index: 1,
        side: CopperSide::Top,
        kind: None,
    };
    let la = Layer::new(LayerId(0), "L1".into(), "L1.gbr".into(), role);
    let lb = Layer::new(LayerId(0), "L1".into(), "L1.gbr".into(), role);
    let ba = make_board_with_layer(la, None);
    let bb = make_board_with_layer(lb, None);
    let pairs = match_layers(&ba, &bb, &HashMap::new());
    let cancel = AtomicBool::new(true);
    let res = diff_layer_pair(
        &ba,
        &bb,
        &pairs[0],
        AlignmentOffset::ZERO,
        &DiffConfig::default(),
        &cancel,
    );
    assert!(matches!(res.status, LayerDiffStatus::Error(_)));
}

#[test]
fn staged_link_suggestions_and_manual_overrides() {
    let mut old = Board::new("old");
    old.layers.push(Layer::new(
        LayerId(0),
        "L1".into(),
        "board_revA_top.gbr".into(),
        LayerRole::Copper {
            index: 1,
            side: CopperSide::Top,
            kind: None,
        },
    ));
    old.layers.push(Layer::new(
        LayerId(1),
        "Custom".into(),
        "keepout_rev1_20250101.gbr".into(),
        LayerRole::Unknown,
    ));

    let staged = vec![
        StagedLinkCandidate {
            filename: "board_revB_top.gbr",
            role: LayerRole::Copper {
                index: 1,
                side: CopperSide::Top,
                kind: None,
            },
        },
        StagedLinkCandidate {
            filename: "keepout_rev2_20250305.gbr",
            role: LayerRole::Unknown,
        },
        StagedLinkCandidate {
            filename: "brand_new_note.gbr",
            role: LayerRole::Unknown,
        },
    ];
    let links = suggest_staged_links(&staged, &old);
    assert_eq!(links, vec![Some(0), Some(1), None]);

    let mut new_b = Board::new("new");
    new_b.layers.push(Layer::new(
        LayerId(0),
        "X".into(),
        "brand_new_note.gbr".into(),
        LayerRole::Unknown,
    ));
    let mut overrides = HashMap::new();
    overrides.insert(0usize, Some(1usize));
    let pairs = match_layers(&old, &new_b, &overrides);
    let matched = pairs
        .iter()
        .find(|p| matches!(p.kind, LayerPairKind::Matched { rev_a: 1, rev_b: 0 }));
    assert!(matched.is_some());
    assert_eq!(matched.unwrap().confidence, MatchConfidence::ManualOverride);
}
