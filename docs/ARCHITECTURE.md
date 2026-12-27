# GerberKit Architecture

GerberKit is a native Rust desktop PCB CAM viewer, revision diff tool, and DRC/CLI verification suite built on `wgpu` and `egui`. Visual inspection, revision diffing, interactive DRC, and headless CI/CD checks all run on the same geometry and verification engine.

---

## 1. Crate Boundaries & Data Flow

```text
  CAM / Netlist Files (.zip, folder, Gerber, Excellon, Allegro, .gbrjob, PnP, IPC-D-356)
                                          │
                                          ▼
                                     pcb-import
                                          │
                                          ▼
                                       pcb-ir   ◄──── canonical board data model
                                     /   │   \
                                    ▼    ▼    ▼
                               pcb-geom  │  (shared 2D geometry, i_overlay, rstar)
                              /    │     │     \
                             ▼     ▼     ▼      ▼
                       pcb-drc  pcb-diff  pcb-render  (wgpu 2D + headless PNG/SVG)
                           \       │       /   \
                            ▼      ▼      ▼     ▼
                                pcb-ui       pcb-cli
                           (gerberkit GUI)  (headless CLI)
```

- **`pcb-ir`** — Format-agnostic board representation: `i64` nanometer coordinates, interned symbol/metadata tables, lossless line+arc contours, stackup metadata, aperture transforms/blocks, `BoardProfile`, `LogicalNetlist` (with lossless format sidecars such as `NetlistExtras::Ipc356`), and `PhysicalNetlist`.
- **`pcb-geom`** — Single source of truth for 2D geometry: exact `i128` predicates, `i64 ↔ i32` rebased `i_overlay` polygon normalization/flattening/offsetting, `rstar` R-trees, polarity-aware hit-testing, magnetic snapping, pairwise edge-to-edge gap calculation, and junction-aware closed-loop extraction.
- **`pcb-import`** — Byte-oriented parsers (Gerber RS-274X/RS-274D/X2/X3, Cadence Allegro `.art` + sidecars, `.gbrjob`, Excellon/XNC/`.rou`, Pick-and-Place centroids, IPC-D-356/356A/356B) and `.zip`/folder staging. **Never depends on `wgpu` or `egui`.**
- **`pcb-drc`** — Pure-Rust CAM Intake Pre-Flight Audit (`PF001`–`PF024`), physical netlist extraction & open/short verification, 42-rule geometric & morphological DRC (`DRC001`–`DRC054`), 11 built-in fab/IPC-2221 presets, and `pcb-drc-waivers.toml` matching. **Never depends on `wgpu` or `egui`.**
- **`pcb-diff`** — Headless revision diffing: automatic Old ↔ New layer pairing, board registration alignment, `i_overlay` vector XOR change clustering, and drill/tool diffing.
- **`pcb-render`** — `wgpu` 2D renderer (CAM X-Ray, Realistic 2D Preview, Diff overlay) plus headless tiled PNG and 1:1 physical-scale SVG exporters.
- **`pcb-ui`** — Native `eframe`/`egui` desktop workbench (`gerberkit`), `.gkproj` project persistence, and `config.toml` settings.
- **`pcb-cli`** — Zero-UI headless CI/CD binary (`pcb-cli check | diff | export`) sharing `pcb-import`, `pcb-drc`, `pcb-diff`, and `pcb-render`.

For per-file module details, see [CODEBASE_MAP.md](CODEBASE_MAP.md).

---

## 2. Coordinate System & Geometry Invariants

- **Integer Nanometer Coordinates (`i64`):** All board coordinates in `pcb-ir` are stored as `i64` nanometers (`1 µm = 1,000 nm`, `1 mil = 25,400 nm`), matching Ucamco's 6-decimal-digit millimeter precision.
- **Overflow-Free Predicates (`i128`):** Cross products, squared distances, and intersection predicates promote to `i128` so exactness is preserved without overflow.
- **`i_overlay` `i64 ↔ i32` Rebasing:** Before passing geometry to `i_overlay` (which operates in `i32` with valid range `±(2^30 - 1)`), `pcb-geom` rebases contours relative to their local `i64` bounding-box center and restores the offset afterward, preventing overflow on far-origin boards.
- **Lossless Contours & Consumer-Specific Arc Tolerance:** `pcb-ir::Region` stores exact line+arc `Contour`s rather than pre-flattened polygons. Consumers linearize arcs at their own chordal tolerance: **`0.5–1 µm`** for GPU triangulation (`pcb-render`) and **`≤ 50–100 nm`** for DRC and netlist extraction (`pcb-drc`).
- **Two-Step `G36/G37` Normalization:** Each `D02`-separated contour is first simplified individually (`FillRule::NonZero`) to resolve cut-in holes, then unioned across contours so overlapping opposite-wound contours union rather than cancel (Ucamco §4.10).
- **Interned Metadata & Preserved Instancing:** Repeated Gerber X2/X3 strings (`%TO.N`, `%TO.C`, `%TO.P`) are interned into board-level tables (`SymbolId`), and `%SR%` / `%AB%` blocks remain instanced as `BlockInstance` nodes rather than eagerly flattened on import.
- **Baked User Layer Transforms:** Per-layer user transforms (`Scale → Mirror → Rotate → Translate`) are recorded in `Layer::transform` for `.gkproj` persistence/reset and baked into layer primitives on apply in `pcb-ir`, avoiding shader or inverse-transform overhead downstream.

