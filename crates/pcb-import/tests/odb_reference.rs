//! Integration tests verifying Phase 1 ODB++ container, LZW, and matrix/step metadata
//! parsing across all local ODB++ archives under `reference/samples/packages/`.
//!
//! Skips cleanly when the gitignored `reference/` directory is absent.

use std::fs;
use std::path::{Path, PathBuf};

use pcb_geom::{DRC_ARC_TOL_NM, linearize_contour};
use pcb_import::odb::{MatrixLayerType, OdbJob};
use pcb_ir::{BBoxNm, CopperSide, LayerId, LayerRole, MetaTable, SymbolInterner};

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

#[test]
fn parses_profile_and_all_layers_across_local_odb_archives_phase2() {
    let Some(archives) = find_local_odb_archives() else {
        eprintln!("skipping ODB++ Phase 2 reference test: reference/samples/packages absent");
        return;
    };
    if archives.is_empty() {
        eprintln!("skipping ODB++ Phase 2 reference test: no *ODB*.zip archives found");
        return;
    }

    let mut total_primitives = 0usize;
    let mut total_drills = 0usize;
    let mut total_slots = 0usize;
    let mut total_mixed_drill_layers = 0usize;

    for archive in &archives {
        let name = archive
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("<unknown>");
        let job = OdbJob::open_path(archive)
            .unwrap_or_else(|e| panic!("failed to open ODB++ archive '{name}': {e}"));

        let step = &job.matrix.steps[0].name;
        let mut warnings = Vec::new();
        let profile = job
            .parse_step_profile(step, &mut warnings)
            .unwrap_or_else(|e| panic!("'{name}': profile parse error: {e}"));

        let mut profile_bbox: Option<BBoxNm> = None;
        if let Some(ref prof) = profile {
            assert!(
                prof.is_closed && !prof.outer.segments.is_empty(),
                "'{name}': step '{step}' profile should have closed non-empty outer contour"
            );
            let ring = linearize_contour(&prof.outer, DRC_ARC_TOL_NM);
            for &pt in &ring {
                profile_bbox = Some(match profile_bbox {
                    Some(b) => b.expand_point(pt),
                    None => BBoxNm::from_point(pt),
                });
            }
            let pb = profile_bbox.expect("non-empty profile bbox");
            assert!(
                pb.width() > 0 && pb.height() > 0,
                "'{name}': degenerate profile bbox {pb:?}"
            );
        }

        let mut interner = SymbolInterner::new();
        let mut meta = MetaTable::new();
        let mut copper_bbox: Option<BBoxNm> = None;
        let mut board_prims = 0usize;
        let mut board_hits = 0usize;
        let mut board_slots = 0usize;
        let mut unresolved_count = 0usize;
        let mut text_count = 0usize;
        let mut barcode_count = 0usize;
        let mut next_id = 0u32;

        for mlayer in &job.matrix.layers {
            if matches!(
                mlayer.layer_type,
                MatrixLayerType::Dielectric | MatrixLayerType::Component
            ) {
                continue;
            }
            let lid = LayerId(next_id);
            next_id += 1;

            if matches!(
                mlayer.layer_type,
                MatrixLayerType::Drill | MatrixLayerType::Rout
            ) {
                if let Some(out) = job
                    .parse_drill_layer(step, mlayer, lid, &mut interner, &mut meta)
                    .unwrap_or_else(|e| {
                        panic!("'{name}': drill layer '{}' error: {e}", mlayer.name)
                    })
                {
                    board_hits += out.hit_count;
                    board_slots += out.slot_count;
                    unresolved_count += out.unresolved_symbols.len();
                    if matches!(
                        out.layer.role,
                        LayerRole::Drill {
                            mixed_plating: true,
                            ..
                        }
                    ) {
                        total_mixed_drill_layers += 1;
                    }
                }
            } else if let Some(out) = job
                .parse_graphic_layer(step, mlayer, lid, &mut interner, &mut meta)
                .unwrap_or_else(|e| panic!("'{name}': graphic layer '{}' error: {e}", mlayer.name))
            {
                board_prims += out.layer.primitives.len();
                unresolved_count += out.unresolved_symbols.len();
                text_count += out.skipped_text_count;
                barcode_count += out.skipped_barcode_count;
                if mlayer.context.is_board()
                    && mlayer.layer_type.is_copper()
                    && let Some(lb) = out.layer.bbox
                {
                    copper_bbox = Some(match copper_bbox {
                        Some(acc) => acc.union(lb),
                        None => lb,
                    });
                }
            }
        }

        let cb = copper_bbox.unwrap_or_else(|| {
            panic!("'{name}' (step '{step}'): expected non-empty copper bounding box")
        });
        assert!(
            cb.width() > 0 && cb.height() > 0,
            "'{name}': degenerate copper bbox {cb:?}"
        );

        total_primitives += board_prims;
        total_drills += board_hits;
        total_slots += board_slots;

        eprintln!(
            "[ODB++ P2] {name} (step={step}): profile={} ({} cutouts), prims={board_prims}, hits={board_hits}, slots={board_slots}, cu={:.1}x{:.1}mm, unresolved_syms={unresolved_count}, T={text_count}, B={barcode_count}",
            profile.is_some(),
            profile.as_ref().map_or(0, |p| p.cutouts.len()),
            cb.width() as f64 / 1_000_000.0,
            cb.height() as f64 / 1_000_000.0,
        );
    }

    eprintln!(
        "[ODB++ P2] Parsed {} archives: {total_primitives} graphic prims, {total_drills} drill hits, {total_slots} drill slots, {total_mixed_drill_layers} mixed PTH/NPTH layers",
        archives.len()
    );
}

