# Auto-Update & Version Check Specification (`pcb-update`, `pcb-ui`, `pcb-cli`)

> **Status:** Draft v1
> **Release Source:** GitHub Releases (`https://github.com/anderswb/GerberKit/releases`) — see [`docs/RELEASING.md`](RELEASING.md).
> **Scope:** Desktop application (`gerberkit` / `pcb-ui`) and opt-in CLI updater (`pcb-cli update`).

---

## 1. Goals & Architectural Invariants

1. **Non-intrusive, zero popups:** On desktop startup, version checking runs silently in the background. When a newer release exists, a compact notice + **Update** button appears on the **right side of the top Menu Bar** — never a modal dialog or blocking popup.
2. **Offline & CI/CD safe:**
   - Automatic startup checks fail silently when offline, firewalled, or rate-limited.
   - `pcb-cli check`, `diff`, and `export` remain 100% offline and deterministic; network access in `pcb-cli` is strictly limited to the explicit `pcb-cli update` subcommand.
   - Headless UI capture (`--capture-ui`, `--capture-demos`) and automated tests never trigger network requests.
3. **Integrity before execution:** Every downloaded installer or archive is verified against `SHA256SUMS.txt` from the same GitHub Release before extraction, execution, or binary replacement.
4. **Shared core (`crates/pcb-update`):** All HTTP, version parsing, asset selection, SHA-256 verification, and platform-specific apply logic lives in a small UI-free workspace crate shared by `pcb-ui` and `pcb-cli`. It never touches `wgpu` or `egui`.
5. **No lost work:** Before `gerberkit` exits to launch an installer or swap a portable binary, it runs the existing unsaved-changes guard (`PendingBoardAction` in `crates/pcb-ui/src/session.rs`).

---

## 2. Dependencies

Add a new workspace member `crates/pcb-update` using:
- **`ureq`** (sync HTTP/HTTPS client with `rustls` TLS) — lightweight, no async runtime (`tokio`) needed, runs cleanly on a background `std::thread`, consistent TLS across Windows, macOS, and Linux.
- Existing workspace crates: `serde`, `serde_json`, `zip`, `flate2`, `tar`, `thiserror`, `tracing`.
- **SHA-256:** Share the existing pure-Rust FIPS 180-4 streaming hasher from `crates/pcb-ui/src/hash.rs` (either move the core `Sha256` / `hash_file` primitives into `pcb-update` or a tiny shared helper so both `pcb-ui` and `pcb-update` use one implementation).
- **SemVer:** Small (~30 LOC) `ReleaseVersion { major: u32, minor: u32, patch: u32 }` parser and `Ord` implementation (tags strictly follow `vX.Y.Z` per `docs/RELEASING.md`; no external `semver` crate required).

*(Remember: run `cargo fetch` outside the sandbox once when adding `ureq` to `Cargo.toml`.)*

---

## 3. Version Check Protocol & Throttling

### 3.1 Release Discovery
- **Endpoint:** `GET https://api.github.com/repos/anderswb/GerberKit/releases/latest`
- **Headers:**
  - `Accept: application/vnd.github+json`
  - `User-Agent: GerberKit/<CARGO_PKG_VERSION>`
- **Timeouts:** Short connect/read timeout (e.g., 5 s connect, 10 s read) for metadata checks so offline or captive-portal environments fail promptly.
- **Filtering:** Defensively ignore releases where `draft == true` or `prerelease == true`. Parse `tag_name` (stripping leading `v`) into `ReleaseVersion` and treat an update as available only when `latest > current`.

### 3.2 Throttling & Persistence (`config.toml`)
Add an `[updates]` section to `UserConfig` in `crates/pcb-ui/src/config.rs` *(note: `config.rs` is marked `[SPLIT-ON-TOUCH]` at 53.5 KB — confirm with the user whether to split into submodules before editing)*:

