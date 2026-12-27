# GerberKit — Overall Technical Specification

## 1. Vision & End Goal

Build a fast, native desktop PCB CAM viewer, revision differ, and DFM/DRC verification tool designed as a modern replacement for legacy CAM software (CAM350, Gerbv, GC-Prevue, etc.).

**Core priorities:**
- **Native performance**: 60–120 FPS on dense multi-layer HDI boards, even on integrated graphics.
- **Zero WebView/Electron bloat**: Single native binary with minimal memory footprint.
- **Keyboard-friendly CAD UX**: Clean, responsive interface built for hardware engineers and PCB layout designers.
- **Single source of truth**: Visual inspection, revision diffing, interactive verification, and headless CI/CD checks all operate on the exact same geometry engine.

---

## 2. Full Product Capabilities

- **Multi-Format Import & Guided Import Dialog**:
  - **Flexible Package Loading (`File → Import…` / Drag-and-Drop)**: Open `.zip` archives, entire folders (including nested `drill/` / `netlist/` subdirectories), or single/multiple individual layer files.
  - **Import Review Dialog**: Stages discovered files, auto-classifies layer roles and coordinate formats from metadata and naming (`.gbrjob`, Gerber X2, Cadence Allegro `art_param.txt`/`nc_param.txt`/`G04` headers, Excellon comments, or self-describing ODB++/IPC-2581), and lets engineers verify or override digit formats (`int:dec`), units, zero suppression (`None`/`LZ`/`TZ`), polarity, and roles before committing.
  - **Gerber (RS-274X / X2 / X3)**: Copper, mask, silkscreen, paste, board profile, **Gerber-format drill/rout layers** (through-hole, blind, buried, backdrills), and **Gerber X3 Component** assembly layers (including Cadence Allegro `.art` outputs).
  - **Gerber Job (`.gbrjob`) & EDA Sidecars**: Authoritative stackup order, dielectric/copper thicknesses, solder mask color, surface finish, file role/polarity mapping, and board design rules — plus Cadence Allegro `art_param.txt`, `nc_param.txt`, `nc_tools_auto.txt`, and `ncroutebits_auto.txt` parameter files.
  - **Excellon / XNC Drill & Rout (`.drl` / `.rou` / `.xnc`)**: Plated, non-plated, blind/buried spans, legacy `G85` slots, Allegro/XNC linear and circular rout paths (`G00`/`G40`/`M15`/`G01`/`G02`/`G03`/`M16`), fixed-point `None`/`LZ`/`TZ` formats, and embedded `; #@!` X2 or Allegro `;Tnn Holesize` comment attributes.
  - **Netlists & Intelligent Formats**: Native Gerber X2 CAD netlists (`%TO.N` / `%TO.P`), **IPC-D-356 / 356A / 356B** (*detailed in [IPC356_SPEC.md](./IPC356_SPEC.md)* — golden netlist, test points, RS-274X Inspector cross-referencing, and ratsnest overlay), and later ODB++ and IPC-2581.
- **CAM Intake Pre-Flight Audit**:
  - Instant structural sanity checks catching common fab holds ("EQs") on load: unclosed or missing board outline, layer registration/scale mismatches (`%TF.SameCoordinates`, drill-vs-copper extents), truncated files (missing `M02*`), painted pads instead of flashed pads, zero-size apertures used on physical imaging layers, and self-intersecting `G36/G37` plane cut-ins.
- **Visual Gerber Diff & Realistic Board Preview**:
  - **GPU + Vector Gerber Diff**: Load two manufacturing packages (Rev A vs. Rev B) for instant GPU coverage diffing (added/removed/unchanged overlays) backed by integer boolean XOR change detection that ignores benign EDA export churn (aperture renumbering or draw-order changes).
  - **Dual Render Modes**: Instant toggle between classic **CAM X-Ray View** and **2D Realistic PCB Preview** (FR4 substrate clipped to profile, translucent solder mask color, ENIG gold / HASL silver exposed pads, silkscreen clipped to mask, and punched drills).