#[test]
fn stages_and_imports_all_local_odb_archives_end_to_end_phase3() {
    let Some(archives) = find_local_odb_archives() else {
        eprintln!("skipping ODB++ Phase 3 reference test: reference/samples/packages absent");
        return;
    };
    if archives.is_empty() {
        eprintln!("skipping ODB++ Phase 3 reference test: no *ODB*.zip archives found");
        return;
    }

    let mut total_layers = 0usize;
    let mut total_split_drill_layers = 0usize;

    for archive in &archives {
        let name = archive
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("<unknown>");

        let plan = pcb_import::stage_paths(std::slice::from_ref(archive))
            .unwrap_or_else(|e| panic!("'{name}': stage_paths failed: {e}"));
        assert!(
            plan.odb_job.is_some(),
            "'{name}': expected stage_paths to auto-detect ODB++ job"
        );
        assert!(
            plan.provenance.detected_eda.is_some(),
            "'{name}': expected EDA provenance from ODB++ metadata"
        );
        assert!(
            plan.files.iter().all(|f| matches!(
                f.kind,
                pcb_import::DetectedFileKind::OdbLayer | pcb_import::DetectedFileKind::OdbDrill
            )),
            "'{name}': expected only ODB++ staged rows (no duplicate Gerber files)"
        );

        let board = pcb_import::import_plan(&plan)
            .unwrap_or_else(|e| panic!("'{name}': import_plan failed: {e}"));

        assert!(
            !board.layers.is_empty(),
            "'{name}': imported board has 0 layers"
        );
        let copper_layers = board
            .layers
            .iter()
            .filter(|l| matches!(l.role, LayerRole::Copper { .. }))
            .count();
        assert!(
            copper_layers >= 1,
            "'{name}': expected >= 1 copper layer, got 0"
        );

        let split_drills = board
            .layers
            .iter()
            .filter(|l| l.name.ends_with(" (PTH)") || l.name.ends_with(" (NPTH)"))
            .count();
        total_split_drill_layers += split_drills;

        // Every mixed PTH/NPTH drill layer must have been split cleanly.
        for layer in &board.layers {
            assert!(
                !matches!(
                    layer.role,
                    LayerRole::Drill {
                        mixed_plating: true,
                        ..
                    }
                ),
                "'{name}': drill layer '{}' was not split into PTH/NPTH",
                layer.name
            );
        }

        let prof = board
            .profile
            .as_ref()
            .unwrap_or_else(|| panic!("'{name}': expected non-empty BoardProfile"));
        assert!(
            prof.is_closed && !prof.outer.segments.is_empty(),
            "'{name}': expected closed BoardProfile outer contour"
        );
        let bb = board
            .bbox
            .unwrap_or_else(|| panic!("'{name}': expected non-empty board bbox"));
        assert!(
            bb.width() > 0 && bb.height() > 0,
            "'{name}': degenerate board bbox {bb:?}"
        );

        total_layers += board.layers.len();
        eprintln!(
            "[ODB++ P3] {name}: step={:?}, layers={} (cu={copper_layers}, split_drills={split_drills}), bbox={:.1}x{:.1}mm, eda={:?}",
            plan.odb_step,
            board.layers.len(),
            bb.width() as f64 / 1_000_000.0,
            bb.height() as f64 / 1_000_000.0,
            plan.provenance.detected_eda,
        );
    }

    eprintln!(
        "[ODB++ P3] End-to-end imported {} ODB++ archives ({total_layers} total layers, {total_split_drill_layers} split PTH/NPTH drill layers)",
        archives.len()
    );
}

