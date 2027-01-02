//! Shared version-check, SHA-256 verification, and self-update core for GerberKit.
//!
//! Used by both the desktop application (`pcb-ui`) and the opt-in CLI updater (`pcb-cli update`).
//! This crate intentionally has zero `egui` or `wgpu` dependencies.

pub mod apply;
pub mod config;
pub mod download;
pub mod error;
pub mod github;
pub mod install;
pub mod sha256;
pub mod version;

pub use apply::{
    ApplyOutcome, apply_downloaded_update, cleanup_old_executable_for, cleanup_old_executables,
    cleanup_staging_dir, cleanup_stale_staging_dirs, extract_tar_gz, extract_zip, is_dir_writable,
    open_url_in_browser, staging_dir_for_version, swap_portable_files, validate_https_url,
};
pub use config::{UPDATE_CHECK_INTERVAL_SECS, UpdatesConfig, now_epoch_secs};
pub use download::{DownloadProgress, download_and_verify, download_file, fetch_text};
pub use error::UpdateError;
pub use github::{
    GITHUB_LATEST_RELEASE_URL, GITHUB_RELEASES_PAGE_URL, ReleaseAsset, ReleaseInfo,
    check_for_update, fetch_latest_release, parse_github_release_json,
};
pub use install::{
    InstallKind, TargetOs, detect_cli_install_kind, detect_desktop_install_kind,
    detect_install_kind_for,
};
pub use sha256::{Sha256, hash_bytes, hash_file, parse_sha256sums, verify_file_sha256};
pub use version::ReleaseVersion;
