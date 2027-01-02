//! Platform-safe update extraction, binary swap, rollback, relaunch, and `.old` cleanup.

use std::fs::{self, File};
use std::io;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

use flate2::read::GzDecoder;
use tar::Archive;
use zip::ZipArchive;

use crate::error::UpdateError;
use crate::install::{InstallKind, macos_app_bundle_dir};
use crate::version::ReleaseVersion;

/// Companion documentation files bundled alongside portable binaries.
const COMPANION_DOCS: &[&str] = &["LICENSE", "README.md", "LICENSE-LUCIDE"];

/// Outcome of applying a downloaded update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApplyOutcome {
    /// Installer or updated binary was launched; the current process should exit cleanly.
    Restarting,
    /// CLI executable was replaced in-place; the caller should print confirmation and exit 0.
    UpdatedInPlace,
    /// Verified installer (e.g. macOS `.dmg`) was opened for user completion.
    OpenedInstaller(PathBuf),
    /// In-place update is not supported or install directory is read-only; open release URL.
    OpenBrowserFallback { url: String, reason: String },
}

/// Prefix used for temporary update staging directories in `std::env::temp_dir()`.
const STAGING_DIR_PREFIX: &str = "gerberkit-update-v";

/// Deterministic staging directory inside the OS temp directory for a target version.
pub fn staging_dir_for_version(version: ReleaseVersion) -> PathBuf {
    std::env::temp_dir().join(format!("{STAGING_DIR_PREFIX}{version}"))
}

/// Remove a staging directory best-effort (silently ignores errors).
pub fn cleanup_staging_dir(staging_dir: &Path) {
    let _ = fs::remove_dir_all(staging_dir);
}

/// Silently remove any leftover `gerberkit-update-v*` staging directories in `temp_dir`.
pub fn cleanup_stale_staging_dirs() {
    let temp = std::env::temp_dir();
    let Ok(entries) = fs::read_dir(&temp) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if let Some(s) = name.to_str()
            && s.starts_with(STAGING_DIR_PREFIX)
        {
            let path = entry.path();
            if path.is_dir() {
                let _ = fs::remove_dir_all(&path);
            }
        }
    }
}

/// Silently remove any leftover `<current_exe>.old` binary left by a prior Windows portable/CLI
/// swap, as well as any stale `gerberkit-update-v*` staging directories in `temp_dir`.
pub fn cleanup_old_executables() {
    if let Ok(exe) = std::env::current_exe() {
        cleanup_old_executable_for(&exe);
    }
    cleanup_stale_staging_dirs();
}

/// Silently remove `<exe_path>.old` if it exists.
pub fn cleanup_old_executable_for(exe_path: &Path) {
    let old_path = old_executable_path(exe_path);
    if old_path.is_file() {
        let _ = fs::remove_file(&old_path);
    }
}

fn old_executable_path(exe_path: &Path) -> PathBuf {
    let mut os_str = exe_path.as_os_str().to_os_string();
    os_str.push(".old");
    PathBuf::from(os_str)
}

/// Validate that an archive member path contains no traversal (`..`), root, or drive prefix.
///
/// Returns `Ok(None)` for benign `"."` entries, `Ok(Some(clean_path))` for normal relative paths,
/// and `Err(UpdateError::Archive)` for unsafe traversal or absolute paths.
fn sanitize_archive_path(rel: &Path) -> Result<Option<PathBuf>, UpdateError> {
    let mut out = PathBuf::new();
    for comp in rel.components() {
        match comp {
            Component::Normal(part) => out.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(UpdateError::Archive(format!(
                    "unsafe archive path: '{}'",
                    rel.display()
                )));
            }
        }
    }
    if out.as_os_str().is_empty() {
        Ok(None)
    } else {
        Ok(Some(out))
    }
}

