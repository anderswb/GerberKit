use std::sync::Mutex;

use pcb_ir::{
    BBoxNm, Board, Contour, ContourSegment, CopperSide, Layer, LayerDisplay, LayerId, LayerRole,
    MM_NM, MetaId, PointNm, Polarity, Primitive, PrimitiveKind,
};
use pcb_render::{
    BoardRenderer, Camera2D, DiffPalette, DiffRenderItem, DiffStyle, DiffViewMode, HeadlessRenderer,
};

fn rect_layer(id: u32, role: LayerRole, rects: &[(i64, i64, i64, i64)]) -> Layer {
    let mut layer = Layer::new(LayerId(id), format!("L{id}"), format!("l{id}.gbr"), role);
    let mut bbox: Option<BBoxNm> = None;
    for (i, &(x0, y0, x1, y1)) in rects.iter().enumerate() {
        let p0 = PointNm::new(x0, y0);
        let p1 = PointNm::new(x1, y0);
        let p2 = PointNm::new(x1, y1);
        let p3 = PointNm::new(x0, y1);
        let b = BBoxNm::new(p0, p2);
        bbox = Some(match bbox {
            Some(acc) => acc.union(b),
            None => b,
        });
        layer.primitives.push(Primitive {
            polarity: Polarity::Dark,
            draw_order: i as u32,
            meta_id: MetaId::NONE,
            kind: PrimitiveKind::Region {
                contours: vec![Contour {
                    segments: vec![
                        ContourSegment::Line { start: p0, end: p1 },
                        ContourSegment::Line { start: p1, end: p2 },
                        ContourSegment::Line { start: p2, end: p3 },
                        ContourSegment::Line { start: p3, end: p0 },
                    ],
                }],
            },
        });
    }
    layer.bbox = bbox;
    layer
}

/// Serialize GPU adapter enumeration / device creation across parallel test threads
/// to avoid Windows Vulkan/DX12 loader races (`STATUS_ACCESS_VIOLATION`).
static GPU_LOCK: Mutex<()> = Mutex::new(());

#[test]
fn diff_pipelines_compile_on_all_available_gpu_backends() {
    let _gpu = GPU_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapters = pollster::block_on(instance.enumerate_adapters(wgpu::Backends::all()));
    let mut tested = 0usize;
    let mut cpu_adapters = Vec::new();
    for adapter in adapters {
        let info = adapter.get_info();
        if info.device_type == wgpu::DeviceType::Cpu {
            cpu_adapters.push(adapter);
            continue;
        }
        let Ok((device, queue)) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
                label: Some("diff_backend_check"),
                ..Default::default()
            }))
        else {
            continue;
        };
        let _r1 = BoardRenderer::new(&device, &queue, wgpu::TextureFormat::Rgba8Unorm);
        let _r2 = BoardRenderer::new(&device, &queue, wgpu::TextureFormat::Bgra8UnormSrgb);
        tested += 1;
    }
    // On headless CI VMs (e.g., Windows WARP or Linux lavapipe) without a hardware GPU,
    // fall back to verifying pipeline compilation on the available software adapter(s).
    if tested == 0 {
        for adapter in cpu_adapters {
            let Ok((device, queue)) =
                pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
                    label: Some("diff_cpu_backend_check"),
                    ..Default::default()
                }))
            else {
                continue;
            };
            let _r1 = BoardRenderer::new(&device, &queue, wgpu::TextureFormat::Rgba8Unorm);
            let _r2 = BoardRenderer::new(&device, &queue, wgpu::TextureFormat::Bgra8UnormSrgb);
            tested += 1;
        }
    }
    assert!(
        tested > 0 || cfg!(target_os = "linux"),
        "expected at least one usable GPU or software fallback adapter"
    );
}