- **Exact Vector DRC / DFM Engine**:
  - *Distance & containment checks*: Minimum metal-to-metal clearance (pad-to-pad, trace-to-trace, copper-to-pour), copper-to-board-edge clearance, annular ring, drill-to-copper clearance (across PTH, blind, buried, and backdrilled spans), and silkscreen-over-pad checks — conditioned on `AperFunction` (e.g., Solder-Mask-Defined `SMDef` vs. Copper-Defined `CuDef` BGA pads, tented/plugged vias).
  - *Morphological / offsetting checks*: Minimum trace width, copper sliver / acid-trap detection, and solder mask bridge (dam) width checks.
  - *Connectivity verification*: Physical netlist extraction across positive/negative copper layers and plated drill spans (accounting for backdrill stub removal), plus physical-vs-logical netlist comparison against Gerber X2 `%TO.N`/`%TO.P`, IPC-D-356, ODB++, or IPC-2581 (with net-tie and intentional RF short waivers).
- **Interactive Verification & CAD UX**:
  - Click any DRC violation, pre-flight warning, or diff region to jump straight to `(x, y)` with offending features highlighted.
  - Cross-layer net highlighting and Gerber X3 component courtyard/pin-1 overlay.
  - **Search & Command Palette (`Ctrl+F` / `Ctrl+K`)**: Jump to component (`U3`), pin (`U1.4`), net (`DDR_CLK_P`), aperture/tool (`D14`, `T03`), or exact `(x, y)` coordinate.
  - **Drill & Aperture Histogram**: Inspect tool diameters, hit/slot counts, and spans; click any row to highlight all instances on canvas.
  - **Dual Measurement Ruler**: Point-to-point snapping plus **feature-to-feature minimum edge-to-edge gap** measurement.
  - **Overlapping Feature Disambiguation**: Single-click selects the topmost visible feature; `Tab` / `Shift+Tab` cycles through overlapping features beneath the click point, and double-click opens a cursor-anchored hit-stack picker popup.
  - **Project Persistence & Per-Layer Transforms**: Save and reopen native TOML `.gkproj` project files (preserving layer order, visibility, colors, format overrides, origin datum, and baked per-layer translate/rotate/mirror/scale/invert transforms), single-layer reload/unload, two-object per-layer alignment, marquee multi-select with aggregate metrics, center-to-center distance, and Gerber/Drill code statistics reports (*detailed in [PARITY_AND_UX_SPEC.md](./PARITY_AND_UX_SPEC.md)*).
  - **User Configuration (`config.toml`)**: Persistent user settings for customizable keyboard shortcuts, default units (`mm`/`mil`/`in`), theme-following canvas presets, layer color palette, viewport/grid preferences, and (later) default DRC rule decks.
  - Configurable fab-house rule decks (TOML / YAML) and version-controlled DRC waiver files (`pcb-drc-waivers.toml`).
- **Headless CLI Mode (`pcb-cli`)**:
  - Run DRC rule decks (`pcb-cli check`) and revision diffs (`pcb-cli diff`) in CI/CD pipelines; emit deterministic exit codes, JSON, SARIF, Markdown PR summaries, and headless cropped PNG violation/diff thumbnails.

---

## 3. Tech Stack & Workspace Architecture

- **Language**: Rust (single native binary; shared core crates between desktop GUI and CLI).
- **UI Framework**: `egui` (via `eframe` with the `wgpu` backend).
- **GPU Rendering**: `wgpu` (native DirectX 12 on Windows, Metal on macOS, Vulkan on Linux), embedded inside `egui` via custom paint callbacks (`egui_wgpu::CallbackTrait`) and usable headlessly without a window for CI snapshot testing and CLI thumbnails.
- **Integer Polygon Booleans**: `i_overlay` for exact integer-coordinate contour union/cleaning, `%AM%` cutout resolution, DRC polarity flattening, and vector revision XOR diffing.
- **Parallelism**: `rayon` for per-layer parsing, polygon normalization, tessellation, and DRC evaluation.

### Crate Layout

Separate concerns cleanly from Day 1:

