# Releasing GerberKit

GerberKit ships native installers, portable desktop packages, and headless CLI (`pcb-cli`) archives via **GitHub Releases**, with **[abrandtconsult.dk/gerberkit](https://abrandtconsult.dk/gerberkit/)** as the primary entry point and download page.

## Release Artifacts

Each tagged release (`vX.Y.Z`) builds and attaches 12 files (11 platform packages + `SHA256SUMS.txt`) via [`.github/workflows/release.yml`](../.github/workflows/release.yml):

| Platform | Kind | Filename |
| :--- | :--- | :--- |
| Windows (x86_64) | Inno Setup Installer | `gerberkit-vX.Y.Z-x86_64-windows-setup.exe` |
| Windows (x86_64) | Portable Desktop | `gerberkit-vX.Y.Z-x86_64-windows-portable.zip` |
| Windows (x86_64) | Standalone CLI | `pcb-cli-vX.Y.Z-x86_64-windows.zip` |
| macOS (Universal) | Disk Image Installer | `gerberkit-vX.Y.Z-macos-universal.dmg` |
| macOS (Universal) | Portable Desktop | `gerberkit-vX.Y.Z-macos-universal-portable.zip` |
| macOS (Universal) | Standalone CLI | `pcb-cli-vX.Y.Z-macos-universal.tar.gz` |
| Linux (x86_64, Ubuntu 22.04) | Debian / Ubuntu Package | `gerberkit_X.Y.Z_amd64.deb` |
| Linux (x86_64, Ubuntu 22.04) | Fedora / RHEL / SUSE Package | `gerberkit-X.Y.Z-1.x86_64.rpm` |
| Linux (x86_64, Ubuntu 22.04) | Portable AppImage | `gerberkit-vX.Y.Z-x86_64-linux.AppImage` |
| Linux (x86_64, Ubuntu 22.04) | Portable Archive | `gerberkit-vX.Y.Z-x86_64-linux-portable.tar.gz` |
| Linux (x86_64, Ubuntu 22.04) | Standalone CLI | `pcb-cli-vX.Y.Z-x86_64-linux.tar.gz` |
| All Platforms | Checksums | `SHA256SUMS.txt` |

All desktop distributions include `LICENSE` (`AGPL-3.0-only`), `README.md`, and `LICENSE-LUCIDE` (from `crates/pcb-ui/assets/icons/LICENSE`); CLI-only archives include `LICENSE` and `README.md`. Portable desktop packages include an empty `portable` marker file so settings, custom DRC presets, and sessions stay in a local `data/` directory.

## Step-by-Step Release Checklist

1. **Bump version & update metadata**
   - Set `[workspace.package].version` in `Cargo.toml` to `X.Y.Z`.
   - Set `version: "X.Y.Z"` in `site/js/config.js` (used as static fallback if the GitHub Releases API is unreachable).
   - Move items from `## [Unreleased]` to `## [X.Y.Z]` in `CHANGELOG.md` (the release workflow extracts this section automatically).

2. **Verify locally**
   - Run `.\scripts\ci.ps1` on Windows (or `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`).
   - Confirm `git status --short --untracked-files=all` is clean.

3. **Commit, tag, and push**
   ```bash
   git commit -am "Release vX.Y.Z"
   git tag -a vX.Y.Z -m "GerberKit vX.Y.Z"
   git push origin main vX.Y.Z
   ```

4. **Review and publish the Draft GitHub Release**
   - Pushing `vX.Y.Z` triggers `.github/workflows/release.yml`, which builds all 3 platform jobs (Windows x86_64, macOS Universal, Linux x86_64), generates `SHA256SUMS.txt`, and creates a **Draft** release on GitHub (`https://github.com/anderswb/GerberKit/releases`).
   - A Draft release is private to repository maintainers so you can verify all 12 attached files and release notes before anyone sees them.
   - Smoke-test the installer and portable package on target OSes if needed (check `.gkproj` double-click launch, portable `data/` folder creation, and `SHA256SUMS.txt` verification).
   - Click **Edit** → **Publish release**. Once published, `https://abrandtconsult.dk/gerberkit/downloads.html` automatically picks up the latest version, file sizes, and download links via the GitHub Releases API.

5. **Deploy `site/` to `abrandtconsult.dk/gerberkit/`**
   - Pushing changes under `site/` to `main` automatically runs [`.github/workflows/deploy-site.yml`](../.github/workflows/deploy-site.yml), which syncs `site/` (`index.html`, `downloads.html`, `assets/`, `css/`, `js/`) to Simply.com over **FTPS** (all asset paths in `site/` are relative, so no build step or path rewriting is needed).
   - You can also trigger a manual deploy (or a `dry_run` preview) from **Actions → Deploy Website → Run workflow**.
   - **One-time GitHub Secrets setup** (**Settings → Secrets and variables → Actions**):
     - `SIMPLY_FTP_HOST` — Simply.com FTP server hostname (use the server hostname shown in the Simply.com Control Panel, e.g. `linuxXX.unoeuro.com`, so TLS certificate verification succeeds).
     - `SIMPLY_FTP_USER` — Simply.com FTP username (typically your domain, e.g. `abrandtconsult.dk`).
     - `SIMPLY_FTP_PASSWORD` — Simply.com FTP password.
     - `SIMPLY_REMOTE_DIR` — Target subdirectory on the server (e.g. `/public_html/gerberkit` or `/gerberkit`, depending on your FTP account root; must be a subdirectory, not `/` or `/public_html`).

## Dry-Run Builds (Without Publishing)

You can test the full cross-platform build and packaging pipeline at any time without tagging or creating a GitHub Release:
1. Open **Actions → Release → Run workflow** on GitHub (or run `gh workflow run release.yml --ref main -f version=0.1.0`).
2. Enter a version string (e.g. `0.1.0`) and click **Run workflow**.
3. Download the `release-bundle-v0.1.0` workflow artifact to inspect all 11 packaged installers/archives and `SHA256SUMS.txt` locally.
