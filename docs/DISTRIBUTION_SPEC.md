# GerberKit Distribution & Packaging Specification

**Status:** Implemented  
**License:** `AGPL-3.0-only` (all desktop distributions must include `LICENSE`, `README.md`, and `LICENSE-LUCIDE` from `crates/pcb-ui/assets/icons/LICENSE`; CLI-only archives include `LICENSE` and `README.md`).

## 1. Goals

Provide both a **native installer** and a **true portable** distribution for every supported desktop OS, alongside standalone headless `pcb-cli` archives, all built automatically on GitHub Actions in `.github/workflows/release.yml` and surfaced on `site/downloads.html`.

### Supported Platforms & Artifact Matrix

Every tagged release (`vX.Y.Z`) produces the following artifacts plus `SHA256SUMS.txt`:

| OS | Kind | Filename | Contents & Behavior |
| :--- | :--- | :--- | :--- |
| **Windows (x86_64)** | Installer (Inno Setup) | `gerberkit-vX.Y.Z-x86_64-windows-setup.exe` | Dual-mode installer (per-user default without UAC; optional all-users). Installs `gerberkit.exe`, optional `pcb-cli.exe` (+ optional `PATH`), Start Menu / optional Desktop shortcuts, `.gkproj` file association, Add/Remove Programs uninstaller. |
| **Windows (x86_64)** | Portable Desktop | `gerberkit-vX.Y.Z-x86_64-windows-portable.zip` | `gerberkit.exe`, empty `portable` marker file, `LICENSE`, `LICENSE-LUCIDE`, `README.md`. Stores config/sessions in local `data/` folder. |
| **Windows (x86_64)** | Standalone CLI | `pcb-cli-vX.Y.Z-x86_64-windows.zip` | `pcb-cli.exe`, `LICENSE`, `README.md`. |
| **macOS (Universal)** | Installer (DMG) | `gerberkit-vX.Y.Z-macos-universal.dmg` | Drag-to-`/Applications` disk image containing Universal (`aarch64` + `x86_64`) `GerberKit.app` (with `.icns` icon, `Info.plist`, `.gkproj` document type) + `/Applications` symlink. |
| **macOS (Universal)** | Portable Desktop | `gerberkit-vX.Y.Z-macos-universal-portable.zip` | Folder containing Universal `GerberKit.app`, empty `portable` marker next to `.app`, `LICENSE`, `LICENSE-LUCIDE`, `README.md`. |
| **macOS (Universal)** | Standalone CLI | `pcb-cli-vX.Y.Z-macos-universal.tar.gz` | Universal (`lipo`) `pcb-cli` binary, `LICENSE`, `README.md`. |
| **Linux (x86_64)** | Debian/Ubuntu Installer | `gerberkit_X.Y.Z_amd64.deb` | Installs `/usr/bin/gerberkit`, `/usr/bin/pcb-cli`, `.desktop` entry, icon, `.gkproj` MIME type, and `/usr/share/doc/gerberkit/` licenses. |
| **Linux (x86_64)** | Fedora/RHEL/SUSE Installer | `gerberkit-X.Y.Z-1.x86_64.rpm` | Same filesystem layout and desktop/MIME integration as `.deb`. |
| **Linux (x86_64)** | Portable Desktop (AppImage) | `gerberkit-vX.Y.Z-x86_64-linux.AppImage` | Single executable AppImage (built on `ubuntu-22.04` glibc baseline). Runs from anywhere without root. |
| **Linux (x86_64)** | Portable Archive (tar.gz) | `gerberkit-vX.Y.Z-x86_64-linux-portable.tar.gz` | `gerberkit`, empty `portable` marker file, `LICENSE`, `LICENSE-LUCIDE`, `README.md`. |
| **Linux (x86_64)** | Standalone CLI | `pcb-cli-vX.Y.Z-x86_64-linux.tar.gz` | `pcb-cli`, `LICENSE`, `README.md`. |
| **All** | Checksums | `SHA256SUMS.txt` | `sha256sum` over all release files above, sorted by filename. |

> **Out of Scope (Future):** Paid Authenticode code signing (Windows) and Apple Developer ID signing + notarization (macOS). Keep the existing unsigned-binary notice in release notes and design scripts so signing commands can be hooked in via optional CI secrets later.

---

## 2. Application Changes (`crates/pcb-ui`)

Two small, well-tested changes in `pcb-ui` make both portable builds and installer file associations work properly.

### 2.1 True Portable Mode (`crates/pcb-ui/src/config.rs`)

