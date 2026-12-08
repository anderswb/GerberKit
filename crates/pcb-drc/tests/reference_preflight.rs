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
