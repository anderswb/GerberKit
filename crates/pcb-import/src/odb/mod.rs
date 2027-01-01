//! ODB++ product model container, compression, and metadata parsers.
//!
//! Phase 1 provides:
//! - [`lzw::decompress_z`] — pure-Rust Unix `.Z` (LZW `0x1f 0x9d`) decoder
//! - [`OdbVfs`] — virtual filesystem over directories, `.zip`, `.tgz`/`.tar.gz`/`.tar`
//!   with root detection (`matrix/matrix`) and transparent `.Z`/`.gz` decompression
//! - [`structured::parse_structured`] — `KEY=VAL` + `SECTION { ... }` structured text parser
//! - [`MiscInfo`], [`Matrix`], [`StepHeader`] — `misc/info`, `matrix/matrix`, and `stephdr` parsers
//! - [`OdbJob`] — top-level Phase 1 container bundling VFS + parsed metadata

pub mod lzw;
pub mod matrix;
pub mod structured;
pub mod vfs;

use std::collections::BTreeMap;
use std::path::Path;

use thiserror::Error;

pub use lzw::{LzwError, decompress_z};
pub use matrix::{
    Matrix, MatrixContext, MatrixLayer, MatrixLayerType, MatrixStep, MiscInfo, OdbUnits,
    StepHeader, StepRepeat, parse_matrix, parse_misc_info, parse_step_header,
};
pub use structured::{StructuredDoc, StructuredSection, parse_structured};
pub use vfs::OdbVfs;

/// Errors returned while opening or reading an ODB++ container.
#[derive(Debug, Error)]
pub enum OdbError {
    #[error("I/O error reading '{path}': {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("ZIP archive error: {0}")]
    Zip(#[from] zip::result::ZipError),
    #[error("LZW (.Z) decompression error in '{path}': {source}")]
    Lzw {
        path: String,
        #[source]
        source: LzwError,
    },
    #[error("no ODB++ product model found (missing matrix/matrix)")]
    MissingMatrix,
    #[error("unsupported ODB++ container format: '{0}'")]
    UnsupportedContainer(String),
}

/// Opened ODB++ job with its virtual filesystem and parsed product-model metadata.
#[derive(Debug, Clone)]
pub struct OdbJob {
    pub vfs: OdbVfs,
    pub info: MiscInfo,
    pub matrix: Matrix,
    /// Parsed `steps/<step>/stephdr` keyed by lowercased step name.
    pub step_headers: BTreeMap<String, StepHeader>,
}

impl OdbJob {
    /// Open an ODB++ job from a filesystem path (unpacked directory, `.zip`, `.tgz`, `.tar.gz`, or `.tar`).
    pub fn open_path(path: &Path) -> Result<Self, OdbError> {
        let vfs = OdbVfs::from_path(path)?;
        Self::open_vfs(vfs)
    }

    /// Open an ODB++ job from an already-constructed [`OdbVfs`].
    pub fn open_vfs(vfs: OdbVfs) -> Result<Self, OdbError> {
        let info = match vfs.read_text("misc/info")? {
            Some(text) => parse_misc_info(&text),
            None => MiscInfo::default(),
        };

        let matrix_text = vfs
            .read_text("matrix/matrix")?
            .ok_or(OdbError::MissingMatrix)?;
        let matrix = parse_matrix(&matrix_text);

        let default_units = info.default_units();
        let mut step_headers = BTreeMap::new();
        for step in &matrix.steps {
            let key = step.name.to_ascii_lowercase();
            let hdr_path = format!("steps/{key}/stephdr");
            if let Some(text) = vfs.read_text(&hdr_path)? {
                step_headers.insert(key, parse_step_header(&text, default_units));
            }
        }

        Ok(Self {
            vfs,
            info,
            matrix,
            step_headers,
        })
    }

    /// Lookup the parsed `stephdr` for a step name (case-insensitive).
    pub fn step_header(&self, step_name: &str) -> Option<&StepHeader> {
        self.step_headers.get(&step_name.to_ascii_lowercase())
    }
}
