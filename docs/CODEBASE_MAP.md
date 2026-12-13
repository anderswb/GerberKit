# GerberKit — Codebase Module Map

Quick reference for locating code without scanning the workspace.
Files marked **`[SPLIT-ON-TOUCH]`** exceed 50 KB — per `AGENTS.md`, remind the user before making non-trivial edits and ask if they want to decompose them into submodules while touching them.

---

## `crates/pcb-ir` — Unified Board Intermediate Representation
Format-agnostic PCB data model (`i64` nanometers, interned symbols, lossless contours, stackup, netlist).
- `src/lib.rs` (1.7 KB) — Thin re-export facade.
- `src/coords.rs` (6.0 KB) — `i64` nm coordinates, `Point`, `BBox`, unit conversions.
- `src/transform.rs` (7.2 KB) — 2D affine / mirror / rotation / scale transforms (`%LS`/`%LM`/`%LR`).
- `src/intern.rs` (2.6 KB) — Interned string/symbol tables.
- `src/aperture.rs` (2.8 KB) — Sequential `ApertureId`, standard & macro aperture definitions.
- `src/geometry.rs` (3.5 KB) — Lossless `Contour`, `ContourSegment` (line/arc), `Region`, primitives.
- `src/layer.rs` (5.1 KB) — `LayerRole`, `CopperSide`, `CopperKind`, `Layer`, polarity metadata.
- `src/meta.rs` (5.2 KB) — Board metadata, EDA provenance, diagnostics.
- `src/board.rs` (4.0 KB) — Top-level `Board` container, `BoardProfile`, stackup.
- `src/netlist.rs` (13.7 KB) — Format-agnostic `LogicalNetlist` + lossless `NetlistExtras::Ipc356`, `NetlistRegistration`.

## `crates/pcb-geom` — Shared 2D Geometry & Spatial Engine
Single source of truth for geometry operations shared by `pcb-ui`, `pcb-render`, `pcb-diff`, and `pcb-drc`.
- `src/lib.rs` (1.4 KB) — Thin re-export facade.
- `src/predicates.rs` (12.0 KB) — Exact `i128` 2D predicates, `point_in_ring`.
- `src/normalize.rs` (16.9 KB) — `i64`↔`i32` rebasing, `i_overlay 9` contour simplification & two-step `G36/G37` union, arc linearization.
- `src/spatial.rs` (28.7 KB) — `rstar` R-trees, polarity-aware hit-testing.
- `src/netlist_spatial.rs` (14.4 KB) — `NetlistSpatialIndex` for IPC-D-356 pads/vias/test points.
- `src/snap.rs` (10.8 KB) — R-tree-backed magnetic snapping (`find_nearest_snap_indexed`).
- `src/distance.rs` (26.6 KB) — Pairwise minimum edge-to-edge clearance / ruler gap math.

## `crates/pcb-import` — CAM & Netlist Parsers
Parses Gerber X2/X3, Excellon/XNC, Allegro, PADS, `.gbrjob`, PnP, and IPC-D-356 into `pcb-ir`. Never touches `wgpu`.
- `src/lib.rs` (1.1 KB) — Thin re-export facade.
- `src/plan.rs` (45.6 KB) — Import staging, `ImportPlan`, provenance, advisor notes, mixed PTH/NPTH split.
- `src/loader.rs` (49.5 KB) — Parallel (`rayon`) board loading, archive extraction, copper side promotion, drill span refinement.
- `src/classify.rs` (44.4 KB) — Multi-EDA filename/content layer classification (KiCad, Altium, Allegro, PADS, Eagle, Mentor, RF).
- `src/gerber/mod.rs` (18.2 KB) — Gerber RS-274X / X2 / X3 parser orchestration, state, coordinate decoding, legacy transforms.
- `src/gerber/lexer.rs` (10.7 KB) — Header `%MO`/`%FS` format detection, EDA comment scanning, byte lexing helpers.
- `src/gerber/extended.rs` (23.8 KB) — Extended `%...%` command handlers (`%AD`/`%AM`/`%AB`/`%SR`/`%LP`/`%TF`/`%TA`/`%TO`/`%TD`).
- `src/gerber/commands.rs` (25.2 KB) — Word command (`G`/`D`/`M`/`X`/`Y`/`I`/`J`) execution, arcs, regions, flashes, strokes.
- `src/gerber/tests.rs` (4.3 KB) — Unit tests for Gerber parser.
- `src/gerber_macro.rs` (21.7 KB) — `%AM%` aperture macro expression evaluator & primitives.
- `src/excellon/mod.rs` (0.4 KB) — Excellon / XNC / `.rou` parser re-export facade.
- `src/excellon/header.rs` (6.2 KB) — Header unit flags, tool table (`TnnC...`), and Allegro comment parsing.
- `src/excellon/format.rs` (18.4 KB) — `Auto-fit` (`AutoBBox`) format inference, bbox scoring, and coordinate decoding.
- `src/excellon/body.rs` (27.9 KB) — Drill/rout body execution (hits, slots, arcs, repeat commands, Allegro companion tools).
- `src/excellon/tests.rs` (8.5 KB) — Unit tests for Excellon parser.
- `src/allegro.rs` (23.5 KB) — Cadence Allegro `.art` header/comment & `G04 Layer:` heuristics.
- `src/gbrjob.rs` (16.6 KB) — Gerber Job (`.gbrjob`) JSON parser & partial `FilesAttributes` enrichment.
- `src/profile.rs` (18.4 KB) — Board outline (`BoardProfile`) loop reconstruction & cutout filtering.
- `src/pnp.rs` (8.8 KB) — Pick-and-place centroid parser.
- `src/ipc356/mod.rs` (57.1 KB) **`[SPLIT-ON-TOUCH]`** — IPC-D-356 / 356A / 356B parser orchestration, padstack grouping, mask convention detection.
- `src/ipc356/pass1.rs` (18.8 KB) — Pass-1 header/units/`P  NNAME` alias table extraction.
- `src/ipc356/records.rs` (29.8 KB) — 3-level tolerant record parser (fixed-column → anchor fallback → raw capture).
- `src/ipc356/tests.rs` (7.0 KB) — Unit tests for IPC-356.
- `src/corpus.rs` (17.1 KB) — Corpus ground-truth JSON manifest schema & verifier.
- `examples/corpus_runner.rs` (5.2 KB), `tests/corpus.rs` (2.1 KB), `tests/reference_suites.rs` (14.8 KB) — Corpus & reference regression tests.

