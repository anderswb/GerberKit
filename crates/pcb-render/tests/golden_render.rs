//! Headless GPU rendering tests and Ucamco 8-golden-PNG visual regression suite.

use std::io::Read;
use std::path::{Path, PathBuf};

use pcb_import::gerber::parse_gerber;
use pcb_ir::{
    ApertureDef, ApertureId, ApertureShape, ApertureTransform, BBoxNm, BlockDef, BlockId, Board,
    BoardProfile, CapStyle, Contour, ContourSegment, CopperSide, FilePolarity, Layer, LayerId,
    LayerRole, MetaId, MirrorMode, PointNm, Polarity, Primitive, PrimitiveKind,
};
use pcb_render::{Camera2D, HeadlessRenderer};

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

fn ref_path(rel: &str) -> Option<PathBuf> {
    let p = workspace_root().join("reference").join(rel);
    p.exists().then_some(p)
}

#[test]
fn renders_standard_sdf_shapes_and_clear_polarity() {
    let mut headless = HeadlessRenderer::new().expect("headless wgpu renderer");

    let mut board = Board::new("sdf_unit");
    let mut layer = Layer::new(
        LayerId(0),
        "Top".into(),
        "top.gbr".into(),
        LayerRole::Copper {
            index: 1,
            side: CopperSide::Top,
            kind: None,
        },
    );
    layer.display.color_rgb = [255, 255, 255];
    layer.display.opacity = 1.0;

    // Aperture 0: 4mm circle
    layer.apertures.push(ApertureDef {
        id: ApertureId(0),
        d_code: 10,
        shape: ApertureShape::Circle {
            diameter_nm: 4_000_000,
            hole_diameter_nm: None,
        },
        meta_id: MetaId::NONE,
    });
    // Aperture 1: 1.5mm circle (used to clear center)
    layer.apertures.push(ApertureDef {
        id: ApertureId(1),
        d_code: 11,
        shape: ApertureShape::Circle {
            diameter_nm: 1_500_000,
            hole_diameter_nm: None,
        },
        meta_id: MetaId::NONE,
    });
    // Aperture 2: 4x2mm rect with 1mm hole
    layer.apertures.push(ApertureDef {
        id: ApertureId(2),
        d_code: 12,
        shape: ApertureShape::Rectangle {
            width_nm: 4_000_000,
            height_nm: 2_000_000,
            hole_diameter_nm: Some(1_000_000),
        },
        meta_id: MetaId::NONE,
    });

    // Dark circle at (-3mm, 0)
    layer.primitives.push(Primitive {
        polarity: Polarity::Dark,
        draw_order: 0,
        meta_id: MetaId::NONE,
        kind: PrimitiveKind::Flash {
            aperture_id: ApertureId(0),
            position: PointNm::new(-3_000_000, 0),
            transform: ApertureTransform::IDENTITY,
        },
    });
    // Clear circle at (-3mm, 0) erasing center
    layer.primitives.push(Primitive {
        polarity: Polarity::Clear,
        draw_order: 1,
        meta_id: MetaId::NONE,
        kind: PrimitiveKind::Flash {
            aperture_id: ApertureId(1),
            position: PointNm::new(-3_000_000, 0),
            transform: ApertureTransform::IDENTITY,
        },
    });
    // Dark rect with hole at (+3mm, 0)
    layer.primitives.push(Primitive {
        polarity: Polarity::Dark,
        draw_order: 2,
        meta_id: MetaId::NONE,
        kind: PrimitiveKind::Flash {
            aperture_id: ApertureId(2),
            position: PointNm::new(3_000_000, 0),
            transform: ApertureTransform::IDENTITY,
        },
    });

    layer.bbox = Some(BBoxNm::new(
        PointNm::new(-6_000_000, -3_000_000),
        PointNm::new(6_000_000, 3_000_000),
    ));
    board.layers.push(layer);
    board.recompute_bounds();

    let mut cam = Camera2D::default();
    cam.fit_bbox(board.bbox.unwrap(), 240.0, 120.0, 0.0);

    let img = headless
        .render_board_to_rgba(&board, &cam, 240, 120, wgpu::Color::BLACK)
        .expect("render");

    // World (-3mm, 0) -> x = 60, y = 60: must be cleared (black)
    assert!(
        img.get_pixel(60, 60)[0] < 10,
        "cleared center should be black"
    );
    // World (-1.5mm, 0) -> x = 90, y = 60: inside dark ring (white)
    assert!(img.get_pixel(90, 60)[0] > 240, "outer ring should be lit");
    // World (+3mm, 0) -> x = 180, y = 60: inside rect center hole (black)
    assert!(img.get_pixel(180, 60)[0] < 10, "rect hole should be black");
    // World (+4.5mm, 0) -> x = 210, y = 60: inside rect body (white)
    assert!(img.get_pixel(210, 60)[0] > 240, "rect body should be lit");
}

