//! Corpus ground-truth expectation schema, nested-archive extractor, and verifier.
//!
//! See `tests/README.md` for the manifest status lifecycle and independent labeling workflow.

use std::fs;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};

use pcb_ir::{FilePolarity, LayerRole, WarningSeverity};
use serde::{Deserialize, Serialize};

use crate::loader::stage_raw_files;
use crate::{
    DetectedFileKind, DetectionSource, ExcellonFormat, ImportError, RawSourceFile, import_plan,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CorpusStatus {
    AgentLabeled,
    Verified,
    Xfail,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FilesMatchMode {
    Exact,
    #[default]
    Subset,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BBoxMmRange {
    pub width_min: f64,
    pub width_max: f64,
    pub height_min: f64,
    pub height_max: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BoardSummaryExpectation {
    pub copper_layers: usize,
    pub has_outline: bool,
    pub has_drill: bool,
    #[serde(default)]
    pub has_ipc356: bool,
    #[serde(default)]
    pub bbox_mm: Option<BBoxMmRange>,
    #[serde(default)]
    pub min_total_primitives: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileExpectation {
    pub path: String,
    pub include: bool,
    pub kind: DetectedFileKind,
    pub role: LayerRole,
    #[serde(default)]
    pub polarity: Option<FilePolarity>,
    #[serde(default)]
    pub excellon_format: Option<ExcellonFormat>,
    #[serde(default)]
    pub detection_source: Option<DetectionSource>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WarningsExpectation {
    #[serde(default)]
    pub max_errors: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CorpusExpectation {
    pub schema_version: u32,
    pub id: String,
    pub archive: String,
    #[serde(default)]
    pub nested_path: Option<String>,
    pub status: CorpusStatus,
    #[serde(default)]
    pub eda_tool: Option<String>,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default)]
    pub known_issues: Option<String>,
    pub board_summary: BoardSummaryExpectation,
    #[serde(default)]
    pub files_match_mode: FilesMatchMode,
    pub files: Vec<FileExpectation>,
    #[serde(default)]
    pub warnings: WarningsExpectation,
}

#[derive(Debug, Clone)]
pub struct CorpusEvalResult {
    pub id: String,
    pub status: CorpusStatus,
    pub skipped: bool,
    pub skip_reason: Option<String>,
    pub import_error: Option<String>,
    pub total_expected_files: usize,
    pub found_files: usize,
    pub kind_matches: usize,
    pub role_matches: usize,
    pub include_matches: usize,
    pub mismatches: Vec<String>,
}

impl CorpusEvalResult {
    pub fn passed(&self) -> bool {
        !self.skipped && self.import_error.is_none() && self.mismatches.is_empty()
    }
}

/// Discover all `*.json` manifest files recursively under `dir`, sorted deterministically.
pub fn discover_manifests(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    collect_json_files(dir, &mut out);
    out.sort();
    out
}

fn collect_json_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            collect_json_files(&p, out);
        } else if p.extension().and_then(|e| e.to_str()) == Some("json")
            && p.file_name().and_then(|n| n.to_str()) != Some("schema.json")
        {
            out.push(p);
        }
    }
}

/// Extract `RawSourceFile`s from a `.zip` archive, optionally navigating into a nested `.zip`
/// or subdirectory via `nested_path` (supports `::` chaining for doubly-nested zips).
pub fn extract_archive_raw_files(
    archive_path: &Path,
    nested_path: Option<&str>,
) -> Result<Vec<RawSourceFile>, ImportError> {
    let bytes = fs::read(archive_path).map_err(|source| ImportError::Io {
        path: archive_path.to_path_buf(),
        source,
    })?;

    let Some(nested) = nested_path.filter(|s| !s.trim().is_empty()) else {
        return read_zip_bytes(&bytes, archive_path, None);
    };

    let mut current_bytes = bytes;
    let segments: Vec<&str> = nested
        .split("::")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();

    for (idx, seg) in segments.iter().enumerate() {
        let is_last = idx + 1 == segments.len();
        let norm_seg = normalize_rel(seg);
        if norm_seg.to_ascii_lowercase().ends_with(".zip") {
            let inner = extract_single_entry(&current_bytes, archive_path, &norm_seg)?;
            current_bytes = inner;
            if is_last {
                return read_zip_bytes(&current_bytes, archive_path, None);
            }
        } else {
            // Subfolder prefix inside the current zip
            return read_zip_bytes(&current_bytes, archive_path, Some(&norm_seg));
        }
    }

    read_zip_bytes(&current_bytes, archive_path, None)
}

fn normalize_rel(p: &str) -> String {
    p.replace('\\', "/").trim_matches('/').to_owned()
}

fn extract_single_entry(
    zip_bytes: &[u8],
    display_path: &Path,
    target: &str,
) -> Result<Vec<u8>, ImportError> {
    let mut archive =
        zip::ZipArchive::new(Cursor::new(zip_bytes)).map_err(|source| ImportError::Zip {
            path: display_path.to_path_buf(),
            source,
        })?;
    let target_low = target.to_ascii_lowercase();
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|source| ImportError::Zip {
            path: display_path.to_path_buf(),
            source,
        })?;
        if entry.is_dir() {
            continue;
        }
        let name = {
            let raw = entry.name().map_err(|source| ImportError::Zip {
                path: display_path.to_path_buf(),
                source,
            })?;
            normalize_rel(&raw)
        };
        let name_low = name.to_ascii_lowercase();
        if name_low == target_low || name_low.ends_with(&format!("/{target_low}")) {
            let mut buf = Vec::new();
            entry
                .read_to_end(&mut buf)
                .map_err(|source| ImportError::Io {
                    path: display_path.to_path_buf(),
                    source,
                })?;
            return Ok(buf);
        }
    }
    Err(ImportError::EmptyInput)
}

