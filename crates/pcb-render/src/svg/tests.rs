use super::path_fmt::push_num;
use super::*;
use pcb_ir::{
    ApertureDef, ApertureId, ApertureShape, ApertureTransform, BlockDef, BlockId, BoardProfile,
    CapStyle, Contour, ContourSegment, CopperSide, LayerId, LayerSpan, MacroGeometry, MetaId,
    MirrorMode, PolygonNm, Primitive, PrimitiveKind, Side,
};

/// Lightweight XML tag balance checker verifying every open tag matches its close tag.
fn assert_xml_balanced(xml: &str) {
    let mut stack: Vec<String> = Vec::new();
    let bytes = xml.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }
        let start = i + 1;
        let mut j = start;
        let mut in_quote: Option<u8> = None;
        while j < bytes.len() {
            let b = bytes[j];
            if let Some(q) = in_quote {
                if b == q {
                    in_quote = None;
                }
            } else if b == b'"' || b == b'\'' {
                in_quote = Some(b);
            } else if b == b'>' {
                break;
            }
            j += 1;
        }
        assert!(j < bytes.len(), "unterminated XML tag");
        let inner = &xml[start..j];
        if inner.starts_with('?') || inner.starts_with('!') {
            i = j + 1;
            continue;
        }
        if let Some(rest) = inner.strip_prefix('/') {
            let name = rest.split_whitespace().next().unwrap_or("");
            let popped = stack.pop().expect("unexpected closing tag");
            assert_eq!(popped, name, "mismatched XML tag");
        } else {
            let self_closing = inner.ends_with('/');
            let name = inner
                .trim_end_matches('/')
                .split_whitespace()
                .next()
                .unwrap_or("");
            assert!(!name.is_empty(), "empty XML tag name");
            if !self_closing {
                stack.push(name.to_string());
            }
        }
        i = j + 1;
    }
    assert!(stack.is_empty(), "unclosed XML tags: {stack:?}");
}

fn mm(v: f64) -> i64 {
    (v * MM_NM as f64).round() as i64
}

fn pt(x_mm: f64, y_mm: f64) -> PointNm {
    PointNm::new(mm(x_mm), mm(y_mm))
}

fn rect_profile(w_mm: f64, h_mm: f64) -> BoardProfile {
    let corners = [pt(0.0, 0.0), pt(w_mm, 0.0), pt(w_mm, h_mm), pt(0.0, h_mm)];
    BoardProfile {
        outer: Contour {
            segments: vec![
                ContourSegment::Line {
                    start: corners[0],
                    end: corners[1],
                },
                ContourSegment::Line {
                    start: corners[1],
                    end: corners[2],
                },
                ContourSegment::Line {
                    start: corners[2],
                    end: corners[3],
                },
                ContourSegment::Line {
                    start: corners[3],
                    end: corners[0],
                },
            ],
        },
        cutouts: Vec::new(),
        is_closed: true,
        source: Default::default(),
    }
}