#[test]
fn renders_far_origin_board_at_plus_1000mm_without_jitter() {
    let mut headless = HeadlessRenderer::new().expect("headless wgpu renderer");
    let offset = 1_000_000_000_i64; // +1000 mm

    let mut board = Board::new("far_origin");
    let mut layer = Layer::new(
        LayerId(0),
        "Top".into(),
        "top.gbr".into(),
        LayerRole::Copper {
            index: 1,
            side: CopperSide::Top,
            kind: None,
        },
    );
    layer.display.color_rgb = [255, 255, 255];
    layer.display.opacity = 1.0;

    layer.primitives.push(Primitive {
        polarity: Polarity::Dark,
        draw_order: 0,
        meta_id: MetaId::NONE,
        kind: PrimitiveKind::TraceSegment {
            start: PointNm::new(offset - 200_000, offset),
            end: PointNm::new(offset + 200_000, offset),
            width_nm: 100_000,
            cap_style: CapStyle::Round,
        },
    });
    layer.bbox = Some(BBoxNm::new(
        PointNm::new(offset - 500_000, offset - 500_000),
        PointNm::new(offset + 500_000, offset + 500_000),
    ));
    board.layers.push(layer);
    board.recompute_bounds();

    let mut cam = Camera2D::default();
    cam.fit_bbox(board.bbox.unwrap(), 100.0, 100.0, 0.0);

    let img = headless
        .render_board_to_rgba(&board, &cam, 100, 100, wgpu::Color::BLACK)
        .expect("render");

    assert!(
        img.get_pixel(50, 50)[0] > 240,
        "center of far-origin trace should be lit"
    );
    assert!(img.get_pixel(50, 10)[0] < 10, "background should be black");
}

#[test]
fn renders_semantic_negative_copper_clipped_to_board_profile() {
    let mut headless = HeadlessRenderer::new().expect("headless wgpu renderer");

    let mut board = Board::new("neg_plane");
    // 10mm x 10mm board profile centered at origin
    let p0 = PointNm::new(-5_000_000, -5_000_000);
    let p1 = PointNm::new(5_000_000, -5_000_000);
    let p2 = PointNm::new(5_000_000, 5_000_000);
    let p3 = PointNm::new(-5_000_000, 5_000_000);
    board.profile = Some(BoardProfile {
        outer: Contour {
            segments: vec![
                ContourSegment::Line { start: p0, end: p1 },
                ContourSegment::Line { start: p1, end: p2 },
                ContourSegment::Line { start: p2, end: p3 },
                ContourSegment::Line { start: p3, end: p0 },
            ],
        },
        cutouts: Vec::new(),
        is_closed: true,
        source: Default::default(),
    });

    let mut layer = Layer::new(
        LayerId(0),
        "GND".into(),
        "gnd.gbr".into(),
        LayerRole::Copper {
            index: 2,
            side: CopperSide::Inner,
            kind: None,
        },
    );
    layer.file_polarity = FilePolarity::Negative;
    layer.display.color_rgb = [255, 255, 255];
    layer.display.opacity = 1.0;

    // 4mm anti-pad clearance circle at center
    layer.apertures.push(ApertureDef {
        id: ApertureId(0),
        d_code: 10,
        shape: ApertureShape::Circle {
            diameter_nm: 4_000_000,
            hole_diameter_nm: None,
        },
        meta_id: MetaId::NONE,
    });
    layer.primitives.push(Primitive {
        polarity: Polarity::Dark,
        draw_order: 0,
        meta_id: MetaId::NONE,
        kind: PrimitiveKind::Flash {
            aperture_id: ApertureId(0),
            position: PointNm::ZERO,
            transform: ApertureTransform::IDENTITY,
        },
    });
    layer.bbox = Some(BBoxNm::new(
        PointNm::new(-10_000_000, -10_000_000),
        PointNm::new(10_000_000, 10_000_000),
    ));
    board.layers.push(layer);
    board.recompute_bounds();

    let mut cam = Camera2D::default();
    cam.fit_bbox(board.bbox.unwrap(), 200.0, 200.0, 0.0);

    let img = headless
        .render_board_to_rgba(&board, &cam, 200, 200, wgpu::Color::BLACK)
        .expect("render");

    // Outside board profile (-8mm, 0) -> x = 20, y = 100: clipped to black
    assert!(
        img.get_pixel(20, 100)[0] < 10,
        "outside board profile must be clipped"
    );
    // Inside board profile, outside anti-pad (-3.5mm, 0) -> x = 65, y = 100: copper (white)
    assert!(
        img.get_pixel(65, 100)[0] > 240,
        "plane copper should be lit"
    );
    // Inside anti-pad (0, 0) -> x = 100, y = 100: void (black)
    assert!(
        img.get_pixel(100, 100)[0] < 10,
        "anti-pad clearance should be black"
    );
}

