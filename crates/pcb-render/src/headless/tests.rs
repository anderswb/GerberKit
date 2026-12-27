use std::sync::Mutex;

use super::png::crc32_ieee;
use super::*;
use crate::diff::{DiffPalette, DiffRenderItem, DiffStyle, DiffViewMode};
use pcb_ir::{
    ApertureDef, ApertureId, ApertureShape, BBoxNm, Board, BoardProfile, CapStyle, Contour,
    ContourSegment, CopperKind, CopperSide, Layer, LayerDisplay, LayerId, LayerRole, MM_NM,
    PointNm, Polarity, Primitive, PrimitiveKind,
};

/// Serialize headless GPU adapter creation across parallel unit tests.
static GPU_LOCK: Mutex<()> = Mutex::new(());

fn synthetic_multilayer_board() -> Board {
    let mut board = Board::new("tiled_export_test");

    // Outer profile: 60 mm × 40 mm
    let p0 = PointNm::new(0, 0);
    let p1 = PointNm::new(60 * MM_NM, 0);
    let p2 = PointNm::new(60 * MM_NM, 40 * MM_NM);
    let p3 = PointNm::new(0, 40 * MM_NM);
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

    // Layer 0: semi-transparent red copper with angled trace crossing tile boundaries
    let mut l0 = Layer::new(
        LayerId(0),
        "top_cu".to_string(),
        "top_cu.gbr".to_string(),
        LayerRole::Copper {
            index: 1,
            side: CopperSide::Top,
            kind: Some(CopperKind::Signal),
        },
    );
    l0.display.color_rgb = [220, 60, 40];
    l0.display.opacity = 0.6;
    l0.display.visible = true;
    l0.apertures.push(ApertureDef {
        id: ApertureId(0),
        d_code: 10,
        shape: ApertureShape::Circle {
            diameter_nm: 6 * MM_NM,
            hole_diameter_nm: None,
        },
        meta_id: pcb_ir::MetaId::NONE,
    });
    l0.primitives.push(Primitive {
        polarity: Polarity::Dark,
        draw_order: 0,
        meta_id: pcb_ir::MetaId::NONE,
        kind: PrimitiveKind::TraceSegment {
            start: PointNm::new(4 * MM_NM, 4 * MM_NM),
            end: PointNm::new(56 * MM_NM, 36 * MM_NM),
            width_nm: 3 * MM_NM,
            cap_style: CapStyle::Round,
        },
    });
    l0.primitives.push(Primitive {
        polarity: Polarity::Dark,
        draw_order: 1,
        meta_id: pcb_ir::MetaId::NONE,
        kind: PrimitiveKind::Flash {
            aperture_id: ApertureId(0),
            position: PointNm::new(25_600_000, 20_000_000),
            transform: pcb_ir::ApertureTransform::IDENTITY,
        },
    });
    l0.bbox = Some(BBoxNm::new(p0, p2));

    // Layer 1: green copper horizontal & vertical traces crossing tile seams (256, 512)
    let mut l1 = Layer::new(
        LayerId(1),
        "bot_cu".to_string(),
        "bot_cu.gbr".to_string(),
        LayerRole::Copper {
            index: 2,
            side: CopperSide::Bottom,
            kind: Some(CopperKind::Signal),
        },
    );
    l1.display.color_rgb = [40, 200, 80];
    l1.display.opacity = 0.85;
    l1.display.visible = true;
    l1.primitives.push(Primitive {
        polarity: Polarity::Dark,
        draw_order: 0,
        meta_id: pcb_ir::MetaId::NONE,
        kind: PrimitiveKind::TraceSegment {
            start: PointNm::new(5 * MM_NM, 25_600_000),
            end: PointNm::new(55 * MM_NM, 25_600_000),
            width_nm: 2 * MM_NM,
            cap_style: CapStyle::Round,
        },
    });
    l1.primitives.push(Primitive {
        polarity: Polarity::Dark,
        draw_order: 1,
        meta_id: pcb_ir::MetaId::NONE,
        kind: PrimitiveKind::TraceSegment {
            start: PointNm::new(51_200_000, 5 * MM_NM),
            end: PointNm::new(51_200_000, 35 * MM_NM),
            width_nm: 2 * MM_NM,
            cap_style: CapStyle::Round,
        },
    });
    l1.bbox = Some(BBoxNm::new(p0, p2));

    board.layers.push(l0);
    board.layers.push(l1);
    board.recompute_bounds();
    board
}

