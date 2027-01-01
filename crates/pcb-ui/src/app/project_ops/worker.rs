//! Background project/layer loading workers and source-integrity helpers.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use pcb_geom::{LayerSpatialIndex, NetlistSpatialIndex};
use pcb_import::{ImportPlan, import_plan, stage_paths};
use pcb_ir::{
    Board, CoordinateFormat, FilePolarity, Layer, LayerDisplay, LayerRole, LayerTransform,
    ParseWarning, WarningCategory, WarningSeverity,
};
use rayon::prelude::*;

use crate::hash::hash_file;
use crate::project::{ChangedProjectFile, GkProject, MissingProjectFile, ProjectLayerEntry};

use super::*;

pub(super) fn is_zip_path(path: &Path) -> bool {
    let lower = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    lower.ends_with(".zip")
        || lower.ends_with(".tgz")
        || lower.ends_with(".tar.gz")
        || lower.ends_with(".tar")
}

pub(super) fn canonical_key(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

pub(super) fn hash_file_cached(
    cache: &mut HashMap<PathBuf, (u64, String)>,
    path: &Path,
) -> Option<(u64, String)> {
    let key = canonical_key(path);
    if let Some(hit) = cache.get(&key) {
        return Some(hit.clone());
    }
    let computed = hash_file(path).ok()?;
    cache.insert(key, computed.clone());
    Some(computed)
}

pub(super) fn check_source_integrity(
    abs_path: &Path,
    expected_size: Option<u64>,
    expected_sha256: Option<&str>,
    cache: &mut HashMap<PathBuf, (u64, String)>,
) -> bool {
    if expected_size.is_none() && expected_sha256.is_none() {
        return false;
    }
    if let (Some(exp_sz), Ok(meta)) = (expected_size, std::fs::metadata(abs_path))
        && meta.len() != exp_sz
    {
        return true;
    }
    if let Some(exp_hash) = expected_sha256
        && let Some((actual_sz, actual_hash)) = hash_file_cached(cache, abs_path)
        && (expected_size.is_some_and(|s| s != actual_sz)
            || !actual_hash.eq_ignore_ascii_case(exp_hash))
    {
        return true;
    }
    false
}

fn entry_matches_source(entry: &ProjectLayerEntry, abs_path: &Path, source_name: &str) -> bool {
    let norm_src = source_name.replace('\\', "/");
    if let Some(member) = &entry.archive_member {
        let norm_mem = member.replace('\\', "/");
        return norm_src == norm_mem;
    }
    let fname = abs_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let norm_entry = entry.path.replace('\\', "/");
    norm_src == fname
        || norm_src == norm_entry
        || (!fname.is_empty() && norm_src.ends_with(&format!("/{fname}")))
}

pub(super) fn load_project_worker(
    project_path: PathBuf,
    project: GkProject,
) -> Result<CompletedProjectLoad, String> {
    let mut found_entries: Vec<(usize, PathBuf)> = Vec::new();
    let mut missing_files: Vec<MissingProjectFile> = Vec::new();
    let mut changed_files: Vec<ChangedProjectFile> = Vec::new();
    let mut checked_paths: HashSet<PathBuf> = HashSet::new();
    let mut hash_cache: HashMap<PathBuf, (u64, String)> = HashMap::new();

    // Verify integrity of recorded source_roots first (deduping by canonical path)
    for sr in &project.source_roots {
        if sr.size.is_none() && sr.sha256.is_none() {
            continue;
        }
        if let Some(resolved) = GkProject::resolve_layer_path(&project_path, &sr.path) {
            let key = canonical_key(&resolved);
            if checked_paths.insert(key)
                && check_source_integrity(&resolved, sr.size, sr.sha256.as_deref(), &mut hash_cache)
            {
                let filename = resolved
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| sr.path.clone());
                changed_files.push(ChangedProjectFile {
                    filename,
                    path: resolved,
                });
            }
        }
    }

    for (idx, entry) in project.layers.iter().enumerate() {
        if let Some(resolved) = GkProject::resolve_layer_path(&project_path, &entry.path) {
            if entry.source_size.is_some() || entry.source_sha256.is_some() {
                let key = canonical_key(&resolved);
                if checked_paths.insert(key)
                    && check_source_integrity(
                        &resolved,
                        entry.source_size,
                        entry.source_sha256.as_deref(),
                        &mut hash_cache,
                    )
                {
                    let filename = resolved
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| entry.path.clone());
                    changed_files.push(ChangedProjectFile {
                        filename,
                        path: resolved.clone(),
                    });
                }
            }
            found_entries.push((idx, resolved));
        } else {
            missing_files.push(MissingProjectFile {
                recorded_path: entry.path.clone(),
                entry: entry.clone(),
            });
        }
    }

    // Deduplicate paths_to_stage so a .zip archive referenced by multiple layers is extracted once.
    let mut staged_keys: HashSet<PathBuf> = HashSet::new();
    let mut paths_to_stage: Vec<PathBuf> = Vec::new();
    for (_, p) in &found_entries {
        if staged_keys.insert(canonical_key(p)) {
            paths_to_stage.push(p.clone());
        }
    }

    // Fallback: if `layers` had no matching files (e.g. a hand-authored `[diff]` project with
    // `rev_a_sources` or `source_roots` only), stage Rev A from those root sources.
    if paths_to_stage.is_empty() && project.layers.is_empty() {
        let fallback_roots: Vec<&str> = match &project.diff {
            Some(d) if !d.rev_a_sources.is_empty() => {
                d.rev_a_sources.iter().map(String::as_str).collect()
            }
            _ => project
                .source_roots
                .iter()
                .map(|sr| sr.path.as_str())
                .collect(),
        };
        for raw in fallback_roots {
            if let Some(resolved) = GkProject::resolve_source_path(&project_path, raw)
                && staged_keys.insert(canonical_key(&resolved))
            {
                paths_to_stage.push(resolved);
            }
        }
    }

    let excluded_norm: HashSet<String> = project
        .excluded_files
        .iter()
        .map(|s| s.replace('\\', "/"))
        .collect();

    let mut plan = if paths_to_stage.is_empty() {
        ImportPlan {
            board_name: project.board_name.clone(),
            ..ImportPlan::default()
        }
    } else {
        let mut staged = stage_paths(&paths_to_stage).map_err(|e| e.to_string())?;
        staged.board_name = project.board_name.clone();

        for sf in &mut staged.files {
            if excluded_norm.contains(&sf.relative_path.replace('\\', "/")) {
                sf.include = false;
            }
        }

        // Count how many saved layer entries map to each staged file so split mixed-plating
        // drills don't get collapsed to a single role before import_plan splits them.
        let mut sf_entry_counts = vec![0usize; staged.files.len()];
        let mut matched_sf: Vec<Option<usize>> = Vec::with_capacity(found_entries.len());
        for (entry_idx, resolved_path) in &found_entries {
            let entry = &project.layers[*entry_idx];
            let pos = staged
                .files
                .iter()
                .position(|sf| entry_matches_source(entry, resolved_path, &sf.relative_path));
            if let Some(i) = pos {
                sf_entry_counts[i] += 1;
            }
            matched_sf.push(pos);
        }

        // Apply saved role/polarity/format_override (never dropping overrides on changed sources)
        for ((entry_idx, _), sf_pos) in found_entries.iter().zip(matched_sf) {
            if let Some(i) = sf_pos {
                let entry = &project.layers[*entry_idx];
                let sf = &mut staged.files[i];
                sf.include = true;
                if sf_entry_counts[i] == 1 {
                    sf.role = entry.role;
                }
                sf.polarity = entry.file_polarity;
                if entry.format_override.is_some() {
                    sf.format_override = entry.format_override;
                }
            }
        }
        staged
    };

    let mut board = if plan.files.iter().any(|f| f.include) {
        import_plan(&plan).map_err(|e| e.to_string())?
    } else {
        Board::new(&project.board_name)
    };
    board.name = project.board_name.clone();

    // Apply saved display settings & bake non-identity transforms, matching layers back to entries
    // while preserving split mixed-plating drill layers and saved .gkproj layer order.
    let mut used_entries = vec![false; found_entries.len()];
    let mut paired_layers: Vec<(usize, Layer, Option<Layer>, Option<PathBuf>)> =
        Vec::with_capacity(board.layers.len());
    let mut any_profile_transformed = false;

    for mut layer in board.layers.drain(..) {
        let match_pos = found_entries
            .iter()
            .enumerate()
            .find(|(fi, (ei, p))| {
                if used_entries[*fi] {
                    return false;
                }
                let entry = &project.layers[*ei];
                entry_matches_source(entry, p, &layer.source_filename) && layer.role == entry.role
            })
            .or_else(|| {
                found_entries.iter().enumerate().find(|(fi, (ei, p))| {
                    if used_entries[*fi] {
                        return false;
                    }
                    let entry = &project.layers[*ei];
                    entry_matches_source(entry, p, &layer.source_filename)
                })
            })
            .map(|(fi, _)| fi);

        if let Some(fi) = match_pos {
            used_entries[fi] = true;
            let (entry_idx, abs_path) = &found_entries[fi];
            let entry = &project.layers[*entry_idx];
            layer.display = entry.layer_display();
            layer.file_polarity = entry.file_polarity;
            let tf = entry.layer_transform();
            let base_snap = if !tf.is_identity() {
                let mut snap = layer.clone();
                snap.transform = LayerTransform::default();
                tf.bake_into_layer(&mut layer);
                layer.bbox = pcb_geom::compute_layer_bbox(&layer);
                if matches!(layer.role, LayerRole::Outline { .. } | LayerRole::Cutout) {
                    any_profile_transformed = true;
                }
                Some(snap)
            } else {
                None
            };
            paired_layers.push((*entry_idx, layer, base_snap, Some(abs_path.clone())));
        } else {
            paired_layers.push((usize::MAX, layer, None, None));
        }
    }

    paired_layers.sort_by_key(|(ei, _, _, _)| *ei);
    let mut resolved_paths: Vec<Option<PathBuf>> = Vec::with_capacity(paired_layers.len());
    let mut base_snapshots: HashMap<pcb_ir::LayerId, Layer> = HashMap::new();
    for (idx, (_, mut layer, base_snap, abs_path)) in paired_layers.into_iter().enumerate() {
        let lid = pcb_ir::LayerId(idx as u32);
        layer.id = lid;
        if let Some(mut snap) = base_snap {
            snap.id = lid;
            base_snapshots.insert(lid, snap);
        }
        board.layers.push(layer);
        resolved_paths.push(abs_path);
    }

    if any_profile_transformed {
        rebuild_board_profile_from_layers(&mut board);
    }

    for changed in &changed_files {
        board.warnings.push(ParseWarning {
            file: changed.filename.clone(),
            line: None,
            severity: WarningSeverity::Warning,
            category: WarningCategory::Config,
            message: format!(
                "Source file '{}' changed on disk since this session was saved; saved overrides were applied",
                changed.filename
            ),
            location_nm: None,
        });
    }

    for missing in &missing_files {
        board.warnings.push(ParseWarning {
            file: missing.recorded_path.clone(),
            line: None,
            severity: WarningSeverity::Warning,
            category: WarningCategory::Config,
            message: format!(
                "Missing project file '{}' — use 'Locate Missing File...' to relink.",
                missing.recorded_path
            ),
            location_nm: None,
        });
    }

    if let Some(saved_profile) = &project.board_profile {
        board.profile = saved_profile.to_board_profile();
    }

    board.recompute_bounds();
    let spatial_indices: Vec<LayerSpatialIndex> = board
        .layers
        .par_iter()
        .map(LayerSpatialIndex::from_layer)
        .collect();
    let netlist_index = board
        .netlist
        .as_ref()
        .map(NetlistSpatialIndex::from_netlist);
    let preflight_report = pcb_drc::run_preflight(&board, &spatial_indices);

    // Ensure plan.board_name stays in sync
    plan.board_name = board.name.clone();

    // Restore persisted `[diff]` Revision Diff session when present in `.gkproj`.
    let mut loaded_diff: Option<LoadedDiffSession> = None;
    if let Some(diff_cfg) = &project.diff
        && diff_cfg.is_active()
    {
        let mut rev_b_seen: HashSet<PathBuf> = HashSet::new();
        let mut rev_b_paths: Vec<PathBuf> = Vec::new();
        for raw_b in &diff_cfg.rev_b_sources {
            if let Some(resolved_b) = GkProject::resolve_source_path(&project_path, raw_b) {
                if rev_b_seen.insert(canonical_key(&resolved_b)) {
                    rev_b_paths.push(resolved_b);
                }
            } else {
                board.warnings.push(ParseWarning {
                    file: raw_b.clone(),
                    line: None,
                    severity: WarningSeverity::Warning,
                    category: WarningCategory::Config,
                    message: format!(
                        "Missing Revision Diff Rev B source '{raw_b}' — Diff Mode could not restore that source."
                    ),
                    location_nm: None,
                });
            }
        }

        if !rev_b_paths.is_empty() {
            match stage_paths(&rev_b_paths).and_then(|p| import_plan(&p)) {
                Ok(board_new) => {
                    let spatial_indices_new: Vec<LayerSpatialIndex> = board_new
                        .layers
                        .par_iter()
                        .map(LayerSpatialIndex::from_layer)
                        .collect();
                    let manual_overrides: HashMap<usize, Option<usize>> = diff_cfg
                        .manual_links
                        .iter()
                        .filter(|link| {
                            link.rev_b < board_new.layers.len()
                                && link.rev_a.is_none_or(|a| a < board.layers.len())
                        })
                        .map(|link| (link.rev_b, link.rev_a))
                        .collect();
                    let alignment = pcb_diff::AlignmentOffset {
                        dx_nm: diff_cfg.dx_nm,
                        dy_nm: diff_cfg.dy_nm,
                    };
                    loaded_diff = Some(LoadedDiffSession {
                        board_new,
                        spatial_indices_new,
                        rev_b_paths,
                        alignment,
                        manual_overrides,
                    });
                }
                Err(err) => {
                    board.warnings.push(ParseWarning {
                        file: "Diff".into(),
                        line: None,
                        severity: WarningSeverity::Warning,
                        category: WarningCategory::Config,
                        message: format!("Failed to restore Revision Diff Rev B board: {err}"),
                        location_nm: None,
                    });
                }
            }
        }
    }

    Ok(CompletedProjectLoad {
        project_path,
        project,
        board,
        plan,
        spatial_indices,
        netlist_index,
        preflight_report,
        resolved_paths,
        base_snapshots,
        missing_files,
        changed_files,
        loaded_diff,
    })
}