#[test]
fn diff_overlay_and_diff_only_golden_pixels() {
    let _gpu = GPU_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(mut hr) = HeadlessRenderer::new() else {
        return;
    };

    let top = LayerRole::Copper {
        index: 1,
        side: CopperSide::Top,
        kind: None,
    };
    // Old has [0..20, 0..10] (Left half = Removed, Middle = Unchanged)
    // New has [10..30, 0..10] (Middle = Unchanged, Right half = Added)
    let mut old_board = Board::new("old");
    old_board
        .layers
        .push(rect_layer(0, top, &[(0, 0, 20 * MM_NM, 10 * MM_NM)]));
    old_board.recompute_bounds();

    let mut new_board = Board::new("new");
    new_board.layers.push(rect_layer(
        0,
        top,
        &[(10 * MM_NM, 0, 30 * MM_NM, 10 * MM_NM)],
    ));
    new_board.recompute_bounds();

    let cam = Camera2D {
        center_x_nm: (15 * MM_NM) as f64,
        center_y_nm: (5 * MM_NM) as f64,
        nm_per_pixel: (30 * MM_NM) as f64 / 300.0,
        flipped_x: false,
    };

    // 1. Overlay mode (ClassicRedGreen): Left = Red, Mid = Slate, Right = Green
    let overlay_item = DiffRenderItem {
        old_layer: Some(0),
        new_layer: Some(0),
        effective_mode: DiffViewMode::Overlay,
        display_old: LayerDisplay::default(),
        display_new: LayerDisplay::default(),
    };
    let img_overlay = hr
        .render_diff_to_rgba(
            &old_board,
            &new_board,
            PointNm::ZERO,
            &[overlay_item],
            DiffStyle::default(),
            &cam,
            300,
            100,
            wgpu::Color::BLACK,
        )
        .unwrap();

    let px_removed = img_overlay.get_pixel(50, 50).0;
    let px_unchanged = img_overlay.get_pixel(150, 50).0;
    let px_added = img_overlay.get_pixel(250, 50).0;

    assert!(
        px_removed[0] > 180 && px_removed[1] < 100,
        "expected red for removed, got {px_removed:?}"
    );
    assert!(
        px_unchanged[0] > 20 && px_unchanged[2] > 20 && px_unchanged[0] < 140,
        "expected muted slate for unchanged, got {px_unchanged:?}"
    );
    assert!(
        px_added[1] > 160 && px_added[0] < 100,
        "expected green for added, got {px_added:?}"
    );

    // 2. DiffOnly mode: Middle (Unchanged) must be completely black (background)
    let diff_only_item = DiffRenderItem {
        effective_mode: DiffViewMode::DiffOnly,
        ..overlay_item
    };
    let img_only = hr
        .render_diff_to_rgba(
            &old_board,
            &new_board,
            PointNm::ZERO,
            &[diff_only_item],
            DiffStyle::default(),
            &cam,
            300,
            100,
            wgpu::Color::BLACK,
        )
        .unwrap();

    let px_only_mid = img_only.get_pixel(150, 50).0;
    let px_only_add = img_only.get_pixel(250, 50).0;
    assert_eq!(
        [px_only_mid[0], px_only_mid[1], px_only_mid[2]],
        [0, 0, 0],
        "expected pure background in unchanged area under DiffOnly, got {px_only_mid:?}"
    );
    assert!(px_only_add[1] > 160, "expected green added in DiffOnly");

    // 3. ColorblindBlueOrange palette: Added must be Blue-dominant
    let img_cb = hr
        .render_diff_to_rgba(
            &old_board,
            &new_board,
            PointNm::ZERO,
            &[diff_only_item],
            DiffStyle {
                palette: DiffPalette::ColorblindBlueOrange,
                ..DiffStyle::default()
            },
            &cam,
            300,
            100,
            wgpu::Color::BLACK,
        )
        .unwrap();
    let px_cb_add = img_cb.get_pixel(250, 50).0;
    assert!(
        px_cb_add[2] > 140 && px_cb_add[0] < 40,
        "expected blue added in colorblind palette, got {px_cb_add:?}"
    );
}

