//! Staged import planning, parallel `rayon` execution (`import_plan`), and board merging (`merge_board`).

use std::path::PathBuf;
use std::sync::Arc;

use pcb_ir::{
    AperFunction, ApertureShape, BBoxNm, Board, BoardProfile, BoardSpecs, ComponentMeta, Contour,
    ContourSegment, CopperSide, FeatureMeta, FilePolarity, FormatDialect, Layer, LayerId,
    LayerRole, LogicalNetlist, MetaId, MetaTable, NetRef, NetlistExtras, NetlistPadShape,
    ParseWarning, PinRef, SymbolId, SymbolInterner, WarningCategory, WarningSeverity,
};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use smallvec::SmallVec;
use thiserror::Error;
use tracing::debug;

use crate::allegro::AllegroCompanionData;
use crate::{
    Ipc356HeaderSummary, Ipc356ParseOptions, classify, excellon, gerber, ipc356, loader, pnp,
    profile,
};

#[derive(Debug, Error)]
pub enum ImportError {
    #[error("I/O error reading {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("invalid zip archive {path}: {source}")]
    Zip {
        path: PathBuf,
        #[source]
        source: zip::result::ZipError,
    },
    #[error("no importable files found")]
    EmptyInput,
    #[error("ODB++ error: {0}")]
    Odb(#[from] crate::odb::OdbError),
}

pub use pcb_ir::{CoordUnits as Units, CoordinateFormat, FormatOrigin, ZeroSuppression};

/// Backward-compatible alias for [`CoordinateFormat`] used by Excellon/XNC parsers.
pub type ExcellonFormat = CoordinateFormat;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DetectedFileKind {
    Gerber,
    NcDrill,
    NcRout,
    PickAndPlace,
    GerberJob,
    NetlistIpc356,
    CompanionParam,
    OdbLayer,
    OdbDrill,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DetectionSource {
    GbrJob,
    GerberX2,
    XncAttribute,
    AllegroG04,
    AllegroNcParam,
    Ipc356Header,
    OdbMatrix,
    AutoBBox,
    Filename,
    UserOverride,
}

/// Where a staged file's coordinate format came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FormatSource {
    /// Explicit directives in the file header (`%MO`/`%FS`, `METRIC,TZ`, `;FILE_FORMAT=`, decimal coords).
    FileHeader,
    /// Cadence Allegro `art_param.txt` companion file.
    AllegroArtParam,
    /// Cadence Allegro `nc_param.txt` companion file.
    AllegroNcParam,
    /// Resolved automatically by scoring coordinates against Gerber board extents.
    AutoBBox,
    /// Will be auto-scored against Gerber board extents on import (no explicit header or `nc_param.txt`).
    PendingAutoBBox,
    /// Built-in parser default fallback (no header or companion format found).
    DefaultFallback,
    /// Overridden manually by the user in the Import / Stackup Editor dialog.
    UserOverride,
}

impl FormatSource {
    /// Short badge label for compact table cells.
    pub const fn short_badge(self) -> &'static str {
        match self {
            Self::FileHeader => "Header",
            Self::AllegroArtParam => "art_param",
            Self::AllegroNcParam => "nc_param",
            Self::AutoBBox => "Auto-fit",
            Self::PendingAutoBBox => "Auto-fit*",
            Self::DefaultFallback => "Default",
            Self::UserOverride => "Override",
        }
    }

    /// Descriptive label for tooltips and Detection Info panel.
    pub const fn label(self) -> &'static str {
        match self {
            Self::FileHeader => "File header",
            Self::AllegroArtParam => "Allegro art_param.txt",
            Self::AllegroNcParam => "Allegro nc_param.txt",
            Self::AutoBBox => "Auto-fit (inferred from Gerber board size)",
            Self::PendingAutoBBox => "Auto-fit (will infer from Gerber board size on import)",
            Self::DefaultFallback => "Parser default fallback",
            Self::UserOverride => "User override",
        }
    }
}

/// Attention level for an [`ImportAdvisorNote`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AdvisorLevel {
    /// Automatic workaround succeeded cleanly (informational).
    Info,
    /// Heuristic or fallback used — user should verify the result.
    Attention,
}

/// A quirk, workaround, or heuristic fallback performed by the importer on this package.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportAdvisorNote {
    pub level: AdvisorLevel,
    /// Short title of the quirk/workaround.
    pub title: String,
    /// Affected file path (or `None` for package-level notes).
    pub file: Option<String>,
    /// Plain-English explanation of what was unusual in the source and what the importer did.
    pub detail: String,
    /// Indices into [`ImportPlan::files`] affected by this note (for clickable row-linking in the UI).
    #[serde(default)]
    pub affected_file_indices: Vec<usize>,
}

/// Summary of a companion/metadata file read during staging (for Detection Info & debugging).
#[derive(Debug, Clone, Default)]
pub struct CompanionFileSummary {
    /// Relative path of the companion/metadata file (e.g. `nc_param.txt`, `board.gbrjob`).
    pub relative_path: String,
    /// Human-readable kind (e.g. `Allegro NC Params`, `Gerber Job (.gbrjob)`).
    pub kind_label: String,
    /// Concise key/value settings extracted from this file.
    pub settings: Vec<(String, String)>,
}

/// Package-level provenance captured during staging for UI display & debugging.
#[derive(Debug, Clone, Default)]
pub struct PackageProvenance {
    /// Detected EDA tool / generator name (e.g. `Cadence Allegro`, `KiCad 8.0.2`).
    pub detected_eda: Option<String>,
    /// Evidence explaining how `detected_eda` was identified.
    pub eda_evidence: Option<String>,
    /// All companion / metadata files parsed during staging and the settings extracted from each.
    pub companion_files: Vec<CompanionFileSummary>,
}

/// Raw source discovered from disk or extracted in-memory from a `.zip` archive.
#[derive(Debug, Clone)]
pub struct RawSourceFile {
    /// Relative display path (preserving nested folders like `drill/...`).
    pub relative_path: String,
    pub bytes: Vec<u8>,
}

