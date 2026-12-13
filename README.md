<p align="left">
  <img src="crates/pcb-ui/assets/gerberkit-icon.svg" alt="GerberKit Logo" width="64" height="64" />
</p>

# GerberKit

A fast, native desktop PCB CAM viewer, revision differ, and DFM/DRC verification workbench written in Rust (`wgpu` + `egui`), with a shared integer-nanometer geometry core for interactive inspection and headless CI/CD checks.

Developed by **Anders Brandt** and released as open source under the **GNU Affero General Public License v3.0 (`AGPL-3.0-only`)**.

---

## Key Capabilities

- **Multi-Format CAM & Netlist Import** — Drag-and-drop `.zip` archives, folders, or individual files across Gerber RS-274X/X2/X3, Cadence Allegro `.art` + sidecar parameter files, `.gbrjob` stackups, Excellon/XNC/`.rou` drill & rout files (with automatic Mixed PTH/NPTH splitting), Pick-and-Place centroids, and IPC-D-356 / 356A / 356B bare-board test netlists.
- **Native GPU Vector Renderer (`wgpu`)** — Single-pass reverse-order `Stencil8` renderer (`1×` interactive / `4×` MSAA settled) combining analytic SDFs, tessellated `G36/G37` regions, and Morton spatial chunking for responsive 60–120 FPS pan/zoom on dense HDI boards.
- **CAM X-Ray & Realistic 2D PCB Preview** — Switch instantly (`R`) between classic multi-layer CAM X-Ray view and a Realistic 2D PCB Preview with selectable solder mask color, surface finish (ENIG, HASL, Immersion Silver/Tin, Bare Copper), silkscreen color, and punched drills.
- **Engineering Inspection, Transforms & Reports** — Polarity-aware hit-testing, overlapping hit cycling (`Tab` / `Shift+Tab`), marquee multi-select with aggregate metrics, center-to-center distance, magnetic snapping, dual measurement ruler (point-to-point + exact feature-to-feature minimum edge-to-edge gap), per-layer transforms (translate/rotate/mirror/scale/invert & two-object alignment), single-layer reload/unload, Gerber & Drill code statistics reports, Drills & Apertures histograms, IPC-D-356 Nets & Test Points with ratsnest MST overlay, Search (`Ctrl+F`), and Command Palette (`Ctrl+K`).
- **Native Projects & Persistent Configuration** — Save and reopen native TOML `.gkproj` project files (preserving stackup order, colors, visibility, format overrides, origin datum, and per-layer transforms), alongside customizable keyboard shortcuts, display units (`mm`/`mil`/`in`), theme-following canvas presets, and layer color palettes persisted in `config.toml`.

---

## Repository Layout

```text
gerberkit/
├── .github/           # GitHub Actions CI, issue/PR templates, and Dependabot config
├── crates/
│   ├── pcb-ir/        # Canonical Board IR (i64 nm coords, lossless contours, LogicalNetlist)
│   ├── pcb-geom/      # Shared 2D geometry, i_overlay normalization, R-trees, snapping
│   ├── pcb-diff/      # Gerber revision diffing (layer matching, i_overlay vector XOR, drill diff)
│   ├── pcb-drc/       # CAM intake Pre-Flight Audit (PF001–PF020) and future geometric DRC engine
│   ├── pcb-import/    # Multi-format CAM & netlist parsers, staging, and .zip/folder loader
│   ├── pcb-render/    # wgpu 2D hybrid SDF + mesh renderer, Realistic 2D preview, & Diff overlay
│   └── pcb-ui/        # Native eframe/egui desktop app (builds the `gerberkit` binary)
├── docs/              # Architecture specs, planned feature specs, and sample catalogs
├── scripts/           # Python scripts to fetch, repackage, and inspect vendor sample archives
├── tests/corpus/      # Data-driven JSON ground-truth manifests for pcb-import regression tests
└── reference/         # Gitignored local cache for Ucamco suites and third-party vendor samples
```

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