## `crates/pcb-drc` — Pre-Flight Audit & DRC
- `src/lib.rs` (0.4 KB) — Thin re-export facade.
- `src/preflight/mod.rs` (0.4 KB) — Pre-Flight Audit re-export facade.
- `src/preflight/rules.rs` (4.5 KB) — `PreflightRuleId` (`PF001`–`PF020`), severities, quick actions, and report types.
- `src/preflight/checks.rs` (44.2 KB) — Load-time CAM Intake Pre-Flight Audit checks (`run_preflight`) and painted-pad detection.
- `src/preflight/tests.rs` (24.4 KB) — Unit tests for Pre-Flight Audit rules.
- `examples/preflight_corpus.rs` (5.2 KB), `tests/reference_preflight.rs` (6.0 KB) — Pre-flight verification harness.

## `crates/pcb-diff` — Headless Revision Diff Engine
- `src/lib.rs` (4.1 KB) — Diff API facade & summary types.
- `src/matching.rs` (17.8 KB) — Automatic Old vs. New layer pairing.
- `src/align.rs` (4.0 KB) — Board registration / alignment offset calculation.
- `src/flatten.rs` (24.6 KB) — Polarity-aware vector flattening to `i_overlay` polygons.
- `src/xor.rs` (14.1 KB) — Vector XOR change region extraction & clustering (`N`/`P` navigation).
- `src/drill_diff.rs` (10.0 KB) — Drill hit & tool table diffing.
- `tests/diff_tests.rs` (17.1 KB) — Diff unit & integration tests.

## `crates/pcb-render` — `wgpu` 2D GPU Renderer
Single-pass reverse-order `Stencil8` renderer, Realistic 2D Preview, Diff GPU overlay, and headless snapshots.
- `src/lib.rs` (1.2 KB) — Thin re-export facade.
- `src/camera.rs` (3.5 KB) — World ↔ screen projection, zoom, pan, flip-X.
- `src/mesh.rs` (46.3 KB) — SDF instance packing, Morton sorting/chunking, `lyon` region/macro tessellation.
- `src/realistic.rs` (21.5 KB) — Realistic 2D material presets & uniforms.
- `src/diff.rs` (6.8 KB) — GPU diff mode render parameters & state.
- `src/headless.rs` (12.4 KB) — Offscreen `wgpu` headless renderer for golden tests.
- `src/pipeline/mod.rs` (51.9 KB) **`[SPLIT-ON-TOUCH]`** — `BoardRenderer`, GPU resources, render-pass dispatch, WGSL pipelines.
- `src/pipeline/cam_pass.rs` (29.1 KB) — Reverse-order `Stencil8` CAM X-Ray pass & blit.
- `src/pipeline/realistic_pass.rs` (30.8 KB) — Additive channel-packed (`R`/`G`/`B`/`A`) Realistic 2D pass.
- `src/pipeline/diff_pass.rs` (38.0 KB) — Overlay & A/B Blink GPU diff pass.
- `tests/golden_render.rs` (39.6 KB), `tests/diff_render.rs` (12.1 KB) — Ucamco golden PNG & multi-adapter GPU pipeline tests.

