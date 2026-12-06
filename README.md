<p align="left">
  <img src="crates/pcb-ui/assets/gerberkit-icon.svg" alt="GerberKit Logo" width="64" height="64" />
</p>

# GerberKit

A fast, native desktop PCB CAM viewer, revision differ, and DFM/DRC verification workbench written in Rust (`wgpu` + `egui`), with a shared geometry core for interactive inspection and headless CI/CD checks.

Developed by **Anders Brandt** at **A. Brandt Consult** and released as open source under `MIT OR Apache-2.0`.

## Documentation
- **[Overall Technical Specification](docs/SPEC.md)** — Vision, architecture pillars, crate layout, and full roadmap (Milestones 1–4).
- **[Milestone 1 Specification (v0.1)](docs/MILESTONE_1.md)** — Detailed specification for the importer, shared geometry engine, single-pass reverse-order `Stencil8` `wgpu` renderer, and desktop UI.
- **[IPC-D-356 / 356A / 356B Netlist Importer Specification](docs/IPC356_SPEC.md)** — Tolerant 3-level parser for all three IPC-D-356 revisions and EDA dialects, format-agnostic `LogicalNetlist` IR, spatial registration, and desktop UI integration.
- **[CAM Intake Pre-Flight Audit Specification (Milestone 1.5)](docs/PREFLIGHT_SPEC.md)** — Load-time structural, registration, stackup, and CAM hygiene audit (`pcb-drc::preflight`, rules `PF001`–`PF014`).
- **[Gerber Revision Diff Specification (Milestone 1.5)](docs/DIFF_SPEC.md)** — Single-pass GPU Overlay & A/B Blink diffing, board alignment, `pcb-diff` `i_overlay` vector XOR change detection (`N`/`P` navigation), and drill/layer summary diff.
- **[User Settings Specification](docs/SETTINGS_SPEC.md)** — Persistent `config.toml` preferences, appearance, viewport/grid defaults, layer palette, and customizable keyboard shortcuts.
- **[Importer & Pre-Flight Corpus Test Harness Specification](docs/CORPUS_TEST_SPEC.md)** — Data-driven JSON expectation manifests, bootstrap/triage runner, and Cargo regression tests against real vendor EVMs.
- **[GUI Design Mockups](docs/mockups/README.md)** — Exploratory HTML layout reference (Concept D · Hybrid Workbench).

## Workspace Crates

| Crate | Purpose |
| :--- | :--- |
| `crates/pcb-ir` | Unified Board IR (`i64` nm coordinates, interned symbols, deduplicated X2/X3 metadata, lossless contours, stackup, transforms, blocks, and format-agnostic `LogicalNetlist` + `NetlistExtras`) |
| `crates/pcb-geom` | Shared 2D geometry & spatial engine (`i128` predicates, `i_overlay` `i64 ↔ i32` rebasing & two-step `G36/G37` normalization, `rstar` R-trees, `NetlistSpatialIndex`, ratsnest MST, vector-histogram registration, polarity-aware hit-testing, magnetic snapping, pairwise edge-to-edge gap) |
| `crates/pcb-import` | Byte-oriented parsers for Gerber RS-274X/X2/X3, Cadence Allegro `.art`/sidecars, `.gbrjob`, Excellon/XNC/`.rou`, Pick-and-Place centroids, and IPC-D-356/356A/356B netlists + `.zip`/folder loader |
| `crates/pcb-render` | `wgpu` 2D hybrid renderer (single-pass reverse-order `Stencil8` `1×` interactive / `4×` MSAA settled SDF + instanced macro/region pass, Realistic 2D PCB Preview channel-packed shader, Morton spatial chunking, cached blit, headless snapshot harness) |
| `crates/pcb-ui` | Native `eframe`/`egui` desktop app (`gerberkit`) with classic menu bar, Hybrid Workbench layout (Layers, Drills & Apertures, Nets & Test Points, Inspector with IPC-356 cross-referencing), Realistic 2D PCB Preview, test-point/ratsnest overlay, Import Review Dialog, and `config.toml` |

## Building & Running

Requires Rust `1.95+` (edition `2024`) and, on Windows, Visual Studio 2022 C++ Build Tools (MSVC linker + Windows SDK).

```powershell
# Run workspace unit tests
cargo test --workspace

# Launch the desktop application
cargo run -p pcb-ui
```

> **Local Reference Fixtures (`reference/`):** Official Ucamco reference specs/test suites and third-party vendor evaluation kits live in `reference/` locally (gitignored) and are used automatically by local integration and golden-PNG tests when present on disk. Contributors can reproduce the exact same public EVM test harness using [scripts/README.md](scripts/README.md) and the manifest in [docs/SAMPLE_SOURCES.md](docs/SAMPLE_SOURCES.md).

## Author & License

Created by **Anders Brandt** — **A. Brandt Consult**.  
Dual-licensed under either **MIT** or **Apache-2.0** at your option.
