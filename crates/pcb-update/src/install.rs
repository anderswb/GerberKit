//! Runtime install flavor detection (`InstallKind`) and release asset mapping.

use std::path::{Component, Path};

use crate::version::ReleaseVersion;

/// Target OS family for platform classification and asset naming.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetOs {
    Windows,
    MacOs,
    Linux,
}

impl TargetOs {
    /// Current host operating system.
    #[inline]
    pub const fn current() -> Self {
        #[cfg(target_os = "windows")]
        {
            Self::Windows
        }
        #[cfg(target_os = "macos")]
        {
            Self::MacOs
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        {
            Self::Linux
        }
    }
}

/// Detected installation flavor for the running GerberKit binary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallKind {
    WindowsInstaller,
    WindowsPortable,
    MacOsApp,
    MacOsPortable,
    LinuxAppImage,
    LinuxPortable,
    LinuxSystemPackage,
    CliStandalone,
    DevBuild,
}

impl InstallKind {
    /// Returns `true` when updates should open the GitHub Release page in the user's browser
    /// instead of attempting an in-place replacement.
    #[inline]
    pub const fn is_browser_fallback(self) -> bool {
        matches!(self, Self::LinuxSystemPackage | Self::DevBuild)
    }

    /// Return the exact GitHub Release asset filename matching `docs/RELEASING.md` for this
    /// install kind and OS, or `None` for browser-fallback kinds.
    pub fn asset_filename(self, version: ReleaseVersion, os: TargetOs) -> Option<String> {
        let v = version.tag_name();
        match self {
            Self::WindowsInstaller => Some(format!("gerberkit-{v}-x86_64-windows-setup.exe")),
            Self::WindowsPortable => Some(format!("gerberkit-{v}-x86_64-windows-portable.zip")),
            Self::MacOsApp => Some(format!("gerberkit-{v}-macos-universal.dmg")),
            Self::MacOsPortable => Some(format!("gerberkit-{v}-macos-universal-portable.zip")),
            Self::LinuxAppImage => Some(format!("gerberkit-{v}-x86_64-linux.AppImage")),
            Self::LinuxPortable => Some(format!("gerberkit-{v}-x86_64-linux-portable.tar.gz")),
            Self::CliStandalone => match os {
                TargetOs::Windows => Some(format!("pcb-cli-{v}-x86_64-windows.zip")),
                TargetOs::MacOs => Some(format!("pcb-cli-{v}-macos-universal.tar.gz")),
                TargetOs::Linux => Some(format!("pcb-cli-{v}-x86_64-linux.tar.gz")),
            },
            Self::LinuxSystemPackage | Self::DevBuild => None,
        }
    }

    /// Expected Debian package asset filename for a release (`docs/RELEASING.md`).
    pub fn linux_deb_filename(version: ReleaseVersion) -> String {
        format!("gerberkit_{version}_amd64.deb")
    }

    /// Expected RPM package asset filename for a release (`docs/RELEASING.md`).
    pub fn linux_rpm_filename(version: ReleaseVersion) -> String {
        format!("gerberkit-{version}-1.x86_64.rpm")
    }
}

/// Check if an executable path sits inside a Cargo build output directory (`target/debug` or `target/release`).
pub fn is_cargo_dev_build(exe_path: &Path) -> bool {
    let comps: Vec<String> = exe_path
        .components()
        .filter_map(|c| match c {
            Component::Normal(s) => Some(s.to_string_lossy().to_ascii_lowercase()),
            _ => None,
        })
        .collect();
    for window in comps.windows(2) {
        if window[0] == "target" && (window[1] == "debug" || window[1] == "release") {
            return true;
        }
    }
    // Also catch cross-target triples: target/<triple>/debug or target/<triple>/release
    for window in comps.windows(3) {
        if window[0] == "target" && (window[2] == "debug" || window[2] == "release") {
            return true;
        }
    }
    false
}

/// Check if `dir` contains a `portable` or `portable.txt` marker file.
pub fn has_portable_marker(dir: &Path) -> bool {
    dir.join("portable").is_file() || dir.join("portable.txt").is_file()
}

