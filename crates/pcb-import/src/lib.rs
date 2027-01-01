//! Multi-format PCB manufacturing importer (`pcb-import`).
//!
//! Supports `.zip` archives, folders, and individual files across:
//! - Gerber RS-274X / X2 / X3 & Cadence Allegro `.art`
//! - Gerber Job (`.gbrjob`)
//! - Excellon / XNC / `.rou` drill & rout files + Allegro companion parameter files
//! - Pick-and-Place (PnP) centroid tables
//! - IPC-D-356 / 356A / 356B bare-board test netlists

pub mod allegro;
pub mod classify;
/// Data-driven corpus verification harness (used by `examples/corpus_runner.rs` and `tests/corpus.rs`).
pub mod corpus;
pub mod excellon;
pub mod gbrjob;
pub mod gerber;
pub mod gerber_macro;
pub mod ipc356;
pub mod lines;
pub mod loader;
pub mod odb;
pub mod plan;
pub mod pnp;
pub mod profile;

pub use ipc356::{Ipc356HeaderSummary, Ipc356ParseOptions};
pub use plan::{
    AdvisorLevel, CompanionFileSummary, CoordinateFormat, DetectedFileKind, DetectionSource,
    ExcellonFormat, FormatOrigin, FormatSource, ImportAdvisorNote, ImportError, ImportMode,
    ImportPlan, MergeReport, PackageProvenance, RawSourceFile, StagedFile, Units, ZeroSuppression,
    import_plan, merge_board, refresh_advisor_file_indices, sort_plan_by_stackup, stage_paths,
};
pub use pnp::{
    PnpParseError, PnpParseOptions, PnpSidesSummary, detect_pnp_side, detect_pnp_sides, parse_pnp,
    sniff_pnp_content, try_parse_pnp_layers,
};