```text
gerberkit/
├── Cargo.toml
├── Cargo.lock
├── README.md
├── AGENTS.md            # Project conventions & agent learnings
├── docs/
│   ├── SPEC.md               # Overall architecture & roadmap (this document)
│   ├── MILESTONE_1_SPEC.md   # Detailed v0.1 Importer + GPU Viewer specification (Implemented)
│   ├── IPC356_SPEC.md        # IPC-D-356 / 356A / 356B netlist importer & toolset integration (Implemented)
│   ├── PREFLIGHT_SPEC.md     # Milestone 1.5 CAM Intake Pre-Flight Audit specification (Implemented)
│   ├── BOARD_PROFILE_SPEC.md # Board profile detection, interactive outline tool & inside-profile DRC scoping (Implemented)
│   ├── DIFF_SPEC.md          # Milestone 1.5 Gerber Revision Diff specification (Implemented)
│   ├── SETTINGS_SPEC.md      # Persistent config.toml settings & keybindings specification (Implemented)
│   ├── PARITY_AND_UX_SPEC.md # CAM parser parity, .gkproj, per-layer transforms & UX specification (Implemented)
│   ├── EXPORT_AND_SESSIONS_SPEC.md # UI PNG/SVG export, auto-save sessions & session-based Recent specification (Implemented)
│   ├── PNP_SPEC.md           # Pick & Place (PnP) parser & component overlay specification (Implemented)
│   ├── NETLIST_SPEC.md       # Milestone 2 Physical netlist extraction & verification specification (Implemented)
│   ├── DRC_SPEC.md           # Milestone 3 Geometric DRC rules, presets & verification specification (Implemented)
│   ├── DISTRIBUTION_SPEC.md  # Cross-platform installers, portable mode & release packaging specification (Implemented)
│   ├── RELEASING.md          # Release checklist, GitHub Actions artifacts & site deployment guide
│   ├── CORPUS_TEST_SPEC.md   # Importer & Pre-Flight corpus test harness specification (Implemented)
│   ├── GUI_STYLE_GUIDE.md    # Authoritative desktop UI & theme conventions for pcb-ui
│   ├── CODEBASE_MAP.md       # Quick index of workspace crates, source files, and responsibilities
│   ├── SAMPLE_SOURCES.md     # Upstream public EVM & open-source sample acquisition catalog
│   ├── SAMPLE_PACKAGES.md    # Feature-indexed catalog of clean drag-and-drop sample .zip packages
│   └── agent-notes/          # On-demand subsystem implementation notes
├── packaging/           # Cross-platform installer scripts (Inno Setup, macOS .app/.dmg, Linux .deb/.rpm/AppImage)
├── reference/           # [Local-only, gitignored] Ucamco specs/golden suites & private EDA test packages
└── crates/
    ├── pcb-ir/          # Unified Board IR (i64 nm coords, interned symbols, lossless contours, stackup, primitives, format-agnostic LogicalNetlist)
    ├── pcb-geom/        # Shared 2D geometry & spatial engine (i128 predicates, i_overlay i64↔i32 rebasing, rstar R-trees, NetlistSpatialIndex, polarity-aware hit-testing, snapping, pairwise edge-gap)
    ├── pcb-import/      # Parsers (Gerber X2/X3, Allegro .art, .gbrjob, Excellon/XNC/.rou, PnP centroids, IPC-D-356/356A/356B; later ODB++, IPC-2581) -> pcb-ir
    ├── pcb-render/      # wgpu 2D renderer (single-pass reverse-order Stencil8 SDF + instanced macro/region pass, Realistic 2D Preview, Morton chunking, cached blit, headless snapshots)
    ├── pcb-ui/          # egui desktop app (viewport, import dialog, layer rail, drills, nets & test points, inspector, search, ruler, config.toml)
    ├── pcb-diff/        # [Milestone 1.5] Headless revision diff engine (layer pairing, alignment, i_overlay vector XOR, drill diff)
    ├── pcb-drc/         # [Milestone 1.5+] Pre-flight audit, Union-Find nets, boolean DRC (built on pcb-geom)
    └── pcb-cli/         # [Milestone 4] Headless CLI runner for CI/CD (check, diff, export; JSON / SARIF / CSV / Markdown / PNG) — Implemented
```