fn make_board_with_all_primitives() -> Board {
    let mut board = Board::new("TestBoard");
    board.profile = Some(rect_profile(20.0, 10.0));
    let sym = board.interner.intern("TEST_MACRO");

    let mut layer = Layer::new(
        LayerId(0),
        "Top <Copper> & \"Pads\"".into(),
        "top.gtl".into(),
        LayerRole::Copper {
            index: 1,
            side: CopperSide::Top,
            kind: None,
        },
    );
    layer.display = LayerDisplay {
        color_rgb: [0xD4, 0xA0, 0x20],
        opacity: 0.9,
        visible: true,
        render_mask_film: false,
        inverted: false,
    };
    layer.bbox = Some(BBoxNm::new(pt(0.0, 0.0), pt(20.0, 10.0)));
    layer.apertures = vec![
        ApertureDef {
            id: ApertureId(0),
            d_code: 10,
            shape: ApertureShape::Circle {
                diameter_nm: mm(2.0),
                hole_diameter_nm: Some(mm(0.8)),
            },
            meta_id: MetaId::NONE,
        },
        ApertureDef {
            id: ApertureId(1),
            d_code: 11,
            shape: ApertureShape::Rectangle {
                width_nm: mm(3.0),
                height_nm: mm(1.5),
                hole_diameter_nm: Some(mm(0.5)),
            },
            meta_id: MetaId::NONE,
        },
        ApertureDef {
            id: ApertureId(2),
            d_code: 12,
            shape: ApertureShape::Obround {
                width_nm: mm(4.0),
                height_nm: mm(2.0),
                hole_diameter_nm: Some(mm(0.6)),
            },
            meta_id: MetaId::NONE,
        },
        ApertureDef {
            id: ApertureId(3),
            d_code: 13,
            shape: ApertureShape::Polygon {
                outer_diameter_nm: mm(2.4),
                vertices: 6,
                rotation_udeg: 0,
                hole_diameter_nm: Some(mm(0.5)),
            },
            meta_id: MetaId::NONE,
        },
        ApertureDef {
            id: ApertureId(4),
            d_code: 14,
            shape: ApertureShape::Macro(MacroGeometry {
                template_name: sym,
                polygons: vec![PolygonNm {
                    outer: vec![pt(-1.0, -1.0), pt(1.0, -1.0), pt(1.0, 1.0), pt(-1.0, 1.0)],
                    holes: vec![vec![
                        pt(-0.4, -0.4),
                        pt(0.4, -0.4),
                        pt(0.4, 0.4),
                        pt(-0.4, 0.4),
                    ]],
                }],
            }),
            meta_id: MetaId::NONE,
        },
        ApertureDef {
            id: ApertureId(5),
            d_code: 15,
            shape: ApertureShape::Obround {
                width_nm: mm(1.0),
                height_nm: mm(2.0),
                hole_diameter_nm: None,
            },
            meta_id: MetaId::NONE,
        },
    ];

    layer.blocks.push(BlockDef {
        id: BlockId(0),
        d_code: Some(100),
        primitives: vec![Primitive {
            polarity: Polarity::Dark,
            draw_order: 0,
            meta_id: MetaId::NONE,
            kind: PrimitiveKind::Flash {
                aperture_id: ApertureId(0),
                position: pt(1.0, 0.0),
                transform: ApertureTransform::IDENTITY,
            },
        }],
        bbox: None,
    });

    let mut draw_order = 0u32;
    let mut push = |polarity, kind| {
        layer.primitives.push(Primitive {
            polarity,
            draw_order,
            meta_id: MetaId::NONE,
            kind,
        });
        draw_order += 1;
    };

    for ap in 0..6u32 {
        push(
            Polarity::Dark,
            PrimitiveKind::Flash {
                aperture_id: ApertureId(ap),
                position: pt(2.0 + ap as f64 * 2.5, 5.0),
                transform: if ap == 1 {
                    ApertureTransform {
                        scale_ppm: 1_500_000,
                        mirror: MirrorMode::X,
                        rotation_udeg: 45_000_000,
                    }
                } else {
                    ApertureTransform::IDENTITY
                },
            },
        );
    }
    push(
        Polarity::Dark,
        PrimitiveKind::TraceSegment {
            start: pt(1.0, 1.0),
            end: pt(8.0, 1.0),
            width_nm: mm(0.25),
            cap_style: CapStyle::Square,
        },
    );
    // CW arc
    push(
        Polarity::Dark,
        PrimitiveKind::TraceArc {
            start: pt(10.0, 2.0),
            end: pt(12.0, 4.0),
            center: pt(12.0, 2.0),
            clockwise: true,
            full_circle: false,
            width_nm: mm(0.2),
        },
    );
    // CCW arc
    push(
        Polarity::Dark,
        PrimitiveKind::TraceArc {
            start: pt(12.0, 2.0),
            end: pt(10.0, 4.0),
            center: pt(10.0, 2.0),
            clockwise: false,
            full_circle: false,
            width_nm: mm(0.2),
        },
    );
    // Full-circle arc
    push(
        Polarity::Dark,
        PrimitiveKind::TraceArc {
            start: pt(16.0, 5.0),
            end: pt(16.0, 5.0),
            center: pt(15.0, 5.0),
            clockwise: false,
            full_circle: true,
            width_nm: mm(0.15),
        },
    );
    // Region with line + arc segments
    push(
        Polarity::Dark,
        PrimitiveKind::Region {
            contours: vec![Contour {
                segments: vec![
                    ContourSegment::Line {
                        start: pt(1.0, 7.0),
                        end: pt(4.0, 7.0),
                    },
                    ContourSegment::Arc {
                        start: pt(4.0, 7.0),
                        end: pt(4.0, 9.0),
                        center: pt(4.0, 8.0),
                        clockwise: false,
                        full_circle: false,
                    },
                    ContourSegment::Line {
                        start: pt(4.0, 9.0),
                        end: pt(1.0, 9.0),
                    },
                    ContourSegment::Line {
                        start: pt(1.0, 9.0),
                        end: pt(1.0, 7.0),
                    },
                ],
            }],
        },
    );
    // DrillHit and DrillSlot
    push(
        Polarity::Dark,
        PrimitiveKind::DrillHit {
            center: pt(5.0, 2.0),
            finished_diameter_nm: mm(0.8),
            plated: true,
            span: LayerSpan::ThroughHole,
            is_backdrill: false,
            tool_number: Some(1),
        },
    );
    push(
        Polarity::Dark,
        PrimitiveKind::DrillSlot {
            path: vec![
                ContourSegment::Line {
                    start: pt(6.0, 2.0),
                    end: pt(8.0, 2.0),
                },
                ContourSegment::Arc {
                    start: pt(8.0, 2.0),
                    end: pt(9.0, 3.0),
                    center: pt(8.0, 3.0),
                    clockwise: false,
                    full_circle: false,
                },
            ],
            width_nm: mm(0.6),
            plated: false,
            span: LayerSpan::ThroughHole,
            tool_number: Some(2),
        },
    );
    // BlockInstance with polarity inversion
    push(
        Polarity::Dark,
        PrimitiveKind::BlockInstance {
            block_id: BlockId(0),
            offset: pt(14.0, 8.0),
            transform: ApertureTransform {
                scale_ppm: 1_000_000,
                mirror: MirrorMode::None,
                rotation_udeg: 90_000_000,
            },
            invert_polarity: true,
        },
    );

    board.layers.push(layer);
    board
}