/// Staged file presented in the `File -> Import...` Review Dialog prior to committing.
#[derive(Debug, Clone)]
pub struct StagedFile {
    pub include: bool,
    pub relative_path: String,
    pub kind: DetectedFileKind,
    pub role: LayerRole,
    pub polarity: FilePolarity,
    /// Coordinate format detected from the file header or companion parameter files.
    pub detected_format: Option<CoordinateFormat>,
    /// Where `detected_format` came from (preserved even if the user applies a temporary override).
    pub detected_format_source: Option<FormatSource>,
    /// Human-readable detail explaining how `detected_format` was determined.
    pub detected_format_detail: Option<String>,
    /// Optional user override (`None` = Auto; `Some(fmt)` = supersede file header / detection).
    pub format_override: Option<CoordinateFormat>,
    pub ipc356_header: Option<Ipc356HeaderSummary>,
    pub ipc356_units_override: Option<Units>,
    pub detection_source: DetectionSource,
    /// Human-readable detail explaining how `role` and `polarity` were classified.
    pub role_detail: Option<String>,
    /// Optional index into an existing Old board's `layers` when `ImportMode::Diff` is selected.
    pub compare_old_layer: Option<usize>,
    pub bytes: Vec<u8>,
}

impl StagedFile {
    /// Returns the active coordinate format (`format_override` if set, else `detected_format`).
    #[inline]
    pub fn effective_format(&self) -> Option<CoordinateFormat> {
        self.format_override.or(self.detected_format)
    }

    /// Returns the active coordinate format origin (`UserOverride` if overridden, else `detected_format_source`).
    #[inline]
    pub fn effective_format_source(&self) -> Option<FormatSource> {
        if self.format_override.is_some() {
            Some(FormatSource::UserOverride)
        } else {
            self.detected_format_source
        }
    }

    /// Returns the coordinate format dialect for this staged file.
    pub fn format_dialect(&self) -> FormatDialect {
        match self.kind {
            DetectedFileKind::NcDrill | DetectedFileKind::NcRout => FormatDialect::Excellon,
            _ => FormatDialect::Gerber,
        }
    }

    /// Returns a human-readable explanation of the active coordinate format origin.
    pub fn effective_format_detail(&self) -> Option<String> {
        let dialect = self.format_dialect();
        if let Some(ovr) = self.format_override {
            let det = match (self.detected_format, self.detected_format_detail.as_deref()) {
                (Some(f), Some(detail)) => {
                    format!("; detected {} ({detail})", f.unambiguous_label(dialect))
                }
                (Some(f), None) => format!("; detected {}", f.unambiguous_label(dialect)),
                _ => String::new(),
            };
            Some(format!(
                "User override: {}{det}",
                ovr.unambiguous_label(dialect)
            ))
        } else {
            self.detected_format_detail.clone()
        }
    }
}

/// Complete staged import plan editable by the user before parsing into [`Board`].
#[derive(Debug, Clone, Default)]
pub struct ImportPlan {
    pub board_name: String,
    pub specs: Option<BoardSpecs>,
    pub companion: AllegroCompanionData,
    pub provenance: PackageProvenance,
    pub advisor_notes: Vec<ImportAdvisorNote>,
    pub files: Vec<StagedFile>,
    pub warnings: Vec<ParseWarning>,
    /// Opened ODB++ product model when the staged package is an ODB++ job.
    pub odb_job: Option<Arc<crate::odb::OdbJob>>,
    /// Selected ODB++ step name (defaults to primary board step in `odb_job.matrix.steps`).
    pub odb_step: Option<String>,
}

impl ImportPlan {
    /// Render a plain-text detection & format provenance summary suitable for debugging or bug reports.
    pub fn format_debug_report(&self) -> String {
        use std::fmt::Write as _;
        let mut out = String::new();
        let _ = writeln!(out, "=== GerberKit Import Detection Report ===");
        let _ = writeln!(out, "Board: {}", self.board_name);
        if let Some(eda) = &self.provenance.detected_eda {
            match &self.provenance.eda_evidence {
                Some(ev) => {
                    let _ = writeln!(out, "Detected EDA: {eda} ({ev})");
                }
                None => {
                    let _ = writeln!(out, "Detected EDA: {eda}");
                }
            }
        } else {
            let _ = writeln!(out, "Detected EDA: Unknown");
        }
        if let Some(specs) = &self.specs
            && let Some(cu) = specs.copper_layer_count
        {
            let _ = writeln!(out, "Stackup: {cu} copper layers");
        }

        if !self.provenance.companion_files.is_empty() {
            let _ = writeln!(out, "\n--- Companion & Metadata Files ---");
            for cf in &self.provenance.companion_files {
                let _ = writeln!(out, "• {} [{}]", cf.relative_path, cf.kind_label);
                for (k, v) in &cf.settings {
                    let _ = writeln!(out, "    {k}: {v}");
                }
            }
        }

        if !self.advisor_notes.is_empty() {
            let _ = writeln!(
                out,
                "\n--- Import Advisor ({}) ---",
                self.advisor_notes.len()
            );
            for note in &self.advisor_notes {
                let tag = match note.level {
                    AdvisorLevel::Info => "INFO",
                    AdvisorLevel::Attention => "CHECK",
                };
                match &note.file {
                    Some(f) => {
                        let _ = writeln!(out, "[{tag}] {} ({f}): {}", note.title, note.detail);
                    }
                    None => {
                        let _ = writeln!(out, "[{tag}] {}: {}", note.title, note.detail);
                    }
                }
            }
        }

        let _ = writeln!(out, "\n--- Staged Files ({}) ---", self.files.len());
        for f in &self.files {
            let inc = if f.include { "ON " } else { "OFF" };
            let fmt = f
                .effective_format()
                .map(|c| c.unambiguous_label(f.format_dialect()))
                .unwrap_or_else(|| "—".into());
            let fmt_src = f
                .effective_format_source()
                .map(|s| s.short_badge())
                .unwrap_or("—");
            let _ = writeln!(
                out,
                "[{inc}] {} | {:?} | {:?} | {:?} | Format: {fmt} ({fmt_src}) | RoleSrc: {:?}",
                f.relative_path, f.kind, f.role, f.polarity, f.detection_source
            );
            if let Some(detail) = f.effective_format_detail() {
                let _ = writeln!(out, "      Format detail: {detail}");
            }
            if let Some(rdetail) = &f.role_detail {
                let _ = writeln!(out, "      Role detail:   {rdetail}");
            }
        }
        out
    }
}