#[test]
fn tiled_export_matches_single_shot_pixel_exact() {
    let _gpu = GPU_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let board = synthetic_multilayer_board();
    let options = PngExportOptions {
        region: ExportRegion::FullBoard { margin_mm: 2.0 },
        sizing: PngSizing::ExactPixels {
            width: 600,
            height: 400,
        },
        background: ExportBackground::Solid([18, 22, 28]),
        render_mode: RenderMode::CamXRay,
        realistic_style: RealisticStyle::default(),
        flipped_x: false,
    };
    let layout = compute_png_export_layout(board_export_bbox(&board), &options).unwrap();

    let mut headless = HeadlessRenderer::new().expect("headless wgpu adapter");
    let single = headless
        .render_board_to_rgba_with_mode(
            &board,
            &layout.camera,
            layout.width,
            layout.height,
            background_clear_color(options.background),
            options.render_mode,
            options.realistic_style,
        )
        .expect("single-shot render");

    let mut progress = Vec::new();
    let tiled = headless
        .export_board_png_with_tile_size(
            &board,
            &layout.camera,
            layout.width,
            layout.height,
            &options,
            256,
            Some(&mut |done, total| progress.push((done, total))),
        )
        .expect("tiled render");

    assert_eq!(
        progress,
        vec![(1, 6), (2, 6), (3, 6), (4, 6), (5, 6), (6, 6)]
    );
    assert_eq!(single.dimensions(), tiled.dimensions());

    let diff_pixels = single
        .pixels()
        .zip(tiled.pixels())
        .filter(|(a, b)| a != b)
        .count();
    assert_eq!(
        diff_pixels, 0,
        "expected 0 differing pixels between single-shot and tiled (256px), got {diff_pixels}"
    );
}

#[test]
fn transparent_export_unpremultiplies_straight_alpha() {
    let _gpu = GPU_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut board = Board::new("transparent_alpha_test");
    let mut layer = Layer::new(
        LayerId(0),
        "semi_cu".to_string(),
        "semi_cu.gbr".to_string(),
        LayerRole::Copper {
            index: 1,
            side: CopperSide::Top,
            kind: Some(CopperKind::Signal),
        },
    );
    layer.display.color_rgb = [200, 100, 50];
    layer.display.opacity = 0.5;
    layer.display.visible = true;
    layer.apertures.push(ApertureDef {
        id: ApertureId(0),
        d_code: 10,
        shape: ApertureShape::Rectangle {
            width_nm: 10 * MM_NM,
            height_nm: 10 * MM_NM,
            hole_diameter_nm: None,
        },
        meta_id: pcb_ir::MetaId::NONE,
    });
    layer.primitives.push(Primitive {
        polarity: Polarity::Dark,
        draw_order: 0,
        meta_id: pcb_ir::MetaId::NONE,
        kind: PrimitiveKind::Flash {
            aperture_id: ApertureId(0),
            position: PointNm::new(0, 0),
            transform: pcb_ir::ApertureTransform::IDENTITY,
        },
    });
    layer.bbox = Some(BBoxNm::new(
        PointNm::new(-5 * MM_NM, -5 * MM_NM),
        PointNm::new(5 * MM_NM, 5 * MM_NM),
    ));
    board.layers.push(layer);
    board.recompute_bounds();

    let options = PngExportOptions {
        region: ExportRegion::FullBoard { margin_mm: 5.0 },
        sizing: PngSizing::ExactPixels {
            width: 200,
            height: 200,
        },
        background: ExportBackground::Transparent,
        render_mode: RenderMode::CamXRay,
        realistic_style: RealisticStyle::default(),
        flipped_x: false,
    };

    let mut headless = HeadlessRenderer::new().expect("headless wgpu adapter");
    let output = headless
        .export_board_png(&board, &options, None)
        .expect("transparent export");

    // Corner pixel is outside the pad -> fully transparent.
    assert_eq!(*output.image.get_pixel(0, 0), image::Rgba([0, 0, 0, 0]));

    // Center pixel is solidly inside the 50%-opacity rectangle -> un-premultiplied straight RGB.
    let center = *output.image.get_pixel(100, 100);
    assert!(
        center[3] > 110 && center[3] < 145,
        "expected ~50% alpha at center, got {:?}",
        center
    );
    for (ch, expected) in center.0[..3].iter().zip([200u8, 100, 50]) {
        assert!(
            ch.abs_diff(expected) <= 3,
            "expected straight RGB close to [200, 100, 50], got {:?}",
            center
        );
    }
}

