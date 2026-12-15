# GerberKit — Codebase Module Map

Quick reference for locating code without scanning the workspace.
Files marked **`[SPLIT-ON-TOUCH]`** exceed 50 KB — per `AGENTS.md`, remind the user before making non-trivial edits and ask if they want to decompose them into submodules while touching them.

---

## `crates/pcb-ir` — Unified Board Intermediate Representation
Format-agnostic PCB data model (`i64` nanometers, interned symbols, lossless contours, stackup, netlist).
- `src/lib.rs` (1.8 KB) — Thin re-export facade.
- `src/coords.rs` (11.6 KB) — `i64` nm coordinates, `Point`, `BBox`, unit conversions (`mm`/`mil`/`in`), unambiguous Gerber/Excellon format labels.
- `src/transform.rs` (25.8 KB) — 2D affine / mirror / rotation / scale transforms (`%LS`/`%LM`/`%LR`), `LayerTransform` bake-on-apply helpers.
- `src/intern.rs` (2.6 KB) — Interned string/symbol tables.
- `src/aperture.rs` (2.8 KB) — Sequential `ApertureId`, standard & macro aperture definitions.
- `src/geometry.rs` (3.4 KB) — Lossless `Contour`, `ContourSegment` (line/arc), `Region`, primitives.
- `src/layer.rs` (5.8 KB) — `LayerRole` (incl. `Cutout`, `KeepOut`), `CopperSide`, `CopperKind`, `Layer`, `LayerDisplay` (incl. `inverted`), polarity metadata.
- `src/meta.rs` (5.2 KB) — Board metadata, EDA provenance, diagnostics, `LegacyGerberMeta`.
- `src/stats.rs` (2.9 KB) — `LayerParseStats`, `GerberCodeStats`, `DrillCodeStats`, `DrillToolStats` sidecars.
- `src/board.rs` (3.9 KB) — Top-level `Board` container, `BoardProfile`, stackup.
- `src/netlist.rs` (13.4 KB) — Format-agnostic `LogicalNetlist` + lossless `NetlistExtras::Ipc356`, `NetlistRegistration`.
- `src/physical_netlist.rs` (5.0 KB) — Extracted `PhysicalNetlist` / `PhysicalNet` / `CopperIsland` / `ViaBridge` + `net_for_primitive` / `net_at_point` lookups.

## `crates/pcb-geom` — Shared 2D Geometry & Spatial Engine
Single source of truth for geometry operations shared by `pcb-ui`, `pcb-render`, `pcb-diff`, and `pcb-drc`.
- `src/lib.rs` (1.4 KB) — Thin re-export facade.
- `src/predicates.rs` (11.7 KB) — Exact `i128` 2D predicates, `point_in_ring`.
- `src/normalize.rs` (17.0 KB) — `i64`↔`i32` rebasing, `i_overlay 9` contour simplification & two-step `G36/G37` union, arc linearization.
- `src/spatial.rs` (30.5 KB) — `rstar` R-trees, polarity-aware hit-testing, marquee box queries.
- `src/netlist_spatial.rs` (14.1 KB) — `NetlistSpatialIndex` for IPC-D-356 pads/vias/test points.
- `src/snap.rs` (10.5 KB) — R-tree-backed magnetic snapping (`find_nearest_snap_indexed`).
- `src/distance.rs` (29.3 KB) — Pairwise minimum edge-to-edge clearance / ruler gap & center-to-center distance math.
- `src/flatten.rs` (26 KB) — Painter's-order `flatten_layer` to `i_overlay` polygons (moved from `pcb-diff`), `flatten_primitive`, `flatten_drill_primitive`.