/// Stage one or more input paths (`.zip`, directory, or individual files) for review.
pub fn stage_paths(paths: &[PathBuf]) -> Result<ImportPlan, ImportError> {
    loader::stage_paths(paths)
}

/// Recompute [`ImportAdvisorNote::affected_file_indices`] against the current `plan.files` order.
pub fn refresh_advisor_file_indices(plan: &mut ImportPlan) {
    for note in &mut plan.advisor_notes {
        note.affected_file_indices.clear();
        if let Some(ref path) = note.file {
            if let Some(idx) = plan.files.iter().position(|f| &f.relative_path == path) {
                note.affected_file_indices.push(idx);
            }
            continue;
        }
        let title_low = note.title.to_ascii_lowercase();
        for (idx, f) in plan.files.iter().enumerate() {
            let matched = if title_low.contains("auto-fit") {
                matches!(
                    f.detected_format_source,
                    Some(FormatSource::PendingAutoBBox | FormatSource::AutoBBox)
                )
            } else if title_low.contains("filename-only") {
                f.detection_source == DetectionSource::Filename
                    && matches!(
                        f.kind,
                        DetectedFileKind::Gerber
                            | DetectedFileKind::NcDrill
                            | DetectedFileKind::NcRout
                            | DetectedFileKind::PickAndPlace
                    )
            } else if title_low.contains("multiple board outline") {
                matches!(f.role, LayerRole::Outline { .. })
            } else if title_low.contains("art_param.txt") {
                f.detected_format_source == Some(FormatSource::AllegroArtParam)
            } else if title_low.contains("missing %mo/%fs") {
                f.kind == DetectedFileKind::Gerber
                    && f.detected_format_source == Some(FormatSource::DefaultFallback)
            } else if title_low.contains("using default") {
                matches!(f.kind, DetectedFileKind::NcDrill | DetectedFileKind::NcRout)
                    && f.detected_format_source == Some(FormatSource::DefaultFallback)
            } else if title_low.contains("allegro solder mask") {
                f.detection_source == DetectionSource::AllegroG04
                    && matches!(f.role, LayerRole::SolderMask { .. })
            } else {
                false
            };
            if matched {
                note.affected_file_indices.push(idx);
            }
        }
    }
}

/// Canonically sort `plan.files` by physical PCB stackup order (drills/outline -> top ->
/// copper -> bottom -> documentation -> netlists), breaking ties by relative path.
pub fn sort_plan_by_stackup(plan: &mut ImportPlan) {
    plan.files.sort_by(|a, b| {
        let kind_rank = |k: DetectedFileKind| match k {
            DetectedFileKind::NetlistIpc356 => 1u8,
            DetectedFileKind::GerberJob | DetectedFileKind::CompanionParam => 2u8,
            _ => 0u8,
        };
        kind_rank(a.kind)
            .cmp(&kind_rank(b.kind))
            .then_with(|| {
                classify::stackup_sort_key(a.role).cmp(&classify::stackup_sort_key(b.role))
            })
            .then_with(|| a.relative_path.cmp(&b.relative_path))
    });
}

struct ParsedLayerBatch {
    plan_index: usize,
    layers: Vec<Layer>,
    interner: SymbolInterner,
    meta: MetaTable,
    warnings: Vec<ParseWarning>,
}