#[test]
fn png_phys_chunk_encodes_dpi_and_valid_crc() {
    let img = RgbaImage::from_pixel(4, 4, image::Rgba([10, 20, 30, 255]));
    let dpi = 600.0;
    let bytes = encode_png_with_dpi(&img, dpi).expect("encode png with dpi");

    assert_eq!(&bytes[..8], PNG_SIGNATURE);

    // Locate pHYs chunk immediately after IHDR.
    let ihdr_len = u32::from_be_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize;
    let phys_offset = 8 + 12 + ihdr_len;
    let phys_len = u32::from_be_bytes([
        bytes[phys_offset],
        bytes[phys_offset + 1],
        bytes[phys_offset + 2],
        bytes[phys_offset + 3],
    ]);
    assert_eq!(phys_len, 9);

    let type_and_data = &bytes[phys_offset + 4..phys_offset + 4 + 13];
    assert_eq!(&type_and_data[0..4], b"pHYs");
    let expected_ppm = (dpi / 0.0254_f64).round() as u32;
    let x_ppm = u32::from_be_bytes(type_and_data[4..8].try_into().unwrap());
    let y_ppm = u32::from_be_bytes(type_and_data[8..12].try_into().unwrap());
    let unit = type_and_data[12];
    assert_eq!(x_ppm, expected_ppm);
    assert_eq!(y_ppm, expected_ppm);
    assert_eq!(unit, 1);

    let stored_crc = u32::from_be_bytes(
        bytes[phys_offset + 17..phys_offset + 21]
            .try_into()
            .unwrap(),
    );
    assert_eq!(stored_crc, crc32_ieee(type_and_data));

    // Verify the image crate can still decode the PNG with pHYs intact.
    let decoded = image::load_from_memory_with_format(&bytes, image::ImageFormat::Png)
        .expect("decode png with pHYs");
    assert_eq!(decoded.width(), 4);
    assert_eq!(decoded.height(), 4);
}

#[test]
fn inject_png_phys_chunk_replaces_existing_phys() {
    let img = RgbaImage::from_pixel(4, 4, image::Rgba([10, 20, 30, 255]));
    let first = encode_png_with_dpi(&img, 300.0).expect("encode at 300 dpi");
    let second = inject_png_phys_chunk(&first, 600.0).expect("replace with 600 dpi");

    let mut offset = 8usize;
    let mut chunks = Vec::new();
    while offset < second.len() {
        let len = u32::from_be_bytes(second[offset..offset + 4].try_into().unwrap()) as usize;
        let ty: [u8; 4] = second[offset + 4..offset + 8].try_into().unwrap();
        let payload_end = offset + 8 + len;
        let crc = u32::from_be_bytes(second[payload_end..payload_end + 4].try_into().unwrap());
        chunks.push((ty, second[offset + 4..payload_end].to_vec(), crc));
        offset = payload_end + 4;
        if &ty == b"IEND" {
            break;
        }
    }
    assert_eq!(&chunks[0].0, b"IHDR");
    assert_eq!(&chunks[1].0, b"pHYs");
    let phys_chunks: Vec<_> = chunks.iter().filter(|(ty, _, _)| ty == b"pHYs").collect();
    assert_eq!(phys_chunks.len(), 1, "expected exactly one pHYs chunk");

    let expected_ppm = (600.0_f64 / 0.0254).round() as u32;
    let type_and_data = &phys_chunks[0].1;
    assert_eq!(
        u32::from_be_bytes(type_and_data[4..8].try_into().unwrap()),
        expected_ppm
    );
    assert_eq!(
        u32::from_be_bytes(type_and_data[8..12].try_into().unwrap()),
        expected_ppm
    );
    assert_eq!(type_and_data[12], 1);
    assert_eq!(phys_chunks[0].2, crc32_ieee(type_and_data));

    let decoded = image::load_from_memory_with_format(&second, image::ImageFormat::Png)
        .expect("decode updated png");
    assert_eq!((decoded.width(), decoded.height()), (4, 4));
}

