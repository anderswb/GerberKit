//! `.zip`, recursive directory, and multi-file source discovery + companion metadata staging.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use pcb_ir::{BoardSpecs, FilePolarity, LayerRole, ParseWarning, WarningCategory, WarningSeverity};

use crate::allegro::{
    AllegroArtParam, AllegroCompanionData, AllegroNcParam, parse_allegro_g04_header,
    parse_art_param, parse_nc_param, parse_nc_tools_auto, parse_ncroutebits_auto,
    parse_pads_drill_report,
};
use crate::excellon::detect_excellon_format_detailed;
use crate::gbrjob::{GbrJobData, parse_gbrjob_full};
use crate::gerber::{
    detect_gerber_format_detailed, scan_gerber_eda_comment, scan_gerber_generation_software,
};
use crate::ipc356::{Ipc356HeaderSummary, scan_ipc356_header};
use crate::{
    AdvisorLevel, CompanionFileSummary, DetectedFileKind, DetectionSource, FormatSource,
    ImportAdvisorNote, ImportError, ImportPlan, PackageProvenance, RawSourceFile, StagedFile,
    Units, ZeroSuppression, classify,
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
    };
    crate::plan::sort_plan_by_stackup(&mut plan);
    crate::plan::refresh_advisor_file_indices(&mut plan);
    Ok(plan)
}