#[test]
fn resolves_user_symbols_on_reference_archives_phase4() {
    let dir = workspace_root().join("reference/samples/packages");
    if !dir.is_dir() {
        eprintln!("skipping ODB++ Phase 4 reference test: reference/samples/packages absent");
        return;
    }

    let targets = [
        "OSHW_ODB_delta_odbpp_designodb_rigidflex.zip",
        "TI_ODB_SK-AM62B_SPRM860A_PROC142B_ODBGBR.zip",
        "OSHW_ODB_agni_samples_zaius-lv-card.odb.zip",
    ];

    let mut checked = 0usize;
    for filename in targets {
        let path = dir.join(filename);
        if !path.is_file() {
            continue;
        }
        checked += 1;

        let job =
            OdbJob::open_path(&path).unwrap_or_else(|e| panic!("failed to open '{filename}': {e}"));
        let step = &job.matrix.steps[0].name;

        let mut interner = SymbolInterner::new();
        let mut meta = MetaTable::new();
        let mut total_blocks = 0usize;
        let mut total_block_instances = 0usize;
        let mut total_unresolved = 0usize;

        for (idx, mlayer) in job.matrix.layers.iter().enumerate() {
            if matches!(
                mlayer.layer_type,
                MatrixLayerType::Dielectric
                    | MatrixLayerType::Component
                    | MatrixLayerType::Drill
                    | MatrixLayerType::Rout
            ) {
                continue;
            }
            if let Some(out) = job
                .parse_graphic_layer(step, mlayer, LayerId(idx as u32), &mut interner, &mut meta)
                .unwrap_or_else(|e| panic!("'{filename}': layer '{}' error: {e}", mlayer.name))
            {
                total_unresolved += out.unresolved_symbols.len();
                total_blocks += out.layer.blocks.len();
                total_block_instances += out
                    .layer
                    .primitives
                    .iter()
                    .filter(|p| matches!(p.kind, pcb_ir::PrimitiveKind::BlockInstance { .. }))
                    .count();
            }
        }

        assert_eq!(
            total_unresolved, 0,
            "'{filename}': expected 0 unresolved user-defined symbols after Phase 4"
        );
        assert!(
            total_blocks > 0 && total_block_instances > 0,
            "'{filename}': expected user-defined symbols to lower into BlockDef + BlockInstance (blocks={total_blocks}, instances={total_block_instances})"
        );

        eprintln!(
            "[ODB++ P4] {filename}: unresolved=0, user_symbol_blocks={total_blocks}, block_instances={total_block_instances}"
        );
    }

    if checked == 0 {
        eprintln!("skipping ODB++ Phase 4 reference test: none of the target archives found");
    }
}

