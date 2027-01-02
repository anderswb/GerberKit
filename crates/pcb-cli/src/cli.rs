//! `clap` command-line argument definitions for `pcb-cli`.

use std::path::PathBuf;

use clap::{Args, Parser, Subcommand, ValueEnum};
use serde::{Deserialize, Serialize};

/// Headless PCB verification, revision diff, and image/vector export CLI for GerberKit.
#[derive(Debug, Clone, Parser)]
#[command(
    name = "pcb-cli",
    version,
    about = "Headless PCB pre-flight audit, geometric DRC, revision diff, and SVG/PNG export"
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Commands,
}

/// Top-level subcommands supported by `pcb-cli`.
#[derive(Debug, Clone, Subcommand)]
pub enum Commands {
    /// Run CAM Pre-Flight Audit, physical netlist extraction, IPC-356 check, and Geometric DRC.
    Check(CheckArgs),
    /// Run headless exact integer-polygon Gerber & drill diff between two board revisions.
    Diff(DiffArgs),
    /// Export a board package headlessly to PNG (`wgpu`) or 1:1 physical-scale SVG.
    Export(ExportArgs),
    /// Check for or install a newer GerberKit `pcb-cli` release from GitHub Releases.
    Update(UpdateArgs),
}

/// Arguments for `pcb-cli check <INPUT>...`.
#[derive(Debug, Clone, Args)]
pub struct CheckArgs {
    /// Board directory, `.zip`/`.tgz`/`.tar.gz`/`.tar` archive (Gerber or ODB++), or individual Gerber/Excellon/IPC-356 file path(s).
    #[arg(required = true, num_args = 1.., value_name = "INPUT")]
    pub input: Vec<PathBuf>,

    /// Built-in DRC preset ID or vendor alias (e.g. `default`, `jlcpcb_std`, `eurocircuits_6c`, `ipc_class_3`).
    #[arg(long, value_name = "ID", conflicts_with = "rules")]
    pub preset: Option<String>,

    /// Path to a custom `.toml` DRC rule deck / preset file.
    #[arg(long, value_name = "PATH", conflicts_with = "preset")]
    pub rules: Option<PathBuf>,

    /// Path to a `pcb-drc-waivers.toml` waiver file.
    #[arg(long, value_name = "PATH")]
    pub waivers: Option<PathBuf>,

    /// Output report format (`json`, `sarif`, or `markdown`).
    #[arg(long, value_enum, default_value_t = CheckFormat::Json)]
    pub format: CheckFormat,

    /// Write report to file instead of `stdout`.
    #[arg(short, long, value_name = "PATH")]
    pub output: Option<PathBuf>,

    /// Optional directory for cropped headless PNG thumbnails of top violations.
    #[arg(long, value_name = "DIR")]
    pub thumbnails_dir: Option<PathBuf>,

    /// Minimum unwaived finding severity that causes exit code `1`.
    #[arg(long, value_enum, default_value_t = FailOn::Error)]
    pub fail_on: FailOn,

    /// Skip CAM Intake Pre-Flight Audit checks (`PF001`–`PF023`).
    #[arg(long)]
    pub no_preflight: bool,

    /// Skip Geometric DRC checks (`DRC001`–`DRC054`).
    #[arg(long)]
    pub no_drc: bool,

    /// Include features outside the detected or overridden board profile during Geometric DRC.
    #[arg(long)]
    pub include_outside_profile: bool,

    /// Override the board profile from a `.gkproj` file's `[board_profile]` section.
    #[arg(long, value_name = "PATH")]
    pub profile_from: Option<PathBuf>,
}

/// Arguments for `pcb-cli diff <OLD> <NEW>`.
#[derive(Debug, Clone, Args)]
pub struct DiffArgs {
    /// Baseline revision (`Rev A`) directory, `.zip`/`.tgz`/`.tar.gz`/`.tar` archive (Gerber or ODB++), or file path.
    #[arg(value_name = "OLD")]
    pub old: PathBuf,