fn read_zip_bytes(
    zip_bytes: &[u8],
    display_path: &Path,
    prefix: Option<&str>,
) -> Result<Vec<RawSourceFile>, ImportError> {
    let mut archive =
        zip::ZipArchive::new(Cursor::new(zip_bytes)).map_err(|source| ImportError::Zip {
            path: display_path.to_path_buf(),
            source,
        })?;
    let prefix_low = prefix.map(|p| format!("{}/", p.to_ascii_lowercase()));
    let mut out = Vec::new();
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|source| ImportError::Zip {
            path: display_path.to_path_buf(),
            source,
        })?;
        if entry.is_dir() {
            continue;
        }
        let raw_name = {
            let raw = entry.name().map_err(|source| ImportError::Zip {
                path: display_path.to_path_buf(),
                source,
            })?;
            normalize_rel(&raw)
        };
        if raw_name.is_empty() || raw_name.contains("__MACOSX/") {
            continue;
        }
        let rel = if let Some(ref pfx) = prefix_low {
            let low = raw_name.to_ascii_lowercase();
            if let Some(stripped) = low.strip_prefix(pfx) {
                let offset = raw_name.len() - stripped.len();
                raw_name[offset..].to_owned()
            } else {
                continue;
            }
        } else {
            raw_name
        };
        if rel.is_empty() {
            continue;
        }
        let mut buf = Vec::new();
        entry
            .read_to_end(&mut buf)
            .map_err(|source| ImportError::Io {
                path: display_path.to_path_buf(),
                source,
            })?;
        out.push(RawSourceFile {
            relative_path: rel,
            bytes: buf,
        });
    }
    if out.is_empty() {
        return Err(ImportError::EmptyInput);
    }
    Ok(out)
}

