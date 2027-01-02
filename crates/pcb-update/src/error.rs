//! Error types for version checks, downloads, verification, and update application.

use std::io;
use std::path::PathBuf;

use thiserror::Error;

/// Unified error type for `pcb-update` operations.
#[derive(Debug, Error)]
pub enum UpdateError {
    /// Invalid semantic version string (expected `X.Y.Z` or `vX.Y.Z`).
    #[error("invalid version string '{0}'")]
    InvalidVersion(String),

    /// Rejected URL (must be a safe `https://` URL without whitespace, control chars, or shell metacharacters).
    #[error("invalid or unsafe URL '{0}'")]
    InvalidUrl(String),

    /// Network or HTTP transport error.
    #[error("network request failed: {0}")]
    Http(String),

    /// Malformed JSON payload returned by GitHub Releases API.
    #[error("failed to parse release metadata: {0}")]
    Json(#[from] serde_json::Error),

    /// Filesystem I/O error.
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),

    /// Archive extraction error (ZIP or tar.gz).
    #[error("archive extraction failed: {0}")]
    Archive(String),

    /// Target asset was not found in the GitHub release's asset list.
    #[error("release asset '{0}' not found in release")]
    AssetNotFound(String),

    /// `SHA256SUMS.txt` was not attached to the GitHub release.
    #[error("SHA256SUMS.txt not found in release assets")]
    ChecksumFileMissing,

    /// Target filename was not listed inside `SHA256SUMS.txt`.
    #[error("checksum entry for '{0}' missing from SHA256SUMS.txt")]
    ChecksumEntryMissing(String),

    /// Computed SHA-256 digest did not match `SHA256SUMS.txt`.
    #[error("SHA-256 mismatch for '{filename}': expected {expected}, got {actual}")]
    ChecksumMismatch {
        filename: String,
        expected: String,
        actual: String,
    },

    /// Operation was cancelled by the user.
    #[error("update cancelled")]
    Cancelled,

    /// Target install directory is not writable by the current user.
    #[error("install directory '{}' is not writable", .0.display())]
    NotWritable(PathBuf),

    /// Could not locate the updated executable inside the extracted archive.
    #[error("extracted archive did not contain executable '{0}'")]
    ExecutableNotFound(String),

    /// Platform or installer launch failure.
    #[error("failed to apply update: {0}")]
    ApplyFailed(String),
}