/// Resolve the macOS `.app` bundle directory if `exe_path` is inside `<App>.app/Contents/MacOS/<bin>`.
pub fn macos_app_bundle_dir(exe_path: &Path) -> Option<&Path> {
    let macos_dir = exe_path.parent()?;
    if macos_dir.file_name().and_then(|n| n.to_str()) != Some("MacOS") {
        return None;
    }
    let contents = macos_dir.parent()?;
    if contents.file_name().and_then(|n| n.to_str()) != Some("Contents") {
        return None;
    }
    let app_bundle = contents.parent()?;
    if app_bundle
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("app"))
    {
        Some(app_bundle)
    } else {
        None
    }
}

/// Classify `InstallKind` using pure inputs (testable across all OS flavors).
pub fn detect_install_kind_for(
    exe_path: &Path,
    os: TargetOs,
    is_cli: bool,
    appimage_env: Option<&str>,
    portable_marker_present: bool,
) -> InstallKind {
    if is_cargo_dev_build(exe_path) {
        return InstallKind::DevBuild;
    }
    if is_cli {
        return InstallKind::CliStandalone;
    }
    match os {
        TargetOs::Windows => {
            if portable_marker_present {
                InstallKind::WindowsPortable
            } else {
                InstallKind::WindowsInstaller
            }
        }
        TargetOs::MacOs => {
            if portable_marker_present {
                InstallKind::MacOsPortable
            } else if macos_app_bundle_dir(exe_path).is_some() {
                InstallKind::MacOsApp
            } else {
                InstallKind::MacOsPortable
            }
        }
        TargetOs::Linux => {
            if appimage_env.is_some_and(|v| !v.trim().is_empty()) {
                InstallKind::LinuxAppImage
            } else if portable_marker_present {
                InstallKind::LinuxPortable
            } else if exe_path.starts_with("/usr") || exe_path.starts_with("/opt") {
                InstallKind::LinuxSystemPackage
            } else {
                InstallKind::LinuxPortable
            }
        }
    }
}

/// Detect the [`InstallKind`] for the running desktop `gerberkit` executable.
pub fn detect_desktop_install_kind() -> InstallKind {
    let Ok(exe) = std::env::current_exe() else {
        return InstallKind::DevBuild;
    };
    let os = TargetOs::current();
    let appimage = std::env::var("APPIMAGE").ok();
    let marker_dir = macos_app_bundle_dir(&exe)
        .and_then(|b| b.parent())
        .or_else(|| exe.parent());
    let portable = marker_dir.is_some_and(has_portable_marker);
    detect_install_kind_for(&exe, os, false, appimage.as_deref(), portable)
}