fn export_to_string(board: &Board, displays: &[LayerDisplay], opts: &SvgExportOptions) -> String {
    let mut buf = Vec::new();
    export_board_svg(board, displays, opts, &mut buf).expect("svg export should succeed");
    let s = String::from_utf8(buf).expect("valid utf-8");
    assert_xml_balanced(&s);
    s
}

#[test]
fn number_formatting_strips_zeros_and_neg_zero() {
    let mut s = String::new();
    for (v, expected) in [
        (12.5000, "12.5"),
        (-0.0000, "0"),
        (-0.00001, "0"),
        (0.0, "0"),
        (3.0, "3"),
        (-1.23456, "-1.2346"),
        (0.0001, "0.0001"),
        (f64::NAN, "0"),
    ] {
        s.clear();
        push_num(&mut s, v);
        assert_eq!(s, expected, "value={v}");
    }
}

#[test]
fn native_export_covers_all_apertures_primitives_and_mask() {
    let board = make_board_with_all_primitives();
    let opts = SvgExportOptions {
        region: ExportRegion::FullBoard { margin_mm: 0.0 },
        background: ExportBackground::Solid([0x10, 0x20, 0x30]),
        ..SvgExportOptions::default()
    };
    let svg = export_to_string(&board, &[], &opts);

    assert!(svg.contains("width=\"20mm\" height=\"10mm\" viewBox=\"0 0 20 10\""));
    assert!(svg.contains("<clipPath id=\"viewport-clip\">"));
    assert!(svg.contains("fill=\"#102030\""));
    assert!(svg.contains("data-name=\"Top &lt;Copper&gt; &amp; &quot;Pads&quot;\""));
    assert!(svg.contains("data-role=\"copper-top-1\""));

    // All 6 aperture defs (no hardcoded fill on defs shapes).
    for ap in 0..6 {
        assert!(svg.contains(&format!("id=\"l0-ap{ap}\"")), "missing ap{ap}");
    }
    assert!(svg.contains("fill-rule=\"evenodd\""));
    assert!(svg.contains("rx=\"0.5\" ry=\"0.5\""));
    assert!(svg.contains("stroke-linecap=\"square\""));
    assert!(svg.contains("stroke-linecap=\"round\""));
    assert!(svg.contains("rotate(-45) scale(-1.5,1.5)"));
    // BlockInstance invert_polarity: true triggers <mask> and emits a black cutout flash.
    assert!(svg.contains("<mask id=\"mask-layer-0\""));
    assert!(svg.contains("fill=\"black\""));
    assert!(svg.contains("mask=\"url(#mask-layer-0)\""));
    // Transformed block flash at (14, 8) + rot90((1, 0)) = (14, 9) -> SVG (14, 1).
    assert!(svg.contains("translate(14,1) rotate(-90)"));
    // Transparent full-circle arc produces two A commands.
    assert!(svg.contains("M16 5A1 1 0 0 0 14 5A1 1 0 0 0 16 5"));
    assert_no_negative_zero(&svg);
}

