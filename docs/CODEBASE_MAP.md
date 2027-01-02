# GerberKit — Codebase Module Map

Quick reference for locating code without scanning the workspace.
Files marked **`[SPLIT-ON-TOUCH]`** exceed 50 KB — per `AGENTS.md`, remind the user before making non-trivial edits and ask if they want to decompose them into submodules while touching them. *(`[SPLIT-ON-TOUCH]` list: `pcb-import/src/odb/symbols.rs` 59.4 KB, `pcb-ui/src/config.rs` 53.5 KB, `pcb-ui/src/panels/drc.rs` 51.7 KB, `pcb-import/src/odb/features.rs` 51.2 KB, `pcb-drc/src/preflight/checks.rs` 51.0 KB. Near-50 KB watch list: `pcb-ui/src/panels/preflight.rs` 48.5 KB, `pcb-import/src/classify.rs` 48.4 KB, `pcb-import/src/plan.rs` 48.0 KB, `pcb-ui/src/panels/layers.rs` 47.2 KB, `pcb-ui/src/settings_dialog.rs` 45.4 KB, `pcb-render/src/mesh.rs` 45.3 KB.)*

## Quick Index
| Section | Lines |
|---|---|
| `pcb-ir` | L21-L35 |
| `pcb-geom` | L36-L47 |
| `pcb-import` | L48-L90 |
| `pcb-drc` | L91-L120 |
| `pcb-diff` | L121-L129 |
| `pcb-render` | L130-L156 |
| `pcb-update` | L157-L168 |
| `pcb-ui` | L169-L248 |
| `pcb-cli` | L249-L260 |
| `docs/` | L261-L271 |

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
- `src/board.rs` (11.3 KB) — Top-level `Board` container, `BoardProfile`, `ProfileSource`, `SavedBoardProfile`, stackup.
- `src/netlist.rs` (13.4 KB) — Format-agnostic `LogicalNetlist` + lossless `NetlistExtras::Ipc356`, `NetlistRegistration`.
- `src/physical_netlist.rs` (6.8 KB) — Extracted `PhysicalNetlist` / `PhysicalNet` / `CopperIsland` / `ViaBridge` + `net_for_primitive` / `net_at_point` lookups.

## `crates/pcb-geom` — Shared 2D Geometry & Spatial Engine
Single source of truth for geometry operations shared by `pcb-ui`, `pcb-render`, `pcb-diff`, and `pcb-drc`.
- `src/lib.rs` (1.4 KB) — Thin re-export facade.
- `src/predicates.rs` (11.7 KB) — Exact `i128` 2D predicates, `point_in_ring`.
- `src/normalize.rs` (17.0 KB) — `i64`↔`i32` rebasing, `i_overlay 9` contour simplification & two-step `G36/G37` union, arc linearization.
- `src/spatial.rs` (30.5 KB) — `rstar` R-trees, polarity-aware hit-testing, marquee box queries.
- `src/netlist_spatial.rs` (14.1 KB) — `NetlistSpatialIndex` for IPC-D-356 pads/vias/test points.
- `src/snap.rs` (10.5 KB) — R-tree-backed magnetic snapping (`find_nearest_snap_indexed`).
- `src/distance.rs` (29.3 KB) — Pairwise minimum edge-to-edge clearance / ruler gap & center-to-center distance math.
- `src/drill_align.rs` (25.7 KB) — Pure deterministic drill-to-copper translation alignment solver (quantized `(dx, dy)` voting + median refinement + `CopperPadIndex`).
- `src/flatten.rs` (25.4 KB) — Painter's-order `flatten_layer` to `i_overlay` polygons (moved from `pcb-diff`), `flatten_primitive`, `flatten_drill_primitive`.
- `src/offset.rs` (12.2 KB) — Integer polygon offsetting & morphological opening/closing helpers (`i_overlay`) for Milestone 3b DRC checks.
- `src/loops.rs` (34.0 KB) — Junction-aware closed-loop extractor (R-tree snap, T-junction `Line`/`Arc` splitting, spur pruning, planar face walk) & connected-primitive chaining.