> **Key Architectural Rule**: Parsers never talk directly to the GPU. Everything normalizes into `pcb-ir` first so the renderer, interactive inspector, revision differ, and DRC engine all share one canonical representation.

---

## 4. Core Architectural Pillars & Invariants

### 4.1 Integer Nanometer Coordinate System (`i64`) & Interned Metadata
- All board geometry in `pcb-ir` is stored as **`i64` in nanometers (1 nm resolution)**, matching Ucamco's 6-decimal-digit millimeter accuracy recommendation:
  - `1 µm = 1,000 nm`
  - `1 mil (0.001 in) = 25,400 nm`
  - `0.01 mil = 254 nm`
- Intermediate geometric predicates (cross products, squared distances, circle-line intersections) promote to `i128` to prevent overflow without sacrificing exactness.
- **`i_overlay` `i64 ↔ i32` Rebasing**: Because `i_overlay` operates in `i32` coordinates (`±2.14 m` range), `pcb-geom` rebases contours relative to their local `i64` bounding-box center before boolean operations and restores the `i64` offset afterward, preventing overflow on far-origin boards.
- **Zero-Allocation Primitive Metadata**: Repeated X2/X3 strings (such as `"GND"` across 80,000 primitives) are interned into a board-level symbol table (`SymbolId(NonZeroU32)`), and `FeatureMeta` records (including multi-net `.N` lists and optional `.P` pin functions) are deduplicated in a board-level table referenced by a 32-bit `meta_id` on each primitive.

### 4.2 Lossless Procedural IR, `i_overlay` Normalization & Polarity Semantics
- **Painter's-Order Polarity**: Gerber layers interleave Dark (`%LPD*%`) and Clear (`%LPC*%`) polarity (thermal reliefs, anti-pads, split planes, knockout text). `pcb-ir` preserves this draw-order stream alongside structured X2/X3 attributes (`AperFunction`, nets, component, pin).
- **Lossless Contours & Consumer-Tolerance `i_overlay` Normalization**:
  - **Aperture Macro Isolation**: Inside `%AM%` macros, `exposure` is evaluated as an arithmetic expression (`== 0` = clear, `!= 0` = dark). Clear primitives subtract only from earlier primitives *within that macro*—never underlying layer copper. Macros with cutouts are boolean-resolved in `pcb-geom` via `i_overlay` into self-contained local geometry.
  - **`G36/G37` Lossless Storage & Two-Step Union**: `pcb-ir::Region` preserves exact raw `Contour`s (lines + circular arcs) without prematurely discarding arc geometry. When normalized via `i_overlay` (`pcb-geom`), **each `D02`-separated contour is first simplified individually (`FillRule::NonZero`)** to resolve cut-in holes into canonical winding, and **then unioned across contours**—matching Ucamco §4.10 where contour direction is insignificant and overlapping opposite-wound contours must union rather than cancel (Example 4.10.4.3).
  - **Consumer-Specific Arc Tolerance**: `pcb-render` linearizes and normalizes region arcs at a fast **`0.5–1 µm`** chordal tolerance for GPU triangulation, while `pcb-drc` normalizes the exact same `pcb-ir` arcs at **`≤ 50–100 nm`** chordal tolerance (or conservative inner/outer bounds) so discretization never introduces micron-scale clearance errors.
- **Image Polarity vs. Semantic Material Polarity vs. Cosmetic Mask Inversion**:
  - Legacy **`image_polarity`** (`%IPPOS*%` / `%IPNEG*%`) is a graphics-state polarity flip that reverses the rendered Gerber image itself.
  - Semantic **`file_polarity`** (`Positive` | `Negative` from `.gbrjob`, `%TF.FilePolarity`, or Allegro `Mode: Negative`) describes physical material meaning without altering the Gerber image semantics:
    - On a **Copper** layer, `FilePolarity::Negative` means drawn dark coverage represents *clearances/anti-pads* (absence of copper)—a semantic material inversion against the reconstructed closed `BoardProfile` polygon affecting rendering, Feature Inspector hit-testing, net extraction, and DRC.
    - On a **Solder Mask** layer, `FilePolarity::Negative` represents mask openings and can be visually toggled between raw openings (CAM view) and resist film (`1.0 - coverage` clipped to `BoardProfile`).
