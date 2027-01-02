//! Clean-room end-to-end integration tests for the `pcb-cli` binary.
//!
//! Constructs minimal synthetic Gerber RS-274X/X2 + Excellon packages inside self-cleaning
//! temporary directories (`Drop` guard) and exercises `check`, `diff`, and `export`.

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::Value;
use zip::ZipWriter;
use zip::write::SimpleFileOptions;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Self-cleaning temporary directory removed automatically on drop.
struct TempWorkspace {
    path: PathBuf,
}

impl TempWorkspace {
    fn new(label: &str) -> Self {
        let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let dir = std::env::temp_dir().join(format!("gerberkit_pcb_cli_e2e_{label}_{pid}_{seq}"));
        if dir.exists() {
            let _ = fs::remove_dir_all(&dir);
        }
        fs::create_dir_all(&dir).expect("create temp workspace");
        Self { path: dir }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempWorkspace {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn run_pcb_cli(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_pcb-cli"))
        .args(args)
        .output()
        .expect("spawn pcb-cli binary")
}

/// Options controlling synthetic 2-layer Gerber + Excellon package generation.
#[derive(Clone, Copy)]
struct SyntheticBoardOpts {
    /// Add an offending Net-C trace 0.07 mm away from Net-A (`< 0.15 mm` default clearance).
    inject_clearance_violation: bool,
    /// Shift Net-B trace Y coordinate (in mm) to create a clean revision diff.
    net_b_y_mm: f64,
    /// Add an extra PTH drill hole + pads at `(15.0, 15.0)` mm for drill diff testing.
    extra_drill_hit: bool,
}

impl Default for SyntheticBoardOpts {
    fn default() -> Self {
        Self {
            inject_clearance_violation: false,
            net_b_y_mm: 12.0,
            extra_drill_hit: false,
        }
    }
}

fn mm_to_gerber_46(mm: f64) -> i64 {
    (mm * 1_000_000.0).round() as i64
}

/// Write a complete, pre-flight-clean 2-layer synthetic PCB package (`20 × 20 mm` closed outline,
/// `F_Cu`, `B_Cu`, `F_Mask`, `B_Mask`, and explicit-header `drills.drl`) into `dir`.
fn write_synthetic_board(dir: &Path, opts: SyntheticBoardOpts) {
    fs::create_dir_all(dir).expect("create synthetic board dir");

    let nb_y = mm_to_gerber_46(opts.net_b_y_mm);

    // 1. Closed 20x20 mm board outline (`Edge_Cuts.gm1`)
    let outline = "\
%MOMM*%
%FSLAX46Y46*%
%TF.FileFunction,Profile,NP*%
%ADD10C,0.100000*%
D10*
G01*
X0Y0D02*
X20000000Y0D01*
X20000000Y20000000D01*
X0Y20000000D01*
X0Y0D01*
M02*
";
    fs::write(dir.join("Edge_Cuts.gm1"), outline).expect("write outline");

    // 2. Top Copper (`F_Cu.gtl`)
    let mut f_cu = format!(
        "\
%MOMM*%
%FSLAX46Y46*%
%TF.FileFunction,Copper,L1,Top*%
%TF.FilePolarity,Positive*%
%TA.AperFunction,ComponentPad*%
%ADD10C,1.200000*%
%TD*%
%TA.AperFunction,Conductor*%
%ADD11C,0.250000*%
%TD*%
D10*
X5000000Y5000000D03*
X10000000Y5000000D03*
X5000000Y{nb_y}D03*
X10000000Y{nb_y}D03*
D11*
G01*
X5000000Y5000000D02*
X10000000Y5000000D01*
X5000000Y{nb_y}D02*
X10000000Y{nb_y}D01*
"
    );
    if opts.inject_clearance_violation {
        // Centerline at Y = 5.320 mm vs Net-A trace at Y = 5.000 mm (both 0.250 mm wide)
        // -> edge-to-edge gap = 0.320 - 0.250 = 0.070 mm (< 0.150 mm required clearance -> DRC001).
        f_cu.push_str(
            "\
X6500000Y5320000D02*
X8500000Y5320000D01*
",
        );
    }
    if opts.extra_drill_hit {
        f_cu.push_str("D10*\nX15000000Y15000000D03*\n");
    }
    f_cu.push_str("M02*\n");
    fs::write(dir.join("F_Cu.gtl"), f_cu).expect("write F_Cu");

    // 3. Bottom Copper (`B_Cu.gbl`)
    let mut b_cu = format!(
        "\
%MOMM*%
%FSLAX46Y46*%
%TF.FileFunction,Copper,L2,Bot*%
%TF.FilePolarity,Positive*%
%TA.AperFunction,ComponentPad*%
%ADD10C,1.200000*%
%TD*%
D10*
X5000000Y5000000D03*
X10000000Y5000000D03*
X5000000Y{nb_y}D03*
X10000000Y{nb_y}D03*
"
    );
    if opts.extra_drill_hit {
        b_cu.push_str("X15000000Y15000000D03*\n");
    }
    b_cu.push_str("M02*\n");
    fs::write(dir.join("B_Cu.gbl"), b_cu).expect("write B_Cu");

    // 4. Top & Bottom Solder Mask (`F_Mask.gts`, `B_Mask.gbs`) — 1.32 mm openings (+0.06 mm expansion)
    for (filename, side) in [("F_Mask.gts", "Top"), ("B_Mask.gbs", "Bot")] {
        let mut mask = format!(
            "\
%MOMM*%
%FSLAX46Y46*%
%TF.FileFunction,Soldermask,{side}*%
%TF.FilePolarity,Negative*%
%ADD10C,1.320000*%
D10*
X5000000Y5000000D03*
X10000000Y5000000D03*
X5000000Y{nb_y}D03*
X10000000Y{nb_y}D03*
"
        );
        if opts.extra_drill_hit {
            mask.push_str("X15000000Y15000000D03*\n");
        }
        mask.push_str("M02*\n");
        fs::write(dir.join(filename), mask).expect("write mask");
    }

    // 5. Explicit-header metric Excellon PTH drill (`drills.drl`)
    let mut drl = format!(
        "\
M48
METRIC
;FILE_FORMAT=3:3
T01C0.500
%
G90
G05
T01
X5.000Y5.000
X10.000Y5.000
X5.000Y{:.3}
X10.000Y{:.3}
",
        opts.net_b_y_mm, opts.net_b_y_mm
    );
    if opts.extra_drill_hit {
        drl.push_str("X15.000Y15.000\n");
    }
    drl.push_str("M30\n");
    fs::write(dir.join("drills.drl"), drl).expect("write drills");
}

fn zip_directory(src_dir: &Path, dst_zip: &Path) {
    let file = File::create(dst_zip).expect("create zip");
    let mut zip = ZipWriter::new(file);
    let options = SimpleFileOptions::default();

    let mut entries: Vec<_> = fs::read_dir(src_dir)
        .expect("read src_dir")
        .map(|e| e.expect("dir entry").path())
        .filter(|p| p.is_file())
        .collect();
    entries.sort();

    for path in entries {
        let name = path.file_name().unwrap().to_str().unwrap();
        zip.start_file(name, options).expect("start zip entry");
        let bytes = fs::read(&path).expect("read entry bytes");
        zip.write_all(&bytes).expect("write zip entry");
    }
    zip.finish().expect("finish zip");
}

#[test]
fn check_clean_board_passes_json_sarif_markdown_and_zip() {
    let ws = TempWorkspace::new("check_clean");
    let board_dir = ws.path().join("clean_board");
    write_synthetic_board(&board_dir, SyntheticBoardOpts::default());
    let board_str = board_dir.to_str().unwrap();

    // 1. Default JSON output on stdout -> exit 0
    let out_json = run_pcb_cli(&["check", board_str]);
    assert_eq!(
        out_json.status.code(),
        Some(0),
        "clean board should exit 0; stderr={}; stdout={}",
        String::from_utf8_lossy(&out_json.stderr),
        String::from_utf8_lossy(&out_json.stdout),
    );
    let parsed: Value = serde_json::from_slice(&out_json.stdout).expect("valid JSON report");
    assert_eq!(parsed["passed"], Value::Bool(true));
    assert_eq!(parsed["totals"]["active_errors"], Value::from(0));
    assert_eq!(
        parsed["totals"]["active_warnings"],
        Value::from(0),
        "unexpected warning in report: {}",
        serde_json::to_string_pretty(&parsed).unwrap()
    );
    assert_eq!(parsed["netlist"]["physical_net_count"], Value::from(2));

    // 2. SARIF 2.1.0 output -> exit 0
    let out_sarif = run_pcb_cli(&[
        "check",
        board_str,
        "--format",
        "sarif",
        "--fail-on",
        "warning",
    ]);
    assert_eq!(out_sarif.status.code(), Some(0));
    let sarif: Value = serde_json::from_slice(&out_sarif.stdout).expect("valid SARIF JSON");
    assert_eq!(sarif["version"], Value::from("2.1.0"));
    assert!(sarif["$schema"].as_str().unwrap().contains("sarif-2.1.0"));
    assert_eq!(
        sarif["runs"][0]["tool"]["driver"]["name"],
        Value::from("pcb-cli")
    );
    let clean_results = sarif["runs"][0]["results"].as_array().unwrap();
    assert!(
        clean_results.iter().all(|r| r["level"] == "note"),
        "clean board SARIF should have zero error/warning results, got: {clean_results:?}"
    );

    // 3. Markdown output + ZIP input + vendor preset alias -> exit 0
    let zip_path = ws.path().join("clean_board.zip");
    zip_directory(&board_dir, &zip_path);
    let md_path = ws.path().join("report.md");
    let out_md = run_pcb_cli(&[
        "check",
        zip_path.to_str().unwrap(),
        "--preset",
        "jlcpcb",
        "--format",
        "markdown",
        "--output",
        md_path.to_str().unwrap(),
    ]);
    assert_eq!(out_md.status.code(), Some(0));
    let md_text = fs::read_to_string(&md_path).expect("read markdown output");
    assert!(md_text.contains("**PASS**"));
    assert!(md_text.contains("JLCPCB"));
}

#[test]
fn check_violation_fails_exit_1_and_waiver_or_custom_rules_turn_into_exit_0() {
    let ws = TempWorkspace::new("check_waiver");
    let board_dir = ws.path().join("violating_board");
    write_synthetic_board(
        &board_dir,
        SyntheticBoardOpts {
            inject_clearance_violation: true,
            ..SyntheticBoardOpts::default()
        },
    );
    let board_str = board_dir.to_str().unwrap();

    // 1. Unwaived DRC001 clearance violation -> exit 1
    let out_fail = run_pcb_cli(&["check", board_str, "--format", "json"]);
    assert_eq!(out_fail.status.code(), Some(1));
    let fail_json: Value = serde_json::from_slice(&out_fail.stdout).expect("parse fail JSON");
    assert_eq!(fail_json["passed"], Value::Bool(false));
    assert!(fail_json["totals"]["active_errors"].as_u64().unwrap() >= 1);

    let violations = fail_json["drc"]["violations"].as_array().unwrap();
    assert!(
        violations
            .iter()
            .any(|v| v["rule_id"] == "Drc001CopperClearance"),
        "expected DRC001 copper clearance violation, got: {violations:?}"
    );

    // 2. Apply pcb-drc-waivers.toml -> exit 0 and SARIF 2.1.0 suppressions populated
    let waivers_path = ws.path().join("pcb-drc-waivers.toml");
    fs::write(
        &waivers_path,
        r#"
schema_version = 1

[[waivers]]
rule_id = "DRC001"
location_mm = [7.5, 5.16]
radius_mm = 2.0
reason = "Approved planar RF coupler spacing"
author = "ci-test"
"#,
    )
    .expect("write waiver file");

    let sarif_path = ws.path().join("waived.sarif");
    let out_waived = run_pcb_cli(&[
        "check",
        board_str,
        "--waivers",
        waivers_path.to_str().unwrap(),
        "--format",
        "sarif",
        "--output",
        sarif_path.to_str().unwrap(),
    ]);
    assert_eq!(
        out_waived.status.code(),
        Some(0),
        "waived DRC001 should pass with exit 0; stderr={}",
        String::from_utf8_lossy(&out_waived.stderr)
    );

    let sarif: Value =
        serde_json::from_str(&fs::read_to_string(&sarif_path).unwrap()).expect("parse SARIF");
    assert_eq!(sarif["version"], Value::from("2.1.0"));
    let results = sarif["runs"][0]["results"].as_array().unwrap();
    let drc001_res = results
        .iter()
        .find(|r| r["ruleId"] == "DRC001")
        .expect("DRC001 result present in SARIF");
    let sup = &drc001_res["suppressions"][0];
    assert_eq!(sup["kind"], Value::from("external"));
    assert_eq!(sup["status"], Value::from("accepted"));
    assert_eq!(
        sup["justification"],
        Value::from("Approved planar RF coupler spacing")
    );

    // 3. Markdown report with waivers shows PASS + Waived DRC Findings section
    let out_waived_md = run_pcb_cli(&[
        "check",
        board_str,
        "--waivers",
        waivers_path.to_str().unwrap(),
        "--format",
        "markdown",
    ]);
    assert_eq!(out_waived_md.status.code(), Some(0));
    let waived_md = String::from_utf8_lossy(&out_waived_md.stdout);
    assert!(waived_md.contains("**PASS**"));
    assert!(waived_md.contains("### Waived DRC Findings"));
    assert!(waived_md.contains("Approved planar RF coupler spacing"));

    // 4. Custom --rules TOML relaxing min_clearance to 0.05 mm -> exit 0 without waivers
    let custom_rules_path = ws.path().join("custom_rules.toml");
    fs::write(
        &custom_rules_path,
        r#"
schema_version = 1

[meta]
id = "relaxed_rf"
name = "Relaxed RF Clearance"
unit = "mm"

[copper.min_clearance]
enabled = true
severity = "error"
value = 0.05
"#,
    )
    .expect("write custom rules");

    let out_custom = run_pcb_cli(&[
        "check",
        board_str,
        "--rules",
        custom_rules_path.to_str().unwrap(),
    ]);
    assert_eq!(out_custom.status.code(), Some(0));
}

#[test]
fn invalid_cli_and_input_errors_return_exit_2() {
    let ws = TempWorkspace::new("invalid_inputs");
    let missing_dir = ws.path().join("does_not_exist");
    let empty_dir = ws.path().join("empty_dir");
    fs::create_dir_all(&empty_dir).unwrap();

    // Missing path -> exit 2
    let out_missing = run_pcb_cli(&["check", missing_dir.to_str().unwrap()]);
    assert_eq!(out_missing.status.code(), Some(2));

    // Empty folder -> exit 2
    let out_empty = run_pcb_cli(&["check", empty_dir.to_str().unwrap()]);
    assert_eq!(out_empty.status.code(), Some(2));

    // Unknown preset -> exit 2
    let valid_dir = ws.path().join("valid_board");
    write_synthetic_board(&valid_dir, SyntheticBoardOpts::default());
    let out_bad_preset = run_pcb_cli(&[
        "check",
        valid_dir.to_str().unwrap(),
        "--preset",
        "nonexistent_fab_house",
    ]);
    assert_eq!(out_bad_preset.status.code(), Some(2));

    // Malformed waiver schema -> exit 2
    let bad_waiver = ws.path().join("bad_waivers.toml");
    fs::write(&bad_waiver, "schema_version = 999\n").unwrap();
    let out_bad_waiver = run_pcb_cli(&[
        "check",
        valid_dir.to_str().unwrap(),
        "--waivers",
        bad_waiver.to_str().unwrap(),
    ]);
    assert_eq!(out_bad_waiver.status.code(), Some(2));

    // Unknown CLI flag -> exit 2
    let out_bad_flag = run_pcb_cli(&["check", "--unknown-flag"]);
    assert_eq!(out_bad_flag.status.code(), Some(2));
}

#[test]
fn diff_identical_vs_modified_boards_in_json_sarif_markdown_and_csv() {
    let ws = TempWorkspace::new("diff_e2e");
    let rev_a = ws.path().join("rev_a");
    let rev_a_clone = ws.path().join("rev_a_clone");
    let rev_b = ws.path().join("rev_b");

    write_synthetic_board(&rev_a, SyntheticBoardOpts::default());
    write_synthetic_board(&rev_a_clone, SyntheticBoardOpts::default());
    write_synthetic_board(
        &rev_b,
        SyntheticBoardOpts {
            inject_clearance_violation: false,
            net_b_y_mm: 14.0,
            extra_drill_hit: true,
        },
    );

    let a_str = rev_a.to_str().unwrap();
    let a2_str = rev_a_clone.to_str().unwrap();
    let b_str = rev_b.to_str().unwrap();

    // 1. Identical boards -> 0 changes, exit 0 even with --fail-on-changes
    let out_same = run_pcb_cli(&[
        "diff",
        a_str,
        a2_str,
        "--fail-on-changes",
        "--format",
        "json",
    ]);
    assert_eq!(out_same.status.code(), Some(0));
    let same_json: Value = serde_json::from_slice(&out_same.stdout).expect("parse identical JSON");
    assert_eq!(same_json["has_changes"], Value::Bool(false));
    assert_eq!(same_json["total_changes"], Value::from(0));
    assert_eq!(same_json["xor_region_count"], Value::from(0));
    assert_eq!(same_json["drill_change_count"], Value::from(0));

    // 2. Modified boards -> >0 changes, exit 0 by default in JSON
    let out_diff_json = run_pcb_cli(&["diff", a_str, b_str, "--format", "json"]);
    assert_eq!(out_diff_json.status.code(), Some(0));
    let diff_json: Value = serde_json::from_slice(&out_diff_json.stdout).expect("parse diff JSON");
    assert_eq!(diff_json["has_changes"], Value::Bool(true));
    assert!(diff_json["total_changes"].as_u64().unwrap() > 0);
    assert!(diff_json["xor_region_count"].as_u64().unwrap() > 0);
    assert!(diff_json["drill_change_count"].as_u64().unwrap() > 0);

    // 3. Modified boards with --fail-on-changes in SARIF 2.1.0 -> exit 1
    let out_diff_sarif = run_pcb_cli(&[
        "diff",
        a_str,
        b_str,
        "--fail-on-changes",
        "--format",
        "sarif",
    ]);
    assert_eq!(out_diff_sarif.status.code(), Some(1));
    let diff_sarif: Value =
        serde_json::from_slice(&out_diff_sarif.stdout).expect("parse diff SARIF");
    assert_eq!(diff_sarif["version"], Value::from("2.1.0"));
    assert!(
        !diff_sarif["runs"][0]["results"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    // 4. Markdown diff output
    let out_diff_md = run_pcb_cli(&["diff", a_str, b_str, "--format", "markdown"]);
    assert_eq!(out_diff_md.status.code(), Some(0));
    let md_str = String::from_utf8_lossy(&out_diff_md.stdout);
    assert!(md_str.contains("**CHANGED**"));
    assert!(md_str.contains("### Layer Stackup Comparison"));
    assert!(md_str.contains("### Drill & Rout Diff"));

    // 5. CSV diff output
    let out_diff_csv = run_pcb_cli(&["diff", a_str, b_str, "--format", "csv"]);
    assert_eq!(out_diff_csv.status.code(), Some(0));
    let csv_str = String::from_utf8_lossy(&out_diff_csv.stdout);
    let lines: Vec<&str> = csv_str.lines().collect();
    assert_eq!(
        lines.first().copied(),
        Some(
            "category,target,change_kind,x_mm,y_mm,width_mm,height_mm,added_area_mm2,removed_area_mm2,detail"
        )
    );
    assert!(lines.iter().any(|l| l.starts_with("xor_region,")));
    assert!(lines.iter().any(|l| l.starts_with("drill,")));
}

#[test]
fn export_svg_produces_valid_vector_document_without_gpu() {
    let ws = TempWorkspace::new("export_svg");
    let board_dir = ws.path().join("export_board");
    write_synthetic_board(&board_dir, SyntheticBoardOpts::default());
    let board_str = board_dir.to_str().unwrap();

    // 1. Infer SVG format from --output extension, top side, dark background
    let svg_file = ws.path().join("top_view.svg");
    let out_file = run_pcb_cli(&[
        "export",
        board_str,
        "--output",
        svg_file.to_str().unwrap(),
        "--side",
        "top",
        "--bg",
        "dark",
    ]);
    assert_eq!(
        out_file.status.code(),
        Some(0),
        "SVG export failed: {}",
        String::from_utf8_lossy(&out_file.stderr)
    );

    let svg = fs::read_to_string(&svg_file).expect("read exported SVG");
    let trimmed = svg.trim();
    assert!(trimmed.starts_with("<svg xmlns=\"http://www.w3.org/2000/svg\""));
    assert!(trimmed.ends_with("</svg>"));
    assert!(trimmed.contains("viewBox=\"0 0 "));
    assert!(trimmed.contains("<defs>"));
    assert!(trimmed.contains("data-role=\"copper-top-1\""));
    assert!(
        trimmed.contains("fill=\"#0f1218\""),
        "expected dark background rect"
    );
    // Top-only export should exclude bottom copper (`B_Cu`)
    assert!(trimmed.contains("F_Cu"));
    assert!(!trimmed.contains("B_Cu"));

    // 2. Explicit --format svg to stdout, bottom side, transparent background
    let out_stdout = run_pcb_cli(&[
        "export",
        board_str,
        "--format",
        "svg",
        "--side",
        "bottom",
        "--bg",
        "transparent",
    ]);
    assert_eq!(out_stdout.status.code(), Some(0));
    let svg_bot = String::from_utf8_lossy(&out_stdout.stdout);
    let trimmed_bot = svg_bot.trim();
    assert!(trimmed_bot.starts_with("<svg "));
    assert!(trimmed_bot.ends_with("</svg>"));
    assert!(trimmed_bot.contains("B_Cu"));
    assert!(!trimmed_bot.contains("F_Cu"));
}

#[test]
fn check_inside_profile_scoping_and_profile_from_gkproj() {
    let ws = TempWorkspace::new("profile_scoping");
    let board_dir = ws.path().join("board_ext");
    write_synthetic_board(&board_dir, SyntheticBoardOpts::default());

    // Append an exterior copper clearance violation at X = 25..27 mm (outside the 20x20 mm outline).
    // Two 0.250 mm traces at Y = 5.000 mm and Y = 5.320 mm -> 0.070 mm gap (< 0.150 mm default -> DRC001).
    let f_cu_path = board_dir.join("F_Cu.gtl");
    let mut f_cu = fs::read_to_string(&f_cu_path).expect("read F_Cu");
    f_cu = f_cu.replace(
        "M02*\n",
        "D11*\nG01*\nX25000000Y5000000D02*\nX27000000Y5000000D01*\nX25000000Y5320000D02*\nX27000000Y5320000D01*\nM02*\n",
    );
    fs::write(&f_cu_path, f_cu).expect("write F_Cu with exterior violation");

    let board_str = board_dir.to_str().unwrap();

    // 1. Default check: scoped inside 20x20 mm profile -> exterior DRC001 ignored, exit 0
    let out_default = run_pcb_cli(&["check", board_str, "--format", "json"]);
    assert_eq!(
        out_default.status.code(),
        Some(0),
        "expected pass with exterior violation filtered, stderr: {}",
        String::from_utf8_lossy(&out_default.stderr)
    );
    let default_json: Value =
        serde_json::from_slice(&out_default.stdout).expect("parse default check JSON");
    assert_eq!(default_json["passed"], Value::Bool(true));
    assert_eq!(default_json["drc_filtered_to_profile"], Value::Bool(true));
    assert!(
        default_json["profile_source"]
            .as_str()
            .is_some_and(|s| !s.is_empty()),
        "expected profile_source in JSON: {default_json}"
    );
    assert_eq!(default_json["totals"]["active_errors"], Value::from(0));

    // Markdown output should surface profile source and inside-profile DRC scope
    let out_md = run_pcb_cli(&["check", board_str, "--format", "markdown"]);
    assert_eq!(out_md.status.code(), Some(0));
    let md_str = String::from_utf8_lossy(&out_md.stdout);
    assert!(md_str.contains("**Board Profile:**"));
    assert!(md_str.contains("DRC scoped inside profile"));

    // 2. --include-outside-profile: exterior DRC001 caught -> exit 1
    let out_include = run_pcb_cli(&[
        "check",
        board_str,
        "--include-outside-profile",
        "--format",
        "json",
    ]);
    assert_eq!(out_include.status.code(), Some(1));
    let include_json: Value =
        serde_json::from_slice(&out_include.stdout).expect("parse include-outside JSON");
    assert_eq!(include_json["passed"], Value::Bool(false));
    assert_eq!(include_json["drc_filtered_to_profile"], Value::Bool(false));
    assert!(include_json["totals"]["active_errors"].as_u64().unwrap() > 0);

    // 3. --profile-from <file.gkproj>: override with a 30x20 mm user_drawn profile that
    // encompasses X = 25..27 mm, so DRC001 is caught even without --include-outside-profile.
    let gkproj_path = ws.path().join("custom.gkproj");
    let gkproj_toml = r#"
[board_profile]
source = { kind = "user_drawn" }
outer = [
  { kind = "line", start = [0, 0], end = [30000000, 0] },
  { kind = "line", start = [30000000, 0], end = [30000000, 20000000] },
  { kind = "line", start = [30000000, 20000000], end = [0, 20000000] },
  { kind = "line", start = [0, 20000000], end = [0, 0] },
]
"#;
    fs::write(&gkproj_path, gkproj_toml).expect("write .gkproj");

    let out_override = run_pcb_cli(&[
        "check",
        board_str,
        "--profile-from",
        gkproj_path.to_str().unwrap(),
        "--format",
        "json",
    ]);
    assert_eq!(out_override.status.code(), Some(1));
    let override_json: Value =
        serde_json::from_slice(&out_override.stdout).expect("parse override JSON");
    assert_eq!(override_json["passed"], Value::Bool(false));
    assert_eq!(override_json["drc_filtered_to_profile"], Value::Bool(true));
    let src = override_json["profile_source"]
        .as_str()
        .expect("profile_source string");
    assert!(
        src.to_lowercase().contains("drawn") || src.to_lowercase().contains("user"),
        "expected user-drawn profile_source, got '{src}'"
    );
    assert!(override_json["totals"]["active_errors"].as_u64().unwrap() > 0);
}

#[test]
fn cli_update_subcommand_help_and_flags_are_offline_safe() {
    let top_help = run_pcb_cli(&["--help"]);
    assert_eq!(top_help.status.code(), Some(0));
    let top_str = String::from_utf8_lossy(&top_help.stdout);
    assert!(
        top_str.contains("update"),
        "expected 'update' subcommand in --help:\n{top_str}"
    );

    let update_help = run_pcb_cli(&["update", "--help"]);
    assert_eq!(update_help.status.code(), Some(0));
    let help_str = String::from_utf8_lossy(&update_help.stdout);
    assert!(
        help_str.contains("--check"),
        "expected --check in `pcb-cli update --help`:\n{help_str}"
    );
    assert!(
        help_str.contains("--yes") && help_str.contains("-y"),
        "expected -y/--yes in `pcb-cli update --help`:\n{help_str}"
    );

    // Invalid flag must fail deterministically with exit code 2 without network access
    let bad = run_pcb_cli(&["update", "--definitely-invalid-flag"]);
    assert_eq!(bad.status.code(), Some(2));
}