fn roles_match(expected: LayerRole, actual: LayerRole) -> bool {
    match (expected, actual) {
        (
            LayerRole::Copper {
                index: ei,
                side: es,
                kind: ek,
            },
            LayerRole::Copper {
                index: ai,
                side: as_,
                kind: ak,
            },
        ) => ei == ai && es == as_ && (ek.is_none() || ek == ak),
        (LayerRole::Outline { .. }, LayerRole::Outline { .. }) => true,
        (
            LayerRole::Drill {
                plated: ep,
                span: es,
                kind: ek,
                ..
            },
            LayerRole::Drill {
                plated: ap,
                span: as_,
                kind: ak,
                ..
            },
        ) => ep == ap && es == as_ && ek == ak,
        _ => expected == actual,
    }
}

/// Evaluate a single `CorpusExpectation` against `pcb-import` using `reference_dir`.
pub fn evaluate_manifest(exp: &CorpusExpectation, reference_dir: &Path) -> CorpusEvalResult {
    let archive_path = reference_dir.join(&exp.archive);
    if !archive_path.exists() {
        return CorpusEvalResult {
            id: exp.id.clone(),
            status: exp.status,
            skipped: true,
            skip_reason: Some(format!("missing archive: {}", archive_path.display())),
            import_error: None,
            total_expected_files: exp.files.len(),
            found_files: 0,
            kind_matches: 0,
            role_matches: 0,
            include_matches: 0,
            mismatches: Vec::new(),
        };
    }

    let raw_files = match extract_archive_raw_files(&archive_path, exp.nested_path.as_deref()) {
        Ok(f) => f,
        Err(e) => {
            return CorpusEvalResult {
                id: exp.id.clone(),
                status: exp.status,
                skipped: false,
                skip_reason: None,
                import_error: Some(format!("extract failed: {e}")),
                total_expected_files: exp.files.len(),
                found_files: 0,
                kind_matches: 0,
                role_matches: 0,
                include_matches: 0,
                mismatches: Vec::new(),
            };
        }
    };

    let plan = match stage_raw_files(exp.id.clone(), raw_files) {
        Ok(p) => p,
        Err(e) => {
            return CorpusEvalResult {
                id: exp.id.clone(),
                status: exp.status,
                skipped: false,
                skip_reason: None,
                import_error: Some(format!("stage_raw_files failed: {e}")),
                total_expected_files: exp.files.len(),
                found_files: 0,
                kind_matches: 0,
                role_matches: 0,
                include_matches: 0,
                mismatches: Vec::new(),
            };
        }
    };

    let mut mismatches = Vec::new();
    let mut found_files = 0usize;
    let mut kind_matches = 0usize;
    let mut role_matches = 0usize;
    let mut include_matches = 0usize;

    for fexp in &exp.files {
        let target = normalize_rel(&fexp.path).to_ascii_lowercase();
        let matched = plan.files.iter().find(|sf| {
            let p = normalize_rel(&sf.relative_path).to_ascii_lowercase();
            p == target || p.ends_with(&format!("/{target}"))
        });

        let Some(sf) = matched else {
            mismatches.push(format!("missing staged file: {}", fexp.path));
            continue;
        };
        found_files += 1;

        if sf.kind == fexp.kind {
            kind_matches += 1;
        } else {
            mismatches.push(format!(
                "{}: kind expected {:?}, actual {:?} (source={:?})",
                fexp.path, fexp.kind, sf.kind, sf.detection_source
            ));
        }

        if sf.include == fexp.include {
            include_matches += 1;
        } else {
            mismatches.push(format!(
                "{}: include expected {}, actual {}",
                fexp.path, fexp.include, sf.include
            ));
        }

        if roles_match(fexp.role, sf.role) {
            role_matches += 1;
        } else {
            mismatches.push(format!(
                "{}: role expected {:?}, actual {:?} (source={:?})",
                fexp.path, fexp.role, sf.role, sf.detection_source
            ));
        }

        if let Some(pol) = fexp.polarity
            && sf.polarity != pol
        {
            mismatches.push(format!(
                "{}: polarity expected {:?}, actual {:?}",
                fexp.path, pol, sf.polarity
            ));
        }

        if let Some(fmt) = fexp.excellon_format
            && sf.effective_format() != Some(fmt)
        {
            mismatches.push(format!(
                "{}: excellon_format expected {:?}, actual {:?}",
                fexp.path,
                Some(fmt),
                sf.effective_format()
            ));
        }

        if let Some(src) = fexp.detection_source
            && sf.detection_source != src
        {
            mismatches.push(format!(
                "{}: detection_source expected {:?}, actual {:?}",
                fexp.path, src, sf.detection_source
            ));
        }
    }

    // Run full import_plan to verify parsing & board summary invariants
    let board = match import_plan(&plan) {
        Ok(b) => b,
        Err(e) => {
            return CorpusEvalResult {
                id: exp.id.clone(),
                status: exp.status,
                skipped: false,
                skip_reason: None,
                import_error: Some(format!("import_plan failed: {e}")),
                total_expected_files: exp.files.len(),
                found_files,
                kind_matches,
                role_matches,
                include_matches,
                mismatches,
            };
        }
    };

    let actual_copper = board
        .layers
        .iter()
        .filter(|l| matches!(l.role, LayerRole::Copper { .. }))
        .count();
    if actual_copper != exp.board_summary.copper_layers {
        mismatches.push(format!(
            "summary.copper_layers: expected {}, actual {}",
            exp.board_summary.copper_layers, actual_copper
        ));
    }

    let actual_outline = board
        .layers
        .iter()
        .any(|l| matches!(l.role, LayerRole::Outline { .. }));
    if actual_outline != exp.board_summary.has_outline {
        mismatches.push(format!(
            "summary.has_outline: expected {}, actual {}",
            exp.board_summary.has_outline, actual_outline
        ));
    }

    let actual_drill = board
        .layers
        .iter()
        .any(|l| matches!(l.role, LayerRole::Drill { .. }));
    if actual_drill != exp.board_summary.has_drill {
        mismatches.push(format!(
            "summary.has_drill: expected {}, actual {}",
            exp.board_summary.has_drill, actual_drill
        ));
    }

    let actual_ipc356 = board.netlist.is_some();
    if actual_ipc356 != exp.board_summary.has_ipc356 {
        mismatches.push(format!(
            "summary.has_ipc356: expected {}, actual {}",
            exp.board_summary.has_ipc356, actual_ipc356
        ));
    }

    if let Some(min_prims) = exp.board_summary.min_total_primitives {
        let total_prims: usize = board.layers.iter().map(|l| l.primitives.len()).sum();
        if total_prims < min_prims {
            mismatches.push(format!(
                "summary.total_primitives: expected >= {}, actual {}",
                min_prims, total_prims
            ));
        }
    }

    if let Some(ref range) = exp.board_summary.bbox_mm
        && let Some(bb) = board.bbox
    {
        let w_mm = (bb.max.x - bb.min.x) as f64 / 1_000_000.0;
        let h_mm = (bb.max.y - bb.min.y) as f64 / 1_000_000.0;
        if w_mm < range.width_min
            || w_mm > range.width_max
            || h_mm < range.height_min
            || h_mm > range.height_max
        {
            mismatches.push(format!(
                "summary.bbox_mm: actual {:.2}x{:.2} mm outside expected [{:.1}..{:.1}]x[{:.1}..{:.1}] mm",
                w_mm, h_mm, range.width_min, range.width_max, range.height_min, range.height_max
            ));
        }
    }

    let err_warnings = board
        .warnings
        .iter()
        .filter(|w| w.severity == WarningSeverity::Error)
        .count();
    if err_warnings > exp.warnings.max_errors {
        mismatches.push(format!(
            "warnings.error_count: expected <= {}, actual {}",
            exp.warnings.max_errors, err_warnings
        ));
    }

    CorpusEvalResult {
        id: exp.id.clone(),
        status: exp.status,
        skipped: false,
        skip_reason: None,
        import_error: None,
        total_expected_files: exp.files.len(),
        found_files,
        kind_matches,
        role_matches,
        include_matches,
        mismatches,
    }
}