- **DRC Boolean Flattening**:
  - `pcb-drc` boolean-flattens any copper layer containing Clear polarity (or `FilePolarity::Negative` / `%IPNEG*%`) via `pcb-geom` / `i_overlay` before running connectivity or clearance checks.

### 4.3 Compact Instancing & Exact Transform Rules
- Step-and-Repeat (`%SR%`) and Block Apertures (`%AB%`, including nested `%AB%` blocks) are preserved as `BlockInstance` nodes in `pcb-ir` rather than eagerly flattened on import, preventing a 4×6 panelized board from multiplying memory by 24×.
- **Exact Gerber Transform Semantics**:
  - Aperture transformations (`%LS%` scale, `%LM%` `N|X|Y|XY` mirror, `%LR%` rotation) always apply in exact Ucamco §4.9 order: **Scale → Mirror → Rotate** around the aperture/block origin `(0, 0)` before translation, and `%LS%`/`%LM%`/`%LR%` also scale/orient `D01` stroke apertures.
  - Nested `%AB%` transforms compose as non-commutative 2D similarity transforms (`T_outer ∘ T_inner`), and odd-parity reflections (`Mirror::X` / `Mirror::Y`) reverse `TraceArc` CW ↔ CCW winding and triangle winding.
  - Flashing an `%AB%` block under `%LPC*%` **recursively toggles (`Dark ↔ Clear`)** the polarity of every primitive inside the block across all nesting levels.
  - Overlapping `%SR%` blocks containing mixed Dark/Clear primitives step strictly **first in `+Y`, then in `+X`**.

### 4.4 High-Precision Hybrid GPU Rendering
- **Board-Center Rebasing**: On load, the global board bounding-box center (`board_origin_nm`) is subtracted in `i64` *before* casting static GPU geometry to `f32`. Combined with `f64` camera math on the CPU, this provides ~60 nm precision across a 1-meter board and zero jitter at `< 0.1 mm` zoom.
- **Single-Pass Reverse-Order `Stencil8` Architecture (`1×` Interactive / `4×` MSAA Settled)**:
  - All visible layers render **back-to-front inside a single `wgpu::RenderPass`** targeting linear `Rgba8Unorm` + `TextureFormat::Stencil8` (transient `StoreOp::Discard`), eliminating per-layer offscreen passes and `O(pixels × layers)` resolve/composite bandwidth walls.
  - Both the **Instanced Analytic SDF Pipeline** (standard flashes, traces, tight-bounded circular arcs, drill hits) and the **Transformed Triangulated Mesh Pipeline** (`Region`s, curved `DrillSlot`s, and instanced `%AM%` macro meshes) execute within this single pass.
  - Within each layer, primitives draw in **reverse painter's order** (newest → oldest) with an incrementing 7-bit stencil slot (`1..=127`, with an in-pass fullscreen reset for `>127` layers) and stencil test `NotEqual(slot)` → `Replace(slot)`. Effective `Dark` primitives blend once (`PREMULTIPLIED_ALPHA_BLENDING`, preventing translucent self-overlap double-blending), while `%LPC*%` `Clear` primitives stamp stencil with `ColorWrites::empty()` to mask earlier features on that layer without touching underlying layers. Stencil bit 7 (`0x80`) caches `BoardProfile` for exact semantic negative copper and solder-mask film clipping.
  - Evaluating binary SDF coverage per MSAA sample via WGSL `@interpolate(perspective, sample)` avoids abutting-polygon alpha-conflation seams and Clear-polarity 1px ghost halos while remaining compatible across Intel/NVIDIA/AMD Vulkan, DX12, and Metal drivers.
  - Intentional `0`-width strokes/pins (`C,0`) on `Outline`, `Component`, and `VScore` layers render as cosmetic 1–2 px screen-space hairlines/markers, while remaining invisible on copper/mask/silk layers.
  - **Morton Spatial Chunking & Cached Blit**: Contiguous same-polarity SDF and macro runs are 2D Morton-sorted and split into 256-item chunks with tight bounds for fast frustum culling when zoomed in, then coalesced back into minimal draw calls when zoomed out. Static frames skip the geometry pass completely and blit the single cached `1× Rgba8Unorm` texture via `textureLoad`; **Realistic 2D Board Preview** (and future **GPU Revision Diff**) reuses this same single-pass target by additive channel packing (`R` copper, `G` mask opening, `B` silkscreen, `A` substrate minus stencil-punched drills) shaded in `realistic.wgsl`.