## `crates/pcb-import` — CAM & Netlist Parsers
Parses Gerber RS-274X/RS-274D/X2/X3, Excellon/XNC, Allegro, PADS, `.gbrjob`, PnP, and IPC-D-356 into `pcb-ir`. Never touches `wgpu`.
- `src/lib.rs` (1.2 KB) — Thin re-export facade.
- `src/lines.rs` (2.1 KB) — Unified line-ending normalizer (`\r\n`, `\n\r`, `\r`, `\n`) with 1-based line tracking.
- `src/plan.rs` (48.5 KB) — Import staging, `ImportPlan` (incl. `odb_job`/`odb_step`), provenance, row-linked advisor notes, mixed PTH/NPTH split, primary outline selection.
- `src/loader/mod.rs` (24.9 KB) — `stage_paths` (incl. `.tgz`/`.tar.gz`/`.tar` ODB++) and `stage_raw_files` multi-pass staging orchestration with ODB++ auto-detection, parallel (`rayon`) board loading, and single-layer reload.
- `src/loader/advisor.rs` (17.4 KB) — `collect_staging_advisor_notes` and companion summary builders (`gbrjob`, `art_param`, `nc_param`, `ipc356`).
- `src/loader/sources.rs` (5.3 KB) — Directory/ZIP/tar source collection, ODB++ candidate sniffing, ignored-file filters, and drill layer-pair extraction.
- `src/loader/tests.rs` (6.2 KB) — Unit tests for staging, Allegro provenance, and PADS `.rep` detection.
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
- `src/excellon/body/mod.rs` (15.0 KB) — Public `parse_excellon*` entrypoints, `ExcellonState`, `AxisTransform`, `RoutInterp`, and `PatternOp`.
- `src/excellon/body/commands.rs` (26.0 KB) — `ExcellonState::process_line`, unit switching, tool commands, and `M02` pattern replay.
- `src/excellon/body/emit.rs` (25.1 KB) — `ExcellonState::execute_body_command`, rout/arc/slot/hit primitive emission, and coordinate/meta helpers.
- `src/excellon/tooltable.rs` (4.7 KB) — External generic drill tool table parser & undefined-tool default sizing.
- `src/excellon/tests.rs` (8.5 KB) — Unit tests for Excellon parser.
- `src/allegro.rs` (23.5 KB) — Cadence Allegro `.art` header/comment & `G04 Layer:` heuristics (incl. `Cutout` / `KeepOut`).
- `src/gbrjob.rs` (16.2 KB) — Gerber Job (`.gbrjob`) JSON parser & partial `FilesAttributes` enrichment.
- `src/profile.rs` (35.6 KB) — Board outline (`BoardProfile`) junction-aware loop reconstruction, copper+drill overlap scoring, cross-layer fallback guessing, & `Cutout` merging.
- `src/pnp/mod.rs` (27.6 KB) — Pick-and-place centroid parser orchestration, multi-EDA dialect dispatch, and `ComponentMeta` construction.
- `src/pnp/columns.rs` (15.0 KB) — Multi-EDA column mapping (Protel/Altium, KiCad, gEDA, Eagle, Allegro) & side-splitting helpers.
- `src/pnp/geometry.rs` (16.6 KB) — Rotated component body outlines, Pin-1 orientation, & imperial/metric chip code sizing.
- `src/pnp/tokenize.rs` (11.7 KB) — RFC-4180 CSV, semicolon, tab, & whitespace-aligned PnP tokenizer with ISO-8859-1 fallback.
- `src/pnp/units.rs` (11.0 KB) — Per-value unit suffixes & file-level unit directives.
- `src/pnp/tests.rs` (22.3 KB) — Clean-room unit tests for multi-EDA PnP parsing, side splitting, and body geometry.
- `src/ipc356/mod.rs` (10.3 KB) — IPC-D-356 / 356A / 356B parser orchestration, options, header scan, and `DiagCollector`.
- `src/ipc356/pass1.rs` (18.3 KB) — Pass-1 header/units/`P  NNAME` alias table extraction.
- `src/ipc356/pass2.rs` (28.5 KB) — Pass-2 data-record streaming (`3x7`, `099`, `309`, `378`, `379`, `389`, `370`/`380`, `390`) and draft collection.
- `src/ipc356/pass3.rs` (19.6 KB) — Pass-3 finalization (alias resolution, bottom-layer/mask-convention inference, net/bbox construction).
- `src/ipc356/records.rs` (29.1 KB) — 3-level tolerant record parser (fixed-column → anchor fallback → raw capture).
- `src/ipc356/tests.rs` (6.8 KB) — Unit tests for IPC-356.
- `src/odb/mod.rs` (18.1 KB) — ODB++ module facade, `OdbError`, and top-level `OdbJob` metadata & layer-parsing entrypoints (incl. user symbols, stroke text/barcodes, `STEP-REPEAT`, components, `eda/data`, `cadnet`, `zones`, and `stackup.xml`).
- `src/odb/lzw.rs` (12.9 KB) — Pure-Rust Unix `.Z` (LZW `0x1f 0x9d`, 9–16 bit + block-mode clear code 256) decoder.
- `src/odb/vfs.rs` (18.7 KB) — `OdbVfs` for directories, `.zip` (incl. nested `.tgz`/`.tar.gz`), `.tgz`/`.tar.gz`/`.tar`, root detection (`matrix/matrix`), and transparent `.Z`/`.gz` reads.
- `src/odb/structured.rs` (5.9 KB) — ODB++ structured text (`KEY=VAL` + `SECTION { ... }`) parser.
- `src/odb/matrix.rs` (32.5 KB) — `misc/info`, `matrix/matrix` (`LayerRole`/`FilePolarity`/`LayerSpan` resolution), and `steps/<step>/stephdr` (`STEP-REPEAT`) parsers.
- `src/odb/plan.rs` (35.2 KB) — ODB++ `ImportPlan` staging (`stage_odb_job`, step selection, matrix-ordered rows, `STEP-REPEAT`-aware layer discovery, EDA/zones/stackup provenance) and parallel (`rayon`) `import_odb_plan` board loading (incl. components, `LogicalNetlist`, & per-primitive net `MetaId`s).
- `src/odb/symbols.rs` (59.4 KB) **`[SPLIT-ON-TOUCH]`** — Appendix A standard symbol parser & lowering (`r`, `s`, `rect`, `oval`, donuts, thermals, stencil shapes, `hole`, `moire`) + pad resize.
- `src/odb/user_symbols.rs` (9.8 KB) — Recursive `symbols/<name>/features` parser (with cycle & depth guard) lowering into `BlockDef` + `BlockInstance`.
- `src/odb/text.rs` (40.0 KB) — `fonts/standard` (and custom `fonts/<name>`) stroke font parser with built-in ASCII fallback, `T` text record lowering to `TraceSegment`s, and `B` barcode (`UPC39`/Code 39 + fallback) lowering.
- `src/odb/step_repeat.rs` (28.5 KB) — Recursive `stephdr` `STEP-REPEAT` array instancing (`X`/`Y`/`DX`/`DY`/`NX`/`NY`/`ANGLE`/`FLIP`/`MIRROR`, cycle guard) for graphic (`BlockDef`/`BlockInstance`) and drill/rout layers.
- `src/odb/features.rs` (51.2 KB) **`[SPLIT-ON-TOUCH]`** — Graphic `features` parser (`UNITS=`, `$n` `I`/`M` overrides, `@n`/`&n` tables, `L`/`P`/`A`/`S`/`T`/`B` with batched `I`/`H` surfaces, `orient_def` 0–9, user-symbol resolution, and per-feature `f_num` net/pin `MetaId` attachment).
- `src/odb/profile.rs` (4.0 KB) — Step `profile` (`S` surface `OB`/`OS`/`OC`/`OE`/`SE`) → `BoardProfile` (outer + cutouts).
- `src/odb/drill.rs` (29.7 KB) — `DRILL`/`ROUT` `tools` + `features` parser → `DrillHit`/`DrillSlot` with `.rout_plated`/`.drill`/`hole`/`tools` plating resolution, mixed PTH/NPTH split, and per-feature `f_num` net/pin `MetaId` attachment.
- `src/odb/eda.rs` (32.1 KB) — `steps/<step>/eda/data` parser (`HDR`, `LYR`, `@`/`&` + `#@`/`#&`, `NET`, `SNT`, `FID`, `PKG`, `PIN`, outlines `RC`/`CR`/`SQ`/`CT`) and per-layer `f_num` → net/pin binding index.
- `src/odb/components.rs` (25.9 KB) — `comp_+_top`/`comp_+_bot` `components` parser (`CMP`, `PRP`, `TOP`, BOM) and `LayerRole::Component` emitter (`ComponentMain`/`ComponentOutline`/`ComponentPin` + `ComponentMeta` with `PKG` outlines).
- `src/odb/netlist.rs` (26.7 KB) — `steps/<step>/netlists/cadnet/netlist` parser, unified `LogicalNetlist` (`NetlistSourceKind::OdbPP`) builder, and optional `steps/<step>/zones` + `matrix/stackup.xml` metadata helpers.
- `src/corpus.rs` (16.7 KB) — Corpus ground-truth JSON manifest schema & verifier.
- `examples/corpus_runner.rs` (5.1 KB), `tests/corpus.rs` (2.1 KB), `tests/excellon_parity.rs` (20.4 KB), `tests/gerber_parity.rs` (15.0 KB), `tests/odb_reference.rs` (15.1 KB), `tests/reference_suites.rs` (14.4 KB) — Corpus, synthetic parity, & reference regression tests.

