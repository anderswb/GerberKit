# Changelog

All notable changes to **GerberKit** will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.2.0]

### Added
- **ODB++ Importer (`pcb-import`, `pcb-ui`, `pcb-cli`):** Native support for ODB++ directories and archives (`.zip`, `.tgz`, `.tar.gz`, `.tar`, and Unix `.Z` LZW-compressed files), including `matrix`/`stephdr` parsing, Appendix A standard & recursive user symbols, stroke text and Code 39 barcodes, recursive `STEP-REPEAT` arrays, drill/rout layers with mixed PTH/NPTH splitting, step board profiles, components & package outlines, `eda/data` per-feature net/pin bindings, `cadnet` netlists, zones, and `stackup.xml`.
- **Automatic Version Check & Auto-Updater (`pcb-update`, `pcb-ui`, `pcb-cli`):** Silent background startup check against GitHub Releases (throttled to once per 24 hours, configurable in `Settings → General`, manual `Help → Check for Updates`) with a non-intrusive top-right Menu Bar notice, inline download/progress, strict `SHA256SUMS.txt` verification, safe per-platform apply (Windows Inno Setup installer, portable & AppImage self-replace preserving `data/` and `portable`, browser fallback for `.deb`/`.rpm`), unsaved `.gkproj` guard, and an opt-in `pcb-cli update [--check] [--yes]` subcommand.

### Fixed
- **Reference-Audit Tooling (`pcb-import`, `pcb-drc`):** Resolved 7 edge-case bugs uncovered during reference-suite auditing.
- **Linux CI GPU Tests (`.github/workflows/`):** Serialized `pcb-render` GPU tests on Linux Mesa lavapipe runners to prevent flaky concurrent failures.

### Changed
- **Website (`site/`):** Added SEO metadata, JSON-LD `SoftwareApplication` schema, `sitemap.xml`, and PNG `og:image`.

## [0.1.3]

### Changed
- **Windows Installer (`packaging/windows/`):** Polished the Inno Setup installer and added branded 100%/150%/200% HiDPI wizard header and sidebar graphics.

### Added
- **Screenshot Capture Script (`scripts/`):** Added a Linux/WSL headless UI screenshot capture wrapper (`scripts/capture_ui_screenshots.sh`).

## [0.1.2]

### Added
- **First-Run Theme Selection Modal (`pcb-ui`):** Added a first-run theme chooser displayed immediately after dismissing the Welcome modal, offering `Dark (Recommended)`, `Light`, and `System` radio options with live preview and persistent `theme_prompt_completed` tracking in `config.toml` (existing configs upgrade silently).
- **Demo Recorder & Website Video Showcase (`pcb-ui`, `site/`):** Added a scripted headless demo recorder (`--capture-demos`) and a 2×3 *In Action* video grid on the GerberKit website.

## [0.1.1]

### Changed
- **Website & README Screenshots (`site/`, `README.md`, `pcb-ui`):** Replaced all Dark and Light website screenshots and the README hero image with captures of the public TI `LAUNCHXL-CC1352P` reference design (`SWRC349` / `SWRC350`), added tight close-up framing for the Measurement Ruler, Geometric DRC, and Top Copper Revision Diff views, and removed internal implementation details from the user-facing site copy.
- **Dependencies & CI:** Updated `rstar` to `0.14`, updated GitHub Actions (`upload-artifact` v7, `download-artifact` v8, `macos-15-intel` CI runner), and configured Dependabot to ignore breaking `wgpu` major updates.

## [0.1.0] — Initial Public Release