---

## 5. Product Roadmap

### Milestone 1 (v0.1) — Importer, Native GPU Viewer & Golden Test Harness
*Detailed in [MILESTONE_1_SPEC.md](./MILESTONE_1_SPEC.md).*
- `pcb-ir` core data model (`i64` nm, interned symbols, lossless exact contours, rich stackup/drill spans, exact transforms, `%SR%`/`%AB%` instancing, `BoardProfile`).
- `pcb-geom` shared geometry & spatial engine (`i128` predicates, `i_overlay` `i64 ↔ i32` rebasing + two-step `G36/G37` normalization, per-layer `rstar` R-trees, polarity-aware hit-testing, magnetic snapping, pairwise edge-to-edge gap).
- `pcb-import` byte-oriented parsers for Gerber RS-274X/X2/X3 (including Cadence Allegro `.art`, Gerber drill/rout, & X3 component layers), `.gbrjob`, Allegro sidecars (`art_param.txt`, `nc_param.txt`, `nc_tools_auto.txt`, `ncroutebits_auto.txt`), and Excellon/XNC/`.rou` (including linear/arc routs, `None`/`LZ`/`TZ` zero suppression, & `; #@!` / Allegro comment attributes), plus board profile chaining.
- `pcb-render` single-pass reverse-order `Stencil8` hybrid renderer (`1×` interactive / `4×` MSAA settled analytic SDF + instanced macro/region meshes + Morton chunking + cosmetic hairlines) and headless offscreen visual regression test suite verified against Ucamco's golden `.png` reference renders.
- `pcb-ui` native `egui` desktop app with `File → Import…` Review Dialog, compact collapsible left layer rail/drawer (with click-to-expand layer details), polarity-aware feature inspector (with single-click/`Tab`/double-click overlap disambiguation), drill/aperture histogram with "highlight all", `Ctrl+F`/`Ctrl+K` jump palette, point-to-point + minimum edge-gap measurement ruler, live Excellon format override, and `config.toml` user settings & customizable keybindings.

### Milestone 1.5 (v0.2) — CAM Pre-Flight, Realistic Preview & Visual Gerber Diff
- **CAM Intake Pre-Flight Banner** (*detailed in [PREFLIGHT_SPEC.md](./PREFLIGHT_SPEC.md)*): Automated load-time checks for unclosed board outlines, layer alignment/scale errors, missing `M02*`, painted pads, zero-size apertures, and invalid plane cut-ins.
- **Realistic 2D PCB Preview Mode**: WGSL composite shader rendering FR4 substrate, `.gbrjob` solder mask colors, ENIG/HASL pad finishes, clipped silkscreen, and through-board drill holes.
- **Gerber X3 & PnP Component Overlay**: Render Gerber X3 component courtyards, centroids, reference designators, and pin-1 orientation markers for assembly verification (full multi-EDA Pick & Place parser and world-space RefDes/body overlay implemented in [PNP_SPEC.md](./PNP_SPEC.md)).
- **CAM Parser Parity, `.gkproj` Projects & Workbench UX** (*detailed in [PARITY_AND_UX_SPEC.md](./PARITY_AND_UX_SPEC.md)*): Real-world Gerber RS-274X/RS-274D and Excellon/XNC parser parity, native TOML `.gkproj` project persistence (including `[diff]` session state), per-layer transforms & negative inversion, single-layer reload/unload, two-object alignment, marquee multi-select, Gerber/Drill code statistics reports, `Inch` display units, and Import live mini-preview.
- **UI Image/Vector Export & Auto-Save Sessions** (*detailed in [EXPORT_AND_SESSIONS_SPEC.md](./EXPORT_AND_SESSIONS_SPEC.md)*): High-DPI tiled PNG export (CAM X-Ray, Realistic 2D, Diff, transparent background, `pHYs` DPI metadata), 1:1 physical-scale layered SVG vector export (native `<mask>` polarity + optional `i_overlay` boolean flattening), debounced auto-save `.gkproj` sessions with SHA-256 source integrity checks, dirty-close confirmation guard, and session-based Recent list.
- **GPU + Vector Gerber Diff** (*detailed in [DIFF_SPEC.md](./DIFF_SPEC.md)*): Single-pass channel-packed `Rgba8Unorm` Overlay & A/B Blink diffing, board alignment (origin, profile-bbox, manual / 2-point snap), `pcb-diff` `i_overlay` boolean XOR change list with keyboard `N`/`P` navigation, and drill/layer summary diff.