#[test]
fn extracts_components_logical_netlist_and_net_meta_across_all_local_odb_archives_phase5() {
    let Some(archives) = find_local_odb_archives() else {
        eprintln!("skipping ODB++ Phase 5 reference test: reference/samples/packages absent");
        return;
    };
    if archives.is_empty() {
        eprintln!("skipping ODB++ Phase 5 reference test: no *ODB*.zip archives found");
        return;
    }

    let mut total_components = 0usize;
    let mut total_nets = 0usize;
    let mut total_padstacks = 0usize;
    let mut total_tagged_copper_prims = 0usize;

    for archive in &archives {
        let name = archive
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("<unknown>");

        let plan = pcb_import::stage_paths(std::slice::from_ref(archive))
            .unwrap_or_else(|e| panic!("'{name}': stage_paths failed: {e}"));
        let board = pcb_import::import_plan(&plan)
            .unwrap_or_else(|e| panic!("'{name}': import_plan failed: {e}"));

        // Every corpus archive has at least comp_+_top -> LayerRole::Component present
        let comp_layers: Vec<_> = board
            .layers
            .iter()
            .filter(|l| matches!(l.role, LayerRole::Component { .. }))
            .collect();
        assert!(
            !comp_layers.is_empty(),
            "'{name}': expected at least one LayerRole::Component layer"
        );

        let mut board_comps = 0usize;
        for cl in &comp_layers {
            // Count unique ComponentMain primitives (2 hairline strokes per component)
            let main_strokes = cl
                .primitives
                .iter()
                .filter(|p| {
                    board.meta.get(p.meta_id).aper_function
                        == Some(pcb_ir::AperFunction::ComponentMain)
                })
                .count();
            board_comps += main_strokes / 2;
        }
        assert!(
            board_comps > 0,
            "'{name}': expected >0 components across component layers"
        );

        // Every corpus archive has eda/data + cadnet -> LogicalNetlist populated
        let nl = board
            .netlist
            .as_ref()
            .unwrap_or_else(|| panic!("'{name}': expected Board::netlist to be populated"));
        assert_eq!(
            nl.source_kind,
            Some(pcb_ir::NetlistSourceKind::OdbPP),
            "'{name}': expected NetlistSourceKind::OdbPP"
        );
        assert!(
            !nl.nets.is_empty(),
            "'{name}': expected non-empty LogicalNetlist::nets"
        );
        assert!(
            !nl.padstacks.is_empty(),
            "'{name}': expected non-empty LogicalNetlist::padstacks"
        );

        // Verify per-primitive NetRef metadata is attached to copper primitives
        let mut tagged_cu = 0usize;
        for layer in &board.layers {
            if matches!(layer.role, LayerRole::Copper { .. }) {
                for prim in &layer.primitives {
                    if matches!(board.meta.get(prim.meta_id).nets, pcb_ir::NetRef::Nets(_)) {
                        tagged_cu += 1;
                    }
                }
            }
        }
        assert!(
            tagged_cu > 0,
            "'{name}': expected >0 copper primitives with attached NetRef::Nets MetaId"
        );

        total_components += board_comps;
        total_nets += nl.nets.len();
        total_padstacks += nl.padstacks.len();
        total_tagged_copper_prims += tagged_cu;

        eprintln!(
            "[ODB++ P5] {name}: comp_layers={}, comps={board_comps}, nets={}, padstacks={}, tagged_cu_prims={tagged_cu}",
            comp_layers.len(),
            nl.nets.len(),
            nl.padstacks.len(),
        );
    }

    eprintln!(
        "[ODB++ P5] Verified {} archives: {total_components} components, {total_nets} logical nets, {total_padstacks} padstacks, {total_tagged_copper_prims} net-tagged copper primitives",
        archives.len()
    );
}
