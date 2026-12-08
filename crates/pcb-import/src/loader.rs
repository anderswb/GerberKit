//! `.zip`, recursive directory, and multi-file source discovery + companion metadata staging.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use pcb_ir::{BoardSpecs, FilePolarity, LayerRole, ParseWarning, WarningCategory, WarningSeverity};

use crate::allegro::{
    AllegroCompanionData, parse_art_param, parse_nc_param, parse_nc_tools_auto,
    parse_ncroutebits_auto,
};
use crate::excellon::detect_excellon_format;
use crate::gbrjob::{GbrJobData, parse_gbrjob_full};
use crate::ipc356::{Ipc356HeaderSummary, scan_ipc356_header};
use crate::{
    DetectedFileKind, DetectionSource, ImportError, ImportPlan, RawSourceFile, StagedFile, Units,
    classify,
};

pub fn stage_paths(paths: &[PathBuf]) -> Result<ImportPlan, ImportError> {
    let mut raw_files = Vec::new();
    let mut board_name = String::from("Untitled Board");

    for path in paths {
        if let Some(stem) = path.file_stem().and_then(|s| s.to_str())
            && board_name == "Untitled Board"
        {
            board_name = stem.to_owned();
        }
        if path.is_dir() {
            collect_dir(path, path, &mut raw_files)?;
        } else if is_zip(path) {
            collect_zip(path, &mut raw_files)?;
        } else if path.is_file() {
            if is_ignored_path(path) {
                continue;
            }
            let bytes = fs::read(path).map_err(|source| ImportError::Io {
                path: path.clone(),
                source,
            })?;
            let relative_path = path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("file")
                .to_owned();
            raw_files.push(RawSourceFile {
                relative_path,
                bytes,
            });
        }
    }

    if raw_files.is_empty() {
        return Err(ImportError::EmptyInput);
    }

    stage_raw_files(board_name, raw_files)
}

