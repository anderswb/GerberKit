# Gerber Toolkit — Agent Instructions & Project Learnings

Authoritative design specs live in `docs/SPEC.md`, `docs/MILESTONE_1.md`, `docs/IPC356_SPEC.md`, `docs/PREFLIGHT_SPEC.md`, `docs/DIFF_SPEC.md`, `docs/SETTINGS_SPEC.md`, and `docs/CORPUS_TEST_SPEC.md`.
Interactive GUI mockups in `docs/mockups/gui_mockups.html` (Concept D · Hybrid Workbench) are non-binding visual references only.

## 1. Repository & Git Rules
- **Author/Committer:** Repo-local Git config is set to `Anders Brandt <anderswb@gmail.com>` on branch `main`.
- **Never commit `reference/`:** `/reference/` is intentionally gitignored (`reference/samples/` contains private board data; `reference/ucamco/` contains Ucamco-copyrighted specs and test archives). Use them locally for testing/verification, and make integration tests reading `reference/` skip gracefully when the directory is absent.
- **Keep `Cargo.lock` tracked** (this is an end-user desktop + CLI application workspace).
- **Preserve CAM fixture bytes:** `.gitattributes` marks `.gbr`, `.art`, `.drl`, `.rou`, `.xnc`, `.ipc`, `.gbrjob`, `.zip`, `.pdf`, `.png` as binary/`-text`.

## 2. Build, Toolchain & Crate Stack
- **Toolchain (Windows):** Rust `1.100.1` (`edition = "2024"`, `rust-version = "1.95"` — note `gen` is a reserved keyword), MSVC Visual Studio Build Tools 2022. If `cargo` is not on the shell `PATH`, invoke `C:\Users\abr\.cargo\bin\cargo.exe`.
- **Offline Builds/Tests & Dev Opt-Levels:** Run `cargo test --workspace --offline` once dependencies are cached. Only run `cargo fetch` outside the sandbox when adding or updating crates. Keep heavy crates (`i_overlay`, `lyon_tessellation`, `rstar`, `image`, `wgpu`, `wgpu-core`, `wgpu-hal`, `naga`, `egui`, `egui-wgpu`, `epaint`) at `opt-level = 2` under `[profile.dev.package.*]` (unoptimized `wgpu-core` slows CPU command encoding ~12×).
- **Pinned Compatible Versions (`Cargo.toml`):**
  - `eframe` / `egui` / `egui-wgpu` `0.37` (tracks `wgpu` `30`)
  - `i_overlay` `9`, `rstar` `0.12`, `lyon_tessellation` `1`
  - `zip` `7`, `rfd` `0.17`, `image` `0.25`, `toml` `1`, `directories` `6`, `pollster` `1`
- **`i_overlay 9` API & Range Notes:**
  - Integer inputs must stay within `[-2^(N-2), 2^(N-2)-1]` — for `Overlay<i32>`, validate rebased coordinates against `±(2^30 - 1)` (`±1.07 m`), not `i32::MAX`.
  - Use `ring.simplify(FillRule::NonZero, IntOverlayOptions::<u64>::default())` and `Overlay::<i32>::from_subj_and_clip(&a, &b).overlay(OverlayRule::..., FillRule::NonZero)`.
- **`egui 0.37` API notes:**
  - Use `egui::Panel::top/bottom/left/right(...).show(ui, ...)` and `egui::CentralPanel::default().show(ui, ...)` (not deprecated `show_inside`).
  - Use `egui::MenuBar::new().ui(ui, ...)` for the classic top menu bar (`File | Edit | View | Layers | Tools | Help`, above the toggleable `top_toolbar` row).
  - `egui::DroppedFile::path()` is a method returning `&Path` (not a field).

