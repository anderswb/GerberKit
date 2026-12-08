//! Integration tests verifying `pcb-import` and `pcb-geom` against local Ucamco & Allegro
//! reference archives under `reference/`.
//!
//! All tests skip gracefully when the gitignored `reference/` directory is absent.

use std::path::{Path, PathBuf};

use pcb_import::{
    DetectedFileKind, DetectionSource, Units, ZeroSuppression, import_plan, stage_paths,
};
use pcb_ir::{CopperSide, DrawingKind, DrillLayerKind, LayerRole, LayerSpan, PrimitiveKind};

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
fn allegro_3306707_12_full_package_import() {
    let Some(dir) = ref_path("samples/allegro-3306707-12") else {
        eprintln!("skipping allegro test: reference/samples/allegro-3306707-12 absent");
        return;
    };

    let plan = stage_paths(&[dir]).expect("stage allegro folder");

    // Verify companion files are excluded from geometry layers
    let nc_param = plan
        .files
        .iter()
        .find(|f| f.relative_path.ends_with("nc_param.txt"))
        .expect("nc_param.txt staged");
    assert_eq!(nc_param.kind, DetectedFileKind::CompanionParam);
    assert!(!nc_param.include);

    // Verify IPC-D-356A netlist is recognized and staged for import
    let ipc = plan
        .files
        .iter()
        .find(|f| f.relative_path.ends_with(".ipc"))
        .expect(".ipc staged");
    assert_eq!(ipc.kind, DetectedFileKind::NetlistIpc356);
    assert!(ipc.include);

    // Verify Allegro G04 primary-class priority: Assembly_bot.art -> Assembly (not Outline)
    let asm = plan
        .files
        .iter()
        .find(|f| f.relative_path.contains("Assembly_bot.art"))
        .expect("Assembly_bot.art staged");
    assert_eq!(asm.role, LayerRole::Drawing(DrawingKind::Assembly));
    assert_eq!(asm.detection_source, DetectionSource::AllegroG04);

    // Verify TOP copper & outline classification
    let top = plan
        .files
        .iter()
        .find(|f| f.relative_path.contains("01_TOP.art"))
        .expect("01_TOP.art staged");
    assert_eq!(
        top.role,
        LayerRole::Copper {
            index: 1,
            side: CopperSide::Top,
            kind: None,
        }
    );

    let outline = plan
        .files
        .iter()
        .find(|f| f.relative_path.contains("Board_outline.art"))
        .expect("Board_outline.art staged");
    assert_eq!(outline.role, LayerRole::Outline { edge_plated: false });

    // Verify nc_param.txt 3:5 metric None format applied to drills and rout
    let drl_p = plan
        .files
        .iter()
        .find(|f| f.relative_path.ends_with("3306707-12-1-8.drl"))
        .expect("plated drl staged");
    let fmt = drl_p.effective_format().expect("drl format");
    assert_eq!(fmt.units, Units::Millimeters);
    assert_eq!(fmt.integer_digits, 3);
    assert_eq!(fmt.decimal_digits, 5);
    assert_eq!(fmt.zero_suppression, ZeroSuppression::None);
    assert!(matches!(
        drl_p.role,
        LayerRole::Drill {
            plated: true,
            kind: DrillLayerKind::Drill,
            ..
        }
    ));

    let drl_np = plan
        .files
        .iter()
        .find(|f| f.relative_path.ends_with("3306707-12-1-8-np.drl"))
        .expect("np drl staged");
    assert!(matches!(
        drl_np.role,
        LayerRole::Drill {
            plated: false,
            kind: DrillLayerKind::Drill,
            ..
        }
    ));

    // Import full board
    let board = import_plan(&plan).expect("import allegro board");
    assert_eq!(board.layers.len(), 6);
    assert!(board.bbox.is_some());

    // Check TOP copper, drills, and rout slots all have primitives and aligned bboxes
    let top_layer = board
        .layers
        .iter()
        .find(|l| {
            matches!(
                l.role,
                LayerRole::Copper {
                    side: CopperSide::Top,
                    ..
                }
            )
        })
        .expect("top copper layer");
    assert!(!top_layer.primitives.is_empty());

    let rout_layer = board
        .layers
        .iter()
        .find(|l| {
            matches!(
                l.role,
                LayerRole::Drill {
                    kind: DrillLayerKind::Rout,
                    ..
                }
            )
        })
        .expect("rout layer");
    let slot_count = rout_layer
        .primitives
        .iter()
        .filter(|p| matches!(p.kind, PrimitiveKind::DrillSlot { .. }))
        .count();
    assert!(
        slot_count >= 6,
        "expected >= 6 plated rout slots, got {slot_count}"
    );

    let drill_layer = board
        .layers
        .iter()
        .find(|l| l.source_filename.ends_with("3306707-12-1-8.drl"))
        .expect("plated drill layer");
    let hit_count = drill_layer
        .primitives
        .iter()
        .filter(|p| matches!(p.kind, PrimitiveKind::DrillHit { .. }))
        .count();
    assert!(
        hit_count > 1000,
        "expected >1000 plated drill hits, got {hit_count}"
    );

    // Verify drill bbox lies inside (or very close to) top copper bbox (alignment check!)
    let top_bb = top_layer.bbox.expect("top bbox");
    let drl_bb = drill_layer.bbox.expect("drill bbox");
    assert!(
        drl_bb.min.x >= top_bb.min.x - 10_000_000 && drl_bb.max.x <= top_bb.max.x + 10_000_000,
        "drill X range {:?} misaligned with copper X range {:?}",
        (drl_bb.min.x, drl_bb.max.x),
        (top_bb.min.x, top_bb.max.x)
    );

    // Verify IPC-D-356A netlist imported, merged 017 continuations, resolved m0000 alias, and aligned!
    let nl = board
        .netlist
        .as_ref()
        .expect("IPC-D-356A netlist should be imported");
    assert_eq!(nl.source_kind, Some(pcb_ir::NetlistSourceKind::IpcD356A));
    assert_eq!(nl.padstacks.len(), 2674 + 1908 + 16);
    assert!(
        nl.nets
            .iter()
            .any(|n| board.interner.resolve(n.name) == Some("FLASH_IO1_MISOX")),
        "expected long net alias m0000 -> FLASH_IO1_MISOX to be resolved"
    );
    let ext = nl.ipc356_extras().expect("Ipc356Extras");
    assert_eq!(
        ext.mask_convention,
        pcb_ir::SolderMaskConvention::MaskOpening
    );
    assert_eq!(ext.writer.as_deref(), Some("Cadence Allegro"));
    let nl_bb = nl.bbox.expect("netlist bbox");
    assert!(
        nl_bb.min.x >= top_bb.min.x - 5_000_000 && nl_bb.max.x <= top_bb.max.x + 5_000_000,
        "IPC-356 X range {:?} misaligned with copper X range {:?}",
        (nl_bb.min.x, nl_bb.max.x),
        (top_bb.min.x, top_bb.max.x)
    );
}