/// Extract a `.zip` archive safely into `dest_dir` (rejecting path traversal and symlink entries).
pub fn extract_zip(archive_path: &Path, dest_dir: &Path) -> Result<(), UpdateError> {
    let file = File::open(archive_path)?;
    let mut archive = ZipArchive::new(file).map_err(|e| UpdateError::Archive(e.to_string()))?;
    fs::create_dir_all(dest_dir)?;

    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| UpdateError::Archive(e.to_string()))?;
        if entry.is_symlink() {
            return Err(UpdateError::Archive(format!(
                "symlink entry rejected in zip archive: '{}'",
                entry.name().unwrap_or_default()
            )));
        }
        let Some(raw_path) = entry.enclosed_name() else {
            return Err(UpdateError::Archive(format!(
                "unsafe path in zip archive: '{}'",
                entry.name().unwrap_or_default()
            )));
        };
        let Some(rel) = sanitize_archive_path(&raw_path)? else {
            continue;
        };
        let out_path = dest_dir.join(rel);
        if entry.is_dir() {
            fs::create_dir_all(&out_path)?;
        } else {
            if let Some(parent) = out_path.parent() {
                fs::create_dir_all(parent)?;
            }
            let mut out_file = File::create(&out_path)?;
            io::copy(&mut entry, &mut out_file)?;
            #[cfg(unix)]
            if let Some(mode) = entry.unix_mode() {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(&out_path, fs::Permissions::from_mode(mode));
            }
        }
    }
    Ok(())
}

/// Extract a `.tar.gz` archive safely into `dest_dir` (rejecting path traversal and symlinks).
pub fn extract_tar_gz(archive_path: &Path, dest_dir: &Path) -> Result<(), UpdateError> {
    let file = File::open(archive_path)?;
    let gz = GzDecoder::new(file);
    let mut archive = Archive::new(gz);
    fs::create_dir_all(dest_dir)?;

    for entry_res in archive
        .entries()
        .map_err(|e| UpdateError::Archive(e.to_string()))?
    {
        let mut entry = entry_res.map_err(|e| UpdateError::Archive(e.to_string()))?;
        let raw_path = entry
            .path()
            .map_err(|e| UpdateError::Archive(e.to_string()))?
            .into_owned();
        let entry_type = entry.header().entry_type();
        if entry_type.is_symlink() || entry_type.is_hard_link() {
            return Err(UpdateError::Archive(format!(
                "link entry rejected in tar archive: '{}'",
                raw_path.display()
            )));
        }
        let Some(rel) = sanitize_archive_path(&raw_path)? else {
            continue;
        };
        let out_path = dest_dir.join(rel);
        if entry_type.is_dir() {
            fs::create_dir_all(&out_path)?;
        } else if entry_type.is_file() {
            if let Some(parent) = out_path.parent() {
                fs::create_dir_all(parent)?;
            }
            let mut out_file = File::create(&out_path)?;
            io::copy(&mut entry, &mut out_file)?;
            #[cfg(unix)]
            if let Ok(mode) = entry.header().mode() {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(&out_path, fs::Permissions::from_mode(mode));
            }
        }
    }
    Ok(())
}

/// Locate the directory containing `exe_name` inside `extracted_dir` (either directly in
/// `extracted_dir` or one level down in a single top-level wrapper folder).
fn find_extracted_root(extracted_dir: &Path, exe_name: &str) -> Option<PathBuf> {
    if extracted_dir.join(exe_name).is_file() {
        return Some(extracted_dir.to_path_buf());
    }
    let entries = fs::read_dir(extracted_dir).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() && path.join(exe_name).is_file() {
            return Some(path);
        }
    }
    None
}