```toml
[updates]
check_on_startup = true
last_check_epoch_secs = 0          # updated after each successful check
cached_latest_version = ""         # optional: last known latest version
cached_release_url = ""            # optional: last known release page URL
```

- **Startup throttle (24 hours):** When `check_on_startup` is `true`, startup checks skip the GitHub API call if `now - last_check_epoch_secs < 86_400`.
  - If `cached_latest_version > current`, the top-right notice is still displayed immediately from cache without an extra HTTP call.
  - If the user has already upgraded (`current >= cached_latest_version`), stale cache fields are cleared on startup.
- **Manual check:** `Help → Check for Updates` (and `pcb-cli update`) always bypasses the 24-hour throttle and clears any session dismissal.
- **Session-only dismissal:** Clicking `×` on the notice hides it in memory for the current process only (`dismissed_this_session = true`); it is **not** persisted to `config.toml` and will reappear on next startup if still outdated.

---

## 4. Install Flavor Detection & Asset Mapping

At runtime, `pcb-update` inspects `std::env::current_exe()`, environment variables, and the `portable` marker file to classify `InstallKind` and select the matching asset from `docs/RELEASING.md`:

| `InstallKind` | Detection Heuristic | Target Release Asset | Apply Strategy |
| :--- | :--- | :--- | :--- |
| `WindowsInstaller` | Windows, no `portable` marker next to exe, not a `target/` dev build | `gerberkit-vX.Y.Z-x86_64-windows-setup.exe` | Download + verify SHA-256 → launch Inno Setup installer → exit |
| `WindowsPortable` | Windows + `portable` marker next to exe | `gerberkit-vX.Y.Z-x86_64-windows-portable.zip` | Download + verify → rename running `.exe` to `.old` → extract (preserving `data/` & `portable`) → relaunch |
| `MacOsApp` | macOS inside `.app` bundle, no `portable` marker | `gerberkit-vX.Y.Z-macos-universal.dmg` | Download + verify → mount/replace `.app` if writable, else open `.dmg` in Finder |
| `MacOsPortable` | macOS + `portable` marker | `gerberkit-vX.Y.Z-macos-universal-portable.zip` | Download + verify → atomic swap (preserving `data/` & `portable`) → relaunch |
| `LinuxAppImage` | Linux + `APPIMAGE` env var set | `gerberkit-vX.Y.Z-x86_64-linux.AppImage` | Download + verify → `chmod +x` → atomic `rename()` over `$APPIMAGE` (if writable) → relaunch |
| `LinuxPortable` | Linux + `portable` marker | `gerberkit-vX.Y.Z-x86_64-linux-portable.tar.gz` | Download + verify → atomic swap (preserving `data/` & `portable`) → relaunch |
| `LinuxSystemPackage` | Linux under `/usr/` (`.deb` / `.rpm`) or non-writable install dir | *(Browser fallback)* | Open release/download URL in default browser |
| `CliStandalone` | `pcb-cli` binary | `pcb-cli-vX.Y.Z-{windows.zip, macos-universal.tar.gz, linux.tar.gz}` | Download + verify → atomic binary swap (rename `.old` on Windows, `rename()` on Unix) |
| `DevBuild` | Exe path inside `target/debug` or `target/release` | *(Browser fallback)* | Open release URL in default browser (never overwrite cargo dev builds) |

---

## 5. Download, Verification & Safe Apply Flow

1. **Staging directory:** Create `<temp_dir>/gerberkit-update-vX.Y.Z/` (cleaned up on error or on next startup).
2. **Download with progress & cancel:**
   - Stream the target asset to disk in 64 KB chunks, sending `(downloaded_bytes, total_bytes)` updates to the UI/CLI.
   - Check an `Arc<AtomicBool>` cancel flag each chunk; on cancel, delete partial files cleanly.