/// Stage already-loaded raw files (used by `stage_paths` and in-memory unit/integration tests).
pub fn stage_raw_files(
    mut board_name: String,
    raw_files: Vec<RawSourceFile>,
) -> Result<ImportPlan, ImportError> {
    let raw_files: Vec<RawSourceFile> = raw_files
        .into_iter()
        .filter(|rf| !is_ignored_name(&rf.relative_path))
        .collect();
    if raw_files.is_empty() {
        return Err(ImportError::EmptyInput);
    }

    let mut warnings: Vec<ParseWarning> = Vec::new();

    // Pass 1: Detect file kinds and parse companion metadata (.gbrjob, Allegro sidecars, IPC-D-356A hints)
    let tagged: Vec<(RawSourceFile, DetectedFileKind)> = raw_files
        .into_iter()
        .map(|rf| {
            let kind = classify::detect_file_kind(&rf.relative_path, &rf.bytes);
            (rf, kind)
        })
        .collect();

    let mut gbrjob: Option<GbrJobData> = None;
    let mut companion = AllegroCompanionData::default();
    let mut ipc_header: Option<Ipc356HeaderSummary> = None;

    // Parse art_param.txt / nc_param.txt first so tool tables know their units
    for (rf, kind) in &tagged {
        let lower = rf.relative_path.to_ascii_lowercase();
        let basename = lower.rsplit('/').next().unwrap_or(&lower);
        match kind {
            DetectedFileKind::GerberJob if gbrjob.is_none() => match parse_gbrjob_full(&rf.bytes) {
                Ok(data) => {
                    if let Some(pid) = &data.specs.project_id
                        && !pid.is_empty()
                    {
                        board_name = pid.clone();
                    }
                    gbrjob = Some(data);
                }
                Err(err) => {
                    warnings.push(ParseWarning {
                        file: rf.relative_path.clone(),
                        line: None,
                        severity: WarningSeverity::Warning,
                        category: WarningCategory::Syntax,
                        message: format!("Failed to parse .gbrjob: {err}"),
                        location_nm: None,
                    });
                }
            },
            DetectedFileKind::CompanionParam => match basename {
                "art_param.txt" => {
                    companion.art_param = Some(parse_art_param(&rf.bytes));
                }
                "nc_param.txt" => {
                    companion.nc_param = Some(parse_nc_param(&rf.bytes));
                }
                _ => {}
            },
            DetectedFileKind::NetlistIpc356 if ipc_header.is_none() => {
                ipc_header = Some(scan_ipc356_header(&rf.bytes));
            }
            _ => {}
        }
    }

    let nc_units = companion
        .nc_param
        .as_ref()
        .and_then(|p| p.units)
        .unwrap_or(Units::Millimeters);
    for (rf, kind) in &tagged {
        if *kind != DetectedFileKind::CompanionParam {
            continue;
        }
        let lower = rf.relative_path.to_ascii_lowercase();
        let basename = lower.rsplit('/').next().unwrap_or(&lower);
        match basename {
            "nc_tools_auto.txt" => {
                companion.drill_tools = parse_nc_tools_auto(&rf.bytes, nc_units);
            }
            "ncroutebits_auto.txt" => {
                companion.rout_tools = parse_ncroutebits_auto(&rf.bytes, nc_units);
            }
            _ => {}
        }
    }

    // Pass 2: Classify every file via the 5-tier classifier and populate staged rows
    let mut files: Vec<StagedFile> = Vec::with_capacity(tagged.len());
    for (rf, kind) in tagged {
        let include = matches!(
            kind,
            DetectedFileKind::Gerber
                | DetectedFileKind::NcDrill
                | DetectedFileKind::NcRout
                | DetectedFileKind::PickAndPlace
                | DetectedFileKind::NetlistIpc356
        );
        let (role, polarity, mut detection_source) = match kind {
            DetectedFileKind::Gerber
            | DetectedFileKind::NcDrill
            | DetectedFileKind::NcRout
            | DetectedFileKind::PickAndPlace => {
                classify::classify_file(&rf.relative_path, kind, &rf.bytes, gbrjob.as_ref())
            }
            DetectedFileKind::NetlistIpc356 => (
                LayerRole::Unknown,
                FilePolarity::Positive,
                DetectionSource::Ipc356Header,
            ),
            _ => (
                LayerRole::Unknown,
                FilePolarity::Positive,
                DetectionSource::Filename,
            ),
        };

        let detected_format = if kind == DetectedFileKind::Gerber {
            Some(crate::gerber::detect_gerber_format(&rf.bytes, companion.art_param.as_ref()).0)
        } else if matches!(kind, DetectedFileKind::NcDrill | DetectedFileKind::NcRout) {
            let (fmt, fmt_src) = detect_excellon_format(&rf.bytes, Some(&companion), None);
            if fmt_src == DetectionSource::AllegroNcParam
                && detection_source == DetectionSource::Filename
            {
                detection_source = DetectionSource::AllegroNcParam;
            }
            Some(fmt)
        } else {
            None
        };

        let ipc356_header = if kind == DetectedFileKind::NetlistIpc356 {
            Some(scan_ipc356_header(&rf.bytes))
        } else {
            None
        };

        files.push(StagedFile {
            include,
            relative_path: rf.relative_path,
            kind,
            role,
            polarity,
            detected_format,
            format_override: None,
            ipc356_header,
            ipc356_units_override: None,
            detection_source,
            compare_old_layer: None,
            bytes: rf.bytes,
        });
    }

    let specs: Option<BoardSpecs> = match gbrjob {
        Some(mut data) => {
            if let Some(ipc) = &ipc_header {
                if data.specs.copper_layer_count.is_none() {
                    data.specs.copper_layer_count = ipc.copper_layer_count;
                }
                if data.specs.total_thickness_nm.is_none() {
                    data.specs.total_thickness_nm = ipc.total_thickness_nm;
                }
                if data.specs.material_stackup.is_empty() && !ipc.material_stackup.is_empty() {
                    data.specs.material_stackup = ipc.material_stackup.clone();
                }
                if data.specs.project_revision.is_none() {
                    data.specs.project_revision = ipc.rev.clone();
                }
            }
            Some(data.specs)
        }
        None => ipc_header.as_ref().and_then(|ipc| {
            let has_any = ipc.copper_layer_count.is_some()
                || ipc.total_thickness_nm.is_some()
                || !ipc.material_stackup.is_empty()
                || ipc.title.is_some();
            has_any.then(|| BoardSpecs {
                project_id: ipc.title.clone().or_else(|| ipc.job.clone()),
                project_revision: ipc.rev.clone(),
                generation_software: ipc.writer.clone(),
                total_thickness_nm: ipc.total_thickness_nm,
                copper_layer_count: ipc.copper_layer_count,
                material_stackup: ipc.material_stackup.clone(),
                ..BoardSpecs::default()
            })
        }),
    };

    // Normalize placeholder bottom copper index (`99`) during staging so the Import Review
    // Dialog immediately displays the real bottom layer number (e.g. `L8 Copper Bottom`).
    let copper_count = specs
        .as_ref()
        .and_then(|s| s.copper_layer_count)
        .unwrap_or_else(|| {
            files
                .iter()
                .filter(|f| matches!(f.role, LayerRole::Copper { .. }))
                .count() as u16
        })
        .max(2);
    let mut has_bottom_copper = false;
    let mut max_inner_idx: u16 = 0;
    for file in &mut files {
        if let LayerRole::Copper { index, side, .. } = &mut file.role {
            match side {
                pcb_ir::CopperSide::Bottom => {
                    has_bottom_copper = true;
                    if *index == 99 {
                        *index = copper_count;
                    }
                }
                pcb_ir::CopperSide::Inner => {
                    max_inner_idx = max_inner_idx.max(*index);
                }
                pcb_ir::CopperSide::Top => {}
            }
        }
    }
    // If numbered layers (e.g. L1..L4 or METAL-01..METAL-02) have no explicit Bottom layer,
    // promote the highest-numbered inner layer to CopperSide::Bottom.
    if !has_bottom_copper && max_inner_idx >= 2 && max_inner_idx == copper_count {
        for file in &mut files {
            if let LayerRole::Copper { index, side, .. } = &mut file.role
                && *side == pcb_ir::CopperSide::Inner
                && *index == max_inner_idx
            {
                *side = pcb_ir::CopperSide::Bottom;
            }
        }
    }

    // Refine through-hole drill spans from `<from>-<to>` filename suffixes (e.g. `ncdrill-1-4.drl`,
    // `ncdrill-9-12.drl`) once total `copper_count` is known.
    for file in &mut files {
        if let LayerRole::Drill {
            span: span @ pcb_ir::LayerSpan::ThroughHole,
            ..
        } = &mut file.role
            && let Some((from, to)) = extract_drill_layer_pair(&file.relative_path)
            && from >= 1
            && to > from
            && to <= copper_count
        {
            if from == 1 && to == copper_count {
                *span = pcb_ir::LayerSpan::ThroughHole;
            } else if from == 1 || to == copper_count {
                *span = pcb_ir::LayerSpan::Blind { from, to };
            } else {
                *span = pcb_ir::LayerSpan::Buried { from, to };
            }
        }
    }

    let mut plan = ImportPlan {
        board_name,
        specs,
        companion,
        files,
        warnings,
    };
    crate::plan::sort_plan_by_stackup(&mut plan);
    Ok(plan)
}