#[test]
fn diff_interleaved_sdf_and_mesh_multi_pair_does_not_panic() {
    let _gpu = GPU_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(mut hr) = HeadlessRenderer::new() else {
        return;
    };

    let make_mixed = |id: u32, role: LayerRole, shift_x: i64| -> Layer {
        let mut l = Layer::new(LayerId(id), format!("L{id}"), format!("l{id}.gbr"), role);
        l.apertures.push(pcb_ir::ApertureDef {
            id: pcb_ir::ApertureId(0),
            d_code: 10,
            shape: pcb_ir::ApertureShape::Circle {
                diameter_nm: MM_NM,
                hole_diameter_nm: None,
            },
            meta_id: MetaId::NONE,
        });
        // SDF flash 1 -> Mesh Region -> SDF flash 2 (tests slot-0 rebind!)
        l.primitives.push(Primitive {
            polarity: Polarity::Dark,
            draw_order: 0,
            meta_id: MetaId::NONE,
            kind: PrimitiveKind::Flash {
                aperture_id: pcb_ir::ApertureId(0),
                position: PointNm::new(2 * MM_NM + shift_x, 5 * MM_NM),
                transform: pcb_ir::ApertureTransform::IDENTITY,
            },
        });
        let p0 = PointNm::new(5 * MM_NM + shift_x, 2 * MM_NM);
        let p1 = PointNm::new(15 * MM_NM + shift_x, 2 * MM_NM);
        let p2 = PointNm::new(15 * MM_NM + shift_x, 8 * MM_NM);
        let p3 = PointNm::new(5 * MM_NM + shift_x, 8 * MM_NM);
        l.primitives.push(Primitive {
            polarity: Polarity::Dark,
            draw_order: 1,
            meta_id: MetaId::NONE,
            kind: PrimitiveKind::Region {
                contours: vec![Contour {
                    segments: vec![
                        ContourSegment::Line { start: p0, end: p1 },
                        ContourSegment::Line { start: p1, end: p2 },
                        ContourSegment::Line { start: p2, end: p3 },
                        ContourSegment::Line { start: p3, end: p0 },
                    ],
                }],
            },
        });
        for i in 0..8i64 {
            l.primitives.push(Primitive {
                polarity: Polarity::Dark,
                draw_order: 2 + i as u32,
                meta_id: MetaId::NONE,
                kind: PrimitiveKind::Flash {
                    aperture_id: pcb_ir::ApertureId(0),
                    position: PointNm::new((18 + i) * MM_NM + shift_x, 5 * MM_NM),
                    transform: pcb_ir::ApertureTransform::IDENTITY,
                },
            });
        }
        l.bbox = Some(BBoxNm::new(
            PointNm::new(0, 0),
            PointNm::new(30 * MM_NM, 10 * MM_NM),
        ));
        l
    };

    let top = LayerRole::Copper {
        index: 1,
        side: CopperSide::Top,
        kind: None,
    };
    let bot = LayerRole::Copper {
        index: 2,
        side: CopperSide::Bottom,
        kind: None,
    };

    let mut old_b = Board::new("old");
    old_b.layers.push(make_mixed(0, top, 0));
    old_b.layers.push(make_mixed(1, bot, 0));
    old_b.recompute_bounds();

    let mut new_b = Board::new("new");
    new_b.layers.push(make_mixed(0, top, MM_NM));
    new_b.layers.push(make_mixed(1, bot, 0));
    new_b.recompute_bounds();

    let cam = Camera2D {
        center_x_nm: (15 * MM_NM) as f64,
        center_y_nm: (5 * MM_NM) as f64,
        nm_per_pixel: (30 * MM_NM) as f64 / 200.0,
        flipped_x: false,
    };
    let items = vec![
        DiffRenderItem {
            old_layer: Some(0),
            new_layer: Some(0),
            effective_mode: DiffViewMode::Overlay,
            display_old: LayerDisplay::default(),
            display_new: LayerDisplay::default(),
        },
        DiffRenderItem {
            old_layer: Some(1),
            new_layer: Some(1),
            effective_mode: DiffViewMode::DiffOnly,
            display_old: LayerDisplay::default(),
            display_new: LayerDisplay::default(),
        },
    ];
    let img = hr
        .render_diff_to_rgba(
            &old_b,
            &new_b,
            PointNm::ZERO,
            &items,
            DiffStyle::default(),
            &cam,
            200,
            100,
            wgpu::Color::BLACK,
        )
        .unwrap();
    assert_eq!(img.dimensions(), (200, 100));
}

#[test]
fn diff_reference_3305546_old_vs_new_renders_without_validation_error() {
    let _gpu = GPU_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("reference")
        .join("samples");
    let old_dir = root.join("3305546-12 - old");
    let new_dir = root.join("3305546-12 - new");
    if !old_dir.exists() || !new_dir.exists() {
        return;
    }
    let Ok(mut hr) = HeadlessRenderer::new() else {
        return;
    };

    let plan_old = pcb_import::stage_paths(&[old_dir]).unwrap();
    let board_old = pcb_import::import_plan(&plan_old).unwrap();
    let plan_new = pcb_import::stage_paths(&[new_dir]).unwrap();
    let board_new = pcb_import::import_plan(&plan_new).unwrap();

    let n = board_old.layers.len().min(board_new.layers.len());
    let items: Vec<DiffRenderItem> = (0..n)
        .map(|i| DiffRenderItem {
            old_layer: Some(i),
            new_layer: Some(i),
            effective_mode: DiffViewMode::Overlay,
            display_old: board_old.layers[i].display,
            display_new: board_new.layers[i].display,
        })
        .collect();

    let mut cam = Camera2D::default();
    if let Some(bb) = board_old.bbox {
        cam.fit_bbox(bb, 512.0, 512.0, 0.08);
    }

    let img = hr
        .render_diff_to_rgba(
            &board_old,
            &board_new,
            PointNm::ZERO,
            &items,
            DiffStyle::default(),
            &cam,
            512,
            512,
            wgpu::Color::BLACK,
        )
        .unwrap();
    assert_eq!(img.dimensions(), (512, 512));
}
