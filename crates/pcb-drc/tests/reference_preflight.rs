//! Integration tests verifying `run_preflight` against local `reference/` boards.
//!
//! Skips gracefully when `reference/` is absent (e.g. in public CI).

use std::path::PathBuf;
use std::time::Instant;

use pcb_drc::run_preflight;
use pcb_geom::LayerSpatialIndex;
use pcb_import::{import_plan, stage_paths};
use rayon::prelude::*;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

fn check_reference_package(rel_path: &str) {
    let path = repo_root().join(rel_path);
    if !path.exists() {
        eprintln!("Skipping missing local fixture: {}", path.display());
        return;
    }

    let plan = stage_paths(&[path]).expect("stage_paths failed");
    let board = import_plan(&plan).expect("import_plan failed");
    let spatial: Vec<LayerSpatialIndex> = board
        .layers
        .par_iter()
        .map(LayerSpatialIndex::from_layer)
        .collect();

    let t0 = Instant::now();
    let report = run_preflight(&board, &spatial);
    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;

    eprintln!(
        "[preflight] {rel_path}: {} layers, {}E {}W {}I in {elapsed_ms:.2} ms",
        board.layers.len(),
        report.error_count,
        report.warning_count,
        report.info_count
    );
    for f in &report.findings {
        eprintln!(
            "  [{}] {} {}: {} ({:?})",
            f.severity.badge(),
            f.rule_id.code(),
            f.title,
            f.detail,
            f.file
        );
    }

    assert_eq!(
        report.error_count, 0,
        "Expected zero Pre-Flight Errors on valid reference board {rel_path}, got: {:?}",
        report.findings
    );
}

#[test]
fn ucamco_example_1_preflight_clean() {
    check_reference_package("reference/ucamco/test-files/pcb-fabrication-data-test-file-1_en.zip");
}

#[test]
fn ucamco_example_2_preflight_clean() {
    check_reference_package("reference/ucamco/test-files/pcb-fabrication-data-test-file-2_en.zip");
}

#[test]
fn allegro_3306707_preflight_clean() {
    check_reference_package("reference/samples/3306707-12.zip");
}

#[test]
fn allegro_3305546_preflight_clean() {
    check_reference_package("reference/samples/3305546-12 - old");
}

#[test]
fn adi_allegro_tool_select_no_drills_not_empty() {
    let path = repo_root()
        .join("reference/samples/packages/ADI_ALLEGRO_GERBER_NCDRILL_ev-adf4371sd2z_gerbers.zip");
    if !path.exists() {
        eprintln!("Skipping missing local fixture: {}", path.display());
        return;
    }

    let plan = stage_paths(&[path]).expect("stage_paths failed");
    let board = import_plan(&plan).expect("import_plan failed");
    let spatial: Vec<LayerSpatialIndex> = board
        .layers
        .par_iter()
        .map(LayerSpatialIndex::from_layer)
        .collect();
    let report = run_preflight(&board, &spatial);

    let pf014: Vec<_> = report
        .findings
        .iter()
        .filter(|f| f.rule_id == pcb_drc::PreflightRuleId::PF014EmptyPhysicalLayer)
        .collect();
    assert!(
        pf014.is_empty(),
        "Expected zero PF014 findings after TOOL-SELECT NO + M00 support, got: {pf014:?}"
    );

    let pf015: Vec<_> = report
        .findings
        .iter()
        .filter(|f| f.rule_id == pcb_drc::PreflightRuleId::PF015ImplicitDrillTools)
        .collect();
    assert_eq!(
        pf015.len(),
        2,
        "Expected PF015 warning for both TOOL-SELECT NO drill files, got: {pf015:?}"
    );

    let drill_hits: usize = board
        .layers
        .iter()
        .filter(|l| matches!(l.role, pcb_ir::LayerRole::Drill { .. }))
        .map(|l| l.primitives.len())
        .sum();
    assert_eq!(drill_hits, 696 + 602, "Expected 696 + 602 drill hits");
}