/// Inspect staged files and companion metadata to record all quirks, fallbacks, and workarounds
/// applied during staging for the Import Advisor panel.
fn collect_staging_advisor_notes(
    files: &[StagedFile],
    companion: &AllegroCompanionData,
    provenance: &PackageProvenance,
    notes: &mut Vec<ImportAdvisorNote>,
) {
    // 1. Companion parameter files supplying missing format or tool tables
    if let Some(nc) = &companion.nc_param
        && (nc.x_offset_nm != 0 || nc.y_offset_nm != 0 || nc.incremental)
    {
        let mut parts = Vec::new();
        if nc.x_offset_nm != 0 || nc.y_offset_nm != 0 {
            parts.push(format!(
                "non-zero origin offset (X={:.4} mm, Y={:.4} mm)",
                pcb_ir::coords::nm_to_mm(nc.x_offset_nm),
                pcb_ir::coords::nm_to_mm(nc.y_offset_nm)
            ));
        }
        if nc.incremental {
            parts.push("incremental coordinates".into());
        }
        notes.push(ImportAdvisorNote {
            level: AdvisorLevel::Info,
            title: "Applied Allegro nc_param.txt coordinate settings".into(),
            file: None,
            detail: format!(
                "Applying {} from nc_param.txt to drill/rout files.",
                parts.join(" and ")
            ),
            affected_file_indices: Vec::new(),
        });
    }

    for cf in &provenance.companion_files {
        if cf.kind_label == "PADS Drill Sizes Report" {
            notes.push(ImportAdvisorNote {
                level: AdvisorLevel::Info,
                title: "Loaded drill tool diameters from PADS .rep report".into(),
                file: Some(cf.relative_path.clone()),
                detail: "PADS drill files omit inline TnnC<dia> definitions; imported tool diameters and PTH/NPTH plating from the companion Drill Sizes Report.".into(),
                affected_file_indices: Vec::new(),
            });
        } else if cf.kind_label == "Allegro Drill Tools" || cf.kind_label == "Allegro Rout Tools" {
            notes.push(ImportAdvisorNote {
                level: AdvisorLevel::Info,
                title: format!("Loaded companion {}", cf.kind_label),
                file: Some(cf.relative_path.clone()),
                detail: "Supplemental drill/rout tool diameters, plating, and tolerances loaded from Allegro companion table.".into(),
                affected_file_indices: Vec::new(),
            });
        }
    }

    // 2. Per-file format & header quirks
    let mut art_param_gerbers = 0usize;
    let mut default_gerbers = 0usize;
    let mut pending_autofit_drills: Vec<(String, Option<String>)> = Vec::new();
    let mut default_drills: Vec<String> = Vec::new();
    let mut filename_classified = 0usize;
    let mut allegro_mask_inversions = 0usize;
    let mut gbrjob_matched = 0usize;
    let mut gbrjob_unlisted = 0usize;
    let has_gbrjob = files.iter().any(|f| f.kind == DetectedFileKind::GerberJob);

    for f in files {
        let lower = f.relative_path.to_ascii_lowercase();
        let basename = lower.rsplit('/').next().unwrap_or(&lower);

        // Altium binary .DRL rejected
        if f.kind == DetectedFileKind::Unknown && basename.ends_with(".drl") {
            notes.push(ImportAdvisorNote {
                level: AdvisorLevel::Info,
                title: "Skipped binary .DRL database".into(),
                file: Some(f.relative_path.clone()),
                detail: "File contains binary control bytes (typical of Altium binary .DRL databases, not ASCII Excellon) and was excluded from import.".into(),
                affected_file_indices: Vec::new(),
            });
            continue;
        }

        // M48 Excellon sniffed inside .pho / .txt
        if matches!(f.kind, DetectedFileKind::NcDrill | DetectedFileKind::NcRout)
            && (basename.ends_with(".pho") || basename.ends_with(".txt"))
        {
            notes.push(ImportAdvisorNote {
                level: AdvisorLevel::Info,
                title: "Reclassified Gerber-extension file as NC Drill/Rout".into(),
                file: Some(f.relative_path.clone()),
                detail: "Detected Excellon M48 header inside a .pho/.txt file and routed it to the NC Drill/Rout parser.".into(),
                affected_file_indices: Vec::new(),
            });
        }

        // Format-origin quirks
        match f.detected_format_source {
            Some(FormatSource::AllegroArtParam) => art_param_gerbers += 1,
            Some(FormatSource::DefaultFallback) if f.kind == DetectedFileKind::Gerber => {
                default_gerbers += 1;
            }
            Some(FormatSource::PendingAutoBBox) => {
                pending_autofit_drills
                    .push((f.relative_path.clone(), f.detected_format_detail.clone()));
            }
            Some(FormatSource::DefaultFallback)
                if matches!(f.kind, DetectedFileKind::NcDrill | DetectedFileKind::NcRout) =>
            {
                default_drills.push(f.relative_path.clone());
            }
            _ => {}
        }

        // Legacy Gerber %IPNEG*% and non-UTF-8 bytes in Gerber headers
        if f.kind == DetectedFileKind::Gerber {
            let head = &f.bytes[..f.bytes.len().min(32_768)];
            if head.windows(7).any(|w| w == b"%IPNEG*") {
                notes.push(ImportAdvisorNote {
                    level: AdvisorLevel::Attention,
                    title: "Legacy negative image polarity (%IPNEG*)".into(),
                    file: Some(f.relative_path.clone()),
                    detail: "File uses deprecated RS-274X %IPNEG* polarity inversion instead of Gerber X2 %TF.FilePolarity,Negative*.".into(),
                    affected_file_indices: Vec::new(),
                });
            }
            if std::str::from_utf8(head).is_err() {
                notes.push(ImportAdvisorNote {
                    level: AdvisorLevel::Info,
                    title: "Non-UTF-8 bytes in file header".into(),
                    file: Some(f.relative_path.clone()),
                    detail: "Decoded legacy Windows-1252 / extended ASCII bytes lossily in comments so parsing continues cleanly.".into(),
                    affected_file_indices: Vec::new(),
                });
            }
        }

        // Mixed PTH/NPTH drill file auto-split notice
        if let LayerRole::Drill {
            mixed_plating: true,
            ..
        } = f.role
        {
            notes.push(ImportAdvisorNote {
                level: AdvisorLevel::Info,
                title: "Mixed PTH/NPTH drill file will auto-split".into(),
                file: Some(f.relative_path.clone()),
                detail: "Contains both plated and non-plated holes; will split into separate (PTH) and (NPTH) layers on import.".into(),
                affected_file_indices: Vec::new(),
            });
        }

        // Allegro solder mask polarity inversion
        if f.detection_source == DetectionSource::AllegroG04
            && matches!(f.role, LayerRole::SolderMask { .. })
        {
            allegro_mask_inversions += 1;
        }

        // Filename-only classification & partial .gbrjob accounting
        let is_geom = matches!(
            f.kind,
            DetectedFileKind::Gerber
                | DetectedFileKind::NcDrill
                | DetectedFileKind::NcRout
                | DetectedFileKind::PickAndPlace
        );
        if is_geom {
            if f.detection_source == DetectionSource::Filename {
                filename_classified += 1;
            }
            if has_gbrjob {
                if f.detection_source == DetectionSource::GbrJob {
                    gbrjob_matched += 1;
                } else {
                    gbrjob_unlisted += 1;
                }
            }
        }
    }

    if pending_autofit_drills.len() == 1 {
        let (path, detail) = &pending_autofit_drills[0];
        notes.push(ImportAdvisorNote {
            level: AdvisorLevel::Attention,
            title: "Missing drill/rout format header (Auto-fit)".into(),
            file: Some(path.clone()),
            detail: detail.clone().unwrap_or_else(|| {
                "No complete coordinate format header found; will auto-match scale against Gerber board size on import.".into()
            }),
            affected_file_indices: Vec::new(),
        });
    } else if pending_autofit_drills.len() > 1 {
        let names: Vec<&str> = pending_autofit_drills
            .iter()
            .map(|(p, _)| p.as_str())
            .collect();
        notes.push(ImportAdvisorNote {
            level: AdvisorLevel::Attention,
            title: format!(
                "Missing drill/rout format header (Auto-fit, {} files)",
                pending_autofit_drills.len()
            ),
            file: None,
            detail: format!(
                "{} lack complete digit/zero-suppression headers; GerberKit will auto-match their coordinate scale against the Gerber board size on import.",
                names.join(", ")
            ),
            affected_file_indices: Vec::new(),
        });
    }
    if !default_drills.is_empty() {
        notes.push(ImportAdvisorNote {
            level: AdvisorLevel::Attention,
            title: format!(
                "Missing drill/rout format header (using default, {} file{})",
                default_drills.len(),
                if default_drills.len() == 1 { "" } else { "s" }
            ),
            file: (default_drills.len() == 1).then(|| default_drills[0].clone()),
            detail: "No format header, nc_param.txt, or Gerber reference available; using parser default format.".into(),
            affected_file_indices: Vec::new(),
        });
    }
    if art_param_gerbers > 0 {
        notes.push(ImportAdvisorNote {
            level: AdvisorLevel::Info,
            title: format!("Gerber format supplied by art_param.txt ({art_param_gerbers} files)"),
            file: None,
            detail: "Gerber files omitted %MO/%FS coordinate headers; filled in units, digits, and zero suppression from Allegro art_param.txt.".into(),
            affected_file_indices: Vec::new(),
        });
    }
    if default_gerbers > 0 {
        notes.push(ImportAdvisorNote {
            level: AdvisorLevel::Attention,
            title: format!("Gerber files missing %MO/%FS header ({default_gerbers} files)"),
            file: None,
            detail: "No %MO/%FS header or art_param.txt found; fell back to built-in MM 3:6 LZ default. Verify scale or override in Gerber Format.".into(),
            affected_file_indices: Vec::new(),
        });
    }
    if allegro_mask_inversions > 0 {
        notes.push(ImportAdvisorNote {
            level: AdvisorLevel::Info,
            title: format!(
                "Inverted Allegro solder mask polarity ({allegro_mask_inversions} layers)"
            ),
            file: None,
            detail: "Allegro SOLDERMASK films with Mode: Positive plot mask openings (absence of resist); mapped to semantic Negative polarity for accurate Realistic 2D and mask-film display.".into(),
            affected_file_indices: Vec::new(),
        });
    }
    if has_gbrjob && gbrjob_matched > 0 && gbrjob_unlisted > 0 {
        notes.push(ImportAdvisorNote {
            level: AdvisorLevel::Info,
            title: format!("Partial .gbrjob FilesAttributes ({gbrjob_unlisted} unlisted files)"),
            file: None,
            detail: format!(
                ".gbrjob listed {gbrjob_matched} geometry files; kept {gbrjob_unlisted} additional files and classified them via file headers or filename heuristics."
            ),
            affected_file_indices: Vec::new(),
        });
    }
    if filename_classified > 0 {
        notes.push(ImportAdvisorNote {
            level: AdvisorLevel::Attention,
            title: format!("Filename-only layer classification ({filename_classified} files)"),
            file: None,
            detail: "These files lacked .gbrjob, Gerber X2 %TF.FileFunction, and Allegro G04 headers, so layer roles were guessed from filenames/extensions. Double-check the Layer Role column.".into(),
            affected_file_indices: Vec::new(),
        });
    }
    let outline_files: Vec<&str> = files
        .iter()
        .filter(|f| f.include && matches!(f.role, LayerRole::Outline { .. }))
        .map(|f| f.relative_path.as_str())
        .collect();
    if outline_files.len() > 1 {
        notes.push(ImportAdvisorNote {
            level: AdvisorLevel::Attention,
            title: format!(
                "Multiple board outline files detected ({} files)",
                outline_files.len()
            ),
            file: None,
            detail: format!(
                "Found {} files classified as Board Outline ({}). Select the primary outline or reclassify secondary files as Cutout.",
                outline_files.len(),
                outline_files.join(", ")
            ),
            affected_file_indices: Vec::new(),
        });
    }
}