## 3. Architecture & Hard Invariants
- **Strict Layering:** `pcb-import` parsers never touch `wgpu`; everything normalizes into `pcb-ir`. Shared 2D geometry (`i128` predicates, `i_overlay` normalization, `rstar` R-trees, polarity-aware hit-testing, magnetic snapping, pairwise minimum edge-to-edge gap) lives in `pcb-geom` so `pcb-ui`, `pcb-render`, `pcb-diff`, `pcb-drc`, and `pcb-cli` share one source of truth.
- **Spec & IR Design Hygiene:**
  - Keep `docs/*_SPEC.md` organized as **vertical feature or external-format specs** (e.g. `IPC356_SPEC.md`, `PREFLIGHT_SPEC.md`, `DIFF_SPEC.md`, future `ODBPP_SPEC.md`) rather than per-crate mirrors that drift from Rust code.
  - Keep `pcb-ir` core structs **format-agnostic** across Gerber, Excellon, IPC-D-356, ODB++, and IPC-2581; isolate format-specific wire metadata inside an optional lossless sidecar enum (e.g. `NetlistExtras::Ipc356(Box<Ipc356Extras>)`) so downstream crates never depend on one format's quirks.
  - Always cross-check external format specs against real EDA exports in `reference/samples/` (vendor tools routinely contradict literal standard prose, e.g. Allegro 23.1's `S0`–`S3` inversion), and tag unverified spec clauses with confidence labels (`[V]`/`[S]`/`[I]`).
- **`i64` nm + `i_overlay` `i32` Rebasing:** `pcb-ir` stores coordinates in `i64` nanometers (`1 nm` resolution). Always rebase contours relative to their local `i64` bbox center before casting to `i_overlay`'s `i32` coordinates and restore the `i64` offset afterward (prevents overflow on `+1000 mm` far-origin boards).
- **Lossless `Region` + Two-Step `G36/G37` Union:** Store lossless exact line+arc `Contour`s in `pcb-ir::Region`. Normalize per consumer tolerance (`0.5–1 µm` GPU, `≤ 50–100 nm` DRC) by simplifying **each `D02`-separated contour individually** via `FillRule::NonZero` first (preserving cut-ins), then unioning across contours (required for Ucamco §4.10.4.3 opposite-wound overlapping contours).
  - When linearizing `ContourSegment::Arc`, always short-circuit `!full_circle && start == end` (valid `G74` 0° arc) before sweep-angle wrapping so it never expands into a spurious 360° circle.
- **Exact Gerber Semantics:**
  - Parse Gerber & Excellon from raw `&[u8]` with lossy UTF-8/Windows-1252 comment decoding (Ucamco `Example_1`/`Example_2` contain raw `0x96` bytes in `G04`).
  - Keep legacy `image_polarity` (`%IPPOS*%`/`%IPNEG*%`) separate from semantic `file_polarity` (`%TF.FilePolarity` / `.gbrjob` / Allegro `Mode: Negative`).
  - `%LS%` → `%LM%` → `%LR%` transform order around `(0, 0)`; compose nested `%AB%` transforms non-commutatively (`R(a) · M_x = M_x · R(-a)`); odd-parity mirror flips `TraceArc` CW ↔ CCW and mesh winding.
  - `%AM%` primitive `exposure` is an arithmetic expression (e.g., `1-$6`), rotates around `(0, 0)`, and `exposure == 0` clears only within that macro.
  - `%AB%` flashed under `%LPC*%` recursively toggles polarity; `%SR%` steps `+Y` then `+X`.
  - `%TD` clears `%TA`/`%TO` only — never `%TF`.
  - `%TO.N` may contain multiple comma-separated nets (`NetRef::Nets`) as well as empty (`Unconnected`) or `N/C` (`NoConnect`); `%TO.P` supports optional 3rd `function` field.
  - `ApertureId` is a sequential internal index (not raw `Dnn`) so legacy `Dnn` redefinitions stay safe.
  - Only warn on zero-size apertures (`C,0`) when actually flashed/stroked on physical imaging layers (never on `Outline`/`Component`/`VScore`/`Drawing`, nor when selected before `G36*`).
- **Excellon / XNC / Allegro Semantics:**
  - Tolerate optional whitespace after `;` in XNC attributes (`; #@! TF...`).
  - Support `T0`, single-digit `T1`, `FMAT,2`, `M71`/`M72`, negative coords, trailing-dot tool diameters (`T03C1.`), and `G02`/`G03` `A` radius (`≤ 180°`).
  - Mixed PTH/NPTH drill files: track `LayerRole::Drill.mixed_plating`, `.gbrjob` `MixedPlating`, and XNC per-tool `TA.AperFunction` (`MechanicalDrill` vs. plated) and auto-split into independent `<name> (PTH)` and `<name> (NPTH)` layers in `import_plan`.
  - Board outline reconstruction (`profile.rs`): outline layers (especially Altium `.GM1`) often include exterior vector text/dimensions (open strokes and closed letters like `'o'`/`'O'`). Enforce a minimum outer area (`≥ 1 mm²`, with `50 µm` snap fallback if `5 µm` finds no loop), filter `cutouts` with `pcb_geom::point_in_ring` so only closed loops strictly inside `outer` become cutouts, and keep `is_closed = true` whenever a valid closed `outer` loop is found (downgrading stray open annotation chains to `Info`).
  - `.gbrjob` `FilesAttributes` can be partial (enrich matched paths without dropping unlisted files).
  - Allegro `G04 Layer:` classification must rank primary classes (`ETCH/*`, masks, silk, `ASSEMBLY`/`FAB` > `NCLEGEND`/`DrillMap` > `Mechanical`) ahead of `BOARD GEOMETRY/DESIGN_OUTLINE`; extract leading layer numbers from `ETCH/L<N>_*` and `Film Name:` (`L3-POWER`, `*_L4`) before trailing digits, and infer `CopperKind::Plane`/`Signal`.
  - PADS `.pho` & multi-EDA classification: support PADS short/numeric conventions (`top`/`bottom`/`lay<N>`/`L<N>`/`METAL-01..N`/`<board>-1..N.pho`, `TM`/`BM`/`TS`/`BS`/`TP`/`BP`/`PSM`/`SSM`/`PSS`/`SSS`/`PST`/`DD`, Mentor numeric codes `21`/`22`/`23`/`26`/`28`/`29`), RF Near/Far Side (`SM-NS`/`SLK-NS`), Altium `.gd*`/`.gg*`/`.gm2..32`/`.gp*`, and sniff `M48` inside `.pho` before Gerber extension fallback (`ROUTE_NC.PHO`). In `loader.rs`, promote the highest-numbered `Inner` copper layer to `CopperSide::Bottom` on sequentially numbered boards and refine `<from>-<to>` drill spans (`Blind`/`Buried`) once `copper_count` is known.
- **Corpus Testing & Reproducible Sample Harness (`docs/CORPUS_TEST_SPEC.md`, `scripts/`):**
  - Keep vendor archives gitignored under `reference/samples/packages/` (clean drag-and-drop `<VENDOR>_<EDA>_<FORMATS>_<BOARD>.zip` packages built via `scripts/repackage_samples.py` from `scripts/fetch_samples.py`, feature-indexed in `docs/SAMPLE_PACKAGES.md` and `docs/SAMPLE_SOURCES.md`).
  - Never bootstrap corpus ground-truth JSONs (`tests/corpus/**/*.json`) from `pcb-import`'s own output — extract raw archive headers via `scripts/extract_corpus_headers.py`, label independently first (`"status": "agent_labeled"`), run `cargo run -p pcb-import --example corpus_runner --offline -- --verify --include-agent-labeled` to expose real blind spots, and promote clean boards to `"status": "verified"` (enforced by `crates/pcb-import/tests/corpus.rs`, which skips missing local archives gracefully).
- **IPC-D-356 / 356A / 356B & `LogicalNetlist` Semantics:**
  - Keep `Board::netlist: Option<LogicalNetlist>` separate from `Board::layers` (never pollute physical copper/drill layers, Realistic 2D Preview, or Diff). Split `LogicalNetlist` into a format-agnostic core (compatible with ODB++, IPC-2581, Gerber X2, and IPC-D-356) plus `NetlistExtras::Ipc356(Box<Ipc356Extras>)` for lossless IPC-356 wire metadata (`opcode`, `378`/`389`/`390`/`309`/`099`, raw records).
  - Use a 3-level tolerant parser (Level 1 fixed columns → Level 2 `A\d\d X` anchor fallback for shifted EAGLE/tabbed/missing-`Y` records → Level 3 raw capture); never abort import on a single malformed line.
  - Support all 5 `P  NNAME` alias conventions (including Allegro `P  NNAMEm0000` bare-suffix and KiCad `M0001` as well as `NNAME00001`), guarding bare-suffix resolution only against files that actually use the full `NNAME<suffix>` key.
  - Group `017`/`027`/`067` continuations onto their parent `NetlistPadstack` (e.g. Allegro asymmetric top/bottom PTH pads + separate drill line) instead of creating duplicate net nodes, and auto-detect `SolderMaskConvention` (`MaskOpening` for Allegro 23.1 vs. literal 356A `MaskPresence`).
  - Store registration transforms non-destructively in `NetlistRegistration` (`Scale → MirrorY → CW Rotate → Offset`, applied on read via `i128` math).
- **GPU Rendering, UI Perf & Golden Tests (`pcb-render` / `pcb-ui`):**
  - WGSL has no `@builtin(sample_pos)` — use `@interpolate(perspective, sample)` (NOT `@builtin(sample_mask)`, which crashes Intel Windows Vulkan drivers like Iris Xe `101.7088` inside `vkCreateGraphicsPipelines` on Naga SPIR-V). Always verify shader/pipeline changes on **both** Intel iGPU (Vulkan + DX12) and discrete GPU — `HeadlessRenderer` defaults to `HighPerformance` and will miss Intel-only Vulkan crashes.
  - `pcb-render` uses a single-pass reverse-order `TextureFormat::Stencil8` renderer (`1x` during interactive pan/zoom, `4x` MSAA when settled / headless) into linear `Rgba8Unorm` (`StoreOp::Discard` on MSAA/stencil), reserving stencil bit 7 (`0x80`) for `BoardProfile` and bits `0..6` (`1..=127`, with fullscreen stencil-reset for `>127` layers) for per-layer slots. Avoid per-layer offscreen `R8Unorm` passes (bandwidth-bound even when empty), and prefer `Stencil8` over `Depth24PlusStencil8` (cuts stencil bandwidth 4× and halves `4x` MSAA time on MX550).
  - **Realistic 2D PCB Preview (`RenderMode::Realistic2D`)**: Reuses the same single-pass `Rgba8Unorm` + `Stencil8` target via additive channel packing (`BlendFactor::One` + `BlendFactor::One`: `R` = outer copper, `G` = solder mask opening, `B` = silkscreen, `A` = `BoardProfile` / `board.bbox` substrate minus stencil-punched piercing drills/routs) and shades in `realistic.wgsl` (linearizing sRGB material colors when `target_format.is_srgb()`). Respect solder mask `file_polarity` inverted between `Negative` (standard openings → resist film everywhere else) and `Positive` (resist film → openings everywhere else), always clipped to the PCB border via `A`. Changing material presets updates only `RealisticMaterialUniform` without re-rasterizing geometry. Keep `realistic_pipelines_compile_on_all_available_gpu_backends` testing every non-CPU `wgpu` adapter.
  - Keep `eframe` on default `PowerPreference::None` (do not hardcode `HighPerformance`): with single-pass `Stencil8`, Intel Iris Xe Vulkan is 2.2×–2.7× faster than 64-bit/16-ROP laptop dGPUs (MX550) and avoids Optimus copy latency.
  - Spatial culling & shaders: Morton-sort and chunk (`256` items) large contiguous same-polarity `SdfRun` and macro `MeshRun` batches, coalescing adjacent visible chunks during reverse-order `collect_block_ops`; use tight oriented `SDF_ARC` quads; blit `resolved_color` via `textureLoad` indexed by `in.uv * textureDimensions(resolved_tex)` (not raw `@builtin(position)`, since `egui-wgpu` uses non-zero viewport offsets).
  - Use `cull_mode: None` on the transformed region/macro mesh pipeline for odd-parity mirrored instances.
  - Render `C,0` strokes/pins on `Outline`/`Component`/`VScore` layers as cosmetic 1–2 px screen-space hairlines/markers.
  - `pcb-ui` hot paths & Layers panel: never average reactive `egui` idle sleeps or `100 ms` MSAA settle timer gaps into FPS telemetry; cache `DrillsAndAperturesStats` keyed by `(board_gen, layer_revs)` and use R-tree-backed `find_nearest_snap_indexed` instead of per-frame linear primitive scans. Keep full basenames with file extensions in `layer_display_name` (Altium packages share one stem across all layers), label Gerber layers `GBR <TYPE>` (`GBR CU L1`, `GBR DRL`, `GBR ROU`, etc.) vs. NC drill/rout `NC PTH`/`NC NPTH`/`NC MIX`/`NC ROU`, and keep the layer color swatch compact (`interact_size.x = 14.0`).
  - Ucamco's 8 golden `.png` files are binary `(255, 92, 38)` on `(0, 0, 0)` with arbitrary margins: compare by cropping each golden PNG to its non-black content bbox, rendering the Gerber world bbox to that exact pixel span, binarizing, and checking IoU + 1-px edge tolerance.
  - Do not hardcode fixed wall-clock import-time assertions; keep import parallel (`rayon`) and off the UI thread.