#[test]
fn adi_allegro_ad9081_mils_drills_scale_and_preflight() {
    let path = repo_root()
        .join("reference/samples/packages/ADI_ALLEGRO_GERBER_NCDRILL_IPC356_ad9081-ad9082.zip");
    if !path.exists() {
        eprintln!("Skipping missing local fixture: {}", path.display());
        return;
    }

    let plan = stage_paths(&[path]).expect("stage_paths failed");
    let board = import_plan(&plan).expect("import_plan failed");
    let spatial: Vec<LayerSpatialIndex> = board
        .layers
        .par_iter()
        .map(LayerSpatialIndex::from_layer)
        .collect();
    let report = run_preflight(&board, &spatial);

    for layer in &board.layers {
        if matches!(layer.role, pcb_ir::LayerRole::Drill { .. }) {
            assert!(
                !layer.primitives.is_empty(),
                "Drill layer {} empty",
                layer.name
            );
            for prim in &layer.primitives {
                if let pcb_ir::PrimitiveKind::DrillHit {
                    finished_diameter_nm,
                    ..
                } = prim.kind
                {
                    assert!(
                        (100_000..=5_000_000).contains(&finished_diameter_nm),
                        "Unexpected drill diameter {finished_diameter_nm} nm in {}",
                        layer.name
                    );
                }
            }
        }
    }

    let bad_drill_findings: Vec<_> = report
        .findings
        .iter()
        .filter(|f| {
            matches!(
                f.rule_id,
                pcb_drc::PreflightRuleId::PF003DrillRegistrationMismatch
                    | pcb_drc::PreflightRuleId::PF014EmptyPhysicalLayer
                    | pcb_drc::PreflightRuleId::PF016ZeroDiameterDrillTool
            )
        })
        .collect();
    assert!(
        bad_drill_findings.is_empty(),
        "Expected zero drill errors/warnings on ad9081-ad9082, got: {bad_drill_findings:?}"
    );

    let ipc_warnings: Vec<_> = board
        .warnings
        .iter()
        .filter(|w| w.file.ends_with(".ipc"))
        .collect();
    assert!(
        ipc_warnings.is_empty(),
        "Expected zero IPC-356 warnings on ad9081-ad9082, got: {ipc_warnings:?}"
    );
}

#[test]
fn allegro_3306707_physical_netlist_extract_and_verify() {
    use pcb_drc::netlist::{
        ExtractionConfig, NetlistVerifyTarget, extract_physical_netlist, verify_netlists,
    };
    use std::sync::atomic::AtomicBool;

    let path = repo_root().join("reference/samples/3306707-12.zip");
    if !path.exists() {
        eprintln!("Skipping missing local fixture: {}", path.display());
        return;
    }

    let plan = stage_paths(&[path]).expect("stage_paths failed");
    let board = import_plan(&plan).expect("import_plan failed");

    let t0 = Instant::now();
    let physical = extract_physical_netlist(
        &board,
        ExtractionConfig::default(),
        &AtomicBool::new(false),
        |p| {
            eprintln!(
                "  [{:7.1} ms] stage {}/{}: {}",
                t0.elapsed().as_secs_f64() * 1000.0,
                p.completed,
                p.total,
                p.stage
            );
        },
    )
    .expect("extract_physical_netlist failed");
    let extract_ms = t0.elapsed().as_secs_f64() * 1000.0;

    let t1 = Instant::now();
    let findings = verify_netlists(&board, &physical, NetlistVerifyTarget::Auto, false);
    let verify_ms = t1.elapsed().as_secs_f64() * 1000.0;

    let filtered_nets = physical
        .nets
        .iter()
        .filter(|n| n.routed_layers.len() < n.copper_layers.len())
        .count();
    eprintln!(
        "[netlist] 3306707-12: {} nets ({filtered_nets} with via-pad-only layers filtered), {} islands, {} bridges in {extract_ms:.1} ms; verify: {} findings in {verify_ms:.1} ms",
        physical.nets.len(),
        physical.islands.len(),
        physical.bridges.len(),
        findings.len()
    );
    assert!(
        physical.nets.len() > 100,
        "Expected >100 distinct physical nets on 3306707-12, got {}",
        physical.nets.len()
    );
    assert!(
        filtered_nets > 50,
        "Expected >50 nets with pass-through via-pad layers filtered on 3306707-12, got {filtered_nets}"
    );
    let count = |rule| findings.iter().filter(|f| f.rule_id == rule).count();
    let opens = count(pcb_drc::PreflightRuleId::PF021NetlistOpen);
    let shorts = count(pcb_drc::PreflightRuleId::PF022NetlistShort);
    assert_eq!(opens, 0, "Expected 0 PF021 opens on 3306707-12");
    assert_eq!(shorts, 0, "Expected 0 PF022 shorts on 3306707-12");
}