/// Detect the [`InstallKind`] for the running `pcb-cli` executable.
pub fn detect_cli_install_kind() -> InstallKind {
    let Ok(exe) = std::env::current_exe() else {
        return InstallKind::DevBuild;
    };
    let os = TargetOs::current();
    detect_install_kind_for(&exe, os, true, None, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_all_eleven_release_packages_from_releasing_md() {
        let v = ReleaseVersion::new(0, 2, 0);

        // 1. Windows Installer
        assert_eq!(
            InstallKind::WindowsInstaller
                .asset_filename(v, TargetOs::Windows)
                .as_deref(),
            Some("gerberkit-v0.2.0-x86_64-windows-setup.exe")
        );
        // 2. Windows Portable
        assert_eq!(
            InstallKind::WindowsPortable
                .asset_filename(v, TargetOs::Windows)
                .as_deref(),
            Some("gerberkit-v0.2.0-x86_64-windows-portable.zip")
        );
        // 3. Windows Standalone CLI
        assert_eq!(
            InstallKind::CliStandalone
                .asset_filename(v, TargetOs::Windows)
                .as_deref(),
            Some("pcb-cli-v0.2.0-x86_64-windows.zip")
        );
        // 4. macOS DMG
        assert_eq!(
            InstallKind::MacOsApp
                .asset_filename(v, TargetOs::MacOs)
                .as_deref(),
            Some("gerberkit-v0.2.0-macos-universal.dmg")
        );
        // 5. macOS Portable
        assert_eq!(
            InstallKind::MacOsPortable
                .asset_filename(v, TargetOs::MacOs)
                .as_deref(),
            Some("gerberkit-v0.2.0-macos-universal-portable.zip")
        );
        // 6. macOS Standalone CLI
        assert_eq!(
            InstallKind::CliStandalone
                .asset_filename(v, TargetOs::MacOs)
                .as_deref(),
            Some("pcb-cli-v0.2.0-macos-universal.tar.gz")
        );
        // 7 & 8. Linux .deb and .rpm (browser fallback)
        assert_eq!(
            InstallKind::linux_deb_filename(v),
            "gerberkit_0.2.0_amd64.deb"
        );
        assert_eq!(
            InstallKind::linux_rpm_filename(v),
            "gerberkit-0.2.0-1.x86_64.rpm"
        );
        assert!(InstallKind::LinuxSystemPackage.is_browser_fallback());
        assert_eq!(
            InstallKind::LinuxSystemPackage.asset_filename(v, TargetOs::Linux),
            None
        );
        // 9. Linux AppImage
        assert_eq!(
            InstallKind::LinuxAppImage
                .asset_filename(v, TargetOs::Linux)
                .as_deref(),
            Some("gerberkit-v0.2.0-x86_64-linux.AppImage")
        );
        // 10. Linux Portable
        assert_eq!(
            InstallKind::LinuxPortable
                .asset_filename(v, TargetOs::Linux)
                .as_deref(),
            Some("gerberkit-v0.2.0-x86_64-linux-portable.tar.gz")
        );
        // 11. Linux Standalone CLI
        assert_eq!(
            InstallKind::CliStandalone
                .asset_filename(v, TargetOs::Linux)
                .as_deref(),
            Some("pcb-cli-v0.2.0-x86_64-linux.tar.gz")
        );
        // DevBuild fallback
        assert!(InstallKind::DevBuild.is_browser_fallback());
        assert_eq!(
            InstallKind::DevBuild.asset_filename(v, TargetOs::Windows),
            None
        );
    }

    #[test]
    fn detects_install_kind_heuristics() {
        assert_eq!(
            detect_install_kind_for(
                Path::new("C:/Projects/gerber-toolkit/target/debug/gerberkit.exe"),
                TargetOs::Windows,
                false,
                None,
                false
            ),
            InstallKind::DevBuild
        );
        assert_eq!(
            detect_install_kind_for(
                Path::new("C:/Program Files/GerberKit/gerberkit.exe"),
                TargetOs::Windows,
                false,
                None,
                false
            ),
            InstallKind::WindowsInstaller
        );
        assert_eq!(
            detect_install_kind_for(
                Path::new("D:/Tools/GerberKit/gerberkit.exe"),
                TargetOs::Windows,
                false,
                None,
                true
            ),
            InstallKind::WindowsPortable
        );
        assert_eq!(
            detect_install_kind_for(
                Path::new("/Applications/GerberKit.app/Contents/MacOS/gerberkit"),
                TargetOs::MacOs,
                false,
                None,
                false
            ),
            InstallKind::MacOsApp
        );
        assert_eq!(
            detect_install_kind_for(
                Path::new("/tmp/.mount_Gerber/usr/bin/gerberkit"),
                TargetOs::Linux,
                false,
                Some("/home/user/GerberKit.AppImage"),
                false
            ),
            InstallKind::LinuxAppImage
        );
        assert_eq!(
            detect_install_kind_for(
                Path::new("/usr/bin/gerberkit"),
                TargetOs::Linux,
                false,
                None,
                false
            ),
            InstallKind::LinuxSystemPackage
        );
        assert_eq!(
            detect_install_kind_for(
                Path::new("/usr/local/bin/pcb-cli"),
                TargetOs::Linux,
                true,
                None,
                false
            ),
            InstallKind::CliStandalone
        );
    }
}