/// Check whether `dir` is writable by creating and immediately removing a tiny probe file.
pub fn is_dir_writable(dir: &Path) -> bool {
    let probe = dir.join(format!(".gerberkit_write_probe_{}", std::process::id()));
    match File::create(&probe) {
        Ok(f) => {
            drop(f);
            let _ = fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

fn swap_windows_exe_with<F>(dst_exe: &Path, copy_fn: F) -> Result<(), UpdateError>
where
    F: FnOnce(&Path) -> io::Result<()>,
{
    let old_exe = old_executable_path(dst_exe);
    if old_exe.exists() {
        let _ = fs::remove_file(&old_exe);
    }
    let moved_existing = if dst_exe.exists() {
        fs::rename(dst_exe, &old_exe)?;
        true
    } else {
        false
    };

    if let Err(copy_err) = copy_fn(dst_exe) {
        if moved_existing {
            let _ = fs::rename(&old_exe, dst_exe);
        }
        return Err(UpdateError::Io(copy_err));
    }
    Ok(())
}

/// Swap the executable and companion documentation files from `extracted_dir` into `install_dir`.
///
/// Never modifies `data/` or `portable` / `portable.txt`.
/// On Windows (`is_windows == true`), renames the running executable to `.old` first and rolls
/// back if copying the new executable fails.
/// On Unix (`is_windows == false`), writes a sibling temp file and atomically renames it over the
/// target executable with mode `0o755`.
pub fn swap_portable_files(
    extracted_dir: &Path,
    install_dir: &Path,
    exe_name: &str,
    is_windows: bool,
) -> Result<PathBuf, UpdateError> {
    let src_root = find_extracted_root(extracted_dir, exe_name)
        .ok_or_else(|| UpdateError::ExecutableNotFound(exe_name.to_owned()))?;
    let src_exe = src_root.join(exe_name);
    let dst_exe = install_dir.join(exe_name);

    if is_windows {
        swap_windows_exe_with(&dst_exe, |dst| fs::copy(&src_exe, dst).map(|_| ()))?;
    } else {
        let tmp_exe = install_dir.join(format!(".{exe_name}.update.tmp"));
        if let Err(err) = fs::copy(&src_exe, &tmp_exe) {
            let _ = fs::remove_file(&tmp_exe);
            return Err(UpdateError::Io(err));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&tmp_exe, fs::Permissions::from_mode(0o755));
        }
        if let Err(err) = fs::rename(&tmp_exe, &dst_exe) {
            let _ = fs::remove_file(&tmp_exe);
            return Err(UpdateError::Io(err));
        }
    }

    // Update companion docs if present in the release archive (never touch `data/` or `portable`).
    for doc in COMPANION_DOCS {
        let src_doc = src_root.join(doc);
        if src_doc.is_file() {
            let _ = fs::copy(&src_doc, install_dir.join(doc));
        }
    }

    Ok(dst_exe)
}

/// Apply a verified downloaded update according to `kind`.
pub fn apply_downloaded_update(
    kind: InstallKind,
    downloaded_path: &Path,
    staging_dir: &Path,
    exe_path: &Path,
    release_url: &str,
    relaunch: bool,
) -> Result<ApplyOutcome, UpdateError> {
    match kind {
        InstallKind::LinuxSystemPackage => Ok(ApplyOutcome::OpenBrowserFallback {
            url: release_url.to_owned(),
            reason: "System package installations (.deb/.rpm) must be updated via the package manager or release download.".to_owned(),
        }),
        InstallKind::DevBuild => Ok(ApplyOutcome::OpenBrowserFallback {
            url: release_url.to_owned(),
            reason: "Development builds inside target/ are never overwritten automatically.".to_owned(),
        }),
        InstallKind::WindowsInstaller => {
            Command::new(downloaded_path)
                .args(["/SILENT", "/CLOSEAPPLICATIONS", "/RESTARTAPPLICATIONS"])
                .spawn()
                .map_err(|e| UpdateError::ApplyFailed(format!("failed to launch installer: {e}")))?;
            Ok(ApplyOutcome::Restarting)
        }
        InstallKind::WindowsPortable => {
            let install_dir = exe_path
                .parent()
                .ok_or_else(|| UpdateError::ApplyFailed("cannot resolve install directory".into()))?;
            if !is_dir_writable(install_dir) {
                return Ok(ApplyOutcome::OpenBrowserFallback {
                    url: release_url.to_owned(),
                    reason: format!("Install directory '{}' is read-only.", install_dir.display()),
                });
            }
            let extracted_dir = staging_dir.join("extracted");
            let _ = fs::remove_dir_all(&extracted_dir);
            extract_zip(downloaded_path, &extracted_dir)?;
            let exe_name = exe_path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("gerberkit.exe");
            let new_exe = swap_portable_files(&extracted_dir, install_dir, exe_name, true)?;
            if relaunch {
                let _ = Command::new(&new_exe).spawn();
            }
            Ok(ApplyOutcome::Restarting)
        }
        InstallKind::MacOsPortable => {
            let install_dir = exe_path
                .parent()
                .ok_or_else(|| UpdateError::ApplyFailed("cannot resolve install directory".into()))?;
            if !is_dir_writable(install_dir) {
                return Ok(ApplyOutcome::OpenBrowserFallback {
                    url: release_url.to_owned(),
                    reason: format!("Install directory '{}' is read-only.", install_dir.display()),
                });
            }
            let extracted_dir = staging_dir.join("extracted");
            let _ = fs::remove_dir_all(&extracted_dir);
            extract_zip(downloaded_path, &extracted_dir)?;
            let exe_name = exe_path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("gerberkit");
            let new_exe = swap_portable_files(&extracted_dir, install_dir, exe_name, false)?;
            if relaunch {
                let _ = Command::new(&new_exe).spawn();
            }
            Ok(ApplyOutcome::Restarting)
        }
        InstallKind::MacOsApp => {
            // If the .app bundle parent is writable we could mount via hdiutil, or open the verified .dmg
            // in Finder so macOS Gatekeeper/drag-install works reliably without privilege escalation.
            let _ = macos_app_bundle_dir(exe_path);
            #[cfg(target_os = "macos")]
            {
                Command::new("open")
                    .arg(downloaded_path)
                    .spawn()
                    .map_err(|e| UpdateError::ApplyFailed(format!("failed to open .dmg: {e}")))?;
            }
            Ok(ApplyOutcome::OpenedInstaller(downloaded_path.to_path_buf()))
        }
        InstallKind::LinuxAppImage => {
            let target_path = std::env::var_os("APPIMAGE")
                .map(PathBuf::from)
                .unwrap_or_else(|| exe_path.to_path_buf());
            let target_dir = target_path
                .parent()
                .ok_or_else(|| UpdateError::ApplyFailed("cannot resolve AppImage directory".into()))?;
            if !is_dir_writable(target_dir) {
                return Ok(ApplyOutcome::OpenBrowserFallback {
                    url: release_url.to_owned(),
                    reason: format!("AppImage directory '{}' is read-only.", target_dir.display()),
                });
            }
            let tmp_path = target_dir.join(format!(
                ".gerberkit.AppImage.update.{}",
                std::process::id()
            ));
            fs::copy(downloaded_path, &tmp_path)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o755));
            }
            if let Err(err) = fs::rename(&tmp_path, &target_path) {
                let _ = fs::remove_file(&tmp_path);
                return Err(UpdateError::Io(err));
            }
            if relaunch {
                let _ = Command::new(&target_path).spawn();
            }
            Ok(ApplyOutcome::Restarting)
        }
        InstallKind::LinuxPortable => {
            let install_dir = exe_path
                .parent()
                .ok_or_else(|| UpdateError::ApplyFailed("cannot resolve install directory".into()))?;
            if !is_dir_writable(install_dir) {
                return Ok(ApplyOutcome::OpenBrowserFallback {
                    url: release_url.to_owned(),
                    reason: format!("Install directory '{}' is read-only.", install_dir.display()),
                });
            }
            let extracted_dir = staging_dir.join("extracted");
            let _ = fs::remove_dir_all(&extracted_dir);
            extract_tar_gz(downloaded_path, &extracted_dir)?;
            let exe_name = exe_path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("gerberkit");
            let new_exe = swap_portable_files(&extracted_dir, install_dir, exe_name, false)?;
            if relaunch {
                let _ = Command::new(&new_exe).spawn();
            }
            Ok(ApplyOutcome::Restarting)
        }
        InstallKind::CliStandalone => {
            let install_dir = exe_path
                .parent()
                .ok_or_else(|| UpdateError::ApplyFailed("cannot resolve CLI directory".into()))?;
            if !is_dir_writable(install_dir) {
                return Err(UpdateError::NotWritable(install_dir.to_path_buf()));
            }
            let extracted_dir = staging_dir.join("extracted");
            let _ = fs::remove_dir_all(&extracted_dir);
            let is_zip = downloaded_path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("zip"));
            if is_zip {
                extract_zip(downloaded_path, &extracted_dir)?;
            } else {
                extract_tar_gz(downloaded_path, &extracted_dir)?;
            }
            let is_windows = cfg!(windows);
            let default_name = if is_windows { "pcb-cli.exe" } else { "pcb-cli" };
            let exe_name = exe_path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(default_name);
            swap_portable_files(&extracted_dir, install_dir, exe_name, is_windows)?;
            Ok(ApplyOutcome::UpdatedInPlace)
        }
    }
}

