//! CLI runner to evaluate `pcb-import` against independent ground-truth manifests in `tests/corpus/`.
//!
//! Usage:
//!   cargo run -p pcb-import --example corpus_runner -- --verify
//!   cargo run -p pcb-import --example corpus_runner -- --verify --include-agent-labeled
//!   cargo run -p pcb-import --example corpus_runner -- --verify --include-agent-labeled --filter ti/

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use pcb_import::corpus::{
    CorpusEvalResult, CorpusExpectation, CorpusStatus, discover_manifests, evaluate_manifest,
};
use rayon::prelude::*;

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let include_agent = args.iter().any(|a| a == "--include-agent-labeled");
    let include_xfail = args.iter().any(|a| a == "--include-xfail");
    let verbose = args.iter().any(|a| a == "--verbose" || a == "-v");
    let filter = args
        .windows(2)
        .find(|w| w[0] == "--filter")
        .map(|w| w[1].to_ascii_lowercase());

    let root = workspace_root();
    let corpus_dir = root.join("tests").join("corpus");
    let ref_dir = root.join("reference");

    let paths = discover_manifests(&corpus_dir);
    if paths.is_empty() {
        eprintln!("No corpus manifests found under {}", corpus_dir.display());
        return ExitCode::SUCCESS;
    }

    let mut manifests = Vec::new();
    let mut parse_errors = 0usize;
    for p in paths {
        let raw = match fs::read_to_string(&p) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("ERROR reading {}: {e}", p.display());
                parse_errors += 1;
                continue;
            }
        };
        let exp: CorpusExpectation = match serde_json::from_str(&raw) {
            Ok(e) => e,
            Err(e) => {
                eprintln!("ERROR parsing JSON {}: {e}", p.display());
                parse_errors += 1;
                continue;
            }
        };
        if let Some(ref f) = filter
            && !exp.id.to_ascii_lowercase().contains(f)
        {
            continue;
        }
        let run_this = match exp.status {
            CorpusStatus::Verified => true,
            CorpusStatus::AgentLabeled => include_agent,
            CorpusStatus::Xfail => include_xfail,
        };
        if run_this {
            manifests.push(exp);
        }
    }

    let results: Vec<CorpusEvalResult> = manifests
        .par_iter()
        .map(|exp| evaluate_manifest(exp, &ref_dir))
        .collect();

    let mut passed = 0usize;
    let mut failed = 0usize;
    let mut skipped = 0usize;
    let mut total_files = 0usize;
    let mut total_found = 0usize;
    let mut total_kind_ok = 0usize;
    let mut total_role_ok = 0usize;

    for r in &results {
        if r.skipped {
            skipped += 1;
            if verbose {
                println!(
                    "SKIP  {} ({})",
                    r.id,
                    r.skip_reason.as_deref().unwrap_or("")
                );
            }
            continue;
        }
        total_files += r.total_expected_files;
        total_found += r.found_files;
        total_kind_ok += r.kind_matches;
        total_role_ok += r.role_matches;

        if r.passed() {
            passed += 1;
            println!(
                "PASS  {}  (files: {}/{}, kind: {}/{}, role: {}/{})",
                r.id,
                r.found_files,
                r.total_expected_files,
                r.kind_matches,
                r.total_expected_files,
                r.role_matches,
                r.total_expected_files
            );
        } else {
            failed += 1;
            println!(
                "FAIL  {}  (files: {}/{}, kind: {}/{}, role: {}/{})",
                r.id,
                r.found_files,
                r.total_expected_files,
                r.kind_matches,
                r.total_expected_files,
                r.role_matches,
                r.total_expected_files
            );
            if let Some(ref err) = r.import_error {
                println!("  IMPORT ERROR: {err}");
            }
            for m in &r.mismatches {
                println!("  - {m}");
            }
        }
    }

    println!("\n=== CORPUS SCOREBOARD ===");
    println!(
        "Boards: {} passed, {} failed, {} skipped ({} JSON parse errors)",
        passed, failed, skipped, parse_errors
    );
    if total_files > 0 {
        println!(
            "Files:  {}/{} found ({:.1}%), {}/{} kind match ({:.1}%), {}/{} role match ({:.1}%)",
            total_found,
            total_files,
            100.0 * total_found as f64 / total_files as f64,
            total_kind_ok,
            total_files,
            100.0 * total_kind_ok as f64 / total_files as f64,
            total_role_ok,
            total_files,
            100.0 * total_role_ok as f64 / total_files as f64,
        );
    }

    if failed > 0 || parse_errors > 0 {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}