    /// Target revision (`Rev B`) directory, `.zip`/`.tgz`/`.tar.gz`/`.tar` archive (Gerber or ODB++), or file path.
    #[arg(value_name = "NEW")]
    pub new: PathBuf,

    /// Output report format (`json`, `sarif`, `markdown`, or `csv`).
    #[arg(long, value_enum, default_value_t = DiffFormat::Json)]
    pub format: DiffFormat,

    /// Write diff report to file instead of `stdout`.
    #[arg(short, long, value_name = "PATH")]
    pub output: Option<PathBuf>,

    /// Optional directory for headless PNG diff overview and cropped change thumbnails.
    #[arg(long, value_name = "DIR")]
    pub thumbnails_dir: Option<PathBuf>,

    /// Exit with code `1` if any geometric, layer, polarity, profile, or drill change is detected.
    #[arg(long)]
    pub fail_on_changes: bool,

    /// Override the board profile from a `.gkproj` file's `[board_profile]` section.
    #[arg(long, value_name = "PATH")]
    pub profile_from: Option<PathBuf>,
}

/// Arguments for `pcb-cli export <INPUT>...`.
#[derive(Debug, Clone, Args)]
pub struct ExportArgs {
    /// Board directory, `.zip`/`.tgz`/`.tar.gz`/`.tar` archive (Gerber or ODB++), or individual Gerber/Excellon file path(s).
    #[arg(required = true, num_args = 1.., value_name = "INPUT")]
    pub input: Vec<PathBuf>,

    /// Export format (`png` or `svg`); inferred from `--output` extension when omitted.
    #[arg(long, value_enum)]
    pub format: Option<ExportFormat>,

    /// Destination file path (required for `png`; defaults to `stdout` for `svg`).
    #[arg(short, long, value_name = "PATH")]
    pub output: Option<PathBuf>,

    /// Raster resolution in dots-per-inch for `png` export (default: `300`).
    #[arg(long, conflicts_with = "width")]
    pub dpi: Option<f32>,

    /// Explicit output pixel width for `png` export (height computed from board aspect ratio).
    #[arg(long, conflicts_with = "dpi")]
    pub width: Option<u32>,

    /// Which board side(s) to render (`top`, `bottom`, or `all`).
    #[arg(long, value_enum, default_value_t = ExportSide::All)]
    pub side: ExportSide,

    /// Rendering style (`cam` translucent X-Ray or `realistic` 2D PCB preview).
    #[arg(long, value_enum, default_value_t = ExportMode::Cam)]
    pub mode: ExportMode,

    /// Background fill preset (`dark`, `light`, or `transparent`).
    #[arg(long, value_enum, default_value_t = ExportBg::Dark)]
    pub bg: ExportBg,

    /// Override the board profile from a `.gkproj` file's `[board_profile]` section.
    #[arg(long, value_name = "PATH")]
    pub profile_from: Option<PathBuf>,
}

/// Arguments for `pcb-cli update [--check] [--yes]`.
#[derive(Debug, Clone, Args)]
pub struct UpdateArgs {
    /// Check whether a newer release is available without downloading or modifying the binary.
    #[arg(long)]
    pub check: bool,

    /// Skip the interactive confirmation prompt and install the update immediately.
    #[arg(short = 'y', long)]
    pub yes: bool,
}

/// Report format for `pcb-cli check`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckFormat {
    Json,
    Sarif,
    Markdown,
}

/// Minimum finding severity that triggers exit code `1` in `pcb-cli check`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailOn {
    Error,
    Warning,
}

/// Report format for `pcb-cli diff`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffFormat {
    Json,
    Sarif,
    Markdown,
    Csv,
}

/// Image / vector format for `pcb-cli export`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExportFormat {
    Png,
    Svg,
}

/// Board side selection for `pcb-cli export`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExportSide {
    Top,
    Bottom,
    All,
}

/// Visual rendering mode for `pcb-cli export`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExportMode {
    Cam,
    Realistic,
}

/// Background fill selection for `pcb-cli export`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExportBg {
    Dark,
    Light,
    Transparent,
}