#[test]
fn ucamco_fab_test_files_1_and_2_import_cleanly() {
    for zip_name in [
        "ucamco/test-files/pcb-fabrication-data-test-file-1_en.zip",
        "ucamco/test-files/pcb-fabrication-data-test-file-2_en.zip",
    ] {
        let Some(zip_path) = ref_path(zip_name) else {
            eprintln!("skipping {zip_name}: reference file absent");
            continue;
        };
        let plan = stage_paths(&[zip_path]).expect("stage ucamco fab zip");
        let board = import_plan(&plan).expect("import ucamco fab board");
        assert!(!board.layers.is_empty(), "{zip_name} produced 0 layers");
        assert!(board.bbox.is_some(), "{zip_name} has no bbox");

        let copper_count = board
            .layers
            .iter()
            .filter(|l| matches!(l.role, LayerRole::Copper { .. }))
            .count();
        assert!(
            copper_count >= 4,
            "{zip_name}: expected >= 4 copper layers, got {copper_count}"
        );

        if zip_name.contains("file-2") {
            assert_eq!(
                copper_count, 10,
                "10-layer HDI test file should have 10 copper layers"
            );
            let has_buried_or_blind = board.layers.iter().any(|l| {
                matches!(
                    l.role,
                    LayerRole::Drill {
                        span: LayerSpan::Blind { .. } | LayerSpan::Buried { .. },
                        ..
                    }
                )
            });
            assert!(
                has_buried_or_blind,
                "10-layer HDI test file should have blind/buried drill spans"
            );
        }
    }
}

#[test]
fn ucamco_x3_and_non_english_archives_import_cleanly() {
    for zip_name in [
        "ucamco/test-files/gerber-layer-format-x3-kit-dev-coldfire-xilinx_en.zip",
        "ucamco/test-files/gerber-layer-format-x3-li-ion-charger_en.zip",
        "ucamco/test-files/gerber-layer-format-x3-stickhub_en.zip",
    ] {
        let Some(zip_path) = ref_path(zip_name) else {
            eprintln!("skipping {zip_name}: reference file absent");
            continue;
        };
        let plan = stage_paths(&[zip_path]).expect("stage x3 zip");
        let board = import_plan(&plan).expect("import x3 board");
        assert!(!board.layers.is_empty(), "{zip_name} produced 0 layers");
        assert!(board.bbox.is_some(), "{zip_name} has no bbox");

        // All X3 archives have at least one Component layer classified via X2/X3 or .gbrjob
        let has_comp = board
            .layers
            .iter()
            .any(|l| matches!(l.role, LayerRole::Component { .. }));
        assert!(has_comp, "{zip_name} should have a Component layer");
    }
}