fn extract_drill_layer_pair(relative_path: &str) -> Option<(u16, u16)> {
    let lower = relative_path.to_ascii_lowercase();
    let basename = lower.rsplit('/').next().unwrap_or(&lower);
    let stem = basename
        .rsplit_once('.')
        .map(|(s, _)| s)
        .unwrap_or(basename);
    // Match trailing `-<from>-<to>` or `_<from>_<to>` or `_<from>-<to>`
    let parts: Vec<&str> = stem.split(['-', '_']).collect();
    if parts.len() >= 3 {
        let to_s = parts[parts.len() - 1];
        let from_s = parts[parts.len() - 2];
        if !from_s.is_empty()
            && !to_s.is_empty()
            && from_s.len() <= 2
            && to_s.len() <= 2
            && from_s.bytes().all(|b| b.is_ascii_digit())
            && to_s.bytes().all(|b| b.is_ascii_digit())
        {
            let from: u16 = from_s.parse().ok()?;
            let to: u16 = to_s.parse().ok()?;
            if from >= 1 && to > from && to <= 64 {
                return Some((from, to));
            }
        }
    }
    None
}

fn is_zip(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("zip"))
}

fn is_ignored_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
}

fn is_ignored_name(name: &str) -> bool {
    name.rsplit('.')
        .next()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("pdf") && name.contains('.'))
}