#[test]
fn renders_cosmetic_hairline_on_outline_but_not_copper() {
    let mut headless = HeadlessRenderer::new().expect("headless wgpu renderer");

    let make_board = |role: LayerRole| {
        let mut board = Board::new("hairline");
        let mut layer = Layer::new(LayerId(0), "L".into(), "l.gbr".into(), role);
        layer.display.color_rgb = [255, 255, 255];
        layer.display.opacity = 1.0;
        layer.primitives.push(Primitive {
            polarity: Polarity::Dark,
            draw_order: 0,
            meta_id: MetaId::NONE,
            kind: PrimitiveKind::TraceSegment {
                start: PointNm::new(-5_000_000, 0),
                end: PointNm::new(5_000_000, 0),
                width_nm: 0,
                cap_style: CapStyle::Round,
            },
        });
        layer.bbox = Some(BBoxNm::new(
            PointNm::new(-6_000_000, -6_000_000),
            PointNm::new(6_000_000, 6_000_000),
        ));
        board.layers.push(layer);
        board.recompute_bounds();
        board
    };

    let outline_board = make_board(LayerRole::Outline { edge_plated: false });
    let copper_board = make_board(LayerRole::Copper {
        index: 1,
        side: CopperSide::Top,
        kind: None,
    });

    let mut cam = Camera2D::default();
    cam.fit_bbox(outline_board.bbox.unwrap(), 120.0, 120.0, 0.0);

    let outline_img = headless
        .render_board_to_rgba(&outline_board, &cam, 120, 120, wgpu::Color::BLACK)
        .expect("render outline");
    let copper_img = headless
        .render_board_to_rgba(&copper_board, &cam, 120, 120, wgpu::Color::BLACK)
        .expect("render copper");

    let outline_lit = outline_img.pixels().filter(|p| p[0] > 128).count();
    let copper_lit = copper_img.pixels().filter(|p| p[0] > 0).count();
    assert!(
        outline_lit >= 80,
        "outline C,0 hairline should be visible, got {outline_lit} px"
    );
    assert_eq!(copper_lit, 0, "copper C,0 stroke must render nothing");
}

#[test]
fn renders_mirrored_block_with_polarity_inversion() {
    let mut headless = HeadlessRenderer::new().expect("headless wgpu renderer");

    let mut board = Board::new("block_inv");
    let mut layer = Layer::new(
        LayerId(0),
        "Top".into(),
        "top.gbr".into(),
        LayerRole::Copper {
            index: 1,
            side: CopperSide::Top,
            kind: None,
        },
    );
    layer.display.color_rgb = [255, 255, 255];
    layer.display.opacity = 1.0;

    // Aperture 0: 2mm circle
    layer.apertures.push(ApertureDef {
        id: ApertureId(0),
        d_code: 10,
        shape: ApertureShape::Circle {
            diameter_nm: 2_000_000,
            hole_diameter_nm: None,
        },
        meta_id: MetaId::NONE,
    });
    // Aperture 1: 10x10mm background square
    layer.apertures.push(ApertureDef {
        id: ApertureId(1),
        d_code: 11,
        shape: ApertureShape::Rectangle {
            width_nm: 10_000_000,
            height_nm: 10_000_000,
            hole_diameter_nm: None,
        },
        meta_id: MetaId::NONE,
    });

    // Block 0: dark circle at (+2mm, 0)
    layer.blocks.push(BlockDef {
        id: BlockId(0),
        d_code: Some(100),
        primitives: vec![Primitive {
            polarity: Polarity::Dark,
            draw_order: 0,
            meta_id: MetaId::NONE,
            kind: PrimitiveKind::Flash {
                aperture_id: ApertureId(0),
                position: PointNm::new(2_000_000, 0),
                transform: ApertureTransform::IDENTITY,
            },
        }],
        bbox: Some(BBoxNm::new(
            PointNm::new(1_000_000, -1_000_000),
            PointNm::new(3_000_000, 1_000_000),
        )),
    });

    // Top-level: dark 10x10mm square, then Block 0 mirrored X + rotated 90° CCW with invert_polarity=true
    // (+2mm, 0) -> Mirror X -> (-2mm, 0) -> Rot +90° CCW -> (0, -2mm)
    layer.primitives.push(Primitive {
        polarity: Polarity::Dark,
        draw_order: 0,
        meta_id: MetaId::NONE,
        kind: PrimitiveKind::Flash {
            aperture_id: ApertureId(1),
            position: PointNm::ZERO,
            transform: ApertureTransform::IDENTITY,
        },
    });
    layer.primitives.push(Primitive {
        polarity: Polarity::Clear,
        draw_order: 1,
        meta_id: MetaId::NONE,
        kind: PrimitiveKind::BlockInstance {
            block_id: BlockId(0),
            offset: PointNm::ZERO,
            transform: ApertureTransform {
                scale_ppm: 1_000_000,
                mirror: MirrorMode::X,
                rotation_udeg: 90_000_000,
            },
            invert_polarity: true,
        },
    });

    layer.bbox = Some(BBoxNm::new(
        PointNm::new(-5_000_000, -5_000_000),
        PointNm::new(5_000_000, 5_000_000),
    ));
    board.layers.push(layer);
    board.recompute_bounds();

    let mut cam = Camera2D::default();
    cam.fit_bbox(board.bbox.unwrap(), 100.0, 100.0, 0.0);

    let img = headless
        .render_board_to_rgba(&board, &cam, 100, 100, wgpu::Color::BLACK)
        .expect("render");

    // World (0, -2mm) -> x = 50, y = 70 (Y-down image): must be erased to black!
    assert!(
        img.get_pixel(50, 70)[0] < 10,
        "mirrored+rotated inverted block should clear (0, -2mm)"
    );
    // World (0, +2mm) -> x = 50, y = 30: must remain lit!
    assert!(
        img.get_pixel(50, 30)[0] > 240,
        "opposite quadrant (0, +2mm) should remain lit"
    );
}