#[test]
fn ucamco_golden_layer_format_and_xnc_archives_parse_cleanly() {
    if let Some(zip_path) = ref_path("ucamco/test-files/gerber-layer-format-test-files_en.zip") {
        let plan = stage_paths(&[zip_path]).expect("stage golden gerber zip");
        let board = import_plan(&plan).expect("import golden gerber zip");
        assert!(
            board.layers.len() >= 8,
            "expected >= 8 Gerber test files, got {}",
            board.layers.len()
        );
        let non_empty = board
            .layers
            .iter()
            .filter(|l| !l.primitives.is_empty())
            .count();
        assert!(
            non_empty >= 8,
            "expected >= 8 non-empty layers, got {non_empty}"
        );
    }

    if let Some(zip_path) = ref_path("ucamco/test-files/xnc-format-test-files_en.zip") {
        let plan = stage_paths(&[zip_path]).expect("stage xnc zip");
        let board = import_plan(&plan).expect("import xnc zip");
        assert!(!board.layers.is_empty(), "xnc zip produced 0 layers");
        let has_slots = board.layers.iter().any(|l| {
            l.primitives
                .iter()
                .any(|p| matches!(p.kind, PrimitiveKind::DrillSlot { .. }))
        });
        assert!(
            has_slots,
            "xnc zip should contain routed DrillSlot primitives"
        );
    }
}

#[test]
fn allegro_3306707_12_complete_production_zip() {
    let Some(zip_path) = ref_path("samples/3306707-12.zip") else {
        eprintln!("skipping 3306707-12.zip test: reference/samples/3306707-12.zip absent");
        return;
    };

    let plan = stage_paths(&[zip_path]).expect("stage 3306707-12.zip");

    // PDF files must be ignored completely during staging
    assert!(
        !plan
            .files
            .iter()
            .any(|f| f.relative_path.to_ascii_lowercase().ends_with(".pdf")),
        "PDF files must be ignored during import discovery"
    );

    // Masterdrawing and all 12 z-ctrl files must be classified as Drawing(Mechanical)
    let master = plan
        .files
        .iter()
        .find(|f| f.relative_path.contains("Masterdrawing.art"))
        .expect("Masterdrawing.art staged");
    assert_eq!(master.role, LayerRole::Drawing(DrawingKind::Mechanical));

    let zctrl_files: Vec<_> = plan
        .files
        .iter()
        .filter(|f| f.relative_path.contains("Z-CTRL"))
        .collect();
    assert_eq!(zctrl_files.len(), 12);
    for zf in zctrl_files {
        assert_eq!(
            zf.role,
            LayerRole::Drawing(DrawingKind::Mechanical),
            "{} should be Drawing(Mechanical)",
            zf.relative_path
        );
    }

    // Only Board_outline.art should be classified as Outline
    let outlines: Vec<_> = plan
        .files
        .iter()
        .filter(|f| matches!(f.role, LayerRole::Outline { .. }))
        .collect();
    assert_eq!(outlines.len(), 1);
    assert!(outlines[0].relative_path.contains("Board_outline.art"));

    // Bottom copper must normalize to L8 during staging (not placeholder 99)
    let bot_cu = plan
        .files
        .iter()
        .find(|f| f.relative_path.contains("08_BOTTOM.art"))
        .expect("08_BOTTOM.art staged");
    assert_eq!(
        bot_cu.role,
        LayerRole::Copper {
            index: 8,
            side: CopperSide::Bottom,
            kind: None,
        }
    );

    // Full import succeeds with 8 copper layers + reconstructed profile
    let board = import_plan(&plan).expect("import 3306707-12.zip");
    let copper_count = board
        .layers
        .iter()
        .filter(|l| matches!(l.role, LayerRole::Copper { .. }))
        .count();
    assert_eq!(copper_count, 8, "expected 8 copper layers");
    assert!(
        board.profile.is_some(),
        "expected reconstructed BoardProfile"
    );

    // Verify all plated drill hits (including R-repeat holes) lie inside the board outline bbox!
    let outline_bb = board
        .layers
        .iter()
        .find(|l| matches!(l.role, LayerRole::Outline { .. }))
        .and_then(|l| l.bbox)
        .expect("outline bbox");
    let plated_drl = board
        .layers
        .iter()
        .find(|l| l.source_filename.ends_with("3306707-12-1-8.drl"))
        .expect("plated drill layer");
    let drl_bb = plated_drl.bbox.expect("drill bbox");
    assert!(
        drl_bb.min.x >= outline_bb.min.x
            && drl_bb.max.x <= outline_bb.max.x
            && drl_bb.min.y >= outline_bb.min.y
            && drl_bb.max.y <= outline_bb.max.y,
        "drill bbox {:?} extends outside board outline {:?}",
        drl_bb,
        outline_bb
    );
    assert_eq!(
        plated_drl.primitives.len(),
        1902,
        "expected exact 1902 plated drill hits including R-repeat holes"
    );

    // Verify all 3 Pick-and-Place files import as Component layers with origin crosshairs
    let pnp_layers: Vec<_> = board
        .layers
        .iter()
        .filter(|l| matches!(l.role, LayerRole::Component { .. }))
        .collect();
    assert_eq!(pnp_layers.len(), 3, "expected 3 PnP component layers");
    for pl in pnp_layers {
        assert!(
            pl.primitives.len() >= 20,
            "PnP layer {} should have crosshair primitives",
            pl.name
        );
    }
}
