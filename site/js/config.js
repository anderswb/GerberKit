/**
 * GerberKit static site configuration.
 *
 * All repository, release, and download metadata lives here so you only need
 * to update one file before publishing or cutting a new release.
 */
window.GERBERKIT_CONFIG = {
  // TODO: Replace with your GitHub username or organization before publishing.
  githubOwner: "YOUR_GITHUB_USER",

  // TODO: Confirm repository name if different from "gerberkit".
  githubRepo: "gerberkit",

  // TODO: Bump on each release (used as static fallback when offline or on file://).
  version: "0.1.0",

  // Default branch for repository file links (CHANGELOG.md, LICENSE, README.md).
  defaultBranch: "main",

  // Progressive enhancement on downloads.html: fetches latest release metadata
  // and asset URLs from the GitHub Releases API when served over HTTP(S) and
  // githubOwner is configured. Gracefully falls back to static URLs otherwise.
  useGitHubApi: true,

  // Static release asset filename templates ({version} is replaced with version).
  assets: {
    windowsDesktop: "gerberkit-v{version}-x86_64-pc-windows-msvc.zip",
    windowsCli: "pcb-cli-v{version}-x86_64-pc-windows-msvc.zip",
    linuxDesktop: "gerberkit-v{version}-x86_64-unknown-linux-gnu.tar.gz",
    linuxCli: "pcb-cli-v{version}-x86_64-unknown-linux-gnu.tar.gz",
    macosArmDesktop: "gerberkit-v{version}-aarch64-apple-darwin.tar.gz",
    macosArmCli: "pcb-cli-v{version}-aarch64-apple-darwin.tar.gz",
    macosIntelDesktop: "gerberkit-v{version}-x86_64-apple-darwin.tar.gz",
    macosIntelCli: "pcb-cli-v{version}-x86_64-apple-darwin.tar.gz",
    checksums: "SHA256SUMS.txt"
  }
};
