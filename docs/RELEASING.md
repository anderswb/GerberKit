# Releasing GerberKit

GerberKit ships prebuilt desktop (`gerberkit`) and headless CLI (`pcb-cli`) archives via **GitHub Releases**, with **[abrandtconsult.dk/gerberkit](https://abrandtconsult.dk/gerberkit/)** as the primary entry point and download page.

## Release Artifacts

Each tagged release (`vX.Y.Z`) builds and attaches 9 files via [`.github/workflows/release.yml`](../.github/workflows/release.yml):

| Platform | Target | Archives |
| :--- | :--- | :--- |
| Windows (x86_64) | `x86_64-pc-windows-msvc` | `gerberkit-vX.Y.Z-x86_64-pc-windows-msvc.zip`, `pcb-cli-vX.Y.Z-x86_64-pc-windows-msvc.zip` |
| Linux (x86_64, Ubuntu 22.04 glibc) | `x86_64-unknown-linux-gnu` | `gerberkit-vX.Y.Z-x86_64-unknown-linux-gnu.tar.gz`, `pcb-cli-vX.Y.Z-x86_64-unknown-linux-gnu.tar.gz` |
| macOS (Apple Silicon) | `aarch64-apple-darwin` | `gerberkit-vX.Y.Z-aarch64-apple-darwin.tar.gz`, `pcb-cli-vX.Y.Z-aarch64-apple-darwin.tar.gz` |
| macOS (Intel) | `x86_64-apple-darwin` | `gerberkit-vX.Y.Z-x86_64-apple-darwin.tar.gz`, `pcb-cli-vX.Y.Z-x86_64-apple-darwin.tar.gz` |
| Checksums | All platforms | `SHA256SUMS.txt` |

Each archive includes `LICENSE` (`AGPL-3.0-only`) and `README.md`; desktop archives also include `LICENSE-LUCIDE` for the bundled Lucide icons.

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
   - Pushing `vX.Y.Z` triggers `.github/workflows/release.yml`, which builds all 4 targets, generates `SHA256SUMS.txt`, and creates a **Draft** release on GitHub (`https://github.com/anderswb/GerberKit/releases`).
   - A Draft release is private to repository maintainers so you can verify the 9 attached files and release notes before anyone sees them.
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

You can test the full 4-target build pipeline at any time without tagging or creating a GitHub Release:
1. Open **Actions → Release → Run workflow** on GitHub.
2. Enter a version string (e.g. `0.1.0`) and click **Run workflow**.
3. Download the `release-bundle-v0.1.0` workflow artifact to inspect the packaged archives locally.