## `crates/pcb-import` — CAM & Netlist Parsers
Parses Gerber RS-274X/RS-274D/X2/X3, Excellon/XNC, Allegro, PADS, `.gbrjob`, PnP, and IPC-D-356 into `pcb-ir`. Never touches `wgpu`.
- `src/lib.rs` (1.2 KB) — Thin re-export facade.
- `src/lines.rs` (2.1 KB) — Unified line-ending normalizer (`\r\n`, `\n\r`, `\r`, `\n`) with 1-based line tracking.
- `src/plan.rs` (48.6 KB) — Import staging, `ImportPlan`, provenance, row-linked advisor notes, mixed PTH/NPTH split, primary outline selection.
- `src/loader.rs` (50.2 KB) **`[SPLIT-ON-TOUCH]`** — Parallel (`rayon`) board loading, archive extraction, single-layer reload, copper side promotion, drill span refinement.
- `src/classify.rs` (48.4 KB) — Multi-EDA filename & whole-file content classification (KiCad, Altium, Allegro, PADS, Eagle, Mentor, RF) with binary guard.
- `src/gerber/mod.rs` (24.0 KB) — Gerber RS-274X / RS-274D / X2 / X3 parser orchestration, state, coordinate decoding, `%IF` include files.
- `src/gerber/lexer.rs` (10.8 KB) — Header `%MO`/`%FS` format detection, EDA comment scanning, byte lexing helpers.
- `src/gerber/extended.rs` (41.9 KB) — Extended `%...%` command handlers (`%AD`/`%AM`/`%AB`/`%SR`/`%LP`/`%TF`/`%TA`/`%TO`/`%TD`, legacy `%IR`/`%MI`/`%SF`/`%AS`/`%IO`/`%RO`/`%IJ`/`%KO`, `%IN`/`%LN`/`%PF`/`%IC`).
- `src/gerber/commands.rs` (39.3 KB) — Word command (`G`/`D`/`M`/`X`/`Y`/`I`/`J`) execution, `D4–D9`, arcs, regions, flashes, strokes.
- `src/gerber/transforms.rs` (15.7 KB) — Modal legacy Gerber image transform state & bake helpers.
- `src/gerber/tests.rs` (4.3 KB) — Unit tests for Gerber parser.
- `src/gerber_macro.rs` (24.2 KB) — `%AM%` aperture macro expression evaluator (scientific notation, omitted trailing args, exposure `2` toggle) & primitives.
- `src/excellon/mod.rs` (0.5 KB) — Excellon / XNC / `.rou` parser re-export facade.
- `src/excellon/header.rs` (12.0 KB) — Header unit flags, `ICI`/`FMAT`/`FILE_FORMAT`, tool table (`TnnC...`), and Allegro comment parsing.
- `src/excellon/format.rs` (21.2 KB) — `Auto-fit` (`AutoBBox`) format inference, bbox scoring, and coordinate decoding (incl. comma decimals).
- `src/excellon/body.rs` (64.4 KB) **`[SPLIT-ON-TOUCH]`** — Drill/rout body execution (`G87`, `G32`/`G33`, `G93`, `M25`/`M01`/`M02` patterns, `M70`/`M80`/`M90` transforms, modal routing, `M14`, `TnnX..Y..`).
- `src/excellon/tooltable.rs` (4.7 KB) — External generic drill tool table parser & undefined-tool default sizing.
- `src/excellon/tests.rs` (8.5 KB) — Unit tests for Excellon parser.
- `src/allegro.rs` (23.5 KB) — Cadence Allegro `.art` header/comment & `G04 Layer:` heuristics (incl. `Cutout` / `KeepOut`).
- `src/gbrjob.rs` (16.2 KB) — Gerber Job (`.gbrjob`) JSON parser & partial `FilesAttributes` enrichment.
- `src/profile.rs` (19.9 KB) — Board outline (`BoardProfile`) loop reconstruction, `Cutout` merging, & exterior annotation filtering.
- `src/pnp.rs` (8.6 KB) — Pick-and-place centroid parser.
- `src/ipc356/mod.rs` (55.7 KB) **`[SPLIT-ON-TOUCH]`** — IPC-D-356 / 356A / 356B parser orchestration, padstack grouping, mask convention detection.
- `src/ipc356/pass1.rs` (18.3 KB) — Pass-1 header/units/`P  NNAME` alias table extraction.
- `src/ipc356/records.rs` (29.1 KB) — 3-level tolerant record parser (fixed-column → anchor fallback → raw capture).
- `src/ipc356/tests.rs` (6.8 KB) — Unit tests for IPC-356.
- `src/corpus.rs` (16.7 KB) — Corpus ground-truth JSON manifest schema & verifier.
- `examples/corpus_runner.rs` (5.1 KB), `tests/corpus.rs` (2.1 KB), `tests/excellon_parity.rs` (20.4 KB), `tests/gerber_parity.rs` (15.0 KB), `tests/reference_suites.rs` (14.4 KB) — Corpus, synthetic parity, & reference regression tests.

## `crates/pcb-drc` — Pre-Flight Audit & DRC
- `src/lib.rs` (0.4 KB) — Thin re-export facade.
- `src/netlist/mod.rs`, `src/netlist/extract.rs` (22 KB), `src/netlist/tests.rs` — Physical net extraction (`extract_physical_netlist`): parallel flattening, NPTH cutting, backdrill trimming, tolerance merging, plated stitching.
- `src/preflight/mod.rs` (0.4 KB) — Pre-Flight Audit re-export facade.
- `src/preflight/rules.rs` (14.4 KB) — `PreflightRuleId` (`PF001`–`PF020`), severities, plain-language summaries & "Why it matters", quick actions, and report types.
- `src/preflight/checks.rs` (44.2 KB) — Load-time CAM Intake Pre-Flight Audit checks (`run_preflight`) and painted-pad detection.
- `src/preflight/tests.rs` (24.3 KB) — Unit tests for Pre-Flight Audit rules.
- `examples/preflight_corpus.rs` (5.1 KB), `tests/reference_preflight.rs` (5.9 KB) — Pre-flight verification harness.