#[test]
fn pads_offset_drills_pf003_and_auto_align() {
    use pcb_drc::{PreflightQuickAction, PreflightRuleId};
    use pcb_geom::{
        CopperPadIndex, DEFAULT_DRILL_ALIGN_TOL_NM, auto_align_drill_to_copper,
        collect_drill_hit_centers,
    };
    use pcb_ir::{LayerRole, LayerTransform, MM_NM, PointNm};

    const INCH_NM: f64 = 25_400_000.0;
    const MAX_ERR_NM: i64 = 50_000; // 0.05 mm

    let cases: [(&str, i64, i64); 3] = [
        (
            "reference/samples/packages/ADI_PADS_GERBER_NCDRILL_964A.zip",
            (18.27500 * INCH_NM).round() as i64,
            (14.66400 * INCH_NM).round() as i64,
        ),
        (
            "reference/samples/packages/ADI_PADS_GERBER_NCDRILL_1467A.zip",
            (18.50000 * INCH_NM).round() as i64,
            (14.92600 * INCH_NM).round() as i64,
        ),
        (
            "reference/samples/packages/ADI_PADS_GERBER_NCDRILL_DC512B.zip",
            (25.53 * MM_NM as f64).round() as i64,
            (35.61 * MM_NM as f64).round() as i64,
        ),
    ];

    for (rel_path, exp_dx, exp_dy) in cases {
        let path = repo_root().join(rel_path);
        if !path.exists() {
            eprintln!("Skipping missing local fixture: {}", path.display());
            continue;
        }

        let plan = stage_paths(&[path]).expect("stage_paths failed");
        let mut board = import_plan(&plan).expect("import_plan failed");
        let spatial: Vec<LayerSpatialIndex> = board
            .layers
            .par_iter()
            .map(LayerSpatialIndex::from_layer)
            .collect();

        // 1. Before alignment: PF003 must fire with AutoAlignDrillLayer quick action.
        let report_before = run_preflight(&board, &spatial);
        let pf003_before: Vec<_> = report_before
            .findings
            .iter()
            .filter(|f| f.rule_id == PreflightRuleId::PF003DrillRegistrationMismatch)
            .collect();
        assert!(
            !pf003_before.is_empty(),
            "Expected PF003 on offset drill package {rel_path}"
        );
        assert!(
            pf003_before.iter().any(|f| matches!(
                f.quick_action,
                Some(PreflightQuickAction::AutoAlignDrillLayer { .. })
            )),
            "Expected AutoAlignDrillLayer quick action on {rel_path}, got: {pf003_before:?}"
        );

        // 2. Recover exact translation across all drill layers on the board.
        let drill_indices: Vec<usize> = board
            .layers
            .iter()
            .enumerate()
            .filter_map(|(i, l)| matches!(l.role, LayerRole::Drill { .. }).then_some(i))
            .collect();
        let res = auto_align_drill_to_copper(&board, &drill_indices)
            .unwrap_or_else(|| panic!("auto_align_drill_to_copper returned None for {rel_path}"));

        let err_x = (res.delta_nm.x - exp_dx).abs();
        let err_y = (res.delta_nm.y - exp_dy).abs();
        eprintln!(
            "[auto-align] {rel_path}: dx={:.4} mm (exp {:.4} mm, err {:.4} mm), dy={:.4} mm (exp {:.4} mm, err {:.4} mm), matched={}/{} ({:.1}%), before={}",
            res.delta_nm.x as f64 / MM_NM as f64,
            exp_dx as f64 / MM_NM as f64,
            err_x as f64 / MM_NM as f64,
            res.delta_nm.y as f64 / MM_NM as f64,
            exp_dy as f64 / MM_NM as f64,
            err_y as f64 / MM_NM as f64,
            res.matched_hits,
            res.total_hits,
            res.confidence * 100.0,
            res.before_matched_hits,
        );
        assert!(
            err_x <= MAX_ERR_NM && err_y <= MAX_ERR_NM,
            "{rel_path}: offset error ({err_x} nm, {err_y} nm) exceeds 0.05 mm"
        );
        assert!(
            res.confidence >= 0.85,
            "{rel_path}: expected >= 85% post-align pad hit rate, got {:.1}%",
            res.confidence * 100.0
        );

        // 3. Bake transform into drill layers and verify PF003 clears and pad hit rate is high.
        for &di in &drill_indices {
            let mut tf = board.layers[di].transform;
            tf.translate_nm = PointNm::new(
                tf.translate_nm.x.saturating_add(res.delta_nm.x),
                tf.translate_nm.y.saturating_add(res.delta_nm.y),
            );
            let mut rebuilt = board.layers[di].clone();
            rebuilt.transform = LayerTransform::default();
            tf.bake_into_layer(&mut rebuilt);
            rebuilt.bbox = pcb_geom::compute_layer_bbox(&rebuilt);
            board.layers[di] = rebuilt;
        }
        board.recompute_bounds();

        let pad_index = CopperPadIndex::from_board(&board);
        let drill_refs: Vec<_> = drill_indices.iter().map(|&i| &board.layers[i]).collect();
        let post_hits = collect_drill_hit_centers(&drill_refs, true);
        let post_matched =
            pad_index.count_matched_hits(&post_hits, PointNm::ZERO, DEFAULT_DRILL_ALIGN_TOL_NM);
        assert!(
            post_matched * 100 >= post_hits.len() * 85,
            "{rel_path}: post-bake pad hit rate {post_matched}/{} < 85%",
            post_hits.len()
        );

        let spatial_after: Vec<LayerSpatialIndex> = board
            .layers
            .par_iter()
            .map(LayerSpatialIndex::from_layer)
            .collect();
        let report_after = run_preflight(&board, &spatial_after);
        let pf003_after: Vec<_> = report_after
            .findings
            .iter()
            .filter(|f| f.rule_id == PreflightRuleId::PF003DrillRegistrationMismatch)
            .collect();
        assert!(
            pf003_after.is_empty(),
            "{rel_path}: expected PF003 to clear after auto-align, got: {pf003_after:?}"
        );
    }
}