/// Execute an approved [`ImportPlan`] in parallel via `rayon` into a unified [`Board`].
pub fn import_plan(plan: &ImportPlan) -> Result<Board, ImportError> {
    if plan.odb_job.is_some() {
        return crate::odb::import_odb_plan(plan);
    }

    let included: Vec<(usize, &StagedFile)> = plan
        .files
        .iter()
        .enumerate()
        .filter(|(_, f)| f.include)
        .collect();

    // Stage 1: Parse Gerber files in parallel so we have authoritative copper/outline bboxes
    // before auto-scoring any ambiguous Excellon files.
    let gerber_files: Vec<(usize, &StagedFile)> = included
        .iter()
        .copied()
        .filter(|(_, f)| f.kind == DetectedFileKind::Gerber)
        .collect();
    let drill_files: Vec<(usize, &StagedFile)> = included
        .iter()
        .copied()
        .filter(|(_, f)| matches!(f.kind, DetectedFileKind::NcDrill | DetectedFileKind::NcRout))
        .collect();
    let pnp_files: Vec<(usize, &StagedFile)> = included
        .iter()
        .copied()
        .filter(|(_, f)| f.kind == DetectedFileKind::PickAndPlace)
        .collect();

    debug!(
        board = %plan.board_name,
        gerbers = gerber_files.len(),
        drills = drill_files.len(),
        pnp = pnp_files.len(),
        "Importing staged board plan in parallel"
    );

    let staged_lookup: std::collections::HashMap<String, &[u8]> = plan
        .files
        .iter()
        .map(|f| {
            (
                f.relative_path.replace('\\', "/").to_ascii_lowercase(),
                f.bytes.as_slice(),
            )
        })
        .collect();

    let mut parsed_batches: Vec<ParsedLayerBatch> = gerber_files
        .par_iter()
        .map(|&(plan_index, sf)| {
            let mut interner = SymbolInterner::new();
            let mut meta = MetaTable::new();
            let mut warnings = Vec::new();
            let display_name = layer_display_name(&sf.relative_path);
            let resolver = |path: &str| -> Option<Vec<u8>> {
                staged_lookup
                    .get(&path.replace('\\', "/").to_ascii_lowercase())
                    .map(|b| b.to_vec())
            };
            let mut layer = gerber::parse_gerber_with_options(
                &sf.bytes,
                LayerId(0),
                display_name,
                sf.relative_path.clone(),
                sf.role,
                plan.companion.art_param.as_ref(),
                sf.format_override,
                Some(&resolver),
                &mut interner,
                &mut meta,
                &mut warnings,
            );
            // Respect staged polarity when not explicitly overridden by %TF.FilePolarity
            if layer.file_polarity == FilePolarity::Positive
                && sf.polarity == FilePolarity::Negative
            {
                layer.file_polarity = sf.polarity;
            }
            ParsedLayerBatch {
                plan_index,
                layers: vec![layer],
                interner,
                meta,
                warnings,
            }
        })
        .collect();

    // Compute reference bbox from physical board layers (Copper + Outline) for Excellon AutoBBox,
    // excluding Drawing/Fab frames that can inflate extents far beyond the actual PCB.
    // Fall back to all non-drill Gerber layers only if no Copper/Outline bbox exists.
    let mut physical_bbox: Option<BBoxNm> = None;
    let mut fallback_bbox: Option<BBoxNm> = None;
    for batch in &parsed_batches {
        for layer in &batch.layers {
            if let Some(bb) = layer.bbox {
                if matches!(
                    layer.role,
                    LayerRole::Copper { .. } | LayerRole::Outline { .. }
                ) {
                    physical_bbox = Some(match physical_bbox {
                        Some(acc) => acc.union(bb),
                        None => bb,
                    });
                }
                if !matches!(layer.role, LayerRole::Drill { .. }) {
                    fallback_bbox = Some(match fallback_bbox {
                        Some(acc) => acc.union(bb),
                        None => bb,
                    });
                }
            }
        }
    }
    let ref_bbox = physical_bbox.or(fallback_bbox);

    // Stage 2: Parse Excellon/XNC/`.rou` files in parallel
    let parsed_drills: Vec<ParsedLayerBatch> = drill_files
        .par_iter()
        .map(|&(plan_index, sf)| {
            let mut interner = SymbolInterner::new();
            let mut meta = MetaTable::new();
            let mut warnings = Vec::new();
            let display_name = layer_display_name(&sf.relative_path);

            let layer = excellon::parse_excellon_with_companion_and_ref(
                &sf.bytes,
                LayerId(0),
                display_name,
                sf.relative_path.clone(),
                sf.role,
                sf.format_override,
                Some(&plan.companion),
                ref_bbox,
                &mut interner,
                &mut meta,
                &mut warnings,
            );
            ParsedLayerBatch {
                plan_index,
                layers: vec![layer],
                interner,
                meta,
                warnings,
            }
        })
        .collect();

    // Stage 3: Parse Pick-and-Place centroid files in parallel (splitting Top/Bottom when mixed)
    let parsed_pnp: Vec<ParsedLayerBatch> = pnp_files
        .par_iter()
        .map(|&(plan_index, sf)| {
            let display_name = layer_display_name(&sf.relative_path);
            let (layers, interner, meta, warnings) = pnp::parse_staged_pnp(sf, &display_name);
            ParsedLayerBatch {
                plan_index,
                layers,
                interner,
                meta,
                warnings,
            }
        })
        .collect();

    parsed_batches.extend(parsed_drills);
    parsed_batches.extend(parsed_pnp);
    // Preserve explicit `plan.files` ordering (canonical on initial staging, custom after edits)
    parsed_batches.sort_by_key(|b| b.plan_index);

    // Stage 3: Merge per-layer interner & meta tables into the unified Board,
    // assign sequential LayerIds + default colors, and reconstruct BoardProfile.
    let mut board = Board::new(plan.board_name.clone());
    board.specs = plan.specs.clone();
    board.warnings.extend(plan.warnings.iter().cloned());

    for batch in parsed_batches {
        board.warnings.extend(batch.warnings);
        for mut layer in batch.layers {
            remap_layer_tables(
                &mut layer,
                &batch.interner,
                &batch.meta,
                &mut board.interner,
                &mut board.meta,
            );
            for mut sub_layer in split_mixed_drill_layer(layer) {
                sub_layer.display = classify::default_display_for_role(sub_layer.role);
                board.layers.push(sub_layer);
            }
        }
    }

    // Normalize bottom copper index if placeholder `99` was used
    let max_copper = board
        .specs
        .as_ref()
        .and_then(|s| s.copper_layer_count)
        .unwrap_or_else(|| {
            board
                .layers
                .iter()
                .filter(|l| matches!(l.role, LayerRole::Copper { .. }))
                .count() as u16
        })
        .max(2);
    for layer in &mut board.layers {
        if let LayerRole::Copper {
            index,
            side: CopperSide::Bottom,
            ..
        } = &mut layer.role
            && *index == 99
        {
            *index = max_copper;
        }
    }

    // Assign sequential LayerIds in the preserved `plan.files` order
    for (idx, layer) in board.layers.iter_mut().enumerate() {
        layer.id = LayerId(idx as u32);
    }

    // Reconstruct BoardProfile (Outline layer with copper/drill scoring, or cross-layer fallback)
    let mut prof_warnings = Vec::new();
    board.profile = profile::reconstruct_board_profile_for_board(&board, &mut prof_warnings);
    board.warnings.extend(prof_warnings);

    board.recompute_bounds();

    // Stage 4: Parse included IPC-D-356 / 356A / 356B netlist file(s)
    let ipc_files: Vec<&StagedFile> = included
        .iter()
        .map(|&(_, f)| f)
        .filter(|f| f.kind == DetectedFileKind::NetlistIpc356)
        .collect();
    if let Some(primary_ipc) = ipc_files.first() {
        if ipc_files.len() > 1 {
            board.warnings.push(ParseWarning {
                file: primary_ipc.relative_path.clone(),
                line: None,
                severity: WarningSeverity::Warning,
                category: WarningCategory::Classification,
                message: format!(
                    "Multiple IPC-D-356 netlist files selected ({}); importing '{}'",
                    ipc_files.len(),
                    primary_ipc.relative_path
                ),
                location_nm: None,
            });
        }
        let copper_count_hint = board
            .specs
            .as_ref()
            .and_then(|s| s.copper_layer_count)
            .or_else(|| {
                let c = board
                    .layers
                    .iter()
                    .filter(|l| matches!(l.role, LayerRole::Copper { .. }))
                    .count() as u16;
                (c >= 2).then_some(c)
            });
        let opts = Ipc356ParseOptions {
            units_override: primary_ipc.ipc356_units_override,
            load_conductors: true,
            strict: false,
        };
        match ipc356::parse_ipc356(
            &primary_ipc.bytes,
            primary_ipc.relative_path.clone(),
            &opts,
            board.bbox.or(ref_bbox),
            copper_count_hint,
            &mut board.interner,
            &mut board.warnings,
        ) {
            Ok(netlist) => {
                // Optional 389 BOARD_EDGE profile fallback when no Gerber outline exists
                if board.profile.is_none()
                    && let Some(ext) = netlist.ipc356_extras()
                    && let Some(prof) = profile_from_ipc356_outlines(ext, &board.interner)
                {
                    board.warnings.push(ParseWarning {
                        file: primary_ipc.relative_path.clone(),
                        line: None,
                        severity: WarningSeverity::Info,
                        category: WarningCategory::Classification,
                        message: "Reconstructed fallback board profile from IPC-D-356 389 BOARD_EDGE outline".into(),
                        location_nm: None,
                    });
                    board.profile = Some(prof);
                }
                if board.bbox.is_none() {
                    board.bbox = netlist.bbox;
                    board.board_origin_nm =
                        netlist.bbox.map_or(pcb_ir::PointNm::ZERO, BBoxNm::center);
                }
                board.netlist = Some(netlist);
            }
            Err(err) => {
                board.warnings.push(ParseWarning {
                    file: primary_ipc.relative_path.clone(),
                    line: None,
                    severity: WarningSeverity::Error,
                    category: WarningCategory::Syntax,
                    message: err,
                    location_nm: None,
                });
            }
        }
    }

    Ok(board)
}