## `crates/pcb-diff` — Headless Revision Diff Engine
- `src/lib.rs` (4.0 KB) — Diff API facade & summary types.
- `src/matching.rs` (17.7 KB) — Automatic Old vs. New layer pairing.
- `src/align.rs` (3.9 KB) — Board registration / alignment offset calculation.
- `src/flatten.rs` (0.1 KB) — Re-export of `pcb_geom::flatten`.
- `src/xor.rs` (13.8 KB) — Vector XOR change region extraction & clustering (`N`/`P` navigation).
- `src/drill_diff.rs` (9.7 KB) — Drill hit & tool table diffing.
- `tests/diff_tests.rs` (16.7 KB) — Diff unit & integration tests.

## `crates/pcb-render` — `wgpu` 2D GPU Renderer
Single-pass reverse-order `Stencil8` renderer, Realistic 2D Preview, Diff GPU overlay, and headless snapshots.
- `src/lib.rs` (1.1 KB) — Thin re-export facade.
- `src/camera.rs` (3.4 KB) — World ↔ screen projection, zoom, pan, flip-X.
- `src/mesh.rs` (45.3 KB) — SDF instance packing, Morton sorting/chunking, `lyon` region/macro tessellation.
- `src/realistic.rs` (21.0 KB) — Realistic 2D material presets & uniforms.
- `src/diff.rs` (6.6 KB) — GPU diff mode render parameters & state.
- `src/headless.rs` (12.1 KB) — Offscreen `wgpu` headless renderer for golden tests.
- `src/pipeline/mod.rs` (50.7 KB) **`[SPLIT-ON-TOUCH]`** — `BoardRenderer`, GPU resources, render-pass dispatch, WGSL pipelines.
- `src/pipeline/cam_pass.rs` (29.1 KB) — Reverse-order `Stencil8` CAM X-Ray pass, arbitrary layer inversion, & blit.
- `src/pipeline/realistic_pass.rs` (30.1 KB) — Additive channel-packed (`R`/`G`/`B`/`A`) Realistic 2D pass.
- `src/pipeline/diff_pass.rs` (37.1 KB) — Overlay & A/B Blink GPU diff pass.
- `tests/golden_render.rs` (38.6 KB), `tests/diff_render.rs` (11.8 KB) — Ucamco golden PNG & multi-adapter GPU pipeline tests.

