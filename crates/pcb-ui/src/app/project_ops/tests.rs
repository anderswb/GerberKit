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
        show_board_profile: true,
        board_profile: None,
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
        show_board_profile: true,
        board_profile: None,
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

#[test]
fn diff_mode_and_waivers_gkproj_save_and_reload_roundtrip() {
    let dir = std::env::temp_dir().join(format!(
        "gk_proj_diff_roundtrip_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let rev_a_dir = dir.join("rev_a");
    let rev_b_dir = dir.join("rev_b");
    let proj_dir = dir.join("projects");
    std::fs::create_dir_all(&rev_a_dir).unwrap();
    std::fs::create_dir_all(&rev_b_dir).unwrap();
    std::fs::create_dir_all(&proj_dir).unwrap();

    let rev_a_zip = rev_a_dir.join("RevA.zip");
    let rev_b_zip = rev_b_dir.join("RevB.zip");
    write_test_zip(
        &rev_a_zip,
        &[("top.gbr", MIN_TOP_GBR), ("bot.gbr", MIN_BOT_GBR)],
    );
    write_test_zip(
        &rev_b_zip,
        &[("top.gbr", MIN_TOP_GBR), ("bot.gbr", MIN_BOT_GBR_MOD)],
    );

    // Place a sibling `pcb-drc-waivers.toml` next to the `.gkproj` to verify auto-load on project open.
    let waiver_toml = r#"
schema_version = 1

[[waivers]]
rule_id = "DRC050"
layer = "F.Cu"
reason = "Approved RF feed neck"
"#;
    let waiver_path = proj_dir.join(pcb_drc::DEFAULT_WAIVER_FILENAME);
    std::fs::write(&waiver_path, waiver_toml).unwrap();

    let ctx = egui::Context::default();
    let mut cfg = crate::config::UserConfig::default();
    cfg.sessions.autosave = false;

    let mut app = GerberKitApp::new_headless(&ctx, None, cfg.clone());
    app.load_board_sync(std::slice::from_ref(&rev_a_zip))
        .expect("load rev A");
    app.start_diff_sync(std::slice::from_ref(&rev_b_zip), &ctx)
        .expect("start diff vs rev B");
    {
        let session = app.diff_session.as_mut().expect("diff session active");
        session.alignment = pcb_diff::AlignmentOffset {
            dx_nm: 750_000,
            dy_nm: -325_000,
        };
        session.manual_overrides.insert(0, Some(0));
    }

    let proj_path = proj_dir.join("compare_a_b.gkproj");
    app.project_path = Some(proj_path.clone());
    app.save_project_sync().expect("save diff gkproj");

    // Verify saved TOML contains relative `[diff]` paths and alignment offsets.
    let saved_proj = GkProject::load_from_file(&proj_path).expect("parse saved gkproj");
    let diff_cfg = saved_proj.diff.as_ref().expect("[diff] section populated");
    assert_eq!(diff_cfg.rev_a_sources, vec!["../rev_a/RevA.zip"]);
    assert_eq!(diff_cfg.rev_b_sources, vec!["../rev_b/RevB.zip"]);
    assert_eq!(diff_cfg.dx_nm, 750_000);
    assert_eq!(diff_cfg.dy_nm, -325_000);
    assert_eq!(diff_cfg.manual_links.len(), 1);
    assert_eq!(diff_cfg.manual_links[0].rev_b, 0);
    assert_eq!(diff_cfg.manual_links[0].rev_a, Some(0));

    // Reload `.gkproj` into a brand-new `GerberKitApp` and verify Diff Mode + waivers restore.
    let mut reloaded_app = GerberKitApp::new_headless(&ctx, None, cfg);
    reloaded_app.open_project_from_path(proj_path.clone(), ctx.clone());

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while reloaded_app.pending_project_load.is_some() && std::time::Instant::now() < deadline {
        reloaded_app.poll_pending_project_load(&ctx);
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    reloaded_app.poll_pending_project_load(&ctx);

    assert_eq!(reloaded_app.render_mode, pcb_render::RenderMode::Diff);
    let restored_diff = reloaded_app
        .diff_session
        .as_mut()
        .expect("Diff Mode restored on .gkproj reload");
    assert_eq!(restored_diff.alignment.dx_nm, 750_000);
    assert_eq!(restored_diff.alignment.dy_nm, -325_000);
    assert_eq!(restored_diff.manual_overrides.get(&0), Some(&Some(0)));
    assert_eq!(restored_diff.board_new.layers.len(), 2);
    restored_diff.cancel_worker();

    // Sibling `pcb-drc-waivers.toml` next to `.gkproj` was auto-loaded cleanly.
    assert_eq!(reloaded_app.drc_waivers.waivers.len(), 1);
    assert_eq!(
        reloaded_app.drc_waivers.waivers[0].rule_id,
        Some(pcb_drc::DrcRuleId::Drc050MinTraceWidth)
    );
    assert_eq!(
        reloaded_app.drc_waivers_path.as_deref(),
        Some(waiver_path.as_path())
    );

    let _ = std::fs::remove_dir_all(&dir);
}