fn units_label(u: Units) -> &'static str {
    match u {
        Units::Millimeters => "MM (Metric)",
        Units::Inches => "IN (Imperial)",
    }
}

fn zs_label(zs: ZeroSuppression) -> &'static str {
    match zs {
        ZeroSuppression::None => "None",
        ZeroSuppression::Leading => "Leading (LZ)",
        ZeroSuppression::Trailing => "Trailing (TZ)",
    }
}

fn summarize_gbrjob(relative_path: &str, data: &GbrJobData) -> CompanionFileSummary {
    let mut settings = Vec::new();
    if let Some(sw) = &data.specs.generation_software
        && !sw.is_empty()
    {
        settings.push(("Generator".into(), sw.clone()));
    }
    if let Some(pid) = &data.specs.project_id
        && !pid.is_empty()
    {
        let rev = data
            .specs
            .project_revision
            .as_deref()
            .filter(|r| !r.is_empty())
            .map(|r| format!(" (rev {r})"))
            .unwrap_or_default();
        settings.push(("Project".into(), format!("{pid}{rev}")));
    }
    if let Some(cu) = data.specs.copper_layer_count {
        settings.push(("Copper Layers".into(), format!("{cu}")));
    }
    if let Some(thk) = data.specs.total_thickness_nm {
        settings.push((
            "Board Thickness".into(),
            format!("{:.3} mm", pcb_ir::coords::nm_to_mm(thk)),
        ));
    }
    settings.push((
        "FilesAttributes".into(),
        format!("{} entries", data.files.len()),
    ));
    CompanionFileSummary {
        relative_path: relative_path.to_owned(),
        kind_label: "Gerber Job (.gbrjob)".into(),
        settings,
    }
}