/// How an incoming [`Board`] should be combined with an already-loaded board.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ImportMode {
    /// Replace the entire current board.
    #[default]
    Replace,
    /// Append all incoming layers alongside existing ones (useful for comparison or missing files).
    Append,
    /// Overwrite existing layers matching by filename or layer name (preserving display settings)
    /// and append any new layers.
    OverwriteMatching,
    /// Load as the New revision in Gerber Diff mode against the currently loaded Old board.
    Diff,
}

/// Summary of layer indices modified by [`merge_board`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MergeReport {
    /// Existing layer indices overwritten in-place.
    pub overwritten_indices: Vec<usize>,
    /// Newly appended layer indices.
    pub appended_indices: Vec<usize>,
    /// Destination index in `target.layers` for each layer in `incoming.layers`, in order.
    pub incoming_destinations: Vec<usize>,
}

/// Merge an `incoming` [`Board`] into `target` according to `mode`, remapping all
/// [`SymbolId`] and [`MetaId`] references into `target`'s tables.
pub fn merge_board(target: &mut Board, incoming: Board, mode: ImportMode) -> MergeReport {
    let mut report = MergeReport::default();

    if mode == ImportMode::Diff {
        return report;
    }

    if mode == ImportMode::Replace {
        let count = incoming.layers.len();
        *target = incoming;
        report.appended_indices = (0..count).collect();
        report.incoming_destinations = (0..count).collect();
        return report;
    }

    let mut outline_overwritten = false;

    for mut layer in incoming.layers {
        remap_layer_tables(
            &mut layer,
            &incoming.interner,
            &incoming.meta,
            &mut target.interner,
            &mut target.meta,
        );

        let matched_idx = if mode == ImportMode::OverwriteMatching {
            find_matching_layer_index(&target.layers, &layer)
        } else {
            None
        };

        if let Some(idx) = matched_idx {
            let prev_id = target.layers[idx].id;
            let prev_display = target.layers[idx].display;
            if matches!(layer.role, LayerRole::Outline { .. }) {
                outline_overwritten = true;
            }
            layer.id = prev_id;
            layer.display = prev_display;
            target.layers[idx] = layer;
            report.overwritten_indices.push(idx);
            report.incoming_destinations.push(idx);
        } else {
            // Disambiguate duplicate layer names when appending (e.g. for revision comparison)
            if target
                .layers
                .iter()
                .any(|l| l.name.eq_ignore_ascii_case(&layer.name))
            {
                let base = layer.name.clone();
                let mut suffix = 2u32;
                loop {
                    let candidate = format!("{base} ({suffix})");
                    if !target
                        .layers
                        .iter()
                        .any(|l| l.name.eq_ignore_ascii_case(&candidate))
                    {
                        layer.name = candidate;
                        break;
                    }
                    suffix += 1;
                }
            }
            let new_idx = target.layers.len();
            layer.id = LayerId(new_idx as u32);
            target.layers.push(layer);
            report.appended_indices.push(new_idx);
            report.incoming_destinations.push(new_idx);
        }
    }

    target.warnings.extend(incoming.warnings);

    if let Some(mut incoming_nl) = incoming.netlist {
        remap_netlist_symbols(&mut incoming_nl, &incoming.interner, &mut target.interner);
        target.netlist = Some(incoming_nl);
    }

    if target.profile.is_none() || outline_overwritten {
        let mut prof_warnings = Vec::new();
        target.profile = profile::reconstruct_board_profile_for_board(target, &mut prof_warnings);
        target.warnings.extend(prof_warnings);
    }

    target.recompute_bounds();
    report
}

fn profile_from_ipc356_outlines(
    ext: &pcb_ir::Ipc356Extras,
    interner: &SymbolInterner,
) -> Option<BoardProfile> {
    let outline = ext.outlines.iter().find(|o| {
        !o.in_panel_section
            && interner
                .resolve(o.outline_type)
                .is_some_and(|t| t.eq_ignore_ascii_case("BOARD_EDGE"))
    })?;
    let chain = outline.chains.first()?;
    if chain.len() < 3 {
        return None;
    }
    let mut segments = Vec::with_capacity(chain.len());
    for win in chain.windows(2) {
        if win[0] != win[1] {
            segments.push(ContourSegment::Line {
                start: win[0],
                end: win[1],
            });
        }
    }
    let is_closed = chain.first() == chain.last() && segments.len() >= 3;
    if !is_closed {
        return None;
    }
    Some(BoardProfile {
        outer: Contour { segments },
        cutouts: Vec::new(),
        is_closed: true,
        source: pcb_ir::ProfileSource::Auto {
            layer_name: Some("IPC-D-356 BOARD_EDGE".into()),
        },
    })
}