---

## 3. Polarity & Transform Semantics

- **Exact Gerber Transform Order:** `%LS%` (scale) → `%LM%` (mirror) → `%LR%` (rotate) around `(0, 0)` before translation; nested `%AB%` transforms compose non-commutatively, and odd-parity reflections flip arc CW ↔ CCW and triangle winding.
- **Macro & Block Isolation:** Inside `%AM%` macros, `exposure == 0` clears only earlier primitives within that macro. Flashing an `%AB%` block under `%LPC*%` recursively toggles (`Dark ↔ Clear`) its primitives across all nesting levels. `%SR%` steps `+Y` then `+X`.
- **Three Distinct Polarity Concepts:**
  1. **Legacy image polarity (`%IPPOS*%` / `%IPNEG*%`)** flips the rendered Gerber graphics state.
  2. **Semantic file polarity (`FilePolarity::Positive | Negative`)** describes physical material meaning (e.g., negative copper planes where dark geometry represents anti-pads/clearances clipped against `BoardProfile`, or standard negative solder mask openings).
  3. **Cosmetic visual inversion (`LayerDisplay::inverted`)** is a non-destructive UI toggle in CAM X-Ray mode.
- **DRC Inside-Profile Scoping:** When a closed `BoardProfile` is present, Geometric DRC excludes features lying completely outside `BoardProfile::outer` by default (while retaining features straddling the edge or inside cutouts) unless `check_outside_profile` / `--include-outside-profile` is enabled.

---

## 4. GPU Rendering Invariants (`pcb-render`)

- **Board-Center Rebasing:** The board bounding-box center is subtracted in `i64` before casting static GPU geometry to `f32`, paired with `f64` CPU camera math for jitter-free high-magnification zoom.
- **Single-Pass Reverse-Order `Stencil8` Pipeline:** All visible layers render back-to-front in a single `wgpu::RenderPass` targeting linear `Rgba8Unorm` + transient `TextureFormat::Stencil8` (`1×` during interactive pan/zoom, `4×` MSAA when settled or headless). Within each layer, primitives draw newest-to-oldest with a 7-bit stencil slot (`1..=127`, bit 7 reserved for `BoardProfile`) so translucent `Dark` features never double-blend and `%LPC*%` `Clear` primitives mask earlier geometry on the same layer without affecting underlying layers.
- **Hybrid Analytic SDF + Mesh:** Standard flashes, traces, circular arcs, and drills render via an instanced analytic SDF pipeline; regions, curved slots, and `%AM%` macros render via a transformed triangulated mesh pipeline. Contiguous same-polarity runs are 2D Morton-sorted and chunked (`256` items) for frustum culling.
- **Cross-Driver Safety:** Per-sample SDF coverage uses WGSL `@interpolate(perspective, sample)` (never `@builtin(sample_mask)`, which triggers driver crashes on Intel Windows Vulkan). Static frames blit the cached resolved texture without re-rasterizing geometry.
- **Realistic 2D Preview:** Reuses the same single-pass target via additive channel packing (`R` outer copper, `G` mask opening, `B` silkscreen, `A` substrate minus stencil-punched drills), shaded in `realistic.wgsl` so material/finish preset changes require no geometry re-rasterization.

---

## 5. Design Principles

- **Off-UI-Thread Work:** File import, physical netlist extraction, DRC evaluation, vector XOR diffing, and PNG/SVG export run on background `rayon` workers with cancellation support; the UI frame loop never blocks.
- **Deterministic & Reproducible:** Headless CLI reports (JSON, SARIF, CSV, Markdown), exit codes (`0`/`1`/`2`), and `i64` nm geometric calculations are deterministic across platforms.
- **No `unsafe` Code:** The workspace lints `unsafe_code = "warn"` and contains no `unsafe` blocks.
- **Clean-Room Tests:** Unit and integration tests use minimal synthetic boards constructed in Rust; local third-party fixtures in `reference/` are gitignored and skipped when absent.