fn assert_no_negative_zero(svg: &str) {
    for (idx, _) in svg.match_indices("-0") {
        let prev = svg[..idx].chars().next_back();
        if prev.is_some_and(|c| c.is_ascii_alphanumeric()) {
            continue;
        }
        let next = svg[idx + 2..].chars().next();
        assert_eq!(
            next,
            Some('.'),
            "found unexpected -0 token in SVG around: {:?}",
            &svg[idx.saturating_sub(8)..(idx + 12).min(svg.len())]
        );
    }
}

#[test]
fn dark_only_layer_omits_mask_and_transparent_omits_bg() {
    let mut board = Board::new("Simple");
    board.profile = Some(rect_profile(10.0, 5.0));
    let mut layer = Layer::new(
        LayerId(0),
        "Silk".into(),
        "silk.gto".into(),
        LayerRole::Silkscreen {
            side: Side::Top,
            index: 1,
        },
    );
    layer.primitives.push(Primitive {
        polarity: Polarity::Dark,
        draw_order: 0,
        meta_id: MetaId::NONE,
        kind: PrimitiveKind::TraceSegment {
            start: pt(1.0, 1.0),
            end: pt(9.0, 1.0),
            width_nm: mm(0.2),
            cap_style: CapStyle::Round,
        },
    });
    board.layers.push(layer);

    let svg = export_to_string(
        &board,
        &[],
        &SvgExportOptions {
            region: ExportRegion::FullBoard { margin_mm: 0.0 },
            background: ExportBackground::Transparent,
            ..SvgExportOptions::default()
        },
    );
    assert!(!svg.contains("<mask"));
    assert!(!svg.contains("fill=\"#000000\""));
    assert!(svg.contains("stroke=\"#dcb43c\""));
}

#[test]
fn inverted_and_render_mask_film_cancel_and_flip_x_reverses_arc() {
    let mut board = Board::new("Mask");
    board.profile = Some(rect_profile(10.0, 10.0));
    let mut layer = Layer::new(
        LayerId(0),
        "GTS".into(),
        "top.gts".into(),
        LayerRole::SolderMask {
            side: Side::Top,
            index: 1,
        },
    );
    layer.file_polarity = FilePolarity::Negative;
    layer.primitives.push(Primitive {
        polarity: Polarity::Dark,
        draw_order: 0,
        meta_id: MetaId::NONE,
        kind: PrimitiveKind::TraceArc {
            start: pt(5.0, 2.0),
            end: pt(8.0, 5.0),
            center: pt(5.0, 5.0),
            clockwise: false,
            full_circle: false,
            width_nm: mm(0.2),
        },
    });
    board.layers.push(layer);

    // render_mask_film alone -> inverted mask with BoardProfile white base + black dark arc.
    let disp_film = [LayerDisplay {
        render_mask_film: true,
        inverted: false,
        ..LayerDisplay::default()
    }];
    let svg_film = export_to_string(
        &board,
        &disp_film,
        &SvgExportOptions {
            region: ExportRegion::FullBoard { margin_mm: 0.0 },
            ..SvgExportOptions::default()
        },
    );
    assert!(svg_film.contains("<mask id=\"mask-layer-0\""));
    assert!(svg_film.contains("<path fill=\"white\" fill-rule=\"evenodd\""));
    assert!(svg_film.contains("stroke=\"black\""));
    assert!(svg_film.contains("A3 3 0 0 0 8 5"));

    // Both render_mask_film AND inverted -> cancel out to normal polarity (no <mask>).
    let disp_both = [LayerDisplay {
        render_mask_film: true,
        inverted: true,
        ..LayerDisplay::default()
    }];
    let svg_both = export_to_string(
        &board,
        &disp_both,
        &SvgExportOptions {
            region: ExportRegion::FullBoard { margin_mm: 0.0 },
            ..SvgExportOptions::default()
        },
    );
    assert!(!svg_both.contains("<mask"));

    // flipped_x flips sweep flag (0 -> 1) and mirrors X (5 -> 5, 8 -> 2).
    let svg_flipped = export_to_string(
        &board,
        &disp_both,
        &SvgExportOptions {
            region: ExportRegion::FullBoard { margin_mm: 0.0 },
            flipped_x: true,
            ..SvgExportOptions::default()
        },
    );
    assert!(svg_flipped.contains("A3 3 0 0 1 2 5"));
}

