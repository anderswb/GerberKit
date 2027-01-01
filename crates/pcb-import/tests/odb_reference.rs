//! Integration tests verifying Phase 1 ODB++ container, LZW, and matrix/step metadata
//! parsing across all local ODB++ archives under `reference/samples/packages/`.
//!
//! Skips cleanly when the gitignored `reference/` directory is absent.

use std::fs;
use std::path::{Path, PathBuf};

use pcb_import::odb::{MatrixLayerType, OdbJob};
use pcb_ir::{CopperSide, LayerRole};

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

fn find_local_odb_archives() -> Option<Vec<PathBuf>> {
    let dir = workspace_root().join("reference/samples/packages");
    if !dir.is_dir() {
        return None;
    }
    let mut archives: Vec<PathBuf> = fs::read_dir(&dir)
        .ok()?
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
    Some(archives)
}

#[test]
fn opens_all_local_odb_reference_archives_phase1() {
    let Some(archives) = find_local_odb_archives() else {
        eprintln!("skipping ODB++ reference test: reference/samples/packages absent");
        return;
    };
    if archives.is_empty() {
        eprintln!("skipping ODB++ reference test: no *ODB*.zip archives found");
        return;
    }

    let mut total_z_files = 0usize;

    for archive in &archives {
        let name = archive
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("<unknown>");
        let job = OdbJob::open_path(archive)
            .unwrap_or_else(|e| panic!("failed to open ODB++ archive '{name}': {e}"));

        assert!(
            !job.matrix.steps.is_empty(),
            "'{name}': expected at least one STEP in matrix/matrix"
        );
        assert!(
            job.matrix.copper_count >= 1,
            "'{name}': expected at least 1 copper layer, got 0"
        );

        // Verify contiguous 1..=copper_count numbering and Top/Bottom side assignment.
        let mut expected_cu = 1u16;
        for layer in &job.matrix.layers {
            if layer.layer_type == MatrixLayerType::Dielectric && layer.context.is_board() {
                assert!(
                    layer.role.is_none(),
                    "'{name}': DIELECTRIC layer '{}' should have role=None",
                    layer.name
                );
                continue;
            }

            let role = layer.role.unwrap_or_else(|| {
                panic!(
                    "'{name}': non-dielectric layer '{}' ({:?}) missing LayerRole",
                    layer.name, layer.layer_type
                )
            });
            assert!(
                !matches!(role, LayerRole::Unknown),
                "'{name}': layer '{}' resolved to LayerRole::Unknown",
                layer.name
            );

            if let LayerRole::Copper { index, side, .. } = role {
                assert_eq!(
                    index, expected_cu,
                    "'{name}': copper layer '{}' expected index {expected_cu}, got {index}",
                    layer.name
                );
                if index == 1 {
                    assert_eq!(side, CopperSide::Top, "'{name}': L1 should be Top");
                } else if index == job.matrix.copper_count {
                    assert_eq!(
                        side,
                        CopperSide::Bottom,
                        "'{name}': L{} should be Bottom",
                        job.matrix.copper_count
                    );
                } else {
                    assert_eq!(
                        side,
                        CopperSide::Inner,
                        "'{name}': L{index} should be Inner"
                    );
                }
                expected_cu += 1;
            }
        }
        assert_eq!(
            expected_cu - 1,
            job.matrix.copper_count,
            "'{name}': copper_count mismatch"
        );

        // Verify every `.Z` compressed file in the archive decompresses cleanly via pure-Rust LZW.
        let z_paths: Vec<String> = job
            .vfs
            .list_files()
            .filter(|p| p.ends_with(".z"))
            .map(ToOwned::to_owned)
            .collect();
        for z_path in &z_paths {
            let logical = z_path.strip_suffix(".z").unwrap();
            let decoded = job
                .vfs
                .read_bytes(logical)
                .unwrap_or_else(|e| panic!("'{name}': failed LZW decode of '{z_path}': {e}"))
                .unwrap_or_else(|| panic!("'{name}': missing logical path '{logical}'"));
            assert!(
                !decoded.is_empty(),
                "'{name}': decoded '{z_path}' unexpectedly empty"
            );
            assert!(
                !decoded.contains(&0),
                "'{name}': decoded text file '{z_path}' contains unexpected NUL byte"
            );
            total_z_files += 1;
        }

        let step_names: Vec<&str> = job.matrix.steps.iter().map(|s| s.name.as_str()).collect();
        let sr_count: usize = job
            .step_headers
            .values()
            .map(|h| h.step_repeats.len())
            .sum();
        eprintln!(
            "[ODB++] {name}: steps={step_names:?}, copper={}, layers={}, stephdrs={}, step_repeats={}, z_files={}, units={:?}, ver={:?}.{:?}, src={:?}",
            job.matrix.copper_count,
            job.matrix.layers.len(),
            job.step_headers.len(),
            sr_count,
            z_paths.len(),
            job.info.default_units(),
            job.info.odb_version_major,
            job.info.odb_version_minor,
            job.info.odb_source
        );
    }

    eprintln!(
        "[ODB++] Verified {} local archives ({total_z_files} .Z LZW files decompressed)",
        archives.len()
    );
}