## `crates/pcb-drc` — Pre-Flight Audit & DRC
- `src/lib.rs` (1.7 KB) — Thin re-export facade (preflight, netlist, geometric DRC, rules, presets, waivers).
- `src/rules.rs` (34.4 KB) — `DrcRuleId`, `DrcRules` (42-rule schema), `DrcSeverity`, `DrcCategory`, `DrcFinding`, `DrcReport`, and `DrcRunResult`.
- `src/presets.rs` (39.5 KB) — 11 built-in fab-house & IPC-2221 DRC rule presets (Generic, JLCPCB, PCBWay, Eurocircuits, OSH Park, IPC Class 2/3) + custom preset CRUD.
- `src/waivers.rs` (29.4 KB) — Persistent TOML DRC waiver schema (`pcb-drc-waivers.toml`), fingerprint matching, & expiry/audit helpers.
- `src/drc/mod.rs` (24.3 KB) — `run_drc` orchestrator, `rayon` parallel rule dispatch, & board-level checks.
- `src/drc/prep.rs` (11.3 KB) — Board geometry precomputation & flattened copper/mask/profile preparation for DRC.
- `src/drc/spatial.rs` (23.2 KB) — Shared spatial R-tree indices & pairwise clearance/witness helpers.
- `src/drc/copper.rs` (35.6 KB) — Copper clearance, copper-to-outline, & copper-to-keepout DRC checks.
- `src/drc/silk.rs` (35.4 KB) — Silkscreen line width, text/feature clearance to pads, mask openings, & board outline DRC checks.
- `src/drc/drills/mod.rs` (26.7 KB) — Drill DRC orchestrator & shared drill span helpers.
- `src/drc/drills/annular.rs` (18.0 KB) — Annular ring & teardrop/pad-capture checks across PTH/blind/buried spans.
- `src/drc/drills/aspect.rs` (7.1 KB) — Drill aspect ratio & minimum hole size checks.
- `src/drc/drills/clearances.rs` (23.7 KB) — Drill-to-drill, drill-to-copper, drill-to-outline, & backdrill stub checks.
- `src/drc/drills/tests.rs` (14.6 KB) — Unit tests for drill DRC rules.
- `src/drc/mask/mod.rs` (17.5 KB) — Solder mask DRC orchestrator & opening extraction.
- `src/drc/mask/checks.rs` (26.7 KB) — Solder mask bridge, expansion, & SMD/PTH mask opening DRC checks.
- `src/drc/mask/tests.rs` (15.6 KB) — Unit tests for solder mask DRC rules.
- `src/drc/morpho/mod.rs` (19.5 KB) — Milestone 3b morphological & offsetting DRC orchestrator.
- `src/drc/morpho/copper_width.rs` (20.3 KB) — Minimum trace width & copper sliver morphological checks.
- `src/drc/morpho/acid_trap.rs` (11.4 KB) — Acute-angle acid-trap detection.
- `src/drc/morpho/mask_silk.rs` (19.6 KB) — Solder mask dam/bridge & silkscreen morphological width checks.
- `src/drc/tests/mod.rs` (15.9 KB), `copper.rs` (18.3 KB), `drills.rs` (18.4 KB), `mask_silk.rs` (8.6 KB), `morpho.rs` (32.7 KB) — Synthetic board tests for Milestone 3a + 3b DRC rules & presets.
- `src/netlist/mod.rs` (0.4 KB), `src/netlist/extract.rs` (35.3 KB), `src/netlist/verify.rs` (20.6 KB), `src/netlist/tests.rs` (28.4 KB) — Physical net extraction & physical-vs-logical netlist verification.
- `src/preflight/mod.rs` (0.4 KB) — Pre-Flight Audit re-export facade.
- `src/preflight/rules.rs` (16.0 KB) — `PreflightRuleId` (`PF001`–`PF024`), severities, plain-language summaries & "Why it matters", quick actions, and report types.
- `src/preflight/checks.rs` (51.0 KB) **`[SPLIT-ON-TOUCH]`** — Load-time CAM Intake Pre-Flight Audit checks (`run_preflight`), drill-to-copper registration checks, and painted-pad detection.
- `src/preflight/tests.rs` (24.3 KB) — Unit tests for Pre-Flight Audit rules.
- `examples/preflight_corpus.rs` (5.1 KB), `tests/reference_preflight.rs` (8.2 KB) — Pre-flight verification harness.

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
- `src/net_highlight.rs` (7.3 KB) — Physical net highlight/dimming mask generation for CAM X-Ray rendering.
- `src/headless/mod.rs` (3.4 KB) — Re-export facade, export constants, config structs, and `HeadlessRenderError`.
- `src/headless/layout.rs` (6.0 KB) — Export bounding-box resolution and DPI/pixel `PngExportLayout` computation.
- `src/headless/png.rs` (5.9 KB) — Background clear color, alpha unpremultiplication, PNG encoding, and `pHYs` DPI chunk injection.
- `src/headless/renderer.rs` (26.1 KB) — `HeadlessRenderer` offscreen `wgpu` rendering, tiled high-DPI export, and `render_board_to_rgba`.
- `src/headless/tests.rs` (20.0 KB) — Unit tests for tiled export, alpha unpremultiplication, `pHYs` chunks, and bounds.
- `src/svg/mod.rs` (11.1 KB) — `SvgExportOptions`, `SvgViewport`, `export_board_svg` orchestrator, and layer polarity/bbox helpers.
- `src/svg/layers.rs` (6.1 KB) — Native `<mask>`-based and boolean-flattened (`evenodd`) SVG layer emission.
- `src/svg/apertures.rs` (9.7 KB) — Reusable `<defs>` aperture shape emission (circles, rects, obrounds, polygons, outlines).
- `src/svg/primitives.rs` (15.6 KB) — Recursive primitive stream emission (`Flash`, `Trace`, `Region`, `Drill`, `BlockInstance`).
- `src/svg/path_fmt.rs` (9.5 KB) — SVG contour/arc path formatting, compact number/color formatting, and XML/slug helpers.
- `src/svg/tests.rs` (20.2 KB) — Unit tests for XML balance, number formatting, apertures, masks, and flattened export.
- `src/pipeline/mod.rs` (16.9 KB) — Core `BoardRenderer` state, uniforms/keys, board/layer sync, and frame render entry points.
- `src/pipeline/init.rs` (29.8 KB) — `BoardRenderer::new` bind group layout, shader, and GPU pipeline initialization.
- `src/pipeline/resources.rs` (7.1 KB) — Offscreen MSAA/stencil target allocation (`ensure_targets`) and GPU buffer upload helpers.
- `src/pipeline/cam_pass.rs` (32.7 KB) — Reverse-order `Stencil8` CAM X-Ray pass, arbitrary layer inversion, & blit.
- `src/pipeline/realistic_pass.rs` (30.1 KB) — Additive channel-packed (`R`/`G`/`B`/`A`) Realistic 2D pass.
- `src/pipeline/diff_pass.rs` (37.1 KB) — Overlay & A/B Blink GPU diff pass.
- `tests/golden_render.rs` (38.6 KB), `tests/diff_render.rs` (11.8 KB) — Ucamco golden PNG & multi-adapter GPU pipeline tests.

