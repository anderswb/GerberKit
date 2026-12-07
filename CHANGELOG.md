# Changelog

All notable changes to **GerberKit** will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added
- Repository open-source readiness: official `AGPL-3.0-only` `LICENSE`, `CONTRIBUTING.md`, `CODE_OF_CONDUCT.md`, `SECURITY.md`, `CHANGELOG.md`, `.editorconfig`, GitHub Actions CI workflow, issue/PR templates, and Dependabot configuration.

## [0.1.0] — Milestone 1

### Added
- **`pcb-ir`:** Canonical Board IR with `i64` nanometer coordinates, interned symbols, deduplicated Gerber X2/X3 metadata, lossless line+arc contours, stackup metadata, aperture transforms/blocks, and format-agnostic `LogicalNetlist` + `NetlistExtras`.
- **`pcb-geom`:** Exact `i128` 2D predicates, `i_overlay` `i64 ↔ i32` rebased two-step `G36/G37` normalization, `rstar` spatial indices, `NetlistSpatialIndex`, ratsnest MST, vector-histogram auto-registration, polarity-aware hit-testing, magnetic snapping, and pairwise minimum edge-to-edge gap calculation.
- **`pcb-import`:** Byte-oriented parsers for Gerber RS-274X/X2/X3, Cadence Allegro `.art` + sidecars, `.gbrjob`, Excellon/XNC/`.rou` drill & rout files (including automatic Mixed PTH/NPTH splitting), Pick-and-Place centroids, and IPC-D-356/356A/356B netlists, plus `.zip`/folder staging and a data-driven corpus regression harness.
- **`pcb-render`:** Single-pass reverse-order `Stencil8` `wgpu` 2D hybrid SDF + mesh renderer (`1×` interactive / `4×` MSAA settled), Realistic 2D PCB Preview shader with material/finish presets, Morton spatial chunking, cached blit, and headless snapshot testing.
- **`pcb-ui` (`gerberkit`):** Native `eframe`/`egui` desktop workbench with classic menu bar, Layers panel, Drills & Apertures panels, Nets & Test Points panel, Inspector with IPC-D-356 cross-referencing, Realistic 2D / X-Ray toggle, dual measurement ruler (P2P + Edge Gap), Search & Command Palette, Import Review Dialog, embedded Lucide SVG icons, and persistent `config.toml` settings.
