//! `.zip`, recursive directory, and multi-file source discovery + companion metadata staging.

use std::fs;
use std::path::PathBuf;

use pcb_ir::{BoardSpecs, FilePolarity, LayerRole, ParseWarning, WarningCategory, WarningSeverity};

use crate::allegro::{
    AllegroCompanionData, parse_allegro_g04_header, parse_art_param, parse_nc_param,
    parse_nc_tools_auto, parse_ncroutebits_auto, parse_pads_drill_report,
};
use crate::excellon::detect_excellon_format_detailed;
use crate::gbrjob::{GbrJobData, parse_gbrjob_full};
use crate::gerber::{
    detect_gerber_format_detailed, scan_gerber_eda_comment, scan_gerber_generation_software,
};
use crate::ipc356::{Ipc356HeaderSummary, scan_ipc356_header};
use crate::{
    AdvisorLevel, CompanionFileSummary, DetectedFileKind, DetectionSource, ImportAdvisorNote,
    ImportError, ImportPlan, PackageProvenance, RawSourceFile, StagedFile, Units, classify,
};

mod advisor;
mod sources;
#[cfg(test)]
mod tests;

use advisor::{
    collect_staging_advisor_notes, summarize_art_param, summarize_gbrjob, summarize_ipc356,
    summarize_nc_param, units_label,
};
use sources::{
    collect_dir, collect_zip, extract_drill_layer_pair, has_odb_candidate, is_ignored_name,
    is_ignored_path, is_tar_archive, is_zip,
};