#[test]
fn local_odb_archives_pass_preflight_without_panics() {
    let dir = repo_root().join("reference/samples/packages");
    if !dir.is_dir() {
        eprintln!("Skipping ODB++ preflight test: reference/samples/packages absent");
        return;
    }
    let mut archives: Vec<PathBuf> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            let name = p
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            name.contains("odb") && name.ends_with(".zip")
        })
        .collect();
    archives.sort();
    if archives.is_empty() {
        eprintln!("Skipping ODB++ preflight test: no *ODB*.zip archives found");
        return;
    }

    for archive in &archives {
        let name = archive
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("<unknown>");
        let plan = stage_paths(std::slice::from_ref(archive))
            .unwrap_or_else(|e| panic!("'{name}': stage_paths failed: {e}"));
        let board =
            import_plan(&plan).unwrap_or_else(|e| panic!("'{name}': import_plan failed: {e}"));
        let spatial: Vec<LayerSpatialIndex> = board
            .layers
            .par_iter()
            .map(LayerSpatialIndex::from_layer)
            .collect();
        let report = run_preflight(&board, &spatial);
        let pf003 = report
            .findings
            .iter()
            .filter(|f| f.rule_id == pcb_drc::PreflightRuleId::PF003DrillRegistrationMismatch)
            .count();
        eprintln!(
            "[ODB++ Pre-Flight] {name}: layers={}, findings={}, pf003={pf003}",
            board.layers.len(),
            report.findings.len(),
        );
    }
}
