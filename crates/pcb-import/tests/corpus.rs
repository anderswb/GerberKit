//! Cargo integration test enforcing all `"verified"` corpus manifests under `tests/corpus/`.
//!
//! Skips gracefully when `reference/` or individual vendor archives are absent on disk.

use std::fs;
use std::path::{Path, PathBuf};

use pcb_import::corpus::{
    CorpusExpectation, CorpusStatus, discover_manifests, evaluate_manifest,
};

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

#[test]
fn verified_corpus_manifests_match_importer() {
    let root = workspace_root();
    let corpus_dir = root.join("tests").join("corpus");
    let ref_dir = root.join("reference");
    if !corpus_dir.exists() || !ref_dir.exists() {
        eprintln!("skipping corpus test: tests/corpus or reference/ absent");
        return;
    }

    let paths = discover_manifests(&corpus_dir);
    let mut passed = 0usize;
    let mut skipped = 0usize;
    let mut failures = Vec::new();

    for p in paths {
        let raw = fs::read_to_string(&p)
            .unwrap_or_else(|e| panic!("failed reading {}: {e}", p.display()));
        let exp: CorpusExpectation = serde_json::from_str(&raw)
            .unwrap_or_else(|e| panic!("failed parsing {}: {e}", p.display()));
        if exp.status != CorpusStatus::Verified {
            continue;
        }
        let res = evaluate_manifest(&exp, &ref_dir);
        if res.skipped {
            skipped += 1;
            continue;
        }
        if res.passed() {
            passed += 1;
        } else {
            let mut msg = format!("FAIL {}", res.id);
            if let Some(err) = res.import_error {
                msg.push_str(&format!("\n  IMPORT ERROR: {err}"));
            }
            for m in res.mismatches {
                msg.push_str(&format!("\n  - {m}"));
            }
            failures.push(msg);
        }
    }

    eprintln!("corpus verified suite: {passed} passed, {skipped} skipped");
    assert!(
        failures.is_empty(),
        "Corpus verification failures:\n{}",
        failures.join("\n")
    );
}