fn summarize_art_param(relative_path: &str, p: &AllegroArtParam) -> CompanionFileSummary {
    let mut settings = Vec::new();
    if let Some(u) = p.units {
        settings.push(("Output Units".into(), units_label(u).into()));
    }
    if let (Some(i), Some(d)) = (p.integer_digits, p.decimal_digits) {
        settings.push(("Format".into(), format!("{i}:{d}")));
    }
    if let Some(zs) = p.zero_suppression {
        settings.push(("Zero Suppression".into(), zs_label(zs).into()));
    }
    CompanionFileSummary {
        relative_path: relative_path.to_owned(),
        kind_label: "Allegro Artwork Params".into(),
        settings,
    }
}

fn summarize_nc_param(relative_path: &str, p: &AllegroNcParam) -> CompanionFileSummary {
    let mut settings = Vec::new();
    if let Some(u) = p.units {
        settings.push(("Output Units".into(), units_label(u).into()));
    }
    if let (Some(i), Some(d)) = (p.integer_digits, p.decimal_digits) {
        settings.push(("Format".into(), format!("{i}:{d}")));
    }
    if let Some(zs) = p.zero_suppression {
        settings.push(("Zero Suppression".into(), zs_label(zs).into()));
    }
    settings.push((
        "Coordinates".into(),
        if p.incremental {
            "Incremental".into()
        } else {
            "Absolute".into()
        },
    ));
    if p.x_offset_nm != 0 || p.y_offset_nm != 0 {
        settings.push((
            "Offset".into(),
            format!(
                "X={:.4} mm, Y={:.4} mm",
                pcb_ir::coords::nm_to_mm(p.x_offset_nm),
                pcb_ir::coords::nm_to_mm(p.y_offset_nm)
            ),
        ));
    }
    CompanionFileSummary {
        relative_path: relative_path.to_owned(),
        kind_label: "Allegro NC Params".into(),
        settings,
    }
}