pub(super) fn parse_single_layer_from_disk(
    layer_index: usize,
    source_path: &Path,
    role: LayerRole,
    file_polarity: FilePolarity,
    display: LayerDisplay,
    format_override: Option<CoordinateFormat>,
    transform: LayerTransform,
) -> Result<CompletedLayerReload, String> {
    let mut plan = stage_paths(&[source_path.to_path_buf()]).map_err(|e| e.to_string())?;
    for sf in &mut plan.files {
        sf.include = true;
        sf.role = role;
        sf.polarity = file_polarity;
        sf.format_override = format_override;
    }
    let mut temp_board = import_plan(&plan).map_err(|e| e.to_string())?;
    let mut layer = if let Some(pos) = temp_board.layers.iter().position(|l| l.role == role) {
        temp_board.layers.remove(pos)
    } else {
        temp_board
            .layers
            .drain(..)
            .next()
            .ok_or_else(|| format!("No layer parsed from {}", source_path.display()))?
    };
    layer.role = role;
    layer.file_polarity = file_polarity;
    layer.display = display;

    let base_snapshot = if !transform.is_identity() {
        let mut snap = layer.clone();
        snap.transform = LayerTransform::default();
        transform.bake_into_layer(&mut layer);
        layer.bbox = pcb_geom::compute_layer_bbox(&layer);
        Some(snap)
    } else {
        None
    };

    let spatial_index = LayerSpatialIndex::from_layer(&layer);
    Ok(CompletedLayerReload {
        layer_index,
        layer,
        base_snapshot,
        spatial_index,
        source_path: source_path.to_path_buf(),
        warnings: temp_board.warnings,
    })
}

/// Rebuild `board.profile` from current `Outline` (and `Cutout`) layers in `board.layers`.
pub(super) fn rebuild_board_profile_from_layers(board: &mut Board) {
    let mut scratch_warnings = Vec::new();
    let mut profile: Option<pcb_ir::BoardProfile> = None;
    for layer in &board.layers {
        if matches!(layer.role, LayerRole::Outline { .. })
            && let Some(p) =
                pcb_import::profile::reconstruct_board_profile(layer, &mut scratch_warnings)
        {
            match &mut profile {
                None => profile = Some(p),
                Some(existing) => {
                    existing.cutouts.extend(p.cutouts);
                }
            }
        }
    }
    if let Some(ref mut p) = profile {
        for layer in &board.layers {
            if layer.role == LayerRole::Cutout
                && let Some(cp) =
                    pcb_import::profile::reconstruct_board_profile(layer, &mut scratch_warnings)
            {
                p.cutouts.push(cp.outer);
                p.cutouts.extend(cp.cutouts);
            }
        }
    }
    board.profile = profile;
}