# Build an optimized release binary
cargo build --release --bin gerberkit
```

> **Local Reference Fixtures (`reference/`):** Official Ucamco reference specs/test suites and third-party vendor evaluation kits live locally in `reference/` (gitignored) and are used automatically by local integration and golden-PNG tests when present on disk. Contributors can reproduce the exact same public EVM test harness using [scripts/README.md](scripts/README.md) and the manifest in [docs/SAMPLE_SOURCES.md](docs/SAMPLE_SOURCES.md).

---

## Workspace Crates

| Crate | Purpose |
| :--- | :--- |
| `crates/pcb-ir` | Unified Board IR (`i64` nm coordinates, interned symbols, deduplicated X2/X3 metadata, lossless contours, stackup, transforms, blocks, and format-agnostic `LogicalNetlist` + `NetlistExtras`) |
| `crates/pcb-geom` | Shared 2D geometry & spatial engine (`i128` predicates, `i_overlay` `i64 ↔ i32` rebasing & two-step `G36/G37` normalization, `rstar` R-trees, `NetlistSpatialIndex`, ratsnest MST, vector-histogram registration, polarity-aware hit-testing, magnetic snapping, pairwise edge-to-edge gap) |
| `crates/pcb-diff` | Gerber revision diff engine: automated Old ↔ New layer pairing, drill diameter/hit diffing, and `i_overlay` vector XOR change clustering (`DiffRegion`s) |
| `crates/pcb-drc` | Pure, deterministic CAM Intake Pre-Flight Audit (`PF001`–`PF020`: outline closure, drill registration/scale, extents, `SameCoordinates` GUID, negative copper, stackup completeness, truncation, painted pads, implicit/zero-dia drill tools, `%IPNEG*%`, netlist alignment) and future geometric DRC engine |
| `crates/pcb-import` | Byte-oriented parsers for Gerber RS-274X/X2/X3, Cadence Allegro `.art`/sidecars, `.gbrjob`, Excellon/XNC/`.rou`, Pick-and-Place centroids, and IPC-D-356/356A/356B netlists + `.zip`/folder loader |
| `crates/pcb-render` | `wgpu` 2D hybrid renderer (single-pass reverse-order `Stencil8` `1×` interactive / `4×` MSAA settled SDF + instanced macro/region pass, Realistic 2D PCB Preview channel-packed shader, Morton spatial chunking, cached blit, headless snapshot harness) |
| `crates/pcb-ui` | Native `eframe`/`egui` desktop app (`gerberkit`) with classic menu bar, Hybrid Workbench layout (Layers, Drills & Apertures, Nets & Test Points, Inspector with IPC-356 cross-referencing), Realistic 2D PCB Preview, test-point/ratsnest overlay, Import Review Dialog, and `config.toml` |

---

## Documentation

### Architecture & Implemented Specifications
- **[Overall Technical Specification](docs/SPEC.md)** — Vision, architecture pillars, crate layout, and full roadmap (Milestones 1–4).
- **[Milestone 1 Specification (v0.1)](docs/MILESTONE_1.md)** *(Implemented)* — Detailed specification for the importer, shared geometry engine, single-pass reverse-order `Stencil8` `wgpu` renderer, and desktop UI.
- **[IPC-D-356 / 356A / 356B Netlist Importer Specification](docs/IPC356_SPEC.md)** *(Implemented)* — Tolerant 3-level parser for all three IPC-D-356 revisions and EDA dialects, format-agnostic `LogicalNetlist` IR, spatial registration, and desktop UI integration.
- **[User Settings Specification](docs/SETTINGS_SPEC.md)** *(Implemented)* — Persistent `config.toml` preferences, appearance, viewport/grid defaults, layer palette, and customizable keyboard shortcuts.
- **[Gerber Revision Diff Specification](docs/DIFF_SPEC.md)** *(Implemented — Milestone 1.5)* — Single-pass GPU Overlay & A/B Blink diffing, board alignment, `i_overlay` vector XOR change detection (`N`/`P` navigation), and drill/layer summary diff.
- **[CAM Intake Pre-Flight Audit Specification](docs/PREFLIGHT_SPEC.md)** *(Implemented — Milestone 1.5)* — Load-time structural, registration, stackup, and CAM hygiene audit (`PF001`–`PF020`) in `crates/pcb-drc` with live UI banner, status pill, and quick actions.
- **[Format Parity & Workbench UX Specification](docs/PARITY_AND_UX_SPEC.md)** *(Implemented)* — Real-world Gerber/Excellon CAM parser parity, native `.gkproj` project files, per-layer transforms, code statistics reports, `Inch` display units, and desktop UX upgrades.
- **[Pick & Place (PnP) & Component Overlay Specification](docs/PNP_SPEC.md)** *(Planned)* — Multi-EDA centroid parser (Altium, KiCad, gEDA, Eagle, Allegro) and world-space component body/refdes overlay.
- **[Codebase Module Map](docs/CODEBASE_MAP.md)** — Quick index of workspace crates, source files, and responsibilities.

### Test Corpus & Sample Catalogs
- **[Importer & Pre-Flight Corpus Test Harness Specification](docs/CORPUS_TEST_SPEC.md)** *(Implemented)* — Data-driven JSON expectation manifests in [`tests/corpus/`](tests/README.md), triage runner, and Cargo regression tests against real vendor EVMs.
- **[Sample Acquisition Manifest](docs/SAMPLE_SOURCES.md)** — Upstream catalog of public open-source and vendor EVM manufacturing packages.
- **[Repackaged Sample Index](docs/SAMPLE_PACKAGES.md)** — Feature-indexed catalog of clean drag-and-drop sample `.zip` packages generated by [`scripts/repackage_samples.py`](scripts/README.md).

---

## Contributing, Community & Security

- **[Contributing Guide](CONTRIBUTING.md)** — Build setup, code quality checks, architecture rules, and pull request workflow.
- **[Code of Conduct](CODE_OF_CONDUCT.md)** — Community standards for respectful engineering collaboration.
- **[Security Policy](SECURITY.md)** — Private vulnerability reporting process for parser, geometry, and archive handling issues.
- **[Changelog](CHANGELOG.md)** — Release history and notable changes.

---

## Author, License & Third-Party Notices

Created by **Anders Brandt**.  
Licensed under the **[GNU Affero General Public License v3.0 (AGPL-3.0-only)](LICENSE)**.

- UI icons are from **Lucide Icons** (ISC License; Feather-derived icons MIT License) — full license text in [crates/pcb-ui/assets/icons/LICENSE](crates/pcb-ui/assets/icons/LICENSE).