3. **SHA-256 verification:**
   - Download `SHA256SUMS.txt` from the same release's `assets` list.
   - Parse `<64-hex-digest>  <filename>` and locate the exact asset filename.
   - Compute SHA-256 of the downloaded file and compare in constant-ish lowercase hex.
   - **Hard fail** (delete downloaded file, show inline error) if `SHA256SUMS.txt` is missing, the filename is absent, or the hash does not match.
4. **Platform apply mechanics:**
   - **Windows Installer (`setup.exe`):** Spawn with `/SILENT /CLOSEAPPLICATIONS /RESTARTAPPLICATIONS` (standard Inno Setup flags) and immediately exit `gerberkit` so the installer can replace files cleanly and relaunch GerberKit.
   - **Windows Portable (`.zip`) & `pcb-cli` on Windows:**
     1. Extract archive into `<staging>/extracted/`.
     2. Rename currently running `gerberkit.exe` → `gerberkit.exe.old` (Windows permits renaming a running executable).
     3. Copy updated `gerberkit.exe` (and `LICENSE`, `README.md`, `LICENSE-LUCIDE`) into the install directory, **never modifying `data/` or `portable`**.
     4. If step 3 fails, rename `.old` back to `.exe` and surface the error.
     5. Spawn the new `gerberkit.exe` and exit the current process.
     6. On every startup, silently remove any leftover `<exe>.old` file next to `current_exe()`.
   - **macOS `.dmg`:** If the current `.app` bundle's parent directory is writable, optionally attach (`hdiutil attach -nobrowse`), swap `.app`, detach, and `open -n <app>`; otherwise open the verified `.dmg` (`open <dmg_path>`) so the user can drag into `/Applications`.
   - **Linux AppImage / Unix Portable / Unix `pcb-cli`:** Extract (if archive), `chmod 0755`, write into a sibling temp file on the same filesystem, and atomically `fs::rename()` over the target executable (preserving `data/` and `portable`), then relaunch (`gerberkit`) or exit (`pcb-cli`).
   - **Permission fallback:** If a target directory is read-only (e.g., `/usr/bin` or locked `Program Files` for portable), fall back gracefully to opening the release download URL in the browser with a clear status message.

---

## 6. Desktop UI Specification (`crates/pcb-ui`)

### 6.1 Placement
Render inside `GerberKitApp::show_menu_bar` (`crates/pcb-ui/src/app/menu.rs`) after the `Help` menu using:
```rust
ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| { ... });
```
Because the Menu Bar is always visible (even when `View → Toolbar` is hidden or Diff mode is active), the notice stays reliably anchored in the top-right without overlapping the canvas or shifting layout.

### 6.2 Inline State Machine (No Popups)

| State | Top-Right Menu Bar Rendering | Notes |
| :--- | :--- | :--- |
| `Idle` | *(nothing rendered)* | Default state |
| `Checking { manual: false }` | *(nothing rendered)* | Silent background startup check |
| `Checking { manual: true }` | Small spinner + `Checking...` | Triggered by `Help → Check for Updates` |
| `UpToDate` | Subtle `Up to date` label | Only after manual check; auto-clears after ~4 s |
| `Available(ReleaseInfo)` | Compact pill: `[↑ vX.Y.Z]` · **`Update`** button · **`×`** button | Hovering version shows current vs. latest & "Click to view release notes" (opens release URL in browser). For browser-fallback installs (`.deb`/`.rpm`), button reads **`Download`** with explanatory tooltip. Clicking **`×`** hides for this session only. |
| `Downloading { pct }` | `Downloading 42%` (or spinner) + cancel **`×`** | Inline replacement of the pill; no modal |
| `Verifying` | Small spinner + `Verifying...` | Checking `SHA256SUMS.txt` |
| `Applying` | Small spinner + `Updating...` | Runs `PendingBoardAction::ApplyUpdate` unsaved-changes check first if the current `.gkproj` is dirty |
| `Failed(msg)` | Subtle amber/red `Update failed` (hover for details) · **`Retry`** · **`×`** | Silent on automatic startup check failures (returns to `Idle`); shown only for manual checks or download/apply errors |