## `crates/pcb-update` — Shared Version Check, SHA-256 & Self-Update Core
UI-free workspace crate shared by `pcb-ui` and `pcb-cli` (`ureq` + `rustls`, pure-Rust SHA-256, zero `wgpu`/`egui`).
- `src/lib.rs` (1.1 KB) — Thin re-export facade.
- `src/error.rs` (1.9 KB) — `UpdateError` unified error enum.
- `src/version.rs` (3.1 KB) — `ReleaseVersion` (`major.minor.patch`) `vX.Y.Z` parser and `Ord`.
- `src/config.rs` (4.5 KB) — `UpdatesConfig`, 24-hour startup throttle, and post-upgrade cache invalidation.
- `src/sha256.rs` (7.4 KB) — Pure-Rust FIPS 180-4 streaming `Sha256`, `hash_bytes`, `hash_file`, and `SHA256SUMS.txt` verifier.
- `src/install.rs` (9.3 KB) — Runtime `InstallKind` detection and asset filename mapping across all 11 release packages.
- `src/github.rs` (4.2 KB) — GitHub Releases API client (`releases/latest`, draft/prerelease filtering, short timeouts).
- `src/download.rs` (4.2 KB) — 64 KiB streaming download with progress callback, cooperative cancel flag, and `SHA256SUMS.txt` verification.
- `src/apply.rs` (14.4 KB) — Platform-safe extraction (`.zip`/`.tar.gz`), Windows Installer/Portable `.old` swap + rollback, Unix atomic swap, and startup `.old` cleanup.