/// Strictly validate that `url` is a safe `https://` URL free of whitespace, control characters,
/// and shell metacharacters.
pub fn validate_https_url(url: &str) -> Result<(), UpdateError> {
    let Some(rest) = url.strip_prefix("https://") else {
        return Err(UpdateError::InvalidUrl(url.to_owned()));
    };
    if rest.is_empty() || rest.starts_with('/') {
        return Err(UpdateError::InvalidUrl(url.to_owned()));
    }
    for ch in url.chars() {
        if ch.is_whitespace()
            || ch.is_control()
            || matches!(
                ch,
                '&' | '|' | '^' | '%' | '>' | '<' | '(' | ')' | '"' | '\'' | '`' | ';' | '$'
            )
        {
            return Err(UpdateError::InvalidUrl(url.to_owned()));
        }
    }
    Ok(())
}

/// Open a validated HTTPS release URL in the user's default web browser without invoking a shell.
pub fn open_url_in_browser(url: &str) -> Result<(), UpdateError> {
    validate_https_url(url)?;
    #[cfg(target_os = "windows")]
    {
        Command::new("rundll32.exe")
            .args(["url.dll,FileProtocolHandler", url])
            .spawn()?;
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        Command::new("open").arg(url).spawn()?;
        Ok(())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        Command::new("xdg-open").arg(url).spawn()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;
    use std::sync::atomic::{AtomicU64, Ordering};
    use zip::ZipWriter;
    use zip::write::SimpleFileOptions;

    fn make_temp_dir(label: &str) -> PathBuf {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "gk_update_apply_{label}_{}_{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn windows_portable_swap_preserves_data_and_portable_marker_and_cleans_old() {
        let root = make_temp_dir("win_portable");
        let install = root.join("install");
        let staging = root.join("staging");
        fs::create_dir_all(install.join("data")).unwrap();
        fs::create_dir_all(&staging).unwrap();

        fs::write(install.join("gerberkit.exe"), b"OLD_BINARY").unwrap();
        fs::write(install.join("portable"), b"").unwrap();
        fs::write(install.join("data").join("config.toml"), b"theme = 'dark'").unwrap();

        // Build a release ZIP with a top-level folder
        let zip_path = staging.join("gerberkit-v0.2.0-x86_64-windows-portable.zip");
        {
            let f = File::create(&zip_path).unwrap();
            let mut zw = ZipWriter::new(f);
            let opts = SimpleFileOptions::default();
            zw.start_file("gerberkit-portable/gerberkit.exe", opts)
                .unwrap();
            zw.write_all(b"NEW_BINARY_V020").unwrap();
            zw.start_file("gerberkit-portable/LICENSE", opts).unwrap();
            zw.write_all(b"AGPL-3.0").unwrap();
            // Even if archive contains a portable marker, existing user data must stay intact
            zw.start_file("gerberkit-portable/portable", opts).unwrap();
            zw.write_all(b"SHOULD_NOT_OVERWRITE").unwrap();
            zw.finish().unwrap();
        }

        let outcome = apply_downloaded_update(
            InstallKind::WindowsPortable,
            &zip_path,
            &staging,
            &install.join("gerberkit.exe"),
            "https://example.invalid/release",
            false,
        )
        .unwrap();
        assert_eq!(outcome, ApplyOutcome::Restarting);

        // New binary in place, old renamed to .old, user data & portable preserved
        assert_eq!(
            fs::read(install.join("gerberkit.exe")).unwrap(),
            b"NEW_BINARY_V020"
        );
        assert_eq!(
            fs::read(install.join("gerberkit.exe.old")).unwrap(),
            b"OLD_BINARY"
        );
        assert_eq!(fs::read(install.join("portable")).unwrap(), b"");
        assert_eq!(
            fs::read(install.join("data").join("config.toml")).unwrap(),
            b"theme = 'dark'"
        );
        assert_eq!(fs::read(install.join("LICENSE")).unwrap(), b"AGPL-3.0");

        // Startup cleanup removes .old
        cleanup_old_executable_for(&install.join("gerberkit.exe"));
        assert!(!install.join("gerberkit.exe.old").exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn windows_swap_rolls_back_on_copy_failure() {
        let root = make_temp_dir("rollback");
        let install = root.join("install");
        fs::create_dir_all(&install).unwrap();

        let dst_exe = install.join("gerberkit.exe");
        fs::write(&dst_exe, b"ORIGINAL_BIN").unwrap();

        let err = swap_windows_exe_with(&dst_exe, |_| {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "simulated write failure",
            ))
        })
        .unwrap_err();
        assert!(matches!(err, UpdateError::Io(_)));
        // Original binary must be restored from `.old`, and `.old` must be gone.
        assert_eq!(fs::read(&dst_exe).unwrap(), b"ORIGINAL_BIN");
        assert!(!old_executable_path(&dst_exe).exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn unix_style_atomic_swap_replaces_binary_and_preserves_data() {
        let root = make_temp_dir("unix_swap");
        let install = root.join("install");
        let extracted = root.join("extracted");
        fs::create_dir_all(install.join("data")).unwrap();
        fs::create_dir_all(&extracted).unwrap();

        fs::write(install.join("gerberkit"), b"OLD_UNIX_BIN").unwrap();
        fs::write(install.join("portable"), b"").unwrap();
        fs::write(install.join("data").join("session.gkproj"), b"saved").unwrap();
        fs::write(extracted.join("gerberkit"), b"NEW_UNIX_BIN").unwrap();

        let new_exe = swap_portable_files(&extracted, &install, "gerberkit", false).unwrap();
        assert_eq!(new_exe, install.join("gerberkit"));
        assert_eq!(fs::read(&new_exe).unwrap(), b"NEW_UNIX_BIN");
        assert_eq!(
            fs::read(install.join("data").join("session.gkproj")).unwrap(),
            b"saved"
        );
        assert!(!install.join(".gerberkit.update.tmp").exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn url_validation_accepts_github_https_and_rejects_malicious_urls() {
        assert!(
            validate_https_url("https://github.com/anderswb/GerberKit/releases/tag/v0.2.0").is_ok()
        );
        assert!(validate_https_url("https://abrandtconsult.dk/gerberkit/downloads.html").is_ok());

        for bad in [
            "http://github.com/anderswb/GerberKit/releases",
            "file:///C:/Windows/System32/calc.exe",
            "https://",
            "https:///path",
            "https://example.com/?a=1&calc.exe",
            "https://example.com/a|b",
            "https://example.com/a;id",
            "https://example.com/$(whoami)",
            "https://example.com/`id`",
            "https://example.com/path\ncalc.exe",
            "https://example.com/path\r\n",
            "https://example.com/path with space",
            "https://example.com/a%20b",
            "https://example.com/\"quoted\"",
        ] {
            assert!(
                matches!(validate_https_url(bad), Err(UpdateError::InvalidUrl(_))),
                "expected '{bad}' to be rejected"
            );
        }
    }

    #[test]
    fn extract_zip_rejects_path_traversal() {
        let root = make_temp_dir("zip_traversal");
        let zip_path = root.join("evil.zip");
        let out_dir = root.join("out");
        {
            let f = File::create(&zip_path).unwrap();
            let mut zw = ZipWriter::new(f);
            let opts = SimpleFileOptions::default();
            zw.start_file("../escaped.txt", opts).unwrap();
            zw.write_all(b"evil").unwrap();
            zw.finish().unwrap();
        }
        let err = extract_zip(&zip_path, &out_dir).unwrap_err();
        assert!(matches!(err, UpdateError::Archive(_)));
        assert!(!root.join("escaped.txt").exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn extract_tar_gz_rejects_path_traversal() {
        use flate2::Compression;
        use flate2::write::GzEncoder;

        let root = make_temp_dir("tar_traversal");
        let tgz_path = root.join("evil.tar.gz");
        let out_dir = root.join("out");
        {
            let f = File::create(&tgz_path).unwrap();
            let gz = GzEncoder::new(f, Compression::default());
            let mut builder = tar::Builder::new(gz);
            let data = b"evil";
            let mut header = tar::Header::new_gnu();
            header.set_size(data.len() as u64);
            header.set_mode(0o644);
            header.set_entry_type(tar::EntryType::Regular);
            // Write raw `../escaped.txt` path into tar header bytes (bypassing builder's check)
            let name_bytes = b"../escaped.txt";
            header.as_gnu_mut().unwrap().name[..name_bytes.len()].copy_from_slice(name_bytes);
            header.set_cksum();
            builder.append(&header, &data[..]).unwrap();
            builder.into_inner().unwrap().finish().unwrap();
        }
        let err = extract_tar_gz(&tgz_path, &out_dir).unwrap_err();
        assert!(matches!(err, UpdateError::Archive(_)));
        assert!(!root.join("escaped.txt").exists());

        let _ = fs::remove_dir_all(&root);
    }
}
