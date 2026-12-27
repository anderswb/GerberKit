<p align="left">
  <img src="crates/pcb-ui/assets/gerberkit-icon.svg" alt="GerberKit Logo" width="64" height="64" />
</p>

# GerberKit

GerberKit is a desktop viewer, revision diff tool, and DRC/CLI utility for PCB manufacturing files, written in Rust (`wgpu` + `egui`).

**[Website](https://abrandtconsult.dk/gerberkit/)** · **[Downloads](https://abrandtconsult.dk/gerberkit/downloads.html)** · **[GitHub Releases](https://github.com/anderswb/GerberKit/releases)** · Licensed under **[AGPL-3.0-only](LICENSE)**

<p align="center">
  <img src="site/assets/screenshots/dark/20_board_realistic_top.webp" alt="GerberKit Realistic 2D PCB Preview" width="900" />
</p>

---

## What it does

- **Import manufacturing packages** — Open `.zip` archives, folders, or individual files: Gerber RS-274X/X2/X3, Cadence Allegro `.art` with sidecar parameter files, `.gbrjob` stackups, Excellon/XNC/`.rou` drills (with automatic PTH/NPTH splitting), Pick-and-Place centroids (Altium, KiCad, gEDA, Eagle, JLCPCB, Allegro), and IPC-D-356/356A/356B netlists.
- **View boards in 2D** — Switch between multi-layer CAM X-Ray view and a Realistic 2D PCB preview (`R`) with selectable solder mask color, surface finish (ENIG, HASL, Immersion Silver/Tin, Bare Copper), silkscreen color, and drilled holes.
- **Inspect and measure** — Select features with polarity-aware hit-testing, cycle overlapping hits (`Tab` / `Shift+Tab`), snap to centers and edges, measure point-to-point distance and edge-to-edge copper gaps, apply per-layer transforms, and view Gerber/drill code summaries.
- **Run pre-flight and DRC checks** — Run automatic load-time intake checks (`PF001`–`PF024`), verify physical copper/via connectivity against IPC-D-356 or Gerber X2 netlists, refine or override the detected board outline interactively (outer perimeter and cutouts), and run 42 geometric DRC rules (`DRC001`–`DRC054`, scoped inside the board profile by default) with 11 built-in fab/IPC-2221 presets, custom TOML presets, and `pcb-drc-waivers.toml` waivers.
- **Compare revisions** — Match layers between two board revisions, compare them with GPU overlay or A/B blink views, step through changed regions (`N`/`P`), and inspect drill diameter or hit-count changes.
- **Export and automate** — Export high-DPI PNGs, 1:1 physical-scale SVGs, and `.gkproj` project files from the desktop app, or run `pcb-cli` (`check`, `diff`, `export`) in scripts and CI with JSON, SARIF 2.1.0, Markdown, CSV, and cropped PNG thumbnail output.

---

## Building & Running

### Prerequisites

- **Rust `1.95+`** (Edition `2024`)
- **Windows:** Visual Studio 2022 Build Tools (C++ workload / MSVC linker + Windows SDK)
- **Linux (Ubuntu / Debian):**
  ```bash
  sudo apt-get install -y pkg-config libgtk-3-dev libxkbcommon-dev libwayland-dev libasound2-dev libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev
  ```
- **macOS:** Xcode Command Line Tools (`xcode-select --install`)

### Commands

```bash
# Run workspace unit and integration tests
cargo test --workspace

# Launch the desktop application (`gerberkit` binary in `crates/pcb-ui`)
cargo run --bin gerberkit

# Build release binaries (desktop app or headless CLI)
cargo build --release --bin gerberkit
cargo build --release --bin pcb-cli

# CLI examples (`pcb-cli`)
cargo run --bin pcb-cli -- check ./board_gerbers.zip --preset jlcpcb_std --format sarif --output drc.sarif
cargo run --bin pcb-cli -- check ./board_gerbers.zip --waivers ./pcb-drc-waivers.toml --format markdown --thumbnails-dir ./thumbs
cargo run --bin pcb-cli -- diff ./rev_a.zip ./rev_b.zip --format markdown --fail-on-changes
cargo run --bin pcb-cli -- export ./board_gerbers.zip --mode realistic --dpi 300 --output board.png
cargo run --bin pcb-cli -- export ./board_gerbers.zip --format svg --output board.svg
```

> **Local Reference Fixtures (`reference/`):** Ucamco test suites and third-party vendor evaluation kits live in `reference/` (gitignored) and are picked up automatically by local integration tests when present. See [scripts/README.md](scripts/README.md) and [docs/SAMPLE_SOURCES.md](docs/SAMPLE_SOURCES.md) to fetch the public EVM fixtures.

---

## Workspace Crates

```text
gerberkit/
├── crates/          # 8 workspace crates (listed below)
├── docs/            # Technical specifications and sample catalogs
├── packaging/       # Cross-platform installer scripts and desktop/MIME manifests
├── scripts/         # Scripts to fetch, repackage, and inspect public sample archives
├── tests/corpus/    # JSON ground-truth manifests for importer regression tests
└── reference/       # Gitignored local cache for Ucamco suites and vendor samples
```

| Crate | Role |
| :--- | :--- |
| `crates/pcb-ir` | Canonical board representation (`i64` nm coordinates, contours, stackup, transforms, logical netlist) |
| `crates/pcb-geom` | Shared 2D geometry (`i128` predicates, polygon normalization and offsetting, R-trees, hit-testing, snapping, edge-gap) |
| `crates/pcb-import` | Parsers for Gerber, Allegro, `.gbrjob`, Excellon/XNC/`.rou`, Pick-and-Place, and IPC-D-356 + `.zip`/folder loader |
| `crates/pcb-drc` | Pre-flight intake checks (`PF001`–`PF024`), physical netlist extraction/verification, geometric DRC (`DRC001`–`DRC054`), presets, and waivers |
| `crates/pcb-diff` | Revision layer pairing, drill diffing, and vector XOR change clustering |
| `crates/pcb-render` | `wgpu` 2D renderer (X-Ray, Realistic 2D, Diff overlay) and headless PNG/SVG export |
| `crates/pcb-ui` | Desktop application (`gerberkit`, `eframe`/`egui`), `.gkproj` projects, and `config.toml` settings |
| `crates/pcb-cli` | Headless CLI (`pcb-cli check \| diff \| export`) with no UI dependencies |

---

## Documentation

### Specifications
- **[Overall Specification](docs/SPEC.md)** — Architecture overview and milestone roadmap.
- **[Milestone 1 (v0.1)](docs/MILESTONE_1_SPEC.md)** — Importer, geometry, `wgpu` renderer, and desktop UI.
- **[IPC-D-356 Netlists](docs/IPC356_SPEC.md)** — IPC-D-356/356A/356B parser, netlist IR, and registration.
- **[User Settings](docs/SETTINGS_SPEC.md)** — `config.toml` preferences, palette, and keyboard shortcuts.
- **[Revision Diff](docs/DIFF_SPEC.md)** — Overlay/blink diffing, board alignment, and vector XOR regions.
- **[Pre-Flight Audit](docs/PREFLIGHT_SPEC.md)** — Load-time intake checks (`PF001`–`PF024`).
- **[Board Profile & Outline Tool](docs/BOARD_PROFILE_SPEC.md)** — Automatic profile detection, interactive outline override, and inside-profile DRC scoping.
- **[Physical Netlist](docs/NETLIST_SPEC.md)** — Copper/via connectivity extraction and open/short verification.
- **[Geometric DRC](docs/DRC_SPEC.md)** — 42-rule DRC (`DRC001`–`DRC054`), fab presets, and waivers.
- **[Export & Sessions](docs/EXPORT_AND_SESSIONS_SPEC.md)** — Tiled PNG/SVG export, `.gkproj` sessions, and auto-save.
- **[Format Parity & UX](docs/PARITY_AND_UX_SPEC.md)** — CAM dialect parity, per-layer transforms, statistics, and units.
- **[Pick & Place Overlay](docs/PNP_SPEC.md)** — Multi-EDA centroid parsers and component/RefDes overlay.
- **[Distribution & Packaging](docs/DISTRIBUTION_SPEC.md)** — Cross-platform installers, portable mode, and release packaging.
- **[Codebase Map](docs/CODEBASE_MAP.md)** — Index of workspace crates, files, and responsibilities.

### Test Corpus & Samples
- **[Corpus Test Harness](docs/CORPUS_TEST_SPEC.md)** — Ground-truth manifests in [`tests/corpus/`](tests/README.md) and Cargo regression tests.
- **[Sample Sources](docs/SAMPLE_SOURCES.md)** — Upstream public open-source and vendor EVM packages.
- **[Sample Packages](docs/SAMPLE_PACKAGES.md)** — Repackaged `.zip` test sets generated by [`scripts/repackage_samples.py`](scripts/README.md).

---

## Contributing & Policies

- **[Contributing Guide](CONTRIBUTING.md)** — Build setup, checks, and pull request workflow.
- **[Code of Conduct](CODE_OF_CONDUCT.md)** — Community participation standards.
- **[Security Policy](SECURITY.md)** — Reporting parser, geometry, or archive handling vulnerabilities.
- **[Changelog](CHANGELOG.md)** — Release history.
- **[Releasing Guide](docs/RELEASING.md)** — How tagged releases, GitHub Actions artifacts, and website deployments work.

---

## License & Third-Party Notices

Licensed under the **[GNU Affero General Public License v3.0 (AGPL-3.0-only)](LICENSE)**.

- UI icons are from **Lucide Icons** (ISC License; Feather-derived icons MIT License) — full license text in [crates/pcb-ui/assets/icons/LICENSE](crates/pcb-ui/assets/icons/LICENSE).