## `crates/pcb-ui` — Native `egui` Desktop Application (`gerberkit`)
- `build.rs` (0.6 KB) — Windows executable icon resource embedding.
- `src/main.rs` (8.9 KB) — Entry point, CLI `--capture-ui` & positional startup path parsing (`.gkproj`/CAM files, macOS `-psn_*` filter), panic hook, `eframe` bootstrap.
- `src/config.rs` (53.5 KB) **`[SPLIT-ON-TOUCH]`** — `UserConfig`, `config.toml` persistence, portable mode (`portable` marker / `GERBERKIT_DATA_DIR` / AppImage / `.app`), `DisplayUnit` (`Mm`/`Mil`/`Inch`), theme & `CanvasBgPreset::AutoTheme`, `LoadLayerPreset`, `SessionsConfig`, `DrcConfig`, session-based `recent_sessions`, layer palette, keybindings.
- `src/hash.rs` (2.3 KB) — Re-exports `pcb_update::sha256` (`Sha256`, `hash_file`) plus deterministic `session_key_for_sources`.
- `src/session.rs` (8.1 KB) — Auto-save session state, deterministic session path helper, safe deletion guard, and `PendingBoardAction`.
- `src/netlist_worker.rs` (8.9 KB) — Background `rayon` worker for physical netlist extraction & physical-vs-logical verification.
- `src/project.rs` (37.5 KB) — Native `.gkproj` TOML project save/load, `[board_profile]`, `[diff]` session persistence, DRC rules/preset & waiver persistence, & relative path resolution.
- `src/outline_tool.rs` (31.6 KB) — Interactive non-blocking `DefineOutline` tool (Pick Loop, From Lines, 2-click Draw Rect, Reset Auto, Clear) and floating toolbar.
- `src/icons.rs` (14.4 KB) — 54 embedded Lucide SVG icons with persistent `egui::Context` `TextureHandle` cache (immune to multi-viewport eviction) & helpers.
- `src/widgets.rs` (26.2 KB) — Shared reusable `egui` widget helpers (`app_modal`, `apply_theme`, `primary_button`, `danger_outline_button`, `toolbar_toggle_button`, gutter-aligned menu icon/checkbox/radio helpers, scroll edge fade).
- `src/component.rs` (15.5 KB) — Component/refdes data, body outline, & lookup helpers.
- `src/viewport/mod.rs` (5.2 KB) — `egui-wgpu` canvas callback (`BoardViewportCallback`), GPU resource init, re-export facade.
- `src/viewport/input.rs` (1.5 KB) — Screen ↔ world coordinate projection helpers (`screen_to_world`, `world_to_screen`).
- `src/viewport/overlays/mod.rs` (0.5 KB) — Thin re-export facade for all viewport overlay functions.
- `src/viewport/overlays/canvas.rs` (9.1 KB) — Canvas background, vertical gradient, CAD grid, magnetic snap indicator, and P2P/edge-gap rulers.
- `src/viewport/overlays/highlights.rs` (28.4 KB) — Feature highlight dispatch and segment, arc, aperture, convex, and holed-polygon stroking helpers.
- `src/viewport/overlays/netlist.rs` (7.9 KB) — IPC-D-356 netlist overlay, HUD pills, and thread-local region/MST caches.
- `src/viewport/overlays/annotations.rs` (30.6 KB) — Diff Mode highlights, dashed rect helper, preflight & DRC finding markers/callouts, PnP body/Pin-1 outlines, & world-space RefDes labels.
- `src/viewport/overlays/profile.rs` (8.7 KB) — Default-ON world-space `BoardProfile` overlay (`outer` + `cutouts`, `Guessed` amber dashed) & `DefineOutline` live previews.
- `src/drc_dialog/mod.rs` (37.2 KB) — Geometric DRC Rules & Presets configuration dialog (`DrcDialogState`), preset selector, and run trigger.
- `src/drc_dialog/categories.rs` (23.5 KB) — Per-category DRC rule editors (Copper, Drills, Mask, Silkscreen, Morphological).
- `src/drc_dialog/tests.rs` (9.7 KB) — Unit tests for `DrcDialogState` and preset/rule editing.
- `src/import_dialog/mod.rs` (17.6 KB) — Unified multi-source `File → Import...` dialog state, lifecycle/staging methods, and window orchestration.
- `src/import_dialog/header.rs` (16.6 KB) — Top source-selection bar, bulk/per-file format popovers, source chips, error banner, and target mode selector.
- `src/import_dialog/body.rs` (20.3 KB) — Empty drop zone, EDA/outline strips, 65/35 table+side-pane split, and review-gate footer.
- `src/import_dialog/helpers.rs` (5.2 KB) — Smart mode selection, theme-aware secondary label helpers, file kind/source badges, and `auto_link_staged_files`.
- `src/import_dialog/tests.rs` (3.8 KB) — Unit tests for `ImportDialogState` and smart mode selection.
- `src/import_dialog/table.rs` (38.4 KB) — Staged file review table (Fabrication Stackup + Companion Files), stackup reordering, primary outline selector, and layer role presets.
- `src/import_dialog/side_pane.rs` (34.8 KB) — Right-docked side pane (Live Mini-Preview with alignment metrics, row-linked Advisor, Layer Info, inline Format card).
- `src/import_dialog/format_popover.rs` (1.5 KB) — Anchored Gerber / NC Drill coordinate format override popover wrapper.
- `src/settings_dialog.rs` (42.8 KB) — Live-preview Settings window (General, Navigation, Appearance, Layer Colors, Netlist, Sessions, Keybindings) with Revert/Save.
- `src/diff_mode/mod.rs` (0.4 KB) — Revision Diff UI re-export facade.
- `src/diff_mode/state.rs` (15.6 KB) — `DiffSessionState`, pair matching, and background `rayon` XOR worker.
- `src/diff_mode/toolbar.rs` (16.2 KB) — Replacement single-row Diff Toolbar (Old/New names, View, Filter, Tools, Navigate, first-use coach mark).
- `src/diff_mode/drawer.rs` (31.4 KB) — Diff Layers panel, Drill & Rout Diff panel, and bottom Changes drawer.
- `src/capture/mod.rs` — Headless capture options (`CaptureOptions`, `DemoCaptureOptions`) and public entrypoints (`run_ui_capture`, `run_demo_capture`).
- `src/capture/harness.rs` — Shared `HeadlessUiContext` (`wgpu` + `egui`), reusable GPU staging readback, synthetic cursor overlay, and sample board/worker helpers.
- `src/capture/screenshots.rs` — Headless 2× HiDPI screenshot gallery capture (`--capture-ui`, 70 states across Dark & Light themes).
- `src/capture/demos.rs` — Scripted headless 4-clip demo recorder (`--capture-demos`) piping raw RGBA frames into `ffmpeg` for `.mp4` and `.gif` output.
- `src/capture_gallery.rs` (13.2 KB) — Generates `README.md` and offline mobile-friendly `index.html` gallery viewer (`assets/gallery_viewer.html`).
- `src/app/mod.rs` (14.8 KB) — Core `GerberKitApp` state, DRC worker/dialog state, constructors, `eframe::App` impl, OS path launcher, and module declarations.
- `src/app/drc_ops.rs` (26.8 KB) — Background `rayon` DRC worker dispatch, polling, waiver management (`pcb-drc-waivers.toml`), & finding jump/selection.
- `src/app/board_ops.rs` (25.6 KB) — Board envelope/origin/layer display helpers, preflight audit & action dispatch, solo mode, selection/DRC clearing, camera fit/jump, and board close.
- `src/app/physical_nets.rs` (14.6 KB) — Physical netlist extraction/verification trigger, polling, net highlight sync, and multi-netlist choice handling.
- `src/app/viewport.rs` (16.0 KB) — Diff mode exit/swap/actions, fit bbox/net, viewport zoom/pan, theme/ruler/clipboard/config helpers, layer colors/opacity, camera roam, and hit-testing.
- `src/app/capture_api.rs` (22.7 KB) — Headless synchronous loaders (`load_board_sync`, `start_diff_sync`) and `capture_*` UI visual-capture helpers.
- `src/app/layout/mod.rs` (6.9 KB) — `render_ui` top-level orchestration (frame timing, polling, drag-and-drop, shortcuts, menu/toolbar/status bars).
- `src/app/layout/bottom_drawers.rs` (17.1 KB) — Collapsible bottom Diff Changes, Geometric DRC, and Diagnostics (Pre-Flight / Parse Warnings) drawers.
- `src/app/layout/side_panels.rs` (19.6 KB) — Left activity rail, compact left drawer, right Inspector dock, and inline drill format fix card.
- `src/app/layout/canvas.rs` (22.6 KB) — Central GPU viewport `CentralPanel`, wgpu `BoardViewportCallback` scheduling, 2D vector & DRC overlays, and drop overlay.
- `src/app/layout/canvas_input.rs` (21.4 KB) — Canvas pointer input, Camera Roam, magnetic snap tracking, smooth zoom, pan, marquee box-select, click/double-click, and context menu.
- `src/app/layout/popups.rs` (13.7 KB) — Overlapping hits popup, Command Palette, Settings & DRC Rules dialogs, deferred diff actions, Import/Stackup modal, and secondary modals.
- `src/app/project_ops/mod.rs` (8.2 KB) — Project worker result types, dirty tracking, unsaved-changes modal, window title sync, and `new_project` / board action lifecycle.
- `src/app/project_ops/io.rs` (32.1 KB) — `.gkproj` open/save dialogs, async polling, project snapshot building, hash population, and debounced autosave lifecycle.
- `src/app/project_ops/layer_ops.rs` (30.2 KB) — Missing file relocation, single-layer invert/reload/unload, inline drill format fix, transform baking, and two-object per-layer alignment.
- `src/app/project_ops/worker.rs` (17.9 KB) — Background project/layer loading workers, source-integrity hash checks, and board profile rebuild helpers.
- `src/app/project_ops/tests.rs` (10.3 KB) — Unit tests for `.gkproj` ZIP roundtrip and changed-source warnings.
- `src/app/export_ops.rs` (16.7 KB) — Background PNG/SVG export worker dispatch, progress pill, and Export modal integration.
- `src/app/sample_board.rs` (2.9 KB) — Built-in synthetic 2-layer demo board for Welcome / Empty workspace quick start.
- `src/app/toolbar.rs` (9.0 KB) — Compact top action toolbar (`View → Toolbar`), board W×H display, `Compare` button, Realistic finish selector.
- `src/app/update_ops.rs` (16.5 KB) — Background version check, streaming download/verify worker, `PendingBoardAction::ApplyUpdate` handoff, and right-aligned Menu Bar update pill.
- `src/app/status_bar.rs` (18.5 KB) — Bottom status bar (origin datum selector, coordinates, `mm`/`mil`/`in` units, input mode, render mode, zoom, Pre-Flight & DRC pills, optional debug FPS).
- `src/app/menu.rs` (31.9 KB) — Classic top `MenuBar` (`File | Edit | View | Layers | Tools | Help`) with right-aligned shortcuts.
- `src/app/import.rs` (28.4 KB) — Background board/netlist import worker wiring & drag-and-drop handling.
- `src/app/modals.rs` (14.9 KB) — Welcome (with quick-start & sample board), About, and Keyboard Shortcuts modals.
- `src/app/shortcuts.rs` (13.4 KB) — Global keyboard shortcut dispatch & mode/enablement guards.
- `src/panels/mod.rs` (1.4 KB) — Panel module index.
- `src/panels/layers.rs` (47.2 KB) — Layers rail (stackup groups + Overlays & Companions incl. Board Profile row, Top/Bottom/All presets, zero-shift bottom-footer Solo indicator, Shift+Click solo+adjacent, transform badges, invert/reload/unload menus, `?` legend).
- `src/panels/layer_transform.rs` (15.4 KB) — Per-layer Transform dialog (translate, rotate, mirror, scale, active/visible scope, live preview).
- `src/panels/code_report.rs` (17.6 KB) — Gerber & Drill Code Statistics report window (G/D/M histograms, aperture D01/D03 usage, per-tool drill breakdown, comment/machine note log).
- `src/panels/inspector/mod.rs` (13.5 KB) — `ActiveSelection` (incl. `DrcFinding`), `InspectorAction`, `show_inspector_panel` entry point, and re-exports.
- `src/panels/inspector/primitive.rs` (25.7 KB) — Hero badges, layer chip, raw primitive geometry/X2/X3 sections, and spatial IPC-D-356 netlist section.
- `src/panels/inspector/selections.rs` (24.4 KB) — Multi-selection, slot path length, physical/IPC net, preflight finding, and DRC finding inspector views.
- `src/panels/inspector/summary.rs` (10.0 KB) — `format_selected_feature_summary`, `primitive_kind_title`, and `aperture_summary`.
- `src/panels/inspector/widgets.rs` (5.1 KB) — Shared inspector cards, section eyebrows, key-value grids/rows, right-click copy labels, badges, and formatters.
- `src/panels/drills_apertures.rs` (35.5 KB) — Cached `DrillsAndAperturesStats` with Drill Span Stackup Bar, aspect ratio/slot columns, flat sortable Apertures table, & highlight controls.
- `src/panels/nets.rs` (22.8 KB) — Nets & test points browser panel (Named vs. auto-generated Unnamed classification, Inspector sync).
- `src/panels/net_stackup.rs` (11.4 KB) — Net Stackup Cross-Section inspector widget (copper layers + vertical via/PTH bars).
- `src/panels/netlist_modal.rs` (3.1 KB) — Multi-netlist source selection modal (IPC-D-356 vs. Gerber X2).
- `src/panels/drc.rs` (51.7 KB) **`[SPLIT-ON-TOUCH]`** — Geometric DRC findings drawer/panel (filtering, severity counts, waive/unwaive, jump-to-feature).
- `src/panels/preflight.rs` (44.0 KB) — Pre-Flight Audit banner (6 s auto-collapse), status pill, expandable `PF001`–`PF024` checklist, findings drawer, plain-language copy, & inline fix triggers.
- `src/panels/palette.rs` (17.6 KB) — Command Palette & Find/Jump-to modal (incl. DRC commands).
- `src/panels/export_dialog.rs` (29.8 KB) — UI PNG/SVG export configuration modal (region, sizing/DPI, background, SVG polarity mode).

