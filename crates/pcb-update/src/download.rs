//! Streaming asset download with progress callbacks, cooperative cancellation, and SHA-256 check.

use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use ureq::tls::{TlsConfig, TlsProvider};

use crate::apply::cleanup_staging_dir;
use crate::error::UpdateError;
use crate::github::{ReleaseInfo, ensure_tls_provider, metadata_agent};
use crate::sha256::verify_file_sha256;

/// Progress snapshot reported during an asset download.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DownloadProgress {
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
}

impl DownloadProgress {
    /// Percentage `0..=100` if `total_bytes` is known and non-zero.
    pub fn percent(&self) -> Option<u8> {
        let total = self.total_bytes?;
        if total == 0 {
            return None;
        }
        let pct = ((self.downloaded_bytes.saturating_mul(100)) / total).min(100);
        Some(pct as u8)
    }
}

fn download_agent() -> ureq::Agent {
    ensure_tls_provider();
    let tls = TlsConfig::builder().provider(TlsProvider::Rustls).build();
    let config = ureq::Agent::config_builder()
        .tls_config(tls)
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_recv_response(Some(Duration::from_secs(30)))
        .build();
    ureq::Agent::new_with_config(config)
}

/// Download a small UTF-8 text asset (such as `SHA256SUMS.txt`).
pub fn fetch_text(url: &str, user_agent: &str) -> Result<String, UpdateError> {
    let agent = metadata_agent();
    let mut resp = agent
        .get(url)
        .header("User-Agent", user_agent)
        .call()
        .map_err(|e| UpdateError::Http(e.to_string()))?;
    resp.body_mut()
        .read_to_string()
        .map_err(|e| UpdateError::Http(e.to_string()))
}

/// Stream a remote URL to `dest` in 64 KiB chunks, checking `cancel` on every chunk.
///
/// Deletes any partial file if cancelled or if a network/I/O error occurs.
pub fn download_file(
    url: &str,
    dest: &Path,
    user_agent: &str,
    cancel: &AtomicBool,
    mut on_progress: impl FnMut(DownloadProgress),
) -> Result<u64, UpdateError> {
    if cancel.load(Ordering::Acquire) {
        return Err(UpdateError::Cancelled);
    }

    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }

    let agent = download_agent();
    let mut resp = agent
        .get(url)
        .header("User-Agent", user_agent)
        .call()
        .map_err(|e| UpdateError::Http(e.to_string()))?;

    let total_bytes = resp
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<u64>().ok());

    let mut file = File::create(dest)?;
    let mut reader = resp.body_mut().as_reader();
    let mut buf = [0u8; 64 * 1024];
    let mut downloaded: u64 = 0;

    on_progress(DownloadProgress {
        downloaded_bytes: 0,
        total_bytes,
    });

    let result: Result<u64, UpdateError> = (|| {
        loop {
            if cancel.load(Ordering::Acquire) {
                return Err(UpdateError::Cancelled);
            }
            let n = reader
                .read(&mut buf)
                .map_err(|e| UpdateError::Http(e.to_string()))?;
            if n == 0 {
                break;
            }
            file.write_all(&buf[..n])?;
            downloaded = downloaded.saturating_add(n as u64);
            on_progress(DownloadProgress {
                downloaded_bytes: downloaded,
                total_bytes,
            });
        }
        file.flush()?;
        Ok(downloaded)
    })();

    if result.is_err() {
        drop(file);
        let _ = fs::remove_file(dest);
    }

    result
}

/// Download `asset_name` and `SHA256SUMS.txt` from `release`, then strictly verify SHA-256.
///
/// Calls `on_verifying` right before fetching `SHA256SUMS.txt` and computing the digest.
/// Deletes the downloaded file and cleans up `staging_dir` on cancellation or checksum failure.
pub fn download_and_verify(
    release: &ReleaseInfo,
    asset_name: &str,
    staging_dir: &Path,
    user_agent: &str,
    cancel: &AtomicBool,
    on_progress: impl FnMut(DownloadProgress),
    mut on_verifying: impl FnMut(),
) -> Result<PathBuf, UpdateError> {
    let asset = release
        .find_asset(asset_name)
        .ok_or_else(|| UpdateError::AssetNotFound(asset_name.to_owned()))?;
    let sums_asset = release
        .find_asset("SHA256SUMS.txt")
        .ok_or(UpdateError::ChecksumFileMissing)?;

    fs::create_dir_all(staging_dir)?;
    let dest_path = staging_dir.join(asset_name);

    if let Err(err) = download_file(
        &asset.browser_download_url,
        &dest_path,
        user_agent,
        cancel,
        on_progress,
    ) {
        cleanup_staging_dir(staging_dir);
        return Err(err);
    }

    if cancel.load(Ordering::Acquire) {
        cleanup_staging_dir(staging_dir);
        return Err(UpdateError::Cancelled);
    }

    on_verifying();

    let sums_text = match fetch_text(&sums_asset.browser_download_url, user_agent) {
        Ok(text) => text,
        Err(err) => {
            cleanup_staging_dir(staging_dir);
            return Err(err);
        }
    };

    if cancel.load(Ordering::Acquire) {
        cleanup_staging_dir(staging_dir);
        return Err(UpdateError::Cancelled);
    }

    if let Err(err) = verify_file_sha256(&dest_path, asset_name, &sums_text) {
        cleanup_staging_dir(staging_dir);
        return Err(err);
    }

    if cancel.load(Ordering::Acquire) {
        cleanup_staging_dir(staging_dir);
        return Err(UpdateError::Cancelled);
    }

    Ok(dest_path)
}