### Milestone 2 — Rich Formats & Physical Net Extraction
- **IPC-D-356 / 356A / 356B (Implemented), ODB++ & IPC-2581 (Planned) Importers**: Structured stackup, logical netlist (`LogicalNetlist` + `NetlistExtras`), component, and test-point import into `pcb-ir` (IPC-D-356/356A/356B implemented per [IPC356_SPEC.md](./IPC356_SPEC.md); **ODB++** and **IPC-2581** remain **Planned**).
- **Physical Netlist Extraction, Highlighting & Verification** (*detailed in [NETLIST_SPEC.md](./NETLIST_SPEC.md)*): R-tree (`rstar`) broad-phase + `i_overlay` boolean-resolved positive/negative copper (with NPTH cutting & configurable touching tolerance) + Union-Find connectivity across copper layers and PTH/blind/buried/backdrilled drill spans, GPU CAM X-Ray net dimming/highlighting (`Ctrl+Click` & right-click menu), Inspector net stackup cross-section, and Pre-Flight (`PF021`–`PF023`) physical-vs-logical verification against IPC-D-356 and Gerber X2 (`%TO.N`/`%TO.P`).

### Milestone 3 — Exact Vector DRC / DFM Engine (Implemented)
Split into two phases by geometric complexity (both implemented per [DRC_SPEC.md](./DRC_SPEC.md)):
- **Milestone 3a (Distance & Containment Checks)**:
  - Minimum metal-to-metal clearance (pad-to-pad, trace-to-trace, copper-to-pour) with `≤ 50–100 nm` arc precision.
  - Copper-to-board-edge & internal cutout clearance.
  - Annular ring, backdrill stub/clearance, & drill-to-copper clearance across exact drill layer spans.
  - `AperFunction`-aware solder mask & silkscreen-over-pad checks (properly handling `SMDPad,SMDef` BGA pads and tented vias).
  - Interactive violation list UI with click-to-jump and offending geometry overlays.
- **Milestone 3b (Morphological & Offsetting Checks)**:
  - Minimum trace width verification.
  - Copper sliver and acid-trap detection (integer polygon offsetting / morphological opening).
  - Solder mask bridge (dam) width checks.

### Milestone 4 — Production Polish & CI/CD
- **Fab-House Rule Decks & Waivers (Implemented)**: 11 built-in versioned TOML rule profiles (Generic, JLCPCB, PCBWay, Eurocircuits, OSH Park, IPC Class 2/3) seeded optionally from `.gbrjob` `DesignRules`, plus git-committed waiver files (`pcb-drc-waivers.toml`) for net-ties, planar RF structures, and approved exceptions.
- **Physical-vs-Logical Netlist Verification**: Automated detection and visualization of opens and shorts against Gerber X2 and IPC-D-356 (**Implemented**); **ODB++** and **IPC-2581** golden netlist adapters remain **Planned**.
- **Headless CLI (`pcb-cli`) (Implemented)**: `pcb-cli check`, `pcb-cli diff`, and `pcb-cli export` for CI/CD with deterministic exit codes, JSON, SARIF, CSV, Markdown PR summaries, and headless PNG violation/diff thumbnails.