## `crates/pcb-ui` — Native `egui` Desktop Application (`gerberkit`)
- `src/main.rs` (6.2 KB) — Entry point, CLI `--capture-ui` flag parsing, panic hook, `eframe` bootstrap.
- `src/config.rs` (24.1 KB) — `UserConfig`, `config.toml` persistence, units, theme, layer palette, keybindings.
- `src/icons.rs` (7.1 KB) — Embedded Lucide SVG icons & helpers.
- `src/widgets.rs` (2.3 KB) — Shared reusable `egui` widget helpers.
- `src/component.rs` (15.7 KB) — Component/refdes data & lookup helpers.
- `src/viewport/mod.rs` (5.1 KB) — `egui-wgpu` canvas callback (`BoardViewportCallback`), GPU resource init, re-export facade.
- `src/viewport/input.rs` (1.5 KB) — Screen ↔ world coordinate projection helpers (`screen_to_world`, `world_to_screen`).
- `src/viewport/overlays.rs` (45.3 KB) — Canvas background, CAD grid, feature/netlist/diff highlights, snap & ruler overlays.
- `src/import_dialog/mod.rs` (55.1 KB) **`[SPLIT-ON-TOUCH]`** — Unified multi-source `File → Import...` dialog state, staging, source bar, and window orchestration.
- `src/import_dialog/table.rs` (26.3 KB) — Staged file review table, stackup reordering, and layer role presets.
- `src/import_dialog/drawers.rs` (12.2 KB) — Toggleable Layer Info and Import Advisor drawers.
- `src/import_dialog/format_popover.rs` (8.7 KB) — Anchored Gerber / NC Drill coordinate format override popover.
- `src/settings_dialog.rs` (36.0 KB) — Settings window (Appearance, Viewport, Units, Palette, Shortcuts).
- `src/diff_mode/mod.rs` (0.3 KB) — Revision Diff UI re-export facade.
- `src/diff_mode/state.rs` (15.6 KB) — `DiffSessionState`, pair matching, and background `rayon` XOR worker.
- `src/diff_mode/toolbar.rs` (14.1 KB) — Contextual top Diff Controls bar (modes, blink, channels, alignment, navigation).
- `src/diff_mode/drawer.rs` (27.5 KB) — Diff Layers panel, Drill & Rout Diff panel, and bottom Changes drawer.
- `src/capture.rs` (34.0 KB) — Headless 2× HiDPI screenshot capture harness (`--capture-ui`, `--theme`, `--filter`).
- `src/app/mod.rs` (45.4 KB) — `GerberKitApp` state, constructors, camera/selection/preflight helpers, `eframe::App`.
- `src/app/layout.rs` (63.9 KB) **`[SPLIT-ON-TOUCH]`** — Main workbench panel layout, central viewport wiring, and modal orchestration (`render_ui`).
- `src/app/toolbar.rs` (7.6 KB) — Compact top action toolbar (`View → Toolbar`).
- `src/app/status_bar.rs` (4.9 KB) — Bottom status bar (coordinates, units, input mode, render mode, zoom, diagnostics, FPS).
- `src/app/menu.rs` (26.3 KB) — Classic top `MenuBar` (`File | Edit | View | Layers | Tools | Help`).
- `src/app/import.rs` (24.5 KB) — Background board/netlist import worker wiring & drag-and-drop handling.
- `src/app/modals.rs` (12.0 KB) — Welcome, About, and Keyboard Shortcuts modals.
- `src/app/shortcuts.rs` (11.9 KB) — Global keyboard shortcut dispatch & mode/enablement guards.
- `src/panels/mod.rs` (0.9 KB) — Panel module index.
- `src/panels/layers.rs` (24.0 KB) — Layers rail (stackup groups, swatches, visibility, `GBR`/`NC` badges).
- `src/panels/inspector.rs` (43.4 KB) — Right-hand Inspector (selected primitive/pad/net properties, right-click copy menus).
- `src/panels/drills_apertures.rs` (17.3 KB) — Cached `DrillsAndAperturesStats` table & highlight controls.
- `src/panels/nets.rs` (11.6 KB) — Nets & test points browser panel.
- `src/panels/preflight.rs` (27.0 KB) — Pre-Flight Audit banner, status pill, findings drawer, quick actions.
- `src/panels/palette.rs` (15.0 KB) — Command Palette & Find/Jump-to modal.