## `crates/pcb-cli` — Headless CI/CD CLI (`pcb-cli`)
- `src/main.rs` (0.4 KB) — CLI binary entry point.
- `src/lib.rs` (4.6 KB) — Public CLI runner entrypoints & exit-code mapping.
- `src/cli.rs` (6.8 KB) — `clap` argument parser (`check`, `diff`, `export`, `update` subcommands & output flags).
- `src/check.rs` (8.6 KB) — Headless DRC check runner (`pcb-drc`, presets, `pcb-drc-waivers.toml`, deterministic exit codes).
- `src/diff.rs` (4.4 KB) — Headless revision diff runner (`pcb-diff`).
- `src/export.rs` (8.4 KB) — Headless PNG/SVG board export (`pcb-render`).
- `src/update.rs` (4.5 KB) — Opt-in `pcb-cli update [--check] [--yes]` self-updater (`pcb-update`).
- `src/thumbnails.rs` (13.0 KB) — Cropped headless PNG violation & diff thumbnail generator.
- `src/format/mod.rs` (1.7 KB), `csv.rs` (6.6 KB), `markdown.rs` (13.4 KB), `sarif.rs` (27.2 KB) — Deterministic JSON, SARIF, CSV, & Markdown PR summary formatters.
- `tests/cli_e2e.rs` (19.1 KB) — End-to-end CLI integration tests.

## `docs/` — Living Documentation & Guides
- `ARCHITECTURE.md` — High-level crate architecture, coordinate/geometry/polarity invariants, and `wgpu` rendering design.
- `AUTO_UPDATE_SPEC.md` — Auto-update & version check architecture specification (`pcb-update`, `pcb-ui`, `pcb-cli`).
- `REFERENCE.md` — User-facing reference for `pcb-cli`, `config.toml` & Portable Mode, DRC presets & `pcb-drc-waivers.toml`, and `.gkproj` files.
- `GUI_STYLE_GUIDE.md` — Authoritative desktop UI visual hierarchy, typography, spacing, & palette.
- `CODEBASE_MAP.md` — Workspace crate and module index (this file).
- `ODB_IMPORTER_SPEC.md` — Phased ODB++ importer specification and progress tracker.
- `RELEASING.md` — Release artifacts, GitHub Actions `.github/workflows/release.yml` workflow, Draft release flow, & `site/` deployment.
- `SAMPLE_PACKAGES.md` / `SAMPLE_SOURCES.md` — Local sample archive indexes.
- `agent-notes/` — On-demand subsystem engineering invariants (`import-and-formats.md`, `ipc356-and-drc.md`, `geometry-and-render.md`, `ui-and-egui.md`).
