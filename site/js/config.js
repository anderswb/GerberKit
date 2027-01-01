/**
 * GerberKit static site configuration.
 *
 * All repository, release, and download metadata lives here so you only need
 * to update one file before publishing or cutting a new release.
 */
window.GERBERKIT_CONFIG = {
  githubOwner: "anderswb",

  githubRepo: "GerberKit",

  // Bump on each release (used as static fallback when offline or on file://).
  version: "0.1.3",

  // Default branch for repository file links (CHANGELOG.md, LICENSE, README.md).
  defaultBranch: "main",

  // Progressive enhancement on downloads.html: fetches latest release metadata
  // and asset URLs from the GitHub Releases API when served over HTTP(S) and
  // githubOwner is configured. Gracefully falls back to static URLs otherwise.
  useGitHubApi: true,

  // Static release asset filename templates ({version} is replaced with version).
  assets: {
    windowsInstaller: "gerberkit-v{version}-x86_64-windows-setup.exe",
    windowsPortable: "gerberkit-v{version}-x86_64-windows-portable.zip",
    windowsCli: "pcb-cli-v{version}-x86_64-windows.zip",
    macosInstaller: "gerberkit-v{version}-macos-universal.dmg",
    macosPortable: "gerberkit-v{version}-macos-universal-portable.zip",
    macosCli: "pcb-cli-v{version}-macos-universal.tar.gz",
    linuxDeb: "gerberkit_{version}_amd64.deb",
    linuxRpm: "gerberkit-{version}-1.x86_64.rpm",
    linuxAppImage: "gerberkit-v{version}-x86_64-linux.AppImage",
    linuxPortable: "gerberkit-v{version}-x86_64-linux-portable.tar.gz",
    linuxCli: "pcb-cli-v{version}-x86_64-linux.tar.gz",
    checksums: "SHA256SUMS.txt"
  }
};