### Added
- **Cross-Platform Installers, True Portable Mode & Release Packaging (`packaging/`, `pcb-ui`, `.github/workflows/release.yml`):** Native installers (Windows Inno Setup `.exe`, macOS Universal `.dmg`, Linux `.deb` & `.rpm`), portable desktop packages (`.zip`, AppImage, `.tar.gz` with `portable` marker / `GERBERKIT_DATA_DIR` self-contained `data/` storage), standalone `pcb-cli` archives, OS `.gkproj` file associations, and positional startup path support in `gerberkit`.
- **Board Profile Detection, Interactive Outline Tool & Inside-Profile DRC Scoping (`pcb-geom`, `pcb-import`, `pcb-drc`, `pcb-ui`, `pcb-cli`):** Junction-aware closed-loop extraction with copper/drill overlap scoring and cross-layer fallback guessing (`PF024`), default-ON Board Profile viewport overlay, non-blocking interactive `Define Board Outline` tool (Pick Loop, From Selected Lines, 2-Click Draw Rect, internal cutouts, Reset/Clear), `.gkproj` `[board_profile]` persistence, DRC inside-profile scoping by default (`check_outside_profile` / `--include-outside-profile`), and `pcb-cli --profile-from <project.gkproj>`.
- **Headless CI/CD CLI (`crates/pcb-cli` — Milestone 4):** Zero-UI headless `pcb-cli` binary providing `check` (Pre-Flight + physical netlist + Geometric DRC + `pcb-drc-waivers.toml`), `diff` (exact integer-polygon XOR & drill diff), and `export` (headless `wgpu` PNG & 1:1 SVG), with deterministic exit codes (`0`/`1`/`2`), JSON, SARIF 2.1.0, GitHub-flavored Markdown, and RFC-4180 CSV formatters, plus optional cropped PNG violation/diff thumbnails (`--thumbnails-dir`).
- **Geometric & Morphological DRC Engine, Fab Presets & Waivers (`pcb-drc`, `pcb-geom`, `pcb-ui` — Milestones 3a & 3b):** Full 42-rule DRC engine covering copper clearance/edge/keepout, drill annular rings/aspect ratio/clearances/backdrill trimming, solder mask expansion/exposed copper, silkscreen clearances, and Milestone 3b integer-offsetting morphological checks (`DRC050` min trace width, `DRC051` copper slivers, `DRC052` acute acid traps, `DRC053` solder mask bridges, `DRC054` silkscreen line width). Ships with 11 built-in fab-house & IPC-2221 presets, custom TOML preset management, persistent `pcb-drc-waivers.toml` waivers with fingerprint/spatial/net matching, and full `pcb-ui` Rules Editor, Waivers workflow, and DRC drawer integration.
- **Physical Netlist Extraction & Verification (`pcb-drc`, `pcb-ir` — Milestone 2):** Exact copper-island and plated-drill/via-bridge connectivity extraction with physical-vs-logical (IPC-D-356 & Gerber X2) open/short verification.
- **Multi-EDA Pick-and-Place Parser & World-Space RefDes Overlay (`pcb-import`, `pcb-ui`):** Clean-room centroid parser (Altium/Protel, KiCad, gEDA, Eagle, JLCPCB, Allegro) with per-value unit parsing, Top/Bottom auto-splitting, rotated body & Pin-1 outlines, and `rstar`-culled Auto-LOD (`>= 18 px`), mirror-safe world-space RefDes labels.
- **PNG/SVG Export, Auto-Save Sessions & `.gkproj` `[diff]` Persistence (`pcb-render`, `pcb-ui`):** High-DPI tiled headless PNG export (`pHYs` DPI metadata, CAM/Realistic/Diff modes), 1:1 physical-scale SVG export, SHA-256 source integrity hashing, debounced auto-save sessions with dirty-close guard, and full `.gkproj` `[diff]` section persistence (Rev A/B sources, alignment offset, and manual layer-pair overrides).
- **`pcb-drc` (Milestone 1.5 — CAM Intake Pre-Flight Audit):** New pure-Rust audit crate (`PF001`–`PF024`) checking outline presence/closure/guessed-outline verification, drill registration & scale mismatches, layer extents outside profile, `%TF.SameCoordinates` GUID mismatches, negative copper without closed profile, missing solder mask / drills, truncated files, zero-size physical apertures, self-intersecting cut-ins, painted pads, duplicate layer roles, empty physical layers, comment-only (`TOOL-SELECT NO`) and zero-diameter drill tools, inferred Excellon formats, unclassified layers, legacy `%IPNEG*%` image polarity, and IPC-D-356 netlist alignment/connectivity (`PF020`–`PF023`). Integrated into `pcb-ui` with background-thread execution, automatic re-run on merges and live Excellon format overrides, dismissible viewport banner, status-bar pill, `Tools → Pre-Flight Audit`, and a two-tab bottom drawer (`Pre-Flight` | `Parse Warnings`) with click-to-expand explanations, click-to-jump, and `Fix NC Format` / solo `Focus Layer` quick actions.
- **`pcb-diff` (Milestone 1.5 — Gerber Revision Diff):** Automated Old ↔ New layer matching, GPU Overlay & A/B Blink diff rendering, snap alignment, background `i_overlay` vector XOR change clustering (`N`/`P` navigation), and drill diff summary.
- **Unified Multi-Source Import Dialog (`pcb-ui`):** Single `File → Import...` (`Ctrl+O`) workflow supporting files, folders, `.zip` archives, and netlists with `Replace`, `Append`, `OverwriteMatching`, and `Diff` modes.
- **Core Workbench & Engine (`pcb-ir`, `pcb-geom`, `pcb-import`, `pcb-render`, `pcb-ui` — Milestone 1):**
  - `pcb-ir`: Canonical Board IR with `i64` nanometer coordinates, interned symbols, deduplicated Gerber X2/X3 metadata, lossless line+arc contours, stackup metadata, aperture transforms/blocks, and format-agnostic `LogicalNetlist` + `NetlistExtras`.
  - `pcb-geom`: Exact `i128` 2D predicates, `i_overlay` `i64 ↔ i32` rebased two-step `G36/G37` normalization, `rstar` spatial indices, `NetlistSpatialIndex`, ratsnest MST, vector-histogram auto-registration, polarity-aware hit-testing, magnetic snapping, and pairwise minimum edge-to-edge gap calculation.
  - `pcb-import`: Byte-oriented parsers for Gerber RS-274X/X2/X3, Cadence Allegro `.art` + sidecars, `.gbrjob`, Excellon/XNC/`.rou` drill & rout files (including automatic Mixed PTH/NPTH splitting), Pick-and-Place centroids, and IPC-D-356/356A/356B netlists, plus `.zip`/folder staging and a data-driven corpus regression harness.
  - `pcb-render`: Single-pass reverse-order `Stencil8` `wgpu` 2D hybrid SDF + mesh renderer (`1×` interactive / `4×` MSAA settled), Realistic 2D PCB Preview shader with material/finish presets, Morton spatial chunking, cached blit, and headless snapshot testing.
  - `pcb-ui` (`gerberkit`): Native `eframe`/`egui` desktop workbench with classic menu bar, Layers panel, Drills & Apertures panels, Nets & Test Points panel, Inspector with IPC-D-356 cross-referencing, Realistic 2D / X-Ray toggle, dual measurement ruler (P2P + Edge Gap), Search & Command Palette, Import Review Dialog, embedded Lucide SVG icons, and persistent `config.toml` settings.
- **Open-Source & Release Infrastructure:** `AGPL-3.0-only` `LICENSE`, `CONTRIBUTING.md`, `CODE_OF_CONDUCT.md`, `SECURITY.md`, `CHANGELOG.md`, `docs/RELEASING.md`, `.editorconfig`, GitHub Actions CI & cross-platform Release workflows, static website (`site/`), issue/PR templates, and Dependabot configuration.
