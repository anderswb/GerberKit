//! Headless CLI library for GerberKit (`pcb-cli`).
//!
//! Provides CI/CD-ready PCB pre-flight & geometric DRC checks (`pcb-cli check`),
//! vector XOR revision diffing (`pcb-cli diff`), and headless SVG/PNG rendering
//! (`pcb-cli export`) with zero `egui` / `eframe` UI dependencies.

pub mod check;
pub mod cli;
pub mod diff;
pub mod export;
pub mod format;
pub mod thumbnails;
pub mod update;

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use clap::Parser;
use clap::error::ErrorKind;
use pcb_ir::{Board, SavedBoardProfile};
use serde::Deserialize;
use thiserror::Error;

pub use check::{CheckSummaryReport, CheckTotals, NetlistSummary, execute_check, run_check};
pub use cli::{
    CheckArgs, CheckFormat, Cli, Commands, DiffArgs, DiffFormat, ExportArgs, ExportBg,
    ExportFormat, ExportMode, ExportSide, FailOn, UpdateArgs,
};
pub use diff::{DiffSummaryReport, execute_diff, run_diff};
pub use export::run_export;
pub use thumbnails::ThumbnailArtifact;
pub use update::run_update;

/// Exit code `0`: check passed (or diff/export completed without threshold failure).
pub const EXIT_PASS: u8 = 0;
/// Exit code `1`: findings exceeded `--fail-on` threshold (or `--fail-on-changes` triggered).
pub const EXIT_FAIL: u8 = 1;
/// Exit code `2`: CLI argument, input path, parse, schema, or I/O error.
pub const EXIT_ERROR: u8 = 2;

/// Unified error type mapped deterministically to [`EXIT_ERROR`] (`2`).
#[derive(Debug, Error)]
pub enum CliError {
    #[error("{0}")]
    InvalidArgs(String),
    #[error("import error: {0}")]
    Import(#[from] pcb_import::ImportError),
    #[error("DRC preset error: {0}")]
    Preset(#[from] pcb_drc::PresetError),
    #[error("DRC waiver error: {0}")]
    Waiver(#[from] pcb_drc::WaiverError),
    #[error("netlist extraction error: {0}")]
    Extraction(#[from] pcb_drc::ExtractionError),
    #[error("DRC execution error: {0}")]
    Drc(#[from] pcb_drc::DrcError),
    #[error("headless render error: {0}")]
    Render(#[from] pcb_render::HeadlessRenderError),
    #[error("update error: {0}")]
    Update(#[from] pcb_update::UpdateError),
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("TOML parse error: {0}")]
    Toml(#[from] toml::de::Error),
}

/// Parse CLI arguments and execute the requested subcommand, returning a deterministic exit code
/// (`0`, `1`, or `2`).
pub fn run_cli_args<I, T>(args: I) -> u8
where
    I: IntoIterator<Item = T>,
    T: Into<std::ffi::OsString> + Clone,
{
    let cli = match Cli::try_parse_from(args) {
        Ok(c) => c,
        Err(err) => {
            return match err.kind() {
                ErrorKind::DisplayHelp | ErrorKind::DisplayVersion => {
                    let _ = err.print();
                    EXIT_PASS
                }
                _ => {
                    let _ = write!(io::stderr(), "{err}");
                    EXIT_ERROR
                }
            };
        }
    };

    let result = match &cli.command {
        Commands::Check(check_args) => run_check(check_args),
        Commands::Diff(diff_args) => run_diff(diff_args),
        Commands::Export(export_args) => run_export(export_args),
        Commands::Update(update_args) => run_update(update_args),
    };

    match result {
        Ok(code) => code,
        Err(err) => {
            let _ = writeln!(io::stderr(), "error: {err}");
            EXIT_ERROR
        }
    }
}

/// Validate input paths and import a [`Board`] via `pcb-import`.
pub fn load_board(paths: &[PathBuf]) -> Result<Board, CliError> {
    if paths.is_empty() {
        return Err(CliError::InvalidArgs(String::from(
            "at least one input path is required",
        )));
    }
    for path in paths {
        if !path.exists() {
            return Err(CliError::InvalidArgs(format!(
                "input path does not exist: '{}'",
                path.display()
            )));
        }
    }

    let plan = pcb_import::stage_paths(paths)?;
    let board = pcb_import::import_plan(&plan)?;
    if board.layers.is_empty() && board.netlist.is_none() {
        return Err(CliError::InvalidArgs(format!(
            "no Gerber, ODB++, Excellon, or IPC-D-356 layers could be imported from '{}'",
            paths[0].display()
        )));
    }
    Ok(board)
}

#[derive(Deserialize)]
struct GkprojProfileSection {
    #[serde(default)]
    board_profile: Option<SavedBoardProfile>,
}

/// Parse only the `[board_profile]` section from a `.gkproj` TOML file.
pub fn load_profile_from_gkproj(path: &Path) -> Result<Option<SavedBoardProfile>, CliError> {
    let contents = fs::read_to_string(path)?;
    let section: GkprojProfileSection = toml::from_str(&contents)?;
    Ok(section.board_profile)
}

/// Apply a saved `[board_profile]` override from a `.gkproj` file onto `board` if present.
pub fn apply_profile_override(board: &mut Board, path: &Path) -> Result<(), CliError> {
    if let Some(saved) = load_profile_from_gkproj(path)? {
        board.profile = saved.to_board_profile();
        board.recompute_bounds();
    }
    Ok(())
}

/// Write formatted report or SVG content either to `output_path` (creating parent directories
/// if needed) or to `stdout` when omitted.
pub fn write_output(output_path: Option<&Path>, content: &str) -> Result<(), CliError> {
    if let Some(path) = output_path {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, content.as_bytes())?;
    } else {
        let mut out = io::stdout().lock();
        out.write_all(content.as_bytes())?;
        if !content.ends_with('\n') {
            out.write_all(b"\n")?;
        }
        out.flush()?;
    }
    Ok(())
}