#[test]
fn tiled_export_realistic_and_flipped_match_single_shot() {
    let _gpu = GPU_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let board = synthetic_multilayer_board();
    let mut headless = HeadlessRenderer::new().expect("headless wgpu adapter");

    // 1. Realistic2D (exercises 1-px tile padding for 4-neighbor gradient shading)
    let realistic_opts = PngExportOptions {
        region: ExportRegion::FullBoard { margin_mm: 2.0 },
        sizing: PngSizing::ExactPixels {
            width: 600,
            height: 400,
        },
        background: ExportBackground::Solid([18, 22, 28]),
        render_mode: RenderMode::Realistic2D,
        realistic_style: RealisticStyle::default(),
        flipped_x: false,
    };
    let layout = compute_png_export_layout(board_export_bbox(&board), &realistic_opts).unwrap();
    let single_r = headless
        .render_board_to_rgba_with_mode(
            &board,
            &layout.camera,
            layout.width,
            layout.height,
            background_clear_color(realistic_opts.background),
            realistic_opts.render_mode,
            realistic_opts.realistic_style,
        )
        .expect("single-shot realistic");
    let tiled_r = headless
        .export_board_png_with_tile_size(
            &board,
            &layout.camera,
            layout.width,
            layout.height,
            &realistic_opts,
            256,
            None,
        )
        .expect("tiled realistic");
    let diff_r = single_r
        .pixels()
        .zip(tiled_r.pixels())
        .filter(|(a, b)| a != b)
        .count();
    assert_eq!(
        diff_r, 0,
        "expected 0 differing pixels for padded Realistic2D tiled export, got {diff_r}"
    );

    // 2. Flipped horizontal view (Bottom View)
    let flipped_opts = PngExportOptions {
        render_mode: RenderMode::CamXRay,
        flipped_x: true,
        ..realistic_opts
    };
    let flip_layout = compute_png_export_layout(board_export_bbox(&board), &flipped_opts).unwrap();
    let single_f = headless
        .render_board_to_rgba_with_mode(
            &board,
            &flip_layout.camera,
            flip_layout.width,
            flip_layout.height,
            background_clear_color(flipped_opts.background),
            flipped_opts.render_mode,
            flipped_opts.realistic_style,
        )
        .expect("single-shot flipped");
    let tiled_f = headless
        .export_board_png_with_tile_size(
            &board,
            &flip_layout.camera,
            flip_layout.width,
            flip_layout.height,
            &flipped_opts,
            256,
            None,
        )
        .expect("tiled flipped");
    let diff_f = single_f
        .pixels()
        .zip(tiled_f.pixels())
        .filter(|(a, b)| a != b)
        .count();
    assert_eq!(
        diff_f, 0,
        "expected 0 differing pixels for flipped tiled export, got {diff_f}"
    );
}

#[test]
fn export_diff_png_tiled_matches_single_shot_and_alignment_bbox() {
    let _gpu = GPU_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let board_old = synthetic_multilayer_board();
    let mut board_new = synthetic_multilayer_board();
    board_new.layers[0].primitives.push(Primitive {
        polarity: Polarity::Dark,
        draw_order: 2,
        meta_id: pcb_ir::MetaId::NONE,
        kind: PrimitiveKind::TraceSegment {
            start: PointNm::new(10 * MM_NM, 10 * MM_NM),
            end: PointNm::new(50 * MM_NM, 10 * MM_NM),
            width_nm: 3 * MM_NM,
            cap_style: CapStyle::Round,
        },
    });

    let alignment = PointNm::new(5 * MM_NM, -3 * MM_NM);
    let combined = diff_export_bbox(&board_old, &board_new, alignment).expect("diff bbox");
    assert_eq!(
        combined,
        BBoxNm::new(
            PointNm::new(0, -3 * MM_NM),
            PointNm::new(65 * MM_NM, 40 * MM_NM)
        )
    );

    let items = vec![DiffRenderItem {
        old_layer: Some(0),
        new_layer: Some(0),
        effective_mode: DiffViewMode::Overlay,
        display_old: LayerDisplay::default(),
        display_new: LayerDisplay::default(),
    }];
    let style = DiffStyle {
        palette: DiffPalette::ClassicRedGreen,
        ..DiffStyle::default()
    };
    let options = PngExportOptions {
        region: ExportRegion::FullBoard { margin_mm: 2.0 },
        sizing: PngSizing::ExactPixels {
            width: 600,
            height: 400,
        },
        background: ExportBackground::Solid([18, 22, 28]),
        render_mode: RenderMode::CamXRay,
        realistic_style: RealisticStyle::default(),
        flipped_x: false,
    };
    let layout = compute_png_export_layout(Some(combined), &options).unwrap();
    let clear = background_clear_color(options.background);

    let mut headless = HeadlessRenderer::new().expect("headless wgpu adapter");
    let single = headless
        .render_diff_to_rgba(
            &board_old,
            &board_new,
            alignment,
            &items,
            style,
            &layout.camera,
            layout.width,
            layout.height,
            clear,
        )
        .expect("single-shot diff");
    let tiled = headless
        .export_diff_png_with_tile_size(
            &board_old,
            &board_new,
            alignment,
            &items,
            style,
            &layout.camera,
            layout.width,
            layout.height,
            options.background,
            256,
            None,
        )
        .expect("tiled diff");
    let diff_px = single
        .pixels()
        .zip(tiled.pixels())
        .filter(|(a, b)| a != b)
        .count();
    // Software rasterizers (e.g. Mesa lavapipe on Linux CI) can flip a handful of 4x MSAA
    // edge subsamples due to f32 rounding when shifting the tile camera origin, whereas any
    // real tiling/alignment/seam bug would affect hundreds+ pixels out of 240,000.
    assert!(
        diff_px <= 16,
        "expected <= 16 differing pixels for tiled diff export, got {diff_px}"
    );
}