## `crates/pcb-ui` — Native `egui` Desktop Application (`gerberkit`)
- `build.rs` (0.6 KB) — Windows executable icon resource embedding.
- `src/main.rs` (7.0 KB) — Entry point, CLI `--capture-ui` flag parsing, panic hook, `eframe` bootstrap.
- `src/config.rs` (26.0 KB) — `UserConfig`, `config.toml` persistence, `DisplayUnit` (`Mm`/`Mil`/`Inch`), theme & `CanvasBgPreset::AutoTheme`, `LoadLayerPreset`, layer palette, keybindings.
- `src/project.rs` (13.4 KB) — Native `.gkproj` TOML project save/load & relative path resolution.
- `src/icons.rs` (6.9 KB) — Embedded Lucide SVG icons & helpers.
- `src/widgets.rs` (14.2 KB) — Shared reusable `egui` widget helpers (`primary_button`, `danger_outline_button`, `toolbar_toggle_button`, scroll edge fade).
- `src/component.rs` (15.4 KB) — Component/refdes data & lookup helpers.
- `src/viewport/mod.rs` (5.2 KB) — `egui-wgpu` canvas callback (`BoardViewportCallback`), GPU resource init, re-export facade.
- `src/viewport/input.rs` (1.5 KB) — Screen ↔ world coordinate projection helpers (`screen_to_world`, `world_to_screen`).
- `src/viewport/overlays.rs` (54.2 KB) **`[SPLIT-ON-TOUCH]`** — Canvas background, CAD grid, feature/netlist/diff/marquee/Pre-Flight markers, snap & ruler overlays.
- `src/import_dialog/mod.rs` (63.6 KB) **`[SPLIT-ON-TOUCH]`** — Unified multi-source `File → Import...` dialog state, staging, source bar, and window orchestration.
- `src/import_dialog/table.rs` (38.4 KB) — Staged file review table (Fabrication Stackup + Companion Files), stackup reordering, primary outline selector, and layer role presets.
- `src/import_dialog/side_pane.rs` (34.8 KB) — Right-docked side pane (Live Mini-Preview with alignment metrics, row-linked Advisor, Layer Info, inline Format card).
- `src/import_dialog/format_popover.rs` (1.5 KB) — Anchored Gerber / NC Drill coordinate format override popover wrapper.
- `src/settings_dialog.rs` (38.0 KB) — Live-preview Settings window (Appearance, Viewport, Units, Palette, Shortcuts) with Revert/Save.
- `src/diff_mode/mod.rs` (0.4 KB) — Revision Diff UI re-export facade.
- `src/diff_mode/state.rs` (15.6 KB) — `DiffSessionState`, pair matching, and background `rayon` XOR worker.
- `src/diff_mode/toolbar.rs` (16.2 KB) — Replacement single-row Diff Toolbar (Old/New names, View, Filter, Tools, Navigate, first-use coach mark).
- `src/diff_mode/drawer.rs` (31.4 KB) — Diff Layers panel, Drill & Rout Diff panel, and bottom Changes drawer.
- `src/capture.rs` (35.5 KB) — Headless 2× HiDPI screenshot capture harness (`--capture-ui`, `--theme`, `--filter`).
- `src/app/mod.rs` (56.1 KB) **`[SPLIT-ON-TOUCH]`** — `GerberKitApp` state, unified `ActiveSelection`, theme/scrollbar setup, constructors, camera/selection/preflight helpers, `eframe::App`.
- `src/app/layout.rs` (92.0 KB) **`[SPLIT-ON-TOUCH]`** — Main workbench panel layout, central viewport wiring, inline drill-format fix card, and modal orchestration (`render_ui`).
- `src/app/project_ops.rs` (48.3 KB) — `.gkproj` save/open/new, single-layer reload/unload, per-layer transform apply/reset, two-object layer alignment.
- `src/app/sample_board.rs` (2.9 KB) — Built-in synthetic 2-layer demo board for Welcome / Empty workspace quick start.
- `src/app/toolbar.rs` (9.0 KB) — Compact top action toolbar (`View → Toolbar`), board W×H display, `Compare` button, Realistic finish selector.
- `src/app/status_bar.rs` (8.7 KB) — Bottom status bar (origin datum selector, coordinates, `mm`/`mil`/`in` units, input mode, render mode, zoom, Pre-Flight pill, optional debug FPS).
- `src/app/menu.rs` (31.0 KB) — Classic top `MenuBar` (`File | Edit | View | Layers | Tools | Help`) with right-aligned shortcuts.
- `src/app/import.rs` (26.5 KB) — Background board/netlist import worker wiring & drag-and-drop handling.
- `src/app/modals.rs` (12.8 KB) — Welcome (with quick-start & sample board), About, and Keyboard Shortcuts modals.
- `src/app/shortcuts.rs` (12.7 KB) — Global keyboard shortcut dispatch & mode/enablement guards.
- `src/panels/mod.rs` (1.4 KB) — Panel module index.
- `src/panels/layers.rs` (37.7 KB) — Layers rail (stackup groups + Overlays & Companions, Top/Bottom/All presets, Shift+Click solo+adjacent, transform badges, invert/reload/unload menus, `?` legend).
- `src/panels/layer_transform.rs` (15.4 KB) — Per-layer Transform dialog (translate, rotate, mirror, scale, active/visible scope, live preview).
- `src/panels/code_report.rs` (17.6 KB) — Gerber & Drill Code Statistics report window (G/D/M histograms, aperture D01/D03 usage, per-tool drill breakdown, comment/machine note log).
- `src/panels/inspector.rs` (66.1 KB) **`[SPLIT-ON-TOUCH]`** — Right-hand Inspector (unified `ActiveSelection` for primitive/multi-select aggregate/C2C distance/net/Pre-Flight finding, arc sweep, region vertices, slot length, macro breakdown).
- `src/panels/drills_apertures.rs` (35.5 KB) — Cached `DrillsAndAperturesStats` with Drill Span Stackup Bar, aspect ratio/slot columns, flat sortable Apertures table, & highlight controls.
- `src/panels/nets.rs` (14.7 KB) — Nets & test points browser panel (Named vs. auto-generated Unnamed classification, Inspector sync).
- `src/panels/preflight.rs` (40.9 KB) — Pre-Flight Audit banner (6 s auto-collapse), status pill, expandable `PF001`–`PF020` checklist, findings drawer, plain-language copy, & inline fix triggers.
- `src/panels/palette.rs` (16.0 KB) — Command Palette & Find/Jump-to modal.