### 6.3 Settings & Help Menu Integration
- **`Settings → General` (`crates/pcb-ui/src/settings_dialog.rs`):**
  - Checkbox: `Check for updates on startup` (`config.updates.check_on_startup`, default `true`).
- **`Help` Menu (`crates/pcb-ui/src/app/menu.rs`):**
  - Add `Check for Updates` above `About GerberKit` (bypasses the 24 h throttle and un-dismisses any session-dismissed notice).

---

## 7. CLI Specification (`crates/pcb-cli`)

Add a new subcommand to `crates/pcb-cli/src/cli.rs`:

```text
pcb-cli update [--check] [--yes]
```

- **`pcb-cli update --check`**
  - Fetches latest release metadata (bypassing any desktop throttle).
  - Prints current version and latest version (plus release URL if newer).
  - Exits `0` (does not download or modify anything).
- **`pcb-cli update`** (and `-y` / `--yes`)
  - Checks latest release; if already up-to-date, prints `pcb-cli vX.Y.Z is already up to date.` and exits `0`.
  - If a newer version exists, downloads the platform-matching `pcb-cli` archive, verifies `SHA256SUMS.txt`, atomically replaces the running `pcb-cli` executable, and prints the updated version.
  - On non-writable install locations (e.g., system package), prints the release URL and exits with a clear non-zero status.
- **Offline guarantee:** `pcb-cli check`, `pcb-cli diff`, and `pcb-cli export` never invoke `pcb-update`.

---

## 8. Phased Implementation Plan

1. **Phase 1 — `crates/pcb-update` Core Crate**
   - Add `ureq` to workspace `Cargo.toml` (run `cargo fetch` outside sandbox).
   - Implement `ReleaseVersion`, GitHub Releases API client, `SHA256SUMS.txt` parser/verifier, `InstallKind` detection, streaming downloader with progress & cancellation, and platform apply routines.
   - Unit tests (100% offline: version comparison, `SHA256SUMS.txt` parsing/mismatch, asset selection matrix, portable ZIP/tar swap in `tempdir`).
2. **Phase 2 — Desktop UI (`crates/pcb-ui`)**
   - Add `[updates]` to `UserConfig` (ask before touching `[SPLIT-ON-TOUCH]` `config.rs`).
   - Add startup `.old` cleanup + background check worker (disabled in `--capture-ui` / `--capture-demos`).
   - Add right-aligned Menu Bar update pill + inline progress/retry states in `menu.rs`.
   - Wire `Help → Check for Updates`, `Settings → General` toggle, and `PendingBoardAction::ApplyUpdate` unsaved-changes guard.
3. **Phase 3 — CLI (`crates/pcb-cli`)**
   - Add `pcb-cli update [--check] [--yes]` subcommand in `cli.rs` + `update.rs`.
   - Add offline unit/CLI flag tests in `crates/pcb-cli/tests/cli_e2e.rs`.

---

## 9. Verification Checklist

- **Automated (offline, deterministic):**
  - `ReleaseVersion` parsing & ordering (`0.1.3 < 0.1.10 < 0.2.0`, ignoring `v` prefix, rejecting drafts/prereleases).
  - `SHA256SUMS.txt` valid match, hash mismatch rejection, missing entry rejection.
  - `InstallKind` → expected asset filename mapping across all 11 release packages.
  - Portable binary swap & rollback on simulated write failure in a temp directory.
  - 24-hour throttle logic and cache invalidation after upgrade.
- **Manual smoke tests (against a real or dry-run GitHub Release):**
  - Windows Installer (`setup.exe`) 1-click update & relaunch.
  - Windows Portable (`.zip`) self-replace preserving `data/` and `portable`, plus `.old` cleanup on restart.
  - Unsaved `.gkproj` prompt triggers cleanly before closing to apply an update.
  - Offline startup produces zero UI noise and zero delay.
  - `pcb-cli update --check` and `pcb-cli update` self-replace.