Currently `UserConfig::config_dir()` and `UserConfig::sessions_dir()` always use `directories::ProjectDirs::from("", "", "gerberkit")`.

Add portable-root resolution with this precedence:
1. **Environment override:** `GERBERKIT_DATA_DIR` (if set and non-empty) → use that directory directly.
2. **Portable marker next to binary / bundle:**
   - **Standard executable (Windows/Linux):** parent directory of `std::env::current_exe()`.
   - **macOS `.app` bundle:** if `current_exe()` ends in `Contents/MacOS/<bin>`, use the parent directory of the `.app` bundle (`exe/../../..`).
   - **Linux AppImage:** if `APPIMAGE` env var is set, use the parent directory of `$APPIMAGE` (also honor AppImage's `<AppImage>.config` convention if that directory exists).
   - If a file named `portable` or `portable.txt` exists in that directory, portable mode is active and the root is `<dir>/data`.
3. **Fallback (installed mode):** existing `ProjectDirs::from("", "", "gerberkit")` behavior unchanged.

When portable mode (or `GERBERKIT_DATA_DIR`) is active:
- `UserConfig::config_dir()` → `<root>` (so `config.toml`, `drc_presets/`, and `crash.log` all stay inside `<root>`).
- `UserConfig::sessions_dir()` → `<root>/sessions`.
- Expose `UserConfig::is_portable_mode() -> bool` so the About modal / Settings → General can display a subtle `Portable Mode` indicator and active data directory path.
- Keep resolution pure and testable via a helper `resolve_data_dirs(exe_path, appimage_env, data_dir_env)` with unit tests covering installed mode, marker file, macOS `.app` parent lookup, AppImage env, and `GERBERKIT_DATA_DIR`.

### 2.2 Positional Startup Path (`crates/pcb-ui/src/main.rs` & `app/mod.rs`)

Currently `main.rs` only parses `--capture-ui ...` and ignores positional arguments. Without positional path support, double-clicking a `.gkproj` file from Windows Explorer or a Linux file manager opens an empty window.

- Parse positional path argument(s) in `main.rs` (skipping `--capture-ui` mode and ignoring macOS LaunchServices `-psn_*` flags).
- Pass `initial_paths: Vec<PathBuf>` into `GerberKitApp::new(cc, initial_paths)`.
- On first frame / startup:
  - If a single `.gkproj` file is passed, load it via the existing project-open worker (`open_project_path`).
  - Otherwise (directory, `.zip`, or Gerber/Excellon/IPC-356 files), route into the existing drag-and-drop / import staging flow.
- Add unit tests for CLI argument filtering (e.g., `-psn_0_12345` ignored, `.gkproj` path preserved, multiple paths preserved).

---

## 3. Packaging Layout (`packaging/`)

Keep all packaging templates and build scripts under a dedicated top-level `packaging/` directory:

```text
packaging/
├── windows/
│   └── gerberkit.iss              # Inno Setup 6 script
├── macos/
│   ├── Info.plist.template        # App bundle metadata + .gkproj association
│   └── build-macos.sh             # lipo universal + .icns + .app + .dmg + portable .zip
└── linux/
    ├── gerberkit.desktop          # FreeDesktop menu entry
    ├── gerberkit-mime.xml         # Shared MIME-info for *.gkproj
    ├── build-deb.sh               # dpkg-deb package builder
    ├── build-rpm.sh               # rpmbuild package builder
    └── build-appimage.sh          # AppDir + appimagetool builder
```

### 3.1 Windows — Inno Setup (`packaging/windows/gerberkit.iss`)

- **Compiler:** Inno Setup 6 (`iscc`, preinstalled on GitHub `windows-latest`). Pass `/DAppVersion={VERSION}` from CI.
- **Identity:** Fixed `AppId` GUID (generate once and never change so upgrades overwrite cleanly). `AppName=GerberKit`, `AppPublisher=Anders Brandt`, `AppPublisherURL=https://abrandtconsult.dk/gerberkit/`, `LicenseFile=..\..\LICENSE`.
- **Install mode:**
  - `PrivilegesRequired=lowest`
  - `PrivilegesRequiredOverridesAllowed=dialog` (defaults to per-user `%LOCALAPPDATA%\Programs\GerberKit` with no UAC prompt; admin users can choose all-users `Program Files\GerberKit`).
  - `ArchitecturesAllowed=x64compatible` and `ArchitecturesInstallIn64BitMode=x64compatible`.
- **Components & Tasks:**
  - Core (required): `gerberkit.exe`, `LICENSE`, `LICENSE-LUCIDE`, `README.md`.
  - Optional component (checked by default): `pcb-cli` (`pcb-cli.exe`).
  - Optional tasks:
    - `desktopicon` — Create Desktop shortcut (unchecked by default).
    - `assoc_gkproj` — Associate `.gkproj` files with GerberKit (checked by default; writes to `HKA` so it works in both per-user and all-users modes, `ChangesAssociations=yes`).
    - `addtopath` — Add install directory to `PATH` for `pcb-cli` (checked by default when `pcb-cli` component is selected; cleanly adds/removes entry in user/system `PATH` without clobbering existing entries).
- **Icons:** Use `crates\pcb-ui\assets\gerberkit-icon.ico` for `SetupIconFile` and `UninstallDisplayIcon`.
- **Silent install support:** Standard Inno flags (`/VERYSILENT /NORESTART`) work automatically.

### 3.2 macOS — Universal `.app`, `.dmg`, and Portable `.zip` (`packaging/macos/`)

- **Single CI job on `macos-15`:** Install both `aarch64-apple-darwin` and `x86_64-apple-darwin` rustup targets, build both, then combine with `lipo -create` into Universal binaries for `gerberkit` and `pcb-cli`.
- **App icon:** Generate `GerberKit.icns` in `build-macos.sh` using `sips` + `iconutil` from `crates/pcb-ui/assets/gerberkit-icon-256.png` (or rasterize `gerberkit-icon.svg` at 1024×1024 if available, falling back to the 256px PNG).
- **`Info.plist.template`:**
  - `CFBundleIdentifier`: `dk.abrandtconsult.gerberkit`
  - `CFBundleName` / `CFBundleDisplayName`: `GerberKit`
  - `CFBundleExecutable`: `gerberkit`
  - `CFBundleShortVersionString` & `CFBundleVersion`: substituted from `{VERSION}`
  - `NSHighResolutionCapable`: `true`
  - `LSMinimumSystemVersion`: `12.0`
  - `CFBundleDocumentTypes`: declare `.gkproj` (`GerberKit Project`, role `Editor`) + `UTExportedTypeDeclarations` (`dk.abrandtconsult.gerberkit.project`, conforms to `public.data`, `public.plain-text`).
- **Bundle contents (`GerberKit.app`):**
  - `Contents/MacOS/gerberkit` (Universal)
  - `Contents/Resources/GerberKit.icns`
  - `Contents/Resources/LICENSE`, `LICENSE-LUCIDE`, `README.md`
  - `Contents/Info.plist`
- **DMG creation:** Stage `GerberKit.app` + symlink `Applications -> /Applications`, then run `hdiutil create -volname "GerberKit v${VERSION}" -srcfolder ... -ov -format UDZO dist/gerberkit-v${VERSION}-macos-universal.dmg`.
- **Portable `.zip`:** Stage `gerberkit-v${VERSION}-macos-universal-portable/` with `GerberKit.app`, empty `portable` file, `LICENSE`, `LICENSE-LUCIDE`, `README.md`, then `ditto -c -k --sequesterRsrc --keepParent`.
- **CLI `.tar.gz`:** Stage `pcb-cli-v${VERSION}-macos-universal/` with Universal `pcb-cli`, `LICENSE`, `README.md`.

### 3.3 Linux — `.deb`, `.rpm`, AppImage, and Portable `.tar.gz` (`packaging/linux/`)

All Linux artifacts are built on `ubuntu-22.04` (glibc 2.35 baseline for broad distro compatibility).

- **Desktop & MIME files:**
  - `gerberkit.desktop`: `Name=GerberKit`, `Exec=gerberkit %F`, `Icon=gerberkit`, `Categories=Engineering;Electronics;Graphics;`, `MimeType=application/x-gerberkit-project;`, `StartupWMClass=gerberkit`.
  - `gerberkit-mime.xml`: registers `application/x-gerberkit-project` for `*.gkproj`.
  - Install icons into `/usr/share/icons/hicolor/256x256/apps/gerberkit.png` and `/usr/share/icons/hicolor/scalable/apps/gerberkit.svg`.
- **`.deb` (`build-deb.sh` using `dpkg-deb`):**
  - Zero extra Cargo compile overhead.
  - Installs `/usr/bin/gerberkit`, `/usr/bin/pcb-cli`, `.desktop`, MIME XML, icons, and `/usr/share/doc/gerberkit/{LICENSE,LICENSE-LUCIDE,README.md}`.
  - `DEBIAN/control`: `Package: gerberkit`, `Version: ${VERSION}`, `Architecture: amd64`, `Maintainer: Anders Brandt <anderswb@gmail.com>`, `Depends: libgtk-3-0, libxkbcommon0, libwayland-client0, libxcb-render0, libxcb-shape0, libxcb-xfixes0, libasound2`, `Recommends: mesa-vulkan-drivers | vulkan-icd`.
  - `DEBIAN/postinst` & `postrm`: refresh `update-desktop-database` and `update-mime-database` (guarded with `command -v ... || true`).
- **`.rpm` (`build-rpm.sh` using `rpmbuild`):**
  - Install `rpm` on `ubuntu-22.04` via `apt-get install -y rpm`.
  - Generate spec from template with identical filesystem payload, `License: AGPL-3.0-only`, and standard `Requires` (`gtk3`, `libxkbcommon`, `wayland-client`, `libxcb`, `alsa-lib`).
- **AppImage (`build-appimage.sh` using `appimagetool`):**
  - Download pinned `appimagetool-x86_64.AppImage` (verified by SHA-256) in CI and run with `--appimage-extract-and-run` (no FUSE required on GitHub runners).
  - Build standard `AppDir/` (`AppRun` shell wrapper invoking `usr/bin/gerberkit "$@"`, `gerberkit.desktop`, `gerberkit.png`, `usr/bin/gerberkit`, licenses).
  - Do **not** bundle `libc`, `libGL`, `libvulkan`, `libwayland`, or `libX11` (keep host GPU drivers working).
- **Portable `.tar.gz` & CLI `.tar.gz`:**
  - `gerberkit-v${VERSION}-x86_64-linux-portable.tar.gz` includes `gerberkit`, empty `portable` marker, `LICENSE`, `LICENSE-LUCIDE`, `README.md`.
  - `pcb-cli-v${VERSION}-x86_64-linux.tar.gz` includes `pcb-cli`, `LICENSE`, `README.md`.

---

## 4. CI/CD & Website Updates

### 4.1 `.github/workflows/release.yml`
- Collapse the 2 separate macOS build jobs into 1 `macos-15` job that compiles both `aarch64-apple-darwin` and `x86_64-apple-darwin` and runs `packaging/macos/build-macos.sh`.
- Update Windows job to run `iscc /DAppVersion=${VERSION} packaging/windows/gerberkit.iss` alongside portable `.zip` and CLI `.zip`.
- Update Linux job to run `build-deb.sh`, `build-rpm.sh`, `build-appimage.sh`, plus portable `.tar.gz` and CLI `.tar.gz`.
- Update `publish` job checksum glob (`gerberkit* pcb-cli*`) so all installers and portables are included in `SHA256SUMS.txt`.
- Keep `workflow_dispatch` dry-run working end-to-end so all 11+ artifacts can be downloaded and tested before tagging a release.

### 4.2 Website (`site/`) & Docs
- Update `site/js/config.js` asset map with installer + portable + CLI keys for Windows, macOS, and Linux.
- Update `site/downloads.html` (and `site/js/main.js` if needed) so each OS card features:
  - **Primary button:** Installer (Windows `.exe`, macOS `.dmg`, Linux `.deb`)
  - **Secondary buttons:** Portable (`.zip` / `.AppImage` / `.rpm`) and `pcb-cli`
  - Brief note explaining Portable Mode (self-contained `data/` folder) and unsigned binary first-launch steps.
- Update `docs/RELEASING.md` artifact table and verification checklist.

---

## 5. Phased Implementation Plan

1. **Phase 1 — App readiness (`pcb-ui`):** Implement portable mode in `config.rs` + positional startup path in `main.rs`/`app/mod.rs` + unit tests. Verify with crate-scoped `cargo check`, `cargo clippy`, `cargo test`.
2. **Phase 2 — Packaging scripts & manifests (`packaging/`):** Add Inno `.iss`, macOS `Info.plist.template` + `build-macos.sh`, Linux `.desktop`/MIME + `build-deb.sh`/`build-rpm.sh`/`build-appimage.sh`. Test Windows Inno build locally if `iscc` is available; validate shell scripts with `bash -n`.
3. **Phase 3 — Release workflow (`.github/workflows/release.yml`):** Wire all packaging steps into the matrix, update checksums & release notes template.
4. **Phase 4 — Website & docs (`site/`, `docs/RELEASING.md`):** Update download cards, `site/js/config.js`, and release documentation. Verify via `workflow_dispatch` dry run on GitHub Actions.