fn collect_dir(root: &Path, dir: &Path, out: &mut Vec<RawSourceFile>) -> Result<(), ImportError> {
    let entries = fs::read_dir(dir).map_err(|source| ImportError::Io {
        path: dir.to_path_buf(),
        source,
    })?;
    for entry in entries {
        let entry = entry.map_err(|source| ImportError::Io {
            path: dir.to_path_buf(),
            source,
        })?;
        let path = entry.path();
        if path.is_dir() {
            collect_dir(root, &path, out)?;
        } else if path.is_file() {
            if is_ignored_path(&path) {
                continue;
            }
            let bytes = fs::read(&path).map_err(|source| ImportError::Io {
                path: path.clone(),
                source,
            })?;
            let rel = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            out.push(RawSourceFile {
                relative_path: rel,
                bytes,
            });
        }
    }
    Ok(())
}

fn collect_zip(path: &Path, out: &mut Vec<RawSourceFile>) -> Result<(), ImportError> {
    let file = fs::File::open(path).map_err(|source| ImportError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let mut archive = zip::ZipArchive::new(file).map_err(|source| ImportError::Zip {
        path: path.to_path_buf(),
        source,
    })?;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|source| ImportError::Zip {
            path: path.to_path_buf(),
            source,
        })?;
        if entry.is_dir() {
            continue;
        }
        // Skip macOS AppleDouble resource forks and PDF documentation files inside zip archives
        let name = entry.name().replace('\\', "/");
        if name.starts_with("__MACOSX/")
            || name.rsplit('/').next().is_some_and(|b| b.starts_with("._"))
            || is_ignored_name(&name)
        {
            continue;
        }
        let mut bytes = Vec::with_capacity(entry.size().min(16 * 1024 * 1024) as usize);
        entry
            .read_to_end(&mut bytes)
            .map_err(|source| ImportError::Io {
                path: path.to_path_buf(),
                source,
            })?;
        out.push(RawSourceFile {
            relative_path: name,
            bytes,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ignores_pdf_files_during_staging() {
        let raw = vec![
            RawSourceFile {
                relative_path: "docs/fabrication_drawing.PDF".into(),
                bytes: b"%PDF-1.7\n".to_vec(),
            },
            RawSourceFile {
                relative_path: "assembly.pdf".into(),
                bytes: b"%PDF-1.4\n".to_vec(),
            },
            RawSourceFile {
                relative_path: "top.gtl".into(),
                bytes: b"%FSLAX26Y26*%\n%MOMM*%\n%ADD10C,1.0*%\nD10*\nX0Y0D03*\nM02*\n".to_vec(),
            },
        ];
        let plan = stage_raw_files("test_board".into(), raw).expect("stage without pdfs");
        assert_eq!(plan.files.len(), 1);
        assert_eq!(plan.files[0].relative_path, "top.gtl");
    }
}
