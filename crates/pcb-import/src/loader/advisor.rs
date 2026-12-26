use pcb_ir::LayerRole;

use crate::allegro::{AllegroArtParam, AllegroCompanionData, AllegroNcParam};
use crate::gbrjob::GbrJobData;
use crate::ipc356::Ipc356HeaderSummary;
use crate::{
    AdvisorLevel, CompanionFileSummary, DetectedFileKind, DetectionSource, FormatSource,
    ImportAdvisorNote, PackageProvenance, StagedFile, Units, ZeroSuppression,
};

/// Inspect staged files and companion metadata to record all quirks, fallbacks, and workarounds
/// applied during staging for the Import Advisor panel.
pub(super) fn collect_staging_advisor_notes(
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

        // Mixed Top/Bottom Pick-and-Place auto-split notice
        if f.kind == DetectedFileKind::PickAndPlace
            && f.role_detail
                .as_deref()
                .is_some_and(|d| d.contains("will split"))
        {
            notes.push(ImportAdvisorNote {
                level: AdvisorLevel::Info,
                title: "Mixed Top/Bottom Pick-and-Place file will auto-split".into(),
                file: Some(f.relative_path.clone()),
                detail: "Contains both Top and Bottom component rows; will split into separate (top) and (bottom) Component layers on import.".into(),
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

pub(super) fn units_label(u: Units) -> &'static str {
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

pub(super) fn summarize_gbrjob(relative_path: &str, data: &GbrJobData) -> CompanionFileSummary {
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

pub(super) fn summarize_art_param(
    relative_path: &str,
    p: &AllegroArtParam,
) -> CompanionFileSummary {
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

pub(super) fn summarize_nc_param(relative_path: &str, p: &AllegroNcParam) -> CompanionFileSummary {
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

pub(super) fn summarize_ipc356(
    relative_path: &str,
    h: &Ipc356HeaderSummary,
) -> CompanionFileSummary {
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
