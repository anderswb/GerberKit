use std::collections::HashSet;
use std::path::{Path, PathBuf};

use pcb_diff::{StagedLinkCandidate, suggest_staged_links};
use pcb_import::{
    AdvisorLevel, CoordinateFormat, DetectedFileKind, DetectionSource, FormatSource, ImportMode,
    ImportPlan, Units,
};
use pcb_ir::{Board, LayerRole};

/// Unified Advisor & review-gate counts so the side-pane tab badge, Advisor heading,
/// and footer commit button never show contradictory numbers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct ReviewCounts {
    /// Advisor notes with [`AdvisorLevel::Attention`].
    pub(super) attention_notes: usize,
    /// Total advisor notes (Attention + Info).
    pub(super) total_notes: usize,
    /// Actionable items requiring review before import (`0` in Edit Loaded Board mode).
    pub(super) review_items: usize,
}

pub(super) fn compute_review_counts(
    plan: &ImportPlan,
    confirmed_autofit: &HashSet<String>,
    is_edit_mode: bool,
) -> ReviewCounts {
    let total_notes = plan.advisor_notes.len();
    let attention_notes = plan
        .advisor_notes
        .iter()
        .filter(|n| n.level == AdvisorLevel::Attention)
        .count();
    let unconfirmed_autofit = plan
        .files
        .iter()
        .filter(|f| {
            f.include
                && matches!(
                    f.effective_format_source(),
                    Some(FormatSource::AutoBBox | FormatSource::PendingAutoBBox)
                )
                && !confirmed_autofit.contains(&f.relative_path)
        })
        .count();
    let review_items = if is_edit_mode {
        0
    } else {
        unconfirmed_autofit.max(attention_notes)
    };
    ReviewCounts {
        attention_notes,
        total_notes,
        review_items,
    }
}

/// Compact coordinate format label for dense table cells (e.g. `"MM 5:5"`, `"IN 2:4"`).
/// Full zero-suppression explanation is shown in the cell tooltip and Format/Layer Info side panes.
pub(super) fn compact_format_label(fmt: CoordinateFormat) -> String {
    let u = match fmt.units {
        Units::Millimeters => "MM",
        Units::Inches => "IN",
    };
    format!("{u} {}:{}", fmt.integer_digits, fmt.decimal_digits)
}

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

    let has_folder_or_archive = plan.odb_job.is_some()
        || sources.iter().any(|p| {
            let lower = p
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            p.is_dir()
                || lower.ends_with(".zip")
                || lower.ends_with(".tgz")
                || lower.ends_with(".tar.gz")
                || lower.ends_with(".tar")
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
                        | DetectedFileKind::OdbLayer
                        | DetectedFileKind::OdbDrill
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
        DetectedFileKind::OdbLayer => "ODB++ Layer",
        DetectedFileKind::OdbDrill => "ODB++ Drill",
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
        DetectionSource::OdbMatrix => "ODB++ Matrix",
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
                    | DetectedFileKind::OdbLayer
                    | DetectedFileKind::OdbDrill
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