#[test]
fn board_export_bbox_prefers_arc_profile_and_skips_hidden_layers() {
    // Arc profile (semicircle from (10, 0) to (-10, 0) CCW around origin) reaches y = +10 mm.
    let mut board_with_arc = Board::new("arc_profile");
    board_with_arc.profile = Some(BoardProfile {
        outer: Contour {
            segments: vec![
                ContourSegment::Arc {
                    start: PointNm::new(10 * MM_NM, 0),
                    end: PointNm::new(-10 * MM_NM, 0),
                    center: PointNm::ZERO,
                    clockwise: false,
                    full_circle: false,
                },
                ContourSegment::Line {
                    start: PointNm::new(-10 * MM_NM, 0),
                    end: PointNm::new(10 * MM_NM, 0),
                },
            ],
        },
        cutouts: Vec::new(),
        is_closed: true,
        source: Default::default(),
    });
    let mut big_layer = Layer::new(
        LayerId(0),
        "big".to_string(),
        "big.gbr".to_string(),
        LayerRole::Copper {
            index: 1,
            side: CopperSide::Top,
            kind: Some(CopperKind::Signal),
        },
    );
    big_layer.bbox = Some(BBoxNm::new(
        PointNm::new(-50 * MM_NM, -50 * MM_NM),
        PointNm::new(50 * MM_NM, 50 * MM_NM),
    ));
    board_with_arc.layers.push(big_layer);
    assert_eq!(
        board_export_bbox(&board_with_arc),
        Some(BBoxNm::new(
            PointNm::new(-10 * MM_NM, 0),
            PointNm::new(10 * MM_NM, 10 * MM_NM)
        ))
    );

    // No profile: falls back to union of visible layers only, excluding hidden layers.
    let mut board_no_profile = Board::new("visible_fallback");
    let mut vis = Layer::new(
        LayerId(0),
        "vis".to_string(),
        "vis.gbr".to_string(),
        LayerRole::Copper {
            index: 1,
            side: CopperSide::Top,
            kind: Some(CopperKind::Signal),
        },
    );
    vis.display.visible = true;
    vis.bbox = Some(BBoxNm::new(
        PointNm::new(0, 0),
        PointNm::new(12 * MM_NM, 8 * MM_NM),
    ));
    let mut hidden = Layer::new(
        LayerId(1),
        "hidden".to_string(),
        "hidden.gbr".to_string(),
        LayerRole::Copper {
            index: 2,
            side: CopperSide::Bottom,
            kind: Some(CopperKind::Signal),
        },
    );
    hidden.display.visible = false;
    hidden.bbox = Some(BBoxNm::new(
        PointNm::new(-100 * MM_NM, -100 * MM_NM),
        PointNm::new(100 * MM_NM, 100 * MM_NM),
    ));
    board_no_profile.layers.push(vis);
    board_no_profile.layers.push(hidden);
    assert_eq!(
        board_export_bbox(&board_no_profile),
        Some(BBoxNm::new(
            PointNm::new(0, 0),
            PointNm::new(12 * MM_NM, 8 * MM_NM)
        ))
    );
}