fn remap_netlist_symbols(nl: &mut LogicalNetlist, src: &SymbolInterner, dst: &mut SymbolInterner) {
    let mut sym_map: Vec<Option<SymbolId>> = vec![None; src.len() + 1];
    let mut remap = |id: SymbolId| -> SymbolId {
        let idx = id.get() as usize;
        if let Some(mapped) = sym_map.get(idx).copied().flatten() {
            return mapped;
        }
        let s = src.resolve(id).unwrap_or("");
        let new_id = dst.intern(s);
        if idx < sym_map.len() {
            sym_map[idx] = Some(new_id);
        }
        new_id
    };

    for net in &mut nl.nets {
        net.name = remap(net.name);
        net.file_name = net.file_name.map(&mut remap);
        net.alias_key = net.alias_key.map(&mut remap);
        net.net_class = net.net_class.map(&mut remap);
    }
    for ps in &mut nl.padstacks {
        ps.component = ps.component.map(&mut remap);
        ps.pin = ps.pin.map(&mut remap);
        for pt in &mut ps.points {
            if let NetlistPadShape::RawB(s) = pt.pad_shape {
                pt.pad_shape = NetlistPadShape::RawB(remap(s));
            }
        }
    }
    for p in &mut nl.passives {
        p.name = remap(p.name);
    }
    if let Some(NetlistExtras::Ipc356(ext)) = &mut nl.extras {
        for o in &mut ext.outlines {
            o.outline_type = remap(o.outline_type);
            o.data_tag = o.data_tag.map(&mut remap);
        }
        for nf in &mut ext.non_test_features {
            nf.feature_type = remap(nf.feature_type);
        }
    }
}

fn find_matching_layer_index(existing: &[Layer], incoming: &Layer) -> Option<usize> {
    let inc_base = incoming
        .source_filename
        .rsplit('/')
        .next()
        .unwrap_or(&incoming.source_filename);

    // 1. Exact (source_filename, name) match — preserves split mixed-plating drill sub-layers
    //    (e.g. `board.drl (PTH)` vs `board.drl (NPTH)`) that share one `source_filename`.
    if let Some(idx) = existing.iter().position(|l| {
        l.source_filename
            .eq_ignore_ascii_case(&incoming.source_filename)
            && l.name.eq_ignore_ascii_case(&incoming.name)
    }) {
        return Some(idx);
    }
    // 2. Exact (basename, name) match (handles re-importing a single file from a different folder)
    if let Some(idx) = existing.iter().position(|l| {
        let base = l
            .source_filename
            .rsplit('/')
            .next()
            .unwrap_or(&l.source_filename);
        base.eq_ignore_ascii_case(inc_base) && l.name.eq_ignore_ascii_case(&incoming.name)
    }) {
        return Some(idx);
    }
    // 3. Exact relative source_filename match (only when unambiguous — single layer for that file)
    let same_file_count = existing
        .iter()
        .filter(|l| {
            l.source_filename
                .eq_ignore_ascii_case(&incoming.source_filename)
        })
        .count();
    if same_file_count == 1
        && let Some(idx) = existing.iter().position(|l| {
            l.source_filename
                .eq_ignore_ascii_case(&incoming.source_filename)
        })
    {
        return Some(idx);
    }
    // 4. Basename match (only when unambiguous)
    let same_base_count = existing
        .iter()
        .filter(|l| {
            let base = l
                .source_filename
                .rsplit('/')
                .next()
                .unwrap_or(&l.source_filename);
            base.eq_ignore_ascii_case(inc_base)
        })
        .count();
    if same_base_count == 1
        && let Some(idx) = existing.iter().position(|l| {
            let base = l
                .source_filename
                .rsplit('/')
                .next()
                .unwrap_or(&l.source_filename);
            base.eq_ignore_ascii_case(inc_base)
        })
    {
        return Some(idx);
    }
    // 5. Layer display name match
    existing
        .iter()
        .position(|l| l.name.eq_ignore_ascii_case(&incoming.name))
}

/// If a drill/rout layer contains both plated (`PTH`) and non-plated (`NPTH`) primitives,
/// split it into two independently toggleable layers (`<name> (PTH)` and `<name> (NPTH)`)
/// so the user can show, hide, and style plated vs. non-plated holes separately.
pub(crate) fn split_mixed_drill_layer(mut layer: Layer) -> Vec<Layer> {
    let LayerRole::Drill { span, kind, .. } = layer.role else {
        return vec![layer];
    };
    let mut has_pth = false;
    let mut has_npth = false;
    for p in &layer.primitives {
        match p.kind {
            pcb_ir::PrimitiveKind::DrillHit { plated, .. }
            | pcb_ir::PrimitiveKind::DrillSlot { plated, .. } => {
                if plated {
                    has_pth = true;
                } else {
                    has_npth = true;
                }
            }
            _ => {}
        }
    }
    if !(has_pth && has_npth) {
        return vec![layer];
    }

    let mut pth_prims = Vec::new();
    let mut npth_prims = Vec::new();
    for p in layer.primitives.drain(..) {
        let is_plated = match p.kind {
            pcb_ir::PrimitiveKind::DrillHit { plated, .. }
            | pcb_ir::PrimitiveKind::DrillSlot { plated, .. } => plated,
            _ => true,
        };
        if is_plated {
            pth_prims.push(p);
        } else {
            npth_prims.push(p);
        }
    }

    let base_name = layer.name.clone();
    let mut pth_layer = layer.clone();
    pth_layer.name = format!("{base_name} (PTH)");
    pth_layer.role = LayerRole::Drill {
        plated: true,
        mixed_plating: false,
        span,
        kind,
    };
    pth_layer.primitives = pth_prims;
    pth_layer.bbox = pcb_geom::compute_layer_bbox(&pth_layer);

    let mut npth_layer = layer;
    npth_layer.name = format!("{base_name} (NPTH)");
    npth_layer.role = LayerRole::Drill {
        plated: false,
        mixed_plating: false,
        span,
        kind,
    };
    npth_layer.primitives = npth_prims;
    npth_layer.bbox = pcb_geom::compute_layer_bbox(&npth_layer);

    vec![pth_layer, npth_layer]
}

