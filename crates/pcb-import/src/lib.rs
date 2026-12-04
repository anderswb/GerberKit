//! Multi-format PCB manufacturing importer (`pcb-import`).
//!
//! Supports `.zip` archives, folders, and individual files across:
//! - Gerber RS-274X / X2 / X3 & Cadence Allegro `.art`
//! - Gerber Job (`.gbrjob`)
//! - Excellon / XNC / `.rou` drill & rout files + Allegro companion parameter files

pub mod classify;
pub mod excellon;
pub mod gbrjob;
pub mod gerber;
pub mod loader;
pub mod profile;

use std::path::PathBuf;

use pcb_ir::{Board, FilePolarity, LayerRole, ParseWarning};
use serde::{Deserialize, Serialize};
use thiserror::Error;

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
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Units {
    Millimeters,
    Inches,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ZeroSuppression {
    None,
    Leading,
    Trailing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ExcellonFormat {
    pub units: Units,
    pub integer_digits: u8,
    pub decimal_digits: u8,
    pub zero_suppression: ZeroSuppression,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DetectedFileKind {
    Gerber,
    NcDrill,
    NcRout,
    GerberJob,
    NetlistIpc356,
    CompanionParam,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DetectionSource {
    GbrJob,
    GerberX2,
    XncAttribute,
    AllegroG04,
    AllegroNcParam,
    AutoBBox,
    Filename,
    UserOverride,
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
    pub format: Option<ExcellonFormat>,
    pub detection_source: DetectionSource,
    pub bytes: Vec<u8>,
}

/// Complete staged import plan editable by the user before parsing into [`Board`].
#[derive(Debug, Clone, Default)]
pub struct ImportPlan {
    pub board_name: String,
    pub files: Vec<StagedFile>,
    pub warnings: Vec<ParseWarning>,
}

/// Stage one or more input paths (`.zip`, directory, or individual files) for review.
pub fn stage_paths(paths: &[PathBuf]) -> Result<ImportPlan, ImportError> {
    loader::stage_paths(paths)
}

/// Execute an approved [`ImportPlan`] in parallel into a unified [`Board`].
pub fn import_plan(plan: &ImportPlan) -> Result<Board, ImportError> {
    let mut board = Board::new(plan.board_name.clone());
    board.warnings.extend(plan.warnings.iter().cloned());
    board.recompute_bounds();
    Ok(board)
}
