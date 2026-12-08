//! Runs `pcb-import` + `pcb-drc::run_preflight` across all `.zip` archives in
//! `reference/samples/packages/` and prints a structured triage summary.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Instant;

use pcb_drc::{PreflightReport, PreflightRuleId, run_preflight};
use pcb_geom::LayerSpatialIndex;
use pcb_import::{import_plan, stage_paths};
use rayon::prelude::*;

fn main() {
    let dir = PathBuf::from("reference/samples/packages");
    if !dir.exists() {
        eprintln!("Missing directory: {}", dir.display());
        std::process::exit(1);
    }

    let mut zips: Vec<PathBuf> = std::fs::read_dir(&dir)
        .expect("read_dir failed")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("zip")))
        .collect();
    zips.sort();

    let t0 = Instant::now();
    type CorpusOutcome = (String, Result<(usize, PreflightReport), String>);
    let results: Vec<CorpusOutcome> = zips
        .par_iter()
        .map(|path| {
            let name = path
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            let res = stage_paths(std::slice::from_ref(path))
                .map_err(|e| format!("stage: {e}"))
                .and_then(|plan| {
                    let board = import_plan(&plan).map_err(|e| format!("import: {e}"))?;
                    let spatial: Vec<LayerSpatialIndex> = board
                        .layers
                        .iter()
                        .map(LayerSpatialIndex::from_layer)
                        .collect();
                    let report = run_preflight(&board, &spatial);
                    Ok((board.layers.len(), report))
                });
            (name, res)
        })
        .collect();

    println!(
        "Scanned {} packages in {:.2}s\n",
        results.len(),
        t0.elapsed().as_secs_f64()
    );

    let mut by_rule: BTreeMap<PreflightRuleId, Vec<(String, String, String)>> = BTreeMap::new();
    let mut import_errors = Vec::new();
    let mut clean_non_pf001 = 0usize;

    for (name, res) in &results {
        match res {
            Err(err) => import_errors.push((name.clone(), err.clone())),
            Ok((_layers, report)) => {
                let mut had_non_pf001 = false;
                for f in &report.findings {
                    by_rule.entry(f.rule_id).or_default().push((
                        name.clone(),
                        f.title.clone(),
                        f.detail.clone(),
                    ));
                    if f.rule_id != PreflightRuleId::PF001MissingOutline {
                        had_non_pf001 = true;
                    }
                }
                if !had_non_pf001 {
                    clean_non_pf001 += 1;
                }
            }
        }
    }

    println!(
        "Summary: {} packages, {} import error(s), {} clean (excluding PF001)\n",
        results.len(),
        import_errors.len(),
        clean_non_pf001
    );

    if !import_errors.is_empty() {
        println!("=== IMPORT ERRORS ===");
        for (name, err) in &import_errors {
            println!("  {name}: {err}");
        }
        println!();
    }

    println!("=== PER-ZIP TABLE (EXCLUDING PF001) ===");
    println!("| Package | Findings (excl. PF001) |");
    println!("| :--- | :--- |");
    for (name, res) in &results {
        match res {
            Err(err) => println!("| `{name}` | IMPORT ERROR: {err} |"),
            Ok((_layers, report)) => {
                let mut counts: BTreeMap<PreflightRuleId, usize> = BTreeMap::new();
                for f in &report.findings {
                    if f.rule_id != PreflightRuleId::PF001MissingOutline {
                        *counts.entry(f.rule_id).or_default() += 1;
                    }
                }
                if counts.is_empty() {
                    continue;
                }
                let parts: Vec<String> = counts
                    .iter()
                    .map(|(r, c)| {
                        if *c > 1 {
                            format!("{} (×{c})", r.code())
                        } else {
                            r.code().to_owned()
                        }
                    })
                    .collect();
                println!("| `{name}` | {} |", parts.join(", "));
            }
        }
    }
    println!();

    println!("=== COUNTS BY RULE ===");
    for (rule, items) in &by_rule {
        println!(
            "  {:5} ({:?}): {} finding(s)",
            rule.code(),
            rule,
            items.len()
        );
    }
    println!();

    println!("=== DETAILED FINDINGS (EXCLUDING PF001) ===");
    for (rule, items) in &by_rule {
        if *rule == PreflightRuleId::PF001MissingOutline {
            continue;
        }
        println!("\n--- {} {:?} ({}) ---", rule.code(), rule, items.len());
        for (pkg, title, detail) in items.iter().take(25) {
            println!("  [{pkg}] {title} -- {detail}");
        }
        if items.len() > 25 {
            println!("  ... and {} more", items.len() - 25);
        }
    }
}