#[test]
fn translucent_self_overlap_does_not_double_blend_and_ipneg_works() {
    let mut headless = HeadlessRenderer::new().expect("headless wgpu renderer");

    // 1. Two overlapping 50%-opacity red circles on the SAME layer must blend ONCE (~128, not ~192).
    let mut board = Board::new("translucent_overlap");
    let mut layer = Layer::new(
        LayerId(0),
        "Top".into(),
        "top.gbr".into(),
        LayerRole::Copper {
            index: 1,
            side: CopperSide::Top,
            kind: None,
        },
    );
    layer.display.color_rgb = [255, 0, 0];
    layer.display.opacity = 0.5;
    layer.apertures.push(ApertureDef {
        id: ApertureId(0),
        d_code: 10,
        shape: ApertureShape::Circle {
            diameter_nm: 6_000_000,
            hole_diameter_nm: None,
        },
        meta_id: MetaId::NONE,
    });
    for dx in [-1_000_000_i64, 1_000_000_i64] {
        layer.primitives.push(Primitive {
            polarity: Polarity::Dark,
            draw_order: 0,
            meta_id: MetaId::NONE,
            kind: PrimitiveKind::Flash {
                aperture_id: ApertureId(0),
                position: PointNm::new(dx, 0),
                transform: ApertureTransform::IDENTITY,
            },
        });
    }
    layer.bbox = Some(BBoxNm::new(
        PointNm::new(-5_000_000, -5_000_000),
        PointNm::new(5_000_000, 5_000_000),
    ));
    board.layers.push(layer);
    board.recompute_bounds();

    let mut cam = Camera2D::default();
    cam.fit_bbox(board.bbox.unwrap(), 100.0, 100.0, 0.0);
    let img = headless
        .render_board_to_rgba(&board, &cam, 100, 100, wgpu::Color::BLACK)
        .expect("render translucent overlap");
    let center = img.get_pixel(50, 50);
    assert!(
        (center[0] as i32 - 128).abs() <= 3,
        "self-overlapping 50% translucent pads must not double-blend; got R={}",
        center[0]
    );

    // 2. Legacy %IPNEG*% (image_polarity = Clear) fills viewport and carves Dark primitives as voids.
    board.layers[0].image_polarity = Polarity::Clear;
    board.layers[0].display.opacity = 1.0;
    let img_neg = headless
        .render_board_to_rgba(&board, &cam, 100, 100, wgpu::Color::BLACK)
        .expect("render ipneg");
    assert!(
        img_neg.get_pixel(50, 50)[0] < 10,
        "%IPNEG*% dark pad must carve void"
    );
    assert!(
        img_neg.get_pixel(5, 5)[0] > 240,
        "%IPNEG*% outside pad must be lit"
    );
}

#[test]
fn stencil_reset_handles_more_than_127_visible_layers() {
    let mut headless = HeadlessRenderer::new().expect("headless wgpu renderer");
    let mut board = Board::new("many_layers");

    // Layer 0 (topmost in stack, rendered LAST after >127 layers): green pad at center.
    // Layers 1..=130 (rendered earlier): dim red pads that wrap layer_slot past 127.
    for i in 0..132u32 {
        let mut layer = Layer::new(
            LayerId(i),
            format!("L{i}"),
            format!("l{i}.gbr"),
            LayerRole::Copper {
                index: (i + 1) as u16,
                side: CopperSide::Inner,
                kind: None,
            },
        );
        layer.display.color_rgb = if i == 0 { [0, 255, 0] } else { [255, 0, 0] };
        layer.display.opacity = if i == 0 { 1.0 } else { 0.05 };
        layer.apertures.push(ApertureDef {
            id: ApertureId(0),
            d_code: 10,
            shape: ApertureShape::Circle {
                diameter_nm: 4_000_000,
                hole_diameter_nm: None,
            },
            meta_id: MetaId::NONE,
        });
        layer.primitives.push(Primitive {
            polarity: Polarity::Dark,
            draw_order: 0,
            meta_id: MetaId::NONE,
            kind: PrimitiveKind::Flash {
                aperture_id: ApertureId(0),
                position: PointNm::ZERO,
                transform: ApertureTransform::IDENTITY,
            },
        });
        layer.bbox = Some(BBoxNm::new(
            PointNm::new(-5_000_000, -5_000_000),
            PointNm::new(5_000_000, 5_000_000),
        ));
        board.layers.push(layer);
    }
    board.recompute_bounds();

    let mut cam = Camera2D::default();
    cam.fit_bbox(board.bbox.unwrap(), 64.0, 64.0, 0.0);
    let img = headless
        .render_board_to_rgba(&board, &cam, 64, 64, wgpu::Color::BLACK)
        .expect("render >127 layers");
    let px = img.get_pixel(32, 32);
    assert!(
        px[1] > 240 && px[0] < 10,
        "topmost layer after >127 layers must render cleanly as opaque green; got {:?}",
        px
    );
}