fn summarize_ipc356(relative_path: &str, h: &Ipc356HeaderSummary) -> CompanionFileSummary {
    let mut settings = Vec::new();
    if let Some(w) = &h.writer
        && !w.is_empty()
    {
        settings.push(("Writer".into(), w.clone()));
    }
    if let Some(rev) = h.declared_revision.or(h.inferred_revision) {
        let rev_str = match rev {
            pcb_ir::NetlistSourceKind::IpcD356 => "IPC-D-356",
            pcb_ir::NetlistSourceKind::IpcD356A => "IPC-D-356A",
            pcb_ir::NetlistSourceKind::IpcD356B => "IPC-D-356B",
            _ => "IPC-356",
        };
        settings.push(("Revision".into(), rev_str.into()));
    }
    if let Some(u) = h.units {
        settings.push(("Units".into(), units_label(u).into()));
    }
    if let Some(cu) = h.copper_layer_count {
        settings.push(("Copper Layers".into(), format!("{cu}")));
    }
    CompanionFileSummary {
        relative_path: relative_path.to_owned(),
        kind_label: "IPC-D-356 Netlist".into(),
        settings,
    }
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
    use crate::FormatSource;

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

    #[test]
    fn captures_allegro_package_and_file_format_provenance() {
        let raw = vec![
            RawSourceFile {
                relative_path: "art_param.txt".into(),
                bytes: b"OUTPUT-UNITS MM\nFORMAT 3.5\nSUPPRESS-LEAD-ZEROES YES\nSUPPRESS-TRAIL-ZEROES NO\n".to_vec(),
            },
            RawSourceFile {
                relative_path: "nc_param.txt".into(),
                bytes: b"INTEGER-PLACES 3\nDECIMAL-PLACES 5\nOUTPUT-UNITS METRIC\nSUPPRESS-LEAD-ZEROES NO\nSUPPRESS-TRAIL-ZEROES NO\n".to_vec(),
            },
            RawSourceFile {
                relative_path: "nc_tools_auto.txt".into(),
                bytes: b"0.300 P T01 0.05 0.05\n3.200 N T02 0.10 0.10\n".to_vec(),
            },
            RawSourceFile {
                relative_path: "TOP.art".into(),
                bytes: b"G04 ================== begin FILE IDENTIFICATION RECORD =================*\nG04 Layout Name: mainboard.brd*\nG04 Film Name: TOP*\nG04 Mode: Positive*\nG04 Layer: ETCH/TOP*\nG04 ================== end FILE IDENTIFICATION RECORD ===================*\n%ADD10C,0.2*%\nD10*\nX0Y0D03*\nM02*\n".to_vec(),
            },
            RawSourceFile {
                relative_path: "mainboard-1-4.drl".into(),
                bytes: b"M48\nT01C0.3\n%\nT01\nX00100000Y00200000\nM30\n".to_vec(),
            },
        ];

        let plan = stage_raw_files("allegro_pkg".into(), raw).expect("stage allegro package");
        assert_eq!(
            plan.provenance.detected_eda.as_deref(),
            Some("Cadence Allegro")
        );
        assert!(
            plan.provenance
                .eda_evidence
                .as_deref()
                .is_some_and(|e| e.contains("mainboard.brd") && e.contains("nc_param.txt"))
        );
        assert_eq!(plan.provenance.companion_files.len(), 3);

        let top = plan
            .files
            .iter()
            .find(|f| f.relative_path == "TOP.art")
            .unwrap();
        assert_eq!(
            top.effective_format_source(),
            Some(FormatSource::AllegroArtParam)
        );
        assert!(
            top.effective_format_detail()
                .as_deref()
                .is_some_and(|d| d.contains("art_param.txt"))
        );
        assert!(
            top.role_detail
                .as_deref()
                .is_some_and(|d| d.contains("ETCH/TOP"))
        );

        let drl = plan
            .files
            .iter()
            .find(|f| f.relative_path == "mainboard-1-4.drl")
            .unwrap();
        assert_eq!(
            drl.effective_format_source(),
            Some(FormatSource::AllegroNcParam)
        );
        assert!(
            drl.effective_format_detail()
                .as_deref()
                .is_some_and(|d| d.contains("nc_param.txt"))
        );

        let report = plan.format_debug_report();
        assert!(report.contains("Cadence Allegro"));
        assert!(report.contains("nc_param.txt"));
        assert!(report.contains("TOP.art"));
    }

    #[test]
    fn detects_pads_layout_eda_and_drill_sizes_report_with_tz_drill() {
        let raw = vec![
            RawSourceFile {
                relative_path: "top.pho".into(),
                // Centered on a 40x32 in plot sheet (X=18.275..21.725, Y=14.50..17.66 in) like ADI 964A
                bytes: b"*\nG04 PADS Layout (Build Number 2004.264.1) generated Gerber (RS-274-X) file*\n%MOIN*%\n%FSLAX35Y35*%\n%ADD10C,0.010*%\nD10*\nX1827500Y1450000D03*\nX2172500Y1766437D03*\nM02*\n".to_vec(),
            },
            RawSourceFile {
                relative_path: "drl01.rep".into(),
                bytes: b"Drill Sizes Report\n==================\nTool   Size   Pltd   Feed   Speed   Qty\n====   ====   ====   ====   =====   ===\n   1     10    x       95    300     2\n   2     70    -       81    550     1\n".to_vec(),
            },
            RawSourceFile {
                relative_path: "drl01.drl".into(),
                // Board-origin 3:5 IN TZ drills (X=0.197..3.25 in, Y=1.319..2.80 in) with no format header
                bytes: b"%\nT1F095S3\nX00019685Y00131889\nX001435Y001395\nT2F081S5\nX00325Y0028\nM30\n".to_vec(),
            },
        ];

        let plan = stage_raw_files("pads_pkg".into(), raw).expect("stage pads package");
        assert_eq!(plan.provenance.detected_eda.as_deref(), Some("PADS Layout"));
        assert!(
            plan.provenance.companion_files.iter().any(
                |c| c.relative_path == "drl01.rep" && c.kind_label == "PADS Drill Sizes Report"
            )
        );
        assert_eq!(plan.companion.drill_tools.len(), 2);
        assert!(
            plan.advisor_notes
                .iter()
                .any(|n| n.title.contains("PADS .rep report"))
        );
        assert!(
            plan.advisor_notes
                .iter()
                .any(|n| n.title.contains("Auto-fit"))
        );

        let staged_drl = plan
            .files
            .iter()
            .find(|f| f.relative_path == "drl01.drl")
            .unwrap();
        assert_eq!(
            staged_drl.detected_format,
            Some(crate::CoordinateFormat {
                units: Units::Inches,
                integer_digits: 3,
                decimal_digits: 5,
                zero_suppression: ZeroSuppression::Trailing,
            })
        );

        let board = crate::import_plan(&plan).expect("import pads package");
        let drill_layers: Vec<_> = board
            .layers
            .iter()
            .filter(|l| matches!(l.role, LayerRole::Drill { .. }))
            .collect();
        let drill_hits: usize = drill_layers.iter().map(|l| l.primitives.len()).sum();
        assert_eq!(drill_hits, 3);
        for dl in drill_layers {
            assert_eq!(
                dl.source_format.map(|(f, _)| f),
                Some(crate::CoordinateFormat {
                    units: Units::Inches,
                    integer_digits: 3,
                    decimal_digits: 5,
                    zero_suppression: ZeroSuppression::Trailing,
                })
            );
        }
    }
}
