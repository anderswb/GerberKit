use std::path::{Path, PathBuf};

use pcb_diff::{StagedLinkCandidate, suggest_staged_links};
use pcb_import::{DetectedFileKind, DetectionSource, ImportMode, ImportPlan};
use pcb_ir::{Board, LayerRole};

/// Choose a sensible default [`ImportMode`] when a board is already loaded:
/// - Full board packages (folder, `.zip`, `.gbrjob`, ≥ 2 copper layers, or ≥ 4 geometry files)
///   default to [`ImportMode::Replace`].
/// - Small supplemental drops (1–3 loose files, single drill, or IPC-D-356 netlist) default to
///   [`ImportMode::OverwriteMatching`] if any filename matches an existing layer, otherwise
///   [`ImportMode::Append`].
pub(super) fn choose_smart_mode(
    sources: &[PathBuf],
    plan: &ImportPlan,
    existing_board: Option<&Board>,
) -> ImportMode {
    let Some(board) = existing_board else {
        return ImportMode::Replace;
    };

    let has_folder_or_archive = sources.iter().any(|p| {
        p.is_dir()
            || p.extension()
                .and_then(|e| e.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
    });
    let has_gbrjob = plan
        .files
        .iter()
        .any(|f| f.kind == DetectedFileKind::GerberJob);
    let copper_count = plan
        .files
        .iter()
        .filter(|f| f.include && matches!(f.role, LayerRole::Copper { .. }))
        .count();
    let geom_count = plan
        .files
        .iter()
        .filter(|f| {
            f.include
                && matches!(
                    f.kind,
                    DetectedFileKind::Gerber
                        | DetectedFileKind::NcDrill
                        | DetectedFileKind::NcRout
                        | DetectedFileKind::PickAndPlace
                )
        })
        .count();

    if has_folder_or_archive || has_gbrjob || copper_count >= 2 || geom_count >= 4 {
        return ImportMode::Replace;
    }

    let any_match = plan.files.iter().filter(|f| f.include).any(|sf| {
        let base = sf
            .relative_path
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(&sf.relative_path);
        board.layers.iter().any(|l| {
            let lb = l
                .source_filename
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or(&l.source_filename);
            lb.eq_ignore_ascii_case(base)
        })
    });
    if any_match {
        ImportMode::OverwriteMatching
    } else {
        ImportMode::Append
    }
}

/// High-contrast secondary text color (replaces dim `ui.weak` for better legibility in both themes).
pub(super) fn secondary_text_color(ui: &egui::Ui) -> egui::Color32 {
    if ui.visuals().dark_mode {
        egui::Color32::from_rgb(195, 200, 210)
    } else {
        egui::Color32::from_rgb(65, 70, 80)
    }
}

pub(crate) fn secondary_label(ui: &mut egui::Ui, text: impl Into<String>) -> egui::Response {
    ui.label(egui::RichText::new(text.into()).color(secondary_text_color(ui)))
}

pub(super) fn source_chip_label(path: &Path) -> String {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .map(str::to_string)
        .unwrap_or_else(|| path.display().to_string());
    if path.is_dir() {
        format!("{name}/")
    } else {
        name
    }
}

pub(crate) fn file_kind_label(kind: DetectedFileKind) -> &'static str {
    match kind {
        DetectedFileKind::Gerber => "Gerber",
        DetectedFileKind::NcDrill => "NC Drill",
        DetectedFileKind::NcRout => "NC Rout",
        DetectedFileKind::PickAndPlace => "Pick & Place",
        DetectedFileKind::GerberJob => "Job (.gbrjob)",
        DetectedFileKind::NetlistIpc356 => "Netlist (IPC-D-356)",
        DetectedFileKind::CompanionParam => "Param",
        DetectedFileKind::Unknown => "Unknown",
    }
}

pub(crate) fn source_badge(src: DetectionSource) -> &'static str {
    match src {
        DetectionSource::GbrJob => ".gbrjob",
        DetectionSource::GerberX2 => "X2",
        DetectionSource::XncAttribute => "XNC",
        DetectionSource::AllegroG04 => "Allegro G04",
        DetectionSource::AllegroNcParam => "nc_param",
        DetectionSource::Ipc356Header => "IPC-D-356",
        DetectionSource::AutoBBox => "Auto-bbox",
        DetectionSource::Filename => "Filename",
        DetectionSource::UserOverride => "Override",
    }
}

pub(super) fn auto_link_staged_files(plan: &mut ImportPlan, old_board: &Board) {
    let geom_indices: Vec<usize> = plan
        .files
        .iter()
        .enumerate()
        .filter(|(_, f)| {
            matches!(
                f.kind,
                DetectedFileKind::Gerber
                    | DetectedFileKind::NcDrill
                    | DetectedFileKind::NcRout
                    | DetectedFileKind::PickAndPlace
            )
        })
        .map(|(i, _)| i)
        .collect();

    for f in &mut plan.files {
        f.compare_old_layer = None;
    }

    let candidates: Vec<StagedLinkCandidate<'_>> = geom_indices
        .iter()
        .map(|&i| StagedLinkCandidate {
            filename: &plan.files[i].relative_path,
            role: plan.files[i].role,
        })
        .collect();

    let links = suggest_staged_links(&candidates, old_board);
    for (idx, old_idx) in geom_indices.into_iter().zip(links) {
        plan.files[idx].compare_old_layer = old_idx;
    }
}