fn layer_display_name(relative_path: &str) -> String {
    relative_path
        .rsplit('/')
        .next()
        .unwrap_or(relative_path)
        .to_owned()
}

/// Remap all [`SymbolId`]s and [`MetaId`]s inside `layer` from its local parallel parse tables
/// into the unified [`Board`] tables.
pub(crate) fn remap_layer_tables(
    layer: &mut Layer,
    src_interner: &SymbolInterner,
    src_meta: &MetaTable,
    dst_interner: &mut SymbolInterner,
    dst_meta: &mut MetaTable,
) {
    let mut sym_map: Vec<Option<SymbolId>> = vec![None; src_interner.len() + 1];
    let mut remap_sym = |id: SymbolId| -> SymbolId {
        let idx = id.get() as usize;
        if let Some(mapped) = sym_map.get(idx).copied().flatten() {
            return mapped;
        }
        let s = src_interner.resolve(id).unwrap_or("");
        let new_id = dst_interner.intern(s);
        if idx < sym_map.len() {
            sym_map[idx] = Some(new_id);
        }
        new_id
    };

    if let Some(sc) = layer.same_coordinates_id {
        layer.same_coordinates_id = Some(remap_sym(sc));
    }
    for ap in &mut layer.apertures {
        if let ApertureShape::Macro(ref mut m) = ap.shape {
            m.template_name = remap_sym(m.template_name);
        }
    }

    let mut meta_map: Vec<Option<MetaId>> = vec![None; src_meta.len()];
    if !meta_map.is_empty() {
        meta_map[0] = Some(MetaId::NONE);
    }
    let mut remap_meta = |id: MetaId| -> MetaId {
        if id.is_none() {
            return MetaId::NONE;
        }
        let idx = id.0 as usize;
        if let Some(mapped) = meta_map.get(idx).copied().flatten() {
            return mapped;
        }
        let old = src_meta.get(id);
        let new_fm = FeatureMeta {
            kind: old.kind,
            aper_function: old.aper_function.map(|af| match af {
                AperFunction::Other(s) => AperFunction::Other(remap_sym(s)),
                other => other,
            }),
            drill_tolerance: old.drill_tolerance,
            flash_text: old.flash_text.map(&mut remap_sym),
            nets: match &old.nets {
                NetRef::Unassigned => NetRef::Unassigned,
                NetRef::Unconnected => NetRef::Unconnected,
                NetRef::NoConnect => NetRef::NoConnect,
                NetRef::Nets(list) => {
                    let mut nv: SmallVec<[SymbolId; 1]> = SmallVec::with_capacity(list.len());
                    for &s in list {
                        nv.push(remap_sym(s));
                    }
                    NetRef::Nets(nv)
                }
            },
            component_ref: old.component_ref.map(&mut remap_sym),
            pin_ref: old.pin_ref.map(|p| PinRef {
                component: remap_sym(p.component),
                pin: p.pin.map(&mut remap_sym),
                function: p.function.map(&mut remap_sym),
            }),
            component_meta: old.component_meta.as_ref().map(|cm| {
                Box::new(ComponentMeta {
                    rotation_udeg: cm.rotation_udeg,
                    mount: cm.mount,
                    mpn: cm.mpn.map(&mut remap_sym),
                    value: cm.value.map(&mut remap_sym),
                    footprint: cm.footprint.map(&mut remap_sym),
                    height_nm: cm.height_nm,
                    ref_pos_nm: cm.ref_pos_nm,
                    pad_pos_nm: cm.pad_pos_nm,
                    body_size_nm: cm.body_size_nm,
                })
            }),
            level_name: old.level_name.map(&mut remap_sym),
        };
        let new_id = dst_meta.insert(new_fm);
        if idx < meta_map.len() {
            meta_map[idx] = Some(new_id);
        }
        new_id
    };

    for ap in &mut layer.apertures {
        ap.meta_id = remap_meta(ap.meta_id);
    }
    for prim in &mut layer.primitives {
        prim.meta_id = remap_meta(prim.meta_id);
    }
    for block in &mut layer.blocks {
        for prim in &mut block.primitives {
            prim.meta_id = remap_meta(prim.meta_id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::loader::stage_raw_files;

    fn sample_gerber(x_mm: i32) -> Vec<u8> {
        format!(
            "%FSLAX26Y26*%\n%MOMM*%\n%ADD10C,1.0*%\n%TO.N,NET_{x_mm}*%\nD10*\nX{}Y0D03*\nM02*\n",
            x_mm * 1_000_000
        )
        .into_bytes()
    }

    #[test]
    fn merge_board_supports_append_and_overwrite_with_meta_remapping() {
        let plan_a = stage_raw_files(
            "rev_a".into(),
            vec![RawSourceFile {
                relative_path: "top.gtl".into(),
                bytes: sample_gerber(1),
            }],
        )
        .unwrap();
        let mut board = import_plan(&plan_a).unwrap();
        board.layers[0].display.color_rgb = [10, 20, 30];

        // 1. Append same filename -> keeps both, disambiguates name, remaps net symbol
        let plan_b = stage_raw_files(
            "rev_b".into(),
            vec![RawSourceFile {
                relative_path: "top.gtl".into(),
                bytes: sample_gerber(2),
            }],
        )
        .unwrap();
        let inc_b = import_plan(&plan_b).unwrap();
        let rep_append = merge_board(&mut board, inc_b, ImportMode::Append);
        assert_eq!(rep_append.overwritten_indices, Vec::<usize>::new());
        assert_eq!(rep_append.appended_indices, vec![1]);
        assert_eq!(board.layers.len(), 2);
        assert_eq!(board.layers[1].name, "top.gtl (2)");
        let meta1 = board.meta.get(board.layers[1].primitives[0].meta_id);
        match &meta1.nets {
            NetRef::Nets(syms) => {
                assert_eq!(board.interner.resolve(syms[0]), Some("NET_2"));
            }
            other => panic!("expected remapped NET_2, got {other:?}"),
        }

        // 2. OverwriteMatching -> replaces layer 0 in-place and preserves custom color
        let plan_c = stage_raw_files(
            "rev_c".into(),
            vec![RawSourceFile {
                relative_path: "top.gtl".into(),
                bytes: sample_gerber(3),
            }],
        )
        .unwrap();
        let inc_c = import_plan(&plan_c).unwrap();
        let rep_over = merge_board(&mut board, inc_c, ImportMode::OverwriteMatching);
        assert_eq!(rep_over.overwritten_indices, vec![0]);
        assert!(rep_over.appended_indices.is_empty());
        assert_eq!(board.layers.len(), 2);
        assert_eq!(board.layers[0].display.color_rgb, [10, 20, 30]);
        let meta0 = board.meta.get(board.layers[0].primitives[0].meta_id);
        match &meta0.nets {
            NetRef::Nets(syms) => {
                assert_eq!(board.interner.resolve(syms[0]), Some("NET_3"));
            }
            other => panic!("expected remapped NET_3, got {other:?}"),
        }
    }

    #[test]
    fn overwrite_matching_preserves_split_mixed_drill_sublayers() {
        let mixed_drl = b"M48\nMETRIC,TZ\n; #@! TA.AperFunction,ComponentDrill\nT01C0.8\n; #@! TA.AperFunction,MechanicalDrill\nT02C3.0\n%\nT01\nX001000Y001000\nT02\nX005000Y005000\nM30\n";
        let plan_a = stage_raw_files(
            "mixed_a".into(),
            vec![RawSourceFile {
                relative_path: "board.drl".into(),
                bytes: mixed_drl.to_vec(),
            }],
        )
        .unwrap();
        let mut board = import_plan(&plan_a).unwrap();
        assert_eq!(board.layers.len(), 2);
        assert!(board.layers.iter().any(|l| l.name == "board.drl (PTH)"));
        assert!(board.layers.iter().any(|l| l.name == "board.drl (NPTH)"));

        let plan_b = stage_raw_files(
            "mixed_b".into(),
            vec![RawSourceFile {
                relative_path: "board.drl".into(),
                bytes: mixed_drl.to_vec(),
            }],
        )
        .unwrap();
        let inc_b = import_plan(&plan_b).unwrap();
        let rep = merge_board(&mut board, inc_b, ImportMode::OverwriteMatching);
        assert_eq!(rep.overwritten_indices.len(), 2);
        assert!(rep.appended_indices.is_empty());
        assert_eq!(board.layers.len(), 2);
        assert!(board.layers.iter().any(|l| l.name == "board.drl (PTH)"));
        assert!(board.layers.iter().any(|l| l.name == "board.drl (NPTH)"));
    }

    #[test]
    fn gerber_format_override_supersedes_file_header() {
        // File header declares MM 4:6 LZ -> X10000000 = 10.0 mm
        let gbr = b"%FSLAX46Y46*%\n%MOMM*%\n%ADD10C,1.0*%\nD10*\nX10000000Y20000000D03*\nM02*\n";
        let mut plan = stage_raw_files(
            "fmt_test".into(),
            vec![RawSourceFile {
                relative_path: "top.gtl".into(),
                bytes: gbr.to_vec(),
            }],
        )
        .unwrap();
        assert_eq!(
            plan.files[0].detected_format,
            Some(CoordinateFormat {
                units: Units::Millimeters,
                integer_digits: 4,
                decimal_digits: 6,
                zero_suppression: ZeroSuppression::Leading,
            })
        );

        // Override to MM 4:5 LZ -> X10000000 = 100.0 mm (10x larger)
        let ovr = CoordinateFormat {
            units: Units::Millimeters,
            integer_digits: 4,
            decimal_digits: 5,
            zero_suppression: ZeroSuppression::Leading,
        };
        plan.files[0].format_override = Some(ovr);

        let board = import_plan(&plan).unwrap();
        assert_eq!(board.layers.len(), 1);
        assert_eq!(
            board.layers[0].source_format,
            Some((ovr, FormatOrigin::UserOverride))
        );
        match board.layers[0].primitives[0].kind {
            pcb_ir::PrimitiveKind::Flash { position, .. } => {
                assert_eq!(position.x, 100_000_000);
                assert_eq!(position.y, 200_000_000);
            }
            ref other => panic!("expected Flash, got {other:?}"),
        }
    }

    #[test]
    fn import_plan_preserves_custom_file_order() {
        let mut plan = stage_raw_files(
            "order_test".into(),
            vec![
                RawSourceFile {
                    relative_path: "top.gtl".into(),
                    bytes: sample_gerber(1),
                },
                RawSourceFile {
                    relative_path: "bot.gbl".into(),
                    bytes: sample_gerber(2),
                },
            ],
        )
        .unwrap();
        // Initial staging sorts canonically: Top Copper before Bottom Copper
        assert_eq!(plan.files[0].relative_path, "top.gtl");
        assert_eq!(plan.files[1].relative_path, "bot.gbl");

        // User swaps order in the Stackup Editor
        plan.files.swap(0, 1);
        let board = import_plan(&plan).unwrap();
        assert_eq!(board.layers[0].source_filename, "bot.gbl");
        assert_eq!(board.layers[1].source_filename, "top.gtl");

        // Auto-Sort Stackup restores canonical order
        sort_plan_by_stackup(&mut plan);
        assert_eq!(plan.files[0].relative_path, "top.gtl");
        assert_eq!(plan.files[1].relative_path, "bot.gbl");
    }
}