#[test]
fn ucamco_8_golden_png_regression_suite() {
    let Some(zip_path) = ref_path("ucamco/test-files/gerber-layer-format-test-files_en.zip") else {
        eprintln!(
            "skipping golden PNG suite: reference/ucamco/test-files/gerber-layer-format-test-files_en.zip absent"
        );
        return;
    };

    let file = std::fs::File::open(&zip_path).expect("open golden zip");
    let mut archive = zip::ZipArchive::new(file).expect("read golden zip");

    let cases = [
        "Two_square_boxes",
        "A_drill_file",
        "Polarities_and_Apertures",
        "Block_with_different_orientations",
        "Nested_blocks",
        "sample_macro",
        "SMD_prim_20",
        "SMD_prim_21",
    ];

    let mut headless = HeadlessRenderer::new().expect("headless wgpu renderer");

    let mut failures = Vec::new();
    for name in cases {
        let gbr_entry = format!("2026_03_24_Gerber_Layer_Format_Test_Files/{name}.gbr");
        let png_entry = format!("2026_03_24_Gerber_Layer_Format_Test_Files/{name}.png");

        let mut gbr_bytes = Vec::new();
        archive
            .by_name(&gbr_entry)
            .unwrap_or_else(|e| panic!("missing {gbr_entry}: {e}"))
            .read_to_end(&mut gbr_bytes)
            .expect("read gbr");

        let mut png_bytes = Vec::new();
        archive
            .by_name(&png_entry)
            .unwrap_or_else(|e| panic!("missing {png_entry}: {e}"))
            .read_to_end(&mut png_bytes)
            .expect("read png");

        // Parse Gerber into a single-layer Board
        let mut board = Board::new(name);
        let mut layer = parse_gerber(
            &gbr_bytes,
            LayerId(0),
            name.to_string(),
            format!("{name}.gbr"),
            LayerRole::Copper {
                index: 1,
                side: CopperSide::Top,
                kind: None,
            },
            &mut board.interner,
            &mut board.meta,
            &mut board.warnings,
        );
        layer.display.color_rgb = [255, 92, 38];
        layer.display.opacity = 1.0;
        layer.display.visible = true;
        // Golden renders show raw Gerber image polarity, not board-profile negative inversion
        layer.file_polarity = FilePolarity::Positive;
        board.layers.push(layer);
        board.recompute_bounds();

        let bbox = compute_tight_layer_bbox(&board.layers[0])
            .or(board.bbox)
            .unwrap_or_else(|| panic!("{name}: empty bbox"));

        // Load golden PNG and crop to non-black content bbox
        let golden_img = image::load_from_memory(&png_bytes)
            .expect("decode golden png")
            .to_rgba8();
        let (gw, gh) = golden_img.dimensions();
        let mut min_x = gw;
        let mut min_y = gh;
        let mut max_x = 0u32;
        let mut max_y = 0u32;
        for y in 0..gh {
            for x in 0..gw {
                let p = golden_img.get_pixel(x, y);
                if p[0] > 16 || p[1] > 16 || p[2] > 16 {
                    min_x = min_x.min(x);
                    min_y = min_y.min(y);
                    max_x = max_x.max(x);
                    max_y = max_y.max(y);
                }
            }
        }
        assert!(
            max_x >= min_x && max_y >= min_y,
            "{name}: golden png is all black"
        );
        let span_w = max_x - min_x + 1;
        let span_h = max_y - min_y + 1;

        // Render tight Gerber world bbox into exact (span_w, span_h)
        let mut cam = Camera2D::default();
        cam.fit_bbox(bbox, span_w as f64, span_h as f64, 0.0);

        let rendered = headless
            .render_board_to_rgba(&board, &cam, span_w, span_h, wgpu::Color::BLACK)
            .expect("render golden case");

        // Binarize golden image; use 50% MSAA threshold (>= 128) to match binary pixel-center
        // sampling, falling back to any-sample (> 16) for sub-pixel-wide hairlines (e.g. 0.01mm).
        let n = (span_w * span_h) as usize;
        let mut gold_bin = vec![false; n];
        let mut rend_bin = vec![false; n];
        let mut gold_count = 0usize;
        let mut rend_half_count = 0usize;
        for y in 0..span_h {
            for x in 0..span_w {
                let gp = golden_img.get_pixel(min_x + x, min_y + y);
                let rp = rendered.get_pixel(x, y);
                let idx = (y * span_w + x) as usize;
                let g_on = gp[0] > 16 || gp[1] > 16 || gp[2] > 16;
                let r_on = rp[0] >= 128 || rp[1] >= 128 || rp[2] >= 128;
                gold_bin[idx] = g_on;
                rend_bin[idx] = r_on;
                if g_on {
                    gold_count += 1;
                }
                if r_on {
                    rend_half_count += 1;
                }
            }
        }
        if rend_half_count * 10 < gold_count {
            for y in 0..span_h {
                for x in 0..span_w {
                    let rp = rendered.get_pixel(x, y);
                    let idx = (y * span_w + x) as usize;
                    rend_bin[idx] = rp[0] > 16 || rp[1] > 16 || rp[2] > 16;
                }
            }
        }

        let mut intersection = 0usize;
        let mut union = 0usize;
        for i in 0..n {
            if gold_bin[i] && rend_bin[i] {
                intersection += 1;
            }
            if gold_bin[i] || rend_bin[i] {
                union += 1;
            }
        }
        let iou = (intersection as f64) / (union.max(1) as f64);

        // 1-px dilated edge tolerance check
        let gold_dilated = dilate_1px(&gold_bin, span_w as usize, span_h as usize);
        let rend_dilated = dilate_1px(&rend_bin, span_w as usize, span_h as usize);
        let mut far_mismatch = 0usize;
        for i in 0..n {
            if (rend_bin[i] && !gold_dilated[i]) || (gold_bin[i] && !rend_dilated[i]) {
                far_mismatch += 1;
            }
        }
        let far_mismatch_ratio = (far_mismatch as f64) / (union.max(1) as f64);

        eprintln!(
            "[golden] {name:34} span={span_w}x{span_h}  IoU={iou:.4}  >1px_mismatch={far_mismatch_ratio:.5} ({far_mismatch}/{union})"
        );

        if iou < 0.70 || far_mismatch_ratio > 0.005 {
            failures.push(format!(
                "{name}: IoU={iou:.4}, >1px_mismatch={far_mismatch_ratio:.5} ({far_mismatch}/{union})"
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "Golden PNG mismatches:\n{}",
        failures.join("\n")
    );
}

#[test]
fn renders_real_world_multilayer_boards_offscreen() {
    let mut headless = HeadlessRenderer::new().expect("headless wgpu renderer");

    for rel in [
        "ucamco/test-files/pcb-fabrication-data-test-file-1_en.zip",
        "samples/allegro-3306707-12",
        "samples/3306707-12.zip",
    ] {
        let Some(path) = ref_path(rel) else {
            eprintln!("skipping multilayer render smoke test: {rel} absent");
            continue;
        };
        let plan = pcb_import::stage_paths(&[path]).expect("stage board");
        let board = pcb_import::import_plan(&plan).expect("import board");
        let bbox = board.bbox.expect("board bbox");

        if rel.contains("3306707-12.zip") {
            let gpu_data =
                pcb_render::build_all_layers_gpu_data(&board.layers, board.board_origin_nm);
            let mut tot_sdf = 0usize;
            let mut tot_tris = 0usize;
            let mut tot_items = 0usize;
            for (l, d) in board.layers.iter().zip(gpu_data.iter()) {
                tot_sdf += d.sdf_instances.len();
                tot_tris += d.mesh_indices.len() / 3;
                tot_items += d.top_level.items.len();
                if d.sdf_instances.len() > 2000
                    || d.mesh_indices.len() > 6000
                    || d.top_level.items.len() > 100
                {
                    eprintln!(
                        "  layer {:32} prims={:6} sdf={:6} tris={:6} items={:5}",
                        l.name,
                        l.primitives.len(),
                        d.sdf_instances.len(),
                        d.mesh_indices.len() / 3,
                        d.top_level.items.len()
                    );
                }
            }
            eprintln!(
                "  TOTAL layers={} sdf={tot_sdf} tris={tot_tris} top_items={tot_items}",
                board.layers.len()
            );
        }

        let mut cam = Camera2D::default();
        cam.fit_bbox(bbox, 1440.0, 900.0, 0.05);

        let t0 = std::time::Instant::now();
        let img = headless
            .render_board_to_rgba(&board, &cam, 1440, 900, wgpu::Color::BLACK)
            .expect("render multilayer board");
        eprintln!(
            "[perf] {rel} 1440x900 sync+render+readback = {:.1} ms",
            t0.elapsed().as_secs_f64() * 1000.0
        );
        let lit = img
            .pixels()
            .filter(|p| p[0] > 16 || p[1] > 16 || p[2] > 16)
            .count();
        assert!(
            lit > 5000,
            "{rel}: expected substantial rendered coverage, got only {lit} lit pixels"
        );
    }
}

fn compute_tight_layer_bbox(layer: &Layer) -> Option<BBoxNm> {
    let mut acc: Option<BBoxNm> = None;
    accumulate_tight_bbox(
        &layer.primitives,
        layer,
        pcb_render::Affine2D::IDENTITY,
        false,
        &mut acc,
        0,
    );
    acc
}

fn accumulate_tight_bbox(
    primitives: &[Primitive],
    layer: &Layer,
    affine: pcb_render::Affine2D,
    invert_polarity: bool,
    acc: &mut Option<BBoxNm>,
    depth: usize,
) {
    if depth > 32 {
        return;
    }
    let push_bb = |acc: &mut Option<BBoxNm>, bb: BBoxNm| {
        *acc = Some(match *acc {
            Some(a) => a.union(bb),
            None => bb,
        });
    };
    let xform_pt = |p: PointNm| -> PointNm {
        let q = affine.apply_point([p.x as f64, p.y as f64]);
        PointNm::new(q[0].round() as i64, q[1].round() as i64)
    };

    for prim in primitives {
        let eff_pol = if invert_polarity {
            prim.polarity.toggled()
        } else {
            prim.polarity
        };
        match &prim.kind {
            PrimitiveKind::BlockInstance {
                block_id,
                offset,
                transform,
                invert_polarity: call_inv,
            } => {
                if let Some(block) = layer.blocks.get(block_id.0 as usize) {
                    let child = affine.compose(pcb_render::Affine2D::from_aperture_transform(
                        *transform, *offset,
                    ));
                    accumulate_tight_bbox(
                        &block.primitives,
                        layer,
                        child,
                        invert_polarity ^ *call_inv,
                        acc,
                        depth + 1,
                    );
                }
            }
            _ if eff_pol == Polarity::Clear => {
                // Clear primitives cannot expand visible dark extents.
            }
            PrimitiveKind::Flash {
                aperture_id,
                position,
                transform,
            } => {
                let Some(ap) = layer.apertures.get(aperture_id.0 as usize) else {
                    continue;
                };
                let full = affine.compose(pcb_render::Affine2D::from_aperture_transform(
                    *transform, *position,
                ));
                match &ap.shape {
                    ApertureShape::Circle { diameter_nm, .. } if *diameter_nm > 0 => {
                        let c = PointNm::new(full.t[0].round() as i64, full.t[1].round() as i64);
                        let r = ((*diameter_nm as f64) * 0.5 * full.scale).round() as i64;
                        push_bb(
                            acc,
                            BBoxNm::new(
                                PointNm::new(c.x - r, c.y - r),
                                PointNm::new(c.x + r, c.y + r),
                            ),
                        );
                    }
                    ApertureShape::Rectangle {
                        width_nm,
                        height_nm,
                        ..
                    }
                    | ApertureShape::Obround {
                        width_nm,
                        height_nm,
                        ..
                    } if *width_nm > 0 && *height_nm > 0 => {
                        let hw = (*width_nm as f64) * 0.5;
                        let hh = (*height_nm as f64) * 0.5;
                        let mut bb: Option<BBoxNm> = None;
                        for (dx, dy) in [(-hw, -hh), (hw, -hh), (hw, hh), (-hw, hh)] {
                            let q = full.apply_point([dx, dy]);
                            let pt = PointNm::new(q[0].round() as i64, q[1].round() as i64);
                            bb = Some(match bb {
                                Some(b) => b.expand_point(pt),
                                None => BBoxNm::from_point(pt),
                            });
                        }
                        if let Some(b) = bb {
                            push_bb(acc, b);
                        }
                    }
                    ApertureShape::Polygon {
                        outer_diameter_nm,
                        vertices,
                        rotation_udeg,
                        ..
                    } if *outer_diameter_nm > 0 && *vertices >= 3 => {
                        let r = (*outer_diameter_nm as f64) * 0.5;
                        let rot0 = (*rotation_udeg as f64 / 1_000_000.0).to_radians();
                        let mut bb: Option<BBoxNm> = None;
                        for k in 0..*vertices {
                            let a = rot0 + (k as f64) * std::f64::consts::TAU / (*vertices as f64);
                            let (s, c) = a.sin_cos();
                            let q = full.apply_point([r * c, r * s]);
                            let pt = PointNm::new(q[0].round() as i64, q[1].round() as i64);
                            bb = Some(match bb {
                                Some(b) => b.expand_point(pt),
                                None => BBoxNm::from_point(pt),
                            });
                        }
                        if let Some(b) = bb {
                            push_bb(acc, b);
                        }
                    }
                    ApertureShape::Macro(m) => {
                        let mut bb: Option<BBoxNm> = None;
                        for poly in &m.polygons {
                            for &p in &poly.outer {
                                let q = full.apply_point([p.x as f64, p.y as f64]);
                                let pt = PointNm::new(q[0].round() as i64, q[1].round() as i64);
                                bb = Some(match bb {
                                    Some(b) => b.expand_point(pt),
                                    None => BBoxNm::from_point(pt),
                                });
                            }
                        }
                        if let Some(b) = bb {
                            push_bb(acc, b);
                        }
                    }
                    _ => {}
                }
            }
            PrimitiveKind::TraceSegment {
                start,
                end,
                width_nm,
                ..
            } => {
                let s = xform_pt(*start);
                let e = xform_pt(*end);
                let hw = ((*width_nm as f64) * 0.5 * affine.scale).round() as i64;
                push_bb(acc, BBoxNm::from_point(s).expand_point(e).expand_by(hw));
            }
            PrimitiveKind::TraceArc {
                start,
                end,
                center,
                clockwise,
                full_circle,
                width_nm,
            } => {
                let s = xform_pt(*start);
                let e = xform_pt(*end);
                let c = xform_pt(*center);
                let hw = ((*width_nm as f64) * 0.5 * affine.scale).round() as i64;
                let r = (((s.x - c.x) as f64).hypot((s.y - c.y) as f64)).round() as i64;
                let det = affine.m0[0] * affine.m1[1] - affine.m0[1] * affine.m1[0];
                let cw = if det < 0.0 { !*clockwise } else { *clockwise };
                let arc_pts = pcb_geom::linearize_contour(
                    &Contour {
                        segments: vec![ContourSegment::Arc {
                            start: s,
                            end: e,
                            center: c,
                            clockwise: cw,
                            full_circle: *full_circle,
                        }],
                    },
                    pcb_geom::RENDER_ARC_TOL_NM,
                );
                let mut arc_bb = BBoxNm::from_point(s).expand_point(e);
                for p in arc_pts {
                    arc_bb = arc_bb.expand_point(p);
                }
                let _ = r;
                push_bb(acc, arc_bb.expand_by(hw));
            }
            PrimitiveKind::Region { contours } => {
                let mut bb: Option<BBoxNm> = None;
                for c in contours {
                    for p in pcb_geom::linearize_contour(c, pcb_geom::RENDER_ARC_TOL_NM) {
                        let q = xform_pt(p);
                        bb = Some(match bb {
                            Some(b) => b.expand_point(q),
                            None => BBoxNm::from_point(q),
                        });
                    }
                }
                if let Some(b) = bb {
                    push_bb(acc, b);
                }
            }
            PrimitiveKind::DrillHit {
                center,
                finished_diameter_nm,
                ..
            } => {
                let c = xform_pt(*center);
                let r = ((*finished_diameter_nm as f64) * 0.5 * affine.scale).round() as i64;
                push_bb(acc, BBoxNm::from_point(c).expand_by(r));
            }
            PrimitiveKind::DrillSlot { path, width_nm, .. } => {
                let hw = ((*width_nm as f64) * 0.5 * affine.scale).round() as i64;
                for seg in path {
                    match *seg {
                        ContourSegment::Line { start, end } => {
                            let s = xform_pt(start);
                            let e = xform_pt(end);
                            push_bb(acc, BBoxNm::from_point(s).expand_point(e).expand_by(hw));
                        }
                        ContourSegment::Arc {
                            start,
                            end,
                            center,
                            clockwise,
                            full_circle,
                        } => {
                            let s = xform_pt(start);
                            let e = xform_pt(end);
                            let c = xform_pt(center);
                            let det = affine.m0[0] * affine.m1[1] - affine.m0[1] * affine.m1[0];
                            let cw = if det < 0.0 { !clockwise } else { clockwise };
                            let arc_pts = pcb_geom::linearize_contour(
                                &Contour {
                                    segments: vec![ContourSegment::Arc {
                                        start: s,
                                        end: e,
                                        center: c,
                                        clockwise: cw,
                                        full_circle,
                                    }],
                                },
                                pcb_geom::RENDER_ARC_TOL_NM,
                            );
                            let mut arc_bb = BBoxNm::from_point(s).expand_point(e);
                            for p in arc_pts {
                                arc_bb = arc_bb.expand_point(p);
                            }
                            push_bb(acc, arc_bb.expand_by(hw));
                        }
                    }
                }
            }
        }
    }
}

fn dilate_1px(src: &[bool], w: usize, h: usize) -> Vec<bool> {
    let mut dst = vec![false; w * h];
    for y in 0..h {
        let y0 = y.saturating_sub(1);
        let y1 = (y + 1).min(h - 1);
        for x in 0..w {
            if !src[y * w + x] {
                continue;
            }
            let x0 = x.saturating_sub(1);
            let x1 = (x + 1).min(w - 1);
            for ny in y0..=y1 {
                for nx in x0..=x1 {
                    dst[ny * w + nx] = true;
                }
            }
        }
    }
    dst
}