#[test]
fn hidden_layers_and_hairline_width_behavior() {
    let mut board = Board::new("Roles");
    board.profile = Some(rect_profile(10.0, 10.0));

    let mut outline = Layer::new(
        LayerId(0),
        "Outline".into(),
        "edge.gm1".into(),
        LayerRole::Outline { edge_plated: false },
    );
    outline.display.visible = false;
    outline.primitives.push(Primitive {
        polarity: Polarity::Dark,
        draw_order: 0,
        meta_id: MetaId::NONE,
        kind: PrimitiveKind::TraceSegment {
            start: pt(0.0, 0.0),
            end: pt(10.0, 0.0),
            width_nm: 0,
            cap_style: CapStyle::Round,
        },
    });

    let mut copper = Layer::new(
        LayerId(1),
        "Copper".into(),
        "top.gtl".into(),
        LayerRole::Copper {
            index: 1,
            side: CopperSide::Top,
            kind: None,
        },
    );
    copper.primitives.push(Primitive {
        polarity: Polarity::Dark,
        draw_order: 0,
        meta_id: MetaId::NONE,
        kind: PrimitiveKind::TraceSegment {
            start: pt(0.0, 5.0),
            end: pt(10.0, 5.0),
            width_nm: 0,
            cap_style: CapStyle::Round,
        },
    });
    board.layers.push(outline);
    board.layers.push(copper);

    let svg_skip = export_to_string(
        &board,
        &[],
        &SvgExportOptions {
            include_hidden_layers: false,
            hairline_width_mm: 0.15,
            ..SvgExportOptions::default()
        },
    );
    assert!(!svg_skip.contains("id=\"layer-0-outline\""));
    assert!(!svg_skip.contains("<line")); // 0-width skipped on imaging copper role

    let svg_incl = export_to_string(
        &board,
        &[],
        &SvgExportOptions {
            include_hidden_layers: true,
            hairline_width_mm: 0.15,
            ..SvgExportOptions::default()
        },
    );
    assert!(svg_incl.contains("id=\"layer-0-outline\""));
    assert!(svg_incl.contains("display=\"none\""));
    assert!(svg_incl.contains("stroke-width=\"0.15\""));
}

#[test]
fn flatten_polarity_mode_emits_evenodd_path_without_mask() {
    let mut board = make_board_with_all_primitives();
    // Add an explicit Clear cutout on top.
    board.layers[0].primitives.push(Primitive {
        polarity: Polarity::Clear,
        draw_order: 99,
        meta_id: MetaId::NONE,
        kind: PrimitiveKind::Region {
            contours: vec![Contour {
                segments: vec![
                    ContourSegment::Line {
                        start: pt(1.5, 7.5),
                        end: pt(3.5, 7.5),
                    },
                    ContourSegment::Line {
                        start: pt(3.5, 7.5),
                        end: pt(3.5, 8.5),
                    },
                    ContourSegment::Line {
                        start: pt(3.5, 8.5),
                        end: pt(1.5, 8.5),
                    },
                    ContourSegment::Line {
                        start: pt(1.5, 8.5),
                        end: pt(1.5, 7.5),
                    },
                ],
            }],
        },
    });

    let svg = export_to_string(
        &board,
        &[],
        &SvgExportOptions {
            region: ExportRegion::FullBoard { margin_mm: 0.0 },
            flatten_polarity: true,
            arc_tolerance_nm: 10_000,
            ..SvgExportOptions::default()
        },
    );
    assert!(!svg.contains("<mask"));
    assert!(svg.contains("<path fill=\"#d4a020\" fill-rule=\"evenodd\" d=\"M"));
}