pub fn stage_paths(paths: &[PathBuf]) -> Result<ImportPlan, ImportError> {
    let mut raw_files = Vec::new();
    let mut board_name = String::from("Untitled Board");

    // Fast path: standalone ODB++ `.tgz` / `.tar.gz` / `.tar` archive
    if paths.len() == 1 && paths[0].is_file() && is_tar_archive(&paths[0]) {
        let stem = paths[0]
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Untitled Board")
            .to_owned();
        let job = crate::odb::OdbJob::open_path(&paths[0])?;
        return Ok(crate::odb::stage_odb_job(stem, job, 0));
    }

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
        } else if is_tar_archive(path) && path.is_file() {
            let job = crate::odb::OdbJob::open_path(path)?;
            return Ok(crate::odb::stage_odb_job(board_name, job, 0));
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

    // Pass 0: Auto-detect ODB++ product models (`matrix/matrix` or nested ODB++ archive).
    // Mixed ODB++ + Gerber archives (e.g. TI dual packages) load the ODB++ model cleanly
    // without double-importing duplicate loose Gerber files.
    if has_odb_candidate(&raw_files) {
        let entries: Vec<(String, Vec<u8>)> = raw_files
            .iter()
            .map(|rf| (rf.relative_path.clone(), rf.bytes.clone()))
            .collect();
        if let Ok(vfs) = crate::odb::OdbVfs::from_entries(entries)
            && let Ok(job) = crate::odb::OdbJob::open_vfs(vfs)
        {
            let mixed_gerber_count = raw_files
                .iter()
                .filter(|rf| {
                    let kind = classify::detect_file_kind(&rf.relative_path, &rf.bytes);
                    matches!(
                        kind,
                        DetectedFileKind::Gerber
                            | DetectedFileKind::NcDrill
                            | DetectedFileKind::NcRout
                    )
                })
                .count();
            return Ok(crate::odb::stage_odb_job(
                board_name,
                job,
                mixed_gerber_count,
            ));
        }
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
    let mut gbrjob_path: Option<String> = None;
    let mut companion = AllegroCompanionData::default();
    let mut ipc_header: Option<Ipc356HeaderSummary> = None;
    let mut ipc_path: Option<String> = None;
    let mut provenance = PackageProvenance::default();
    let mut allegro_companion_names: Vec<String> = Vec::new();
    let mut nc_param_path: Option<String> = None;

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
                    provenance
                        .companion_files
                        .push(summarize_gbrjob(&rf.relative_path, &data));
                    gbrjob_path = Some(rf.relative_path.clone());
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
                    let parsed = parse_art_param(&rf.bytes);
                    provenance
                        .companion_files
                        .push(summarize_art_param(&rf.relative_path, &parsed));
                    allegro_companion_names.push(rf.relative_path.clone());
                    companion.art_param = Some(parsed);
                }
                "nc_param.txt" => {
                    let parsed = parse_nc_param(&rf.bytes);
                    provenance
                        .companion_files
                        .push(summarize_nc_param(&rf.relative_path, &parsed));
                    allegro_companion_names.push(rf.relative_path.clone());
                    nc_param_path = Some(rf.relative_path.clone());
                    companion.nc_param = Some(parsed);
                }
                _ => {}
            },
            DetectedFileKind::NetlistIpc356 if ipc_header.is_none() => {
                let hdr = scan_ipc356_header(&rf.bytes);
                provenance
                    .companion_files
                    .push(summarize_ipc356(&rf.relative_path, &hdr));
                ipc_path = Some(rf.relative_path.clone());
                ipc_header = Some(hdr);
            }
            _ => {}
        }
    }

    let nc_units = companion
        .nc_param
        .as_ref()
        .and_then(|p| p.units)
        .unwrap_or(Units::Millimeters);
    let nc_units_origin = if let Some(p) = &nc_param_path {
        format!("{} (from {p})", units_label(nc_units))
    } else {
        format!("{} (default)", units_label(nc_units))
    };
    let gerber_units = tagged
        .iter()
        .find(|(_, k)| *k == DetectedFileKind::Gerber)
        .map(|(rf, _)| {
            detect_gerber_format_detailed(&rf.bytes, companion.art_param.as_ref())
                .0
                .units
        })
        .unwrap_or(nc_units);

    for (rf, kind) in &tagged {
        if *kind != DetectedFileKind::CompanionParam {
            continue;
        }
        let lower = rf.relative_path.to_ascii_lowercase();
        let basename = lower.rsplit('/').next().unwrap_or(&lower);
        match basename {
            "nc_tools_auto.txt" => {
                companion.drill_tools = parse_nc_tools_auto(&rf.bytes, nc_units);
                let pth = companion
                    .drill_tools
                    .values()
                    .filter(|t| t.plated == Some(true))
                    .count();
                let npth = companion
                    .drill_tools
                    .values()
                    .filter(|t| t.plated == Some(false))
                    .count();
                let mut settings = vec![
                    (
                        "Drill Tools".into(),
                        format!(
                            "{} total ({pth} PTH, {npth} NPTH)",
                            companion.drill_tools.len()
                        ),
                    ),
                    ("Tool Units".into(), nc_units_origin.clone()),
                ];
                if companion.drill_tools.is_empty() {
                    settings[0].1 = "0 parsed".into();
                }
                provenance.companion_files.push(CompanionFileSummary {
                    relative_path: rf.relative_path.clone(),
                    kind_label: "Allegro Drill Tools".into(),
                    settings,
                });
                allegro_companion_names.push(rf.relative_path.clone());
            }
            "ncroutebits_auto.txt" => {
                companion.rout_tools = parse_ncroutebits_auto(&rf.bytes, nc_units);
                provenance.companion_files.push(CompanionFileSummary {
                    relative_path: rf.relative_path.clone(),
                    kind_label: "Allegro Rout Tools".into(),
                    settings: vec![
                        (
                            "Rout Tools".into(),
                            format!("{}", companion.rout_tools.len()),
                        ),
                        ("Tool Units".into(), nc_units_origin.clone()),
                    ],
                });
                allegro_companion_names.push(rf.relative_path.clone());
            }
            _ if basename.ends_with(".rep") => {
                let parsed = parse_pads_drill_report(&rf.bytes, gerber_units);
                if !parsed.is_empty() {
                    let pth = parsed.values().filter(|t| t.plated == Some(true)).count();
                    let npth = parsed.values().filter(|t| t.plated == Some(false)).count();
                    let unit_desc = match gerber_units {
                        Units::Inches => "mils (from Gerber %MOIN)",
                        Units::Millimeters => "mm (from Gerber %MOMM)",
                    };
                    provenance.companion_files.push(CompanionFileSummary {
                        relative_path: rf.relative_path.clone(),
                        kind_label: "PADS Drill Sizes Report".into(),
                        settings: vec![
                            (
                                "Drill Tools".into(),
                                format!("{} total ({pth} PTH, {npth} NPTH)", parsed.len()),
                            ),
                            ("Size Units".into(), unit_desc.into()),
                        ],
                    });
                    for (tnum, rec) in parsed {
                        companion.drill_tools.entry(tnum).or_insert(rec);
                    }
                }
            }
            _ => {}
        }
    }

    let has_gerber_reference = tagged.iter().any(|(_, k)| *k == DetectedFileKind::Gerber);

    // Track package-level EDA identification signals while iterating files
    let mut x2_gen_sw: Option<(String, String)> = None;
    let mut comment_eda: Option<(String, String, String)> = None;
    let mut allegro_g04_count: usize = 0;
    let mut allegro_layout_name: Option<String> = None;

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
        if kind == DetectedFileKind::Gerber {
            if x2_gen_sw.is_none()
                && let Some(sw) = scan_gerber_generation_software(&rf.bytes)
            {
                x2_gen_sw = Some((sw, rf.relative_path.clone()));
            }
            if let Some(hdr) = parse_allegro_g04_header(&rf.bytes) {
                allegro_g04_count += 1;
                if allegro_layout_name.is_none() {
                    allegro_layout_name = hdr.layout_name;
                }
            } else if comment_eda.is_none()
                && let Some((eda, snippet)) = scan_gerber_eda_comment(&rf.bytes)
            {
                comment_eda = Some((eda, snippet, rf.relative_path.clone()));
            }
        }
        let (role, polarity, detection_source, role_detail) = match kind {
            DetectedFileKind::Gerber
            | DetectedFileKind::NcDrill
            | DetectedFileKind::NcRout
            | DetectedFileKind::PickAndPlace => {
                let (r, p, s, d) = classify::classify_file_detailed(
                    &rf.relative_path,
                    kind,
                    &rf.bytes,
                    gbrjob.as_ref(),
                );
                (r, p, s, Some(d))
            }
            DetectedFileKind::NetlistIpc356 => (
                LayerRole::Unknown,
                FilePolarity::Positive,
                DetectionSource::Ipc356Header,
                Some("IPC-D-356 bare-board test netlist".into()),
            ),
            DetectedFileKind::GerberJob => (
                LayerRole::Unknown,
                FilePolarity::Positive,
                DetectionSource::GbrJob,
                Some("Gerber Job metadata file (.gbrjob)".into()),
            ),
            DetectedFileKind::CompanionParam => (
                LayerRole::Unknown,
                FilePolarity::Positive,
                DetectionSource::Filename,
                Some("EDA companion parameter/log file".into()),
            ),
            DetectedFileKind::OdbLayer | DetectedFileKind::OdbDrill => (
                LayerRole::Unknown,
                FilePolarity::Positive,
                DetectionSource::OdbMatrix,
                Some("ODB++ layer".into()),
            ),
            DetectedFileKind::Unknown => (
                LayerRole::Unknown,
                FilePolarity::Positive,
                DetectionSource::Filename,
                Some("Unrecognized file format".into()),
            ),
        };

        let (detected_format, detected_format_source, detected_format_detail) =
            if kind == DetectedFileKind::Gerber {
                let (fmt, src, detail) =
                    detect_gerber_format_detailed(&rf.bytes, companion.art_param.as_ref());
                (Some(fmt), Some(src), Some(detail))
            } else if matches!(kind, DetectedFileKind::NcDrill | DetectedFileKind::NcRout) {
                let (fmt, src, detail) = detect_excellon_format_detailed(
                    &rf.bytes,
                    Some(&companion),
                    None,
                    has_gerber_reference,
                    Some(gerber_units),
                );
                (Some(fmt), Some(src), Some(detail))
            } else {
                (None, None, None)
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
            detected_format_source,
            detected_format_detail,
            format_override: None,
            ipc356_header,
            ipc356_units_override: None,
            detection_source,
            role_detail,
            compare_old_layer: None,
            bytes: rf.bytes,
        });
    }

    // Populate package-level EDA identification (highest-confidence signal wins)
    if let Some(job) = &gbrjob
        && let Some(sw) = &job.specs.generation_software
        && !sw.trim().is_empty()
    {
        provenance.detected_eda = Some(sw.clone());
        let src_name = gbrjob_path.as_deref().unwrap_or(".gbrjob");
        provenance.eda_evidence = Some(format!("GenerationSoftware in {src_name}"));
    } else if let Some((sw, file_path)) = x2_gen_sw {
        provenance.detected_eda = Some(sw);
        provenance.eda_evidence = Some(format!("%TF.GenerationSoftware in {file_path}"));
    } else if allegro_g04_count > 0 || !allegro_companion_names.is_empty() {
        provenance.detected_eda = Some("Cadence Allegro".into());
        let mut ev_parts = Vec::new();
        if allegro_g04_count > 0 {
            if let Some(layout) = allegro_layout_name {
                ev_parts.push(format!(
                    "G04 header ({allegro_g04_count} files, layout '{layout}')"
                ));
            } else {
                ev_parts.push(format!("G04 header ({allegro_g04_count} files)"));
            }
        }
        if !allegro_companion_names.is_empty() {
            ev_parts.push(allegro_companion_names.join(", "));
        }
        provenance.eda_evidence = Some(ev_parts.join(" + "));
    } else if let Some(ipc) = &ipc_header
        && let Some(writer) = &ipc.writer
        && !writer.trim().is_empty()
    {
        provenance.detected_eda = Some(writer.clone());
        let src_name = ipc_path.as_deref().unwrap_or("IPC-356");
        provenance.eda_evidence = Some(format!("IPC-D-356 writer header in {src_name}"));
    } else if let Some((eda, snippet, file_path)) = comment_eda {
        provenance.detected_eda = Some(eda);
        provenance.eda_evidence = Some(format!("G04 comment in {file_path}: '{snippet}'"));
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
    let mut advisor_notes: Vec<ImportAdvisorNote> = Vec::new();

    // If numbered layers (e.g. L1..L4 or METAL-01..METAL-02) have no explicit Bottom layer,
    // promote the highest-numbered inner layer to CopperSide::Bottom.
    if !has_bottom_copper && max_inner_idx >= 2 && max_inner_idx == copper_count {
        for file in &mut files {
            if let LayerRole::Copper { index, side, .. } = &mut file.role
                && *side == pcb_ir::CopperSide::Inner
                && *index == max_inner_idx
            {
                *side = pcb_ir::CopperSide::Bottom;
                advisor_notes.push(ImportAdvisorNote {
                    level: AdvisorLevel::Info,
                    title: "Promoted highest numbered copper layer to Bottom".into(),
                    file: Some(file.relative_path.clone()),
                    detail: format!(
                        "No explicit Bottom copper layer was declared; promoted L{max_inner_idx} (of {copper_count}) from Inner to Bottom."
                    ),
                    affected_file_indices: Vec::new(),
                });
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
                advisor_notes.push(ImportAdvisorNote {
                    level: AdvisorLevel::Info,
                    title: "Inferred blind drill span from filename".into(),
                    file: Some(file.relative_path.clone()),
                    detail: format!(
                        "Drill header did not declare span; inferred Blind L{from}-L{to} from filename against {copper_count}-layer stackup."
                    ),
                    affected_file_indices: Vec::new(),
                });
            } else {
                *span = pcb_ir::LayerSpan::Buried { from, to };
                advisor_notes.push(ImportAdvisorNote {
                    level: AdvisorLevel::Info,
                    title: "Inferred buried drill span from filename".into(),
                    file: Some(file.relative_path.clone()),
                    detail: format!(
                        "Drill header did not declare span; inferred Buried L{from}-L{to} from filename against {copper_count}-layer stackup."
                    ),
                    affected_file_indices: Vec::new(),
                });
            }
        }
    }

    collect_staging_advisor_notes(&files, &companion, &provenance, &mut advisor_notes);

    let mut plan = ImportPlan {
        board_name,
        specs,
        companion,
        provenance,
        advisor_notes,
        files,
        warnings,
        odb_job: None,
        odb_step: None,
    };
    crate::plan::sort_plan_by_stackup(&mut plan);
    crate::plan::refresh_advisor_file_indices(&mut plan);
    Ok(plan)
}
