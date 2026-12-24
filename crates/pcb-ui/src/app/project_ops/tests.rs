use std::path::Path;

use pcb_ir::{FilePolarity, LayerRole, WarningSeverity};

use crate::hash::hash_file;
use crate::project::{ProjectLayerEntry, ProjectSourceEntry};

use super::worker::load_project_worker;
use super::*;

use std::io::Write as _;

use pcb_ir::{CopperKind, CopperSide};

use crate::project::{GKPROJ_SCHEMA_VERSION, ProjectOriginMode, ProjectRenderMode};

const MIN_TOP_GBR: &[u8] =
    b"%MOMM*%\n%FSLAX35Y35*%\n%ADD10C,0.5*%\nD10*\nX100000Y100000D03*\nM02*\n";
const MIN_BOT_GBR: &[u8] =
    b"%MOMM*%\n%FSLAX35Y35*%\n%ADD10C,0.5*%\nD10*\nX200000Y200000D03*\nM02*\n";
const MIN_BOT_GBR_MOD: &[u8] =
    b"%MOMM*%\n%FSLAX35Y35*%\n%ADD10C,0.6*%\nD10*\nX250000Y250000D03*\nM02*\n";

fn write_test_zip(path: &Path, members: &[(&str, &[u8])]) {
    let file = std::fs::File::create(path).unwrap();
    let mut zw = zip::ZipWriter::new(file);
    let opts = zip::write::SimpleFileOptions::default();
    for (name, bytes) in members {
        zw.start_file(*name, opts).unwrap();
        zw.write_all(bytes).unwrap();
    }
    zw.finish().unwrap();
}

#[test]
fn zip_archive_session_roundtrip_and_excluded_files() {
    let dir = std::env::temp_dir().join(format!("gk_proj_zip_test_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let zip_path = dir.join("rev_b.zip");
    write_test_zip(
        &zip_path,
        &[
            ("gerbers/top.gbr", MIN_TOP_GBR),
            ("gerbers/bot.gbr", MIN_BOT_GBR),
        ],
    );
    let (zip_size, zip_hash) = hash_file(&zip_path).unwrap();

    let proj_path = dir.join("rev_b.gkproj");
    let top_role = LayerRole::Copper {
        index: 1,
        side: CopperSide::Top,
        kind: Some(CopperKind::Signal),
    };
    let proj = GkProject {
        schema_version: GKPROJ_SCHEMA_VERSION,
        board_name: "rev-b".into(),
        render_mode: ProjectRenderMode::CamXRay,
        origin_mode: ProjectOriginMode::GerberZero,
        user_datum_nm: [0, 0],
        external_tool_table: None,
        source_roots: vec![ProjectSourceEntry {
            path: "rev_b.zip".into(),
            size: Some(zip_size),
            sha256: Some(zip_hash.clone()),
        }],
        excluded_files: vec!["gerbers/bot.gbr".into()],
        display_unit: None,
        realistic_style: None,
        layers: vec![ProjectLayerEntry {
            path: "rev_b.zip".into(),
            archive_member: Some("gerbers/top.gbr".into()),
            source_size: Some(zip_size),
            source_sha256: Some(zip_hash),
            role: top_role,
            visible: false,
            opacity: 0.42,
            color_rgb: [12, 34, 56],
            file_polarity: FilePolarity::Positive,
            render_mask_film: false,
            inverted: true,
            format_override: None,
            transform: None,
        }],
        diff: None,
        drc: None,
    };
    proj.save_to_file(&proj_path).unwrap();

    let loaded = GkProject::load_from_file(&proj_path).unwrap();
    let done = load_project_worker(proj_path, loaded).expect("zip session should load");
    assert!(done.changed_files.is_empty());
    assert!(done.missing_files.is_empty());
    assert_eq!(done.board.layers.len(), 1);
    let layer = &done.board.layers[0];
    assert_eq!(layer.source_filename, "gerbers/top.gbr");
    assert!(!layer.display.visible);
    assert!(layer.display.inverted);
    assert_eq!(layer.display.color_rgb, [12, 34, 56]);
    assert!((layer.display.opacity - 0.42).abs() < 1e-5);
    assert_eq!(done.resolved_paths[0].as_deref(), Some(zip_path.as_path()));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn changed_source_emits_warning_and_preserves_overrides() {
    let dir = std::env::temp_dir().join(format!("gk_proj_changed_test_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let bot_path = dir.join("bot.gbr");
    std::fs::write(&bot_path, MIN_BOT_GBR).unwrap();
    let (orig_size, orig_hash) = hash_file(&bot_path).unwrap();

    let proj_path = dir.join("board.gkproj");
    let bot_role = LayerRole::Copper {
        index: 2,
        side: CopperSide::Bottom,
        kind: Some(CopperKind::Signal),
    };
    let proj = GkProject {
        schema_version: GKPROJ_SCHEMA_VERSION,
        board_name: "changed-board".into(),
        render_mode: ProjectRenderMode::CamXRay,
        origin_mode: ProjectOriginMode::GerberZero,
        user_datum_nm: [0, 0],
        external_tool_table: None,
        source_roots: vec![ProjectSourceEntry {
            path: "bot.gbr".into(),
            size: Some(orig_size),
            sha256: Some(orig_hash.clone()),
        }],
        excluded_files: Vec::new(),
        display_unit: None,
        realistic_style: None,
        layers: vec![ProjectLayerEntry {
            path: "bot.gbr".into(),
            archive_member: None,
            source_size: Some(orig_size),
            source_sha256: Some(orig_hash),
            role: bot_role,
            visible: true,
            opacity: 0.55,
            color_rgb: [99, 88, 77],
            file_polarity: FilePolarity::Positive,
            render_mask_film: false,
            inverted: true,
            format_override: None,
            transform: None,
        }],
        diff: None,
        drc: None,
    };
    proj.save_to_file(&proj_path).unwrap();

    // Modify the source file on disk (same size content change also caught by SHA-256)
    std::fs::write(&bot_path, MIN_BOT_GBR_MOD).unwrap();

    let loaded = GkProject::load_from_file(&proj_path).unwrap();
    let done = load_project_worker(proj_path, loaded).expect("reload should still succeed");
    assert_eq!(done.changed_files.len(), 1);
    assert_eq!(done.changed_files[0].filename, "bot.gbr");
    assert!(done.missing_files.is_empty());
    assert_eq!(done.board.layers.len(), 1);
    assert_eq!(done.board.layers[0].display.color_rgb, [99, 88, 77]);
    assert!(done.board.layers[0].display.inverted);
    assert!(done.board.warnings.iter().any(|w| {
        w.severity == WarningSeverity::Warning
            && w.message.contains("bot.gbr")
            && w.message.contains("changed on disk")
    }));

    let _ = std::fs::remove_dir_all(&dir);
}
