# Milestone 1 Specification: Importer, Native GPU Viewer & Golden Test Harness (v0.1)

**Parent Document**: [SPEC.md](./SPEC.md)

## 1. Objective & Scope

Load real-world Gerber (RS-274X / X2 / X3), Gerber Job (`.gbrjob`), and Excellon / XNC drill & rout manufacturing packages into a DRC-ready Intermediate Representation (`pcb-ir`), verify rendering accuracy automatically against Ucamco's golden reference PNGs, and render dense multi-layer boards at 60–120 FPS in a responsive native desktop UI.

**In Scope (v0.1):**
- **`pcb-ir`** canonical board representation (`i64` nm coordinates, interned symbol & metadata tables, lossless exact region contours, exact Gerber transforms, multi-span drill model, reconstructed closed `BoardProfile`).
- **`pcb-geom`** shared 2D geometry & spatial engine (`i128` predicates, `i_overlay` `i64 ↔ i32` rebasing & two-step `G36/G37` normalization, per-layer `rstar` R-trees, polarity-aware hit-testing across `%AB%`/`%SR%` blocks, magnetic snapping, and exact pairwise Feature-to-Feature Minimum Edge-to-Edge Gap).
- **`pcb-import`** byte-oriented parsers for Gerber RS-274X/X2/X3 (including Cadence Allegro `.art`, Gerber-format drill/rout layers, and X3 Component layers), `.gbrjob` JSON metadata, Allegro sidecars (`art_param.txt`, `nc_param.txt`, `nc_tools_auto.txt`, `ncroutebits_auto.txt`), and Excellon/XNC/`.rou` drill & rout files (including linear/arc rout paths, `None`/`LZ`/`TZ` zero suppression, and `; #@!` / Allegro comment attributes), plus `.zip` / folder / multi-file loader.
- **`pcb-render`** `wgpu` 2D hybrid vector renderer using a single-pass reverse-order `Stencil8` architecture (`1×` interactive pan/zoom, `4×` MSAA settled/headless; analytic SDF + instanced macro/region meshes + Morton spatial chunking + cosmetic hairlines for `0`-width outline/component strokes), semantic negative copper + solder-mask inversion clipped via stencil bit 7 (`BoardProfile`), and a headless golden-image regression runner.
- **`pcb-ui`** native `egui` desktop app (viewport, `File → Import…` Review Dialog, compact collapsible left rail/drawer with click-to-expand layer details, polarity-aware feature inspector with single-click/`Tab`/double-click overlap disambiguation, drill & aperture summary table with "highlight all", `Ctrl+F` / `Ctrl+K` search & jump palette, point-to-point + minimum edge-gap measurement ruler, diagnostics drawer, live Excellon format override, and `config.toml` user settings & customizable keybindings).

**Deferred to Milestone 1.5+:**
- CAM Intake Pre-Flight banner, Realistic 2D PCB Preview shader, full Gerber X3 courtyard assembly overlay, and GPU + Vector Gerber Diff (Milestone 1.5).
- IPC-D-356, ODB++, and IPC-2581 importers, physical net extraction, and cross-layer net highlighting (Milestone 2).
- Clearance & morphological DRC/DFM engine (`pcb-drc`, Milestone 3) and headless CI/CD CLI (`pcb-cli`, Milestone 4).

---

## 2. Unified Board IR (`pcb-ir`)

### 2.1 Coordinate System, Precision & String Interning
- **Units**: `i64` in nanometers (`1 nm` resolution; `1 µm = 1,000 nm`, `1 mil = 25,400 nm`, `0.01 mil = 254 nm`), with intermediate geometric predicates promoted to `i128`.
- **Board Origin**: Compute the global board bounding box (`i64`) and store its center (`board_origin_nm: (i64, i64)`) so `pcb-render` rebases static GPU geometry into local `f32` space without precision loss.
- **Interned Symbols & Deduplicated Metadata**:
  - Board-level string interner maps repeated strings (net names like `"GND"`, refdes, MPNs, aperture names) to `SymbolId(NonZeroU32)` (`4 bytes`, `Copy`).
  - Unique `FeatureMeta` records live in a board-level `Vec<FeatureMeta>` and are referenced by primitives via `meta_id: u32` (`0` = none), avoiding per-primitive heap allocations on 300k+ primitive X2/X3 boards.

### 2.2 Board, Stackup, `.gbrjob` Specs & Reconstructed Profile
- **`BoardSpecs`** (optional, populated from `.gbrjob` when present):
  - Project ID, generation software, board dimensions, total thickness, copper layer count, finish (`ENIG`, `HASL`, `OSP`, etc.), solder mask color, `MaterialStackup` entries (dielectric/copper thicknesses, εr, tan δ), and `DesignRules` (saved for Milestone 3–4 seeding).
- **`BoardProfile`**:
  - Closed outer board boundary (`outer: Contour`) plus internal milled cutouts (`cutouts: Vec<Contour>`), reconstructed during import from `Outline` layer `Region`s or chained `D01` line/arc segments (within a `1–5 µm` endpoint snap tolerance; emits a diagnostic warning if open gaps remain).
  - Used to clip negative copper planes and inverted solder mask layers accurately.
- **Ordered `Layer` Stackup**, each containing:
  - `id`, display `name`, source `filename`.
  - **`role: LayerRole`**:
    - `Copper { index: u16, side: CopperSide, kind: Option<CopperKind> }` (`Top`, `Inner`, `Bottom`; `Signal`, `Plane`, `Mixed`, `Hatched`)
    - `SolderMask { side: Side, index: u8 }`
    - `Silkscreen { side: Side, index: u8 }`
    - `Paste { side: Side }`
    - `Component { side: Side, layer_index: u16 }` (Gerber X3 PnP / assembly layer)
    - `Outline { edge_plated: bool }`
    - `VScore { side: Option<Side> }`
    - `Drill { plated: bool, span: LayerSpan, kind: DrillLayerKind }` — where `LayerSpan` models `ThroughHole`, `Blind { from: u16, to: u16 }`, `Buried { from: u16, to: u16 }`, or `Backdrill { from: u16, to: u16 }`, and `DrillLayerKind` distinguishes `Drill`, `Rout`, and `Mixed`.
    - `Drawing(DrawingKind)` (`DrillMap`, `Fabrication`, `Assembly`, `Array`, `Other`)
    - `Unknown`
  - **Image Polarity vs. Semantic Material Polarity vs. Visual Settings**:
    - `image_polarity: Polarity` (`Dark` / `Positive` from `%IPPOS*%` default | `Clear` / `Negative` from legacy `%IPNEG*%`) — graphics-state image reversal that inverts the raw Gerber image itself (even on non-copper layers).
    - `file_polarity: FilePolarity` (`Positive` | `Negative` from `.gbrjob`, `%TF.FilePolarity`, or Allegro `Mode: Negative`) — semantic fabrication meaning of dark coverage without altering the Gerber image (`Positive` = presence of material; `Negative` = absence of material, e.g., negative inner copper planes and standard solder mask openings). Keeping `image_polarity` separate from `file_polarity` prevents double-inversion bugs when legacy files emit both `%IPNEG*%` and `%TF.FilePolarity,Negative*%` or use `%IPNEG*%` on non-copper layers.
    - Visual display state: suggested RGB color, opacity, visibility, and `render_mask_film: bool` (UI toggle for viewing negative solder mask as resist film vs. raw pad openings).
  - Primitive storage + block definitions (`%AB%` / `%SR%`) + layer bounding box + `%TF.SameCoordinates` group ID.

### 2.3 Geometry Primitives, Exact Transforms & Metadata

**Deduplicated `FeatureMeta` (`meta_id: u32`):**
- `kind: Option<FeatureKind>` (`Pad` | `Trace` | `Pour` | `Text` | `Drill` | `Slot` | `Outline` | `Component`)
- `aper_function: Option<AperFunction>` — preserves Gerber X2/X3 `%TA.AperFunction` semantics (`SmdPadCuDef`, `SmdPadSmDef`, `ViaPad`, `ComponentPad`, `ThermalReliefPad`, `HeatsinkPad`, `CastellatedPad`, `FiducialPad`, `Conductor`, `NonConductor`, `EtchedComponent`, `AntiPad`, `Profile`, `ComponentDrill`, `ViaDrill`, `MechanicalDrill`, `Backdrill`, `ComponentMain`, `ComponentOutline`, `ComponentPin`, `Other(SymbolId)`)
- `drill_tolerance: Option<(i64, i64)>` (`+tol_nm`, `-tol_nm` from `%TA.DrillTolerance`)
- `flash_text: Option<SymbolId>` (from `%TA.FlashText`)
- `nets: SmallVec<[SymbolId; 1]>` (from `%TO.N` — supports multiple comma-separated net names for net-ties/split objects, plus explicit representation for reserved empty `%TO.N,*%` unconnected objects and `N/C` single-pad nets)
- `component_ref: Option<SymbolId>` (from `%TO.C`)
- `pin_ref: Option<PinRef>` (`{ component: SymbolId, pin: Option<SymbolId>, function: Option<SymbolId> }` parsed from `%TO.P,<refdes>,<pin>[,<function>]*%`, supporting optional 3rd pin-function field and empty pin number `%TO.P,U3,*%`)
- `component_meta: Option<Box<ComponentMeta>>` (X3 `.CRot`, `.CMnt`, `.CMPN`, `.CVal`, `.CFtp`, `.CHgt`)

**`ApertureTransform` (Ucamco §4.9):**
- Stores `scale_ppm: u32` (`1_000_000 = 1.0×` from `%LS%`), `mirror: MirrorMode` (`None | X | Y | XY` from `%LM%`), and `rotation_udeg: i32` (CCW microdegrees from `%LR%`).
- **Invariant**: Transformations always apply in exact Ucamco order: **Scale (`LS`) → Mirror (`LM`) → Rotate (`LR`)** around the aperture or block origin `(0, 0)` (which need not coincide with its geometric center), followed by translation to the target coordinate. (Canonicalizing `(Mirror::Y, θ)` to `(Mirror::X, θ + 180°)` and `(Mirror::XY, θ)` to `(Mirror::None, θ + 180°)` is permitted provided scale and `(0, 0)` origin semantics are preserved identically.)
- **Nested Composition & Odd-Parity Reflection**: Composing nested `%AB%` transforms (`T_outer ∘ T_inner`) uses non-commutative 2D similarity-transform composition (`R(a) · M_x = M_x · R(-a)`). Whenever net reflection parity is odd (`Mirror::X` or `Mirror::Y`), `TraceArc` CW ↔ CCW winding reverses and triangulated meshes flip winding.

**Primitive Variants (each carrying `polarity: Polarity`, `draw_order: u32`, `meta_id: u32`):**
- `Flash { aperture_id: ApertureId, position, transform: ApertureTransform }` — `aperture_id` is an internal sequential index (`u32`), not the raw Gerber `Dnn` code (which is retained as metadata on the aperture definition), so legacy files that redefine `Dnn` mid-file never corrupt earlier flashes.
- `TraceSegment { start, end, width, cap_style }` — `width` incorporates active `%LS%` scaling; non-circular stroked apertures (`Rectangle`/`Obround`, including `%LM%`/`%LR%` orientation) emit exact swept Minkowski `Region`s.
- `TraceArc { start, end, center, clockwise, full_circle: bool, width }` — `width` incorporates active `%LS%` scaling; `full_circle` explicitly disambiguates 360° `G75` circles when `start == end`.
- `Region { contours: Vec<Contour> }` — **lossless** exact closed contours supporting both line and circular arc segments as parsed from `G36/G37`. Consumers normalize `contours` into clean disjoint outer+hole polygons via `pcb-geom` (`i_overlay`) at their required arc chordal tolerance (`0.5–1 µm` for GPU rendering; `≤ 50–100 nm` for DRC).
- `DrillHit { center, finished_diameter, plated, span: LayerSpan, is_backdrill: bool }`
- `DrillSlot { path: Vec<ContourSegment>, width, plated, span: LayerSpan }` — supports both straight `G85` slots (single linear segment) and multi-segment linear/arc routed paths (`G00`/`M15`/`G01`/`G02`/`G03`/`M16` and Gerber rout layers).
- `BlockInstance { block_id, offset, transform: ApertureTransform, invert_polarity: bool }` — represents `%AB%` flashes and `%SR%` grid instances without eager primitive explosion:
  - **`%AB%` Polarity Inversion**: When a block aperture is flashed while `%LPC*%` is active (`invert_polarity = true`), every primitive inside the block (and inside any nested `%AB%` sub-blocks) toggles polarity (`Dark ↔ Clear`).
  - **`%SR%` Step Order**: Step-and-repeat grids expand strictly **first in `+Y`, then in `+X`**, ensuring exact painter's order when adjacent repeats containing mixed Dark/Clear primitives overlap.

### 2.4 Apertures, `%AM%` Macros & Normalization Rules
- **Standard Apertures**: `Circle`, `Rectangle`, `Obround`, `Polygon` (all supporting optional center hole).
- **Aperture Macros (`%AM%`)**:
  - Full arithmetic expression evaluator (`+`, `-`, `x`/`X`, `/`, unary `+-`, parentheses), sequential variable bindings (`$1`, `$2`, ...), and primitives `0` (comment), `1` (circle), `2`/`20` (vector line), `21` (center line), `22` (lower-left line), `4` (outline), `5` (polygon), `6` (moiré), `7` (thermal).
  - **Expression-Evaluated Exposure**: The `exposure` field on macro primitives is parsed and evaluated as an arbitrary arithmetic expression (e.g., `1-$6` in Ucamco's `THERS4` macro), where `0` = clear and non-zero = dark.
  - **Macro Rotation Origin**: All primitive rotations inside `%AM%` rotate around the **macro origin `(0, 0)`**, never around an off-origin primitive's local center (Ucamco §4.5.3).
  - **Internal Clear Resolution**: Exposure `0` primitives inside `%AM%` subtract only from earlier primitives *within that macro* via `pcb-geom` (`i_overlay` boolean difference) into self-contained local polygon geometry—never erasing underlying copper on the board layer.

### 2.5 Shared Geometry & Spatial Engine (`pcb-geom`)
Built on top of `pcb-ir` from Day 1 so `pcb-import`, `pcb-render`, `pcb-ui`, and later `pcb-drc`/`pcb-cli` share a single source of truth:
- **Exact `i128` Predicates & `i_overlay` `i64 ↔ i32` Rebasing**: Because `i_overlay::IntPoint` uses `i32` (`±2.14 m` hard range), every boolean/simplification helper rebases input contours relative to their local `i64` bounding-box center before casting to `i32` and restores the `i64` offset afterward, guaranteeing zero overflow on far-origin boards (`+1000 mm` and beyond).
- **Two-Step `G36/G37` Region Normalization**:
  - Linearizes arc segments at the caller-requested chordal tolerance (`0.5–1 µm` for GPU rendering; `≤ 50–100 nm` for DRC).
  - Simplifies **each individual `D02`-separated contour independently** via `i_overlay` (`FillRule::NonZero`) first—resolving cut-in holes and self-touching bridges into canonical outer/hole winding—and **then unions** the resulting shapes across all contours in the `G36/G37` statement. This matches Ucamco §4.10 / Example 4.10.4.3 where contour winding is insignificant and overlapping opposite-wound contours must union rather than cancel.
- **Per-Layer Spatial Index (`rstar`) & Polarity-Aware Hit-Testing**:
  - Builds per-layer R-trees over `pcb-ir` primitives and `BlockInstance` bounds (transforming point queries into `%AB%`/`%SR%` local space without flattening).
  - Evaluates exact point-in-primitive containment in reverse draw order, respecting `%LPC*%` clear polarity, legacy `%IPNEG*%`, and semantic `FilePolarity::Negative` copper planes.
- **Magnetic Snapping & Pairwise Minimum Edge-to-Edge Gap**:
  - Nearest-anchor queries for pad centers, drill/slot centers, trace/arc endpoints, and `BoardProfile` vertices.
  - Exact shortest edge-to-edge clearance vector computation between any two selected primitives (`Flash` including standard/macro/holes, `TraceSegment`, `TraceArc`, `Region`, `DrillHit`, `DrillSlot`, and primitives inside `BlockInstance`s).

---

## 3. Importer (`pcb-import`)

### 3.1 Input Methods & Import Review Dialog (`File → Import…`)
- **Supported Sources** (via `File → Import…` native dialog or Drag-and-Drop, replacing or appending to the current board):
  - `.zip` manufacturing archives (extracted in-memory, recursively scanning nested subdirectories such as `drill/` and `netlist/`).
  - Entire folders (recursively scanning subdirectories).
  - Single or multi-selected individual Gerber (`.gbr`, `.art`, `.gtl`, etc.), `.gbrjob`, Excellon/XNC/Rout (`.drl`, `.rou`, `.xnc`), or companion parameter files.
- **Interactive Import Review Dialog**:
  - Opening files via `File → Import…` (or dropping ambiguous packages) stages all discovered files in a review table before committing to the board.
  - Automatically parses companion metadata first (`.gbrjob`, Allegro `art_param.txt` / `nc_param.txt` / `nc_tools_auto.txt` / `ncroutebits_auto.txt`, Gerber `G04` identification blocks, and Excellon header comments) and populates each row with:
    - Include checkbox, filename (with relative subfolder), detected file type (`Gerber`, `NC Drill`, `NC Rout`, `Job`, `Netlist (M2)`, `Param`), guessed `LayerRole` + span, `Polarity`, `Units` (`MM`/`INCH`), `Digits` (`int:dec`, e.g., `3:5`), `Zero Suppression` (`None` / `LZ` / `TZ`), and a **Detection Source** badge (e.g., `.gbrjob`, `X2`, `Allegro G04`, `nc_param.txt`, `Auto-bbox`, `Filename`).
  - Allows the user to override any file's role, polarity, units, digit format, or zero suppression (plus a "Apply format to all NC Drill/Rout" shortcut) before clicking **Import**.
  - Self-describing packages (e.g., unambiguous `.gbrjob` packages, or future ODB++ / IPC-2581 archives) can offer a fast-path one-click import while still allowing full inspection.
  - Non-geometry companion files (`art_param.txt`, `nc_param.txt`, `nc_tools_auto.txt`, `ncroutebits_auto.txt`) are consumed for metadata automatically and excluded from rendered layers; `.ipc` (IPC-D-356) files are recognized cleanly in the table (annotated as Milestone 2 netlist, while optionally reading their header layer count/stackup hints); `.pdf` files present in folders or `.zip` archives are ignored automatically during discovery.

### 3.2 Gerber Job Parser (`.gbrjob`)
- `serde_json` parser matching Ucamco's `.gbrjob` Rev 2020.08 / 2023.06 JSON Schema (`Header`, `GeneralSpecs`, `MaterialStackup`, `DesignRules`, `FilesAttributes`).
- Populates `BoardSpecs`, authoritative stackup order, solder mask/substrate metadata, and per-file `LayerRole` + `FilePolarity` mappings prior to parsing individual layers.
- **Partial Coverage & Path Matching**: `.gbrjob` `FilesAttributes` frequently omits drill files and X3 component layers present in the same archive (e.g., `kit-dev-coldfire-xilinx_5213-job.gbrjob`). `.gbrjob` must enrich matched paths (with basename fallback across subdirectories) without dropping unlisted files, which fall back cleanly to Priority 2 (`%TF.FileFunction`) and lower heuristics.

### 3.3 Gerber Parser (RS-274X / X2 / X3 & Cadence Allegro `.art`)
Custom byte-oriented (`&[u8]`) streaming parser built on Ucamco's formal PEG grammar with Chapter 8 legacy fallbacks and error recovery:
- **Byte-Safe Decoding**: Parses ASCII Gerber syntax directly from `&[u8]` bytes and decodes `G04` comments and legacy strings with lossy UTF-8 / Windows-1252 fallback (never rejecting files with non-UTF-8 comment bytes such as `0x96` in Ucamco's `Example_1` / `Example_2`).
- **Header & State**: Units (`%MOIN*%`/`%MOMM*%`, legacy `G70`/`G71`), coordinate format (`%FSLA...%` and legacy trailing-zero `%FST...%`), **multi-command extended parameter blocks** (e.g., Allegro's `%FSLAX35Y35*MOMM*%` and `%IR0*IPPOS*OFA...*MIA...*SFA...*%` containing multiple `*`-delimited commands within a single `%...%` pair), absolute/incremental (`G90`/`G91`), image polarity (`%IPPOS*%`/`%IPNEG*%` stored separately from `%TF.FilePolarity`), legacy image transforms applied in exact Ucamco §8.1.5 order (`%MI%` → `%SF%` → `%OF%` → `%IR%` → `%AS%`, swapping axes on `%ASAYBX*%` while treating `%ASAXBY*%` as identity), and no-op legacy codes (`G54`, `G55`, `M00`, `M01`, `%IN%`, `%LN%`).
- **Apertures & Blocks**: Standard (`%ADD...%`, using internal sequential `ApertureId`s so legacy `Dnn` redefinitions remain safe), Macros (`%AM%`, including expression-evaluated exposure, multi-line macros with leading-dot decimals like `.1`/`-.3`, and trailing newlines before `%`), nested Block Apertures (`%AB%` — preserving post-close graphics state with undefined current point per Rev 2024.05), Step-and-Repeat (`%SR%`, with decimal `I`/`J` distances in `%MO%` units, handling `%SRX1Y1I0J0*%` resets and legacy implicit close on new `%SRX...*%` or `M02*`), and object transforms (`%LP%`, `%LM%`, `%LR%`, `%LS%`).
- **Interpolation**:
  - Linear (`G01`) and Circular (`G02`/`G03`), supporting modal coordinates, coordinate-less `G01D02*` no-op moves, and legacy combined words (`G01X100Y200D01*`).
  - Explicit single-quadrant (`G74`, `start == end` → 0° arc) vs. multi-quadrant (`G75`, `start == end` **or omitted `X`/`Y`** such as Allegro's `G03I-150000J0D01*` → **full 360° circle**).
- **Attributes (X2 / X3) & Allegro `G04` Identification Headers**:
  - File (`%TF`), Aperture (`%TA` — attached to apertures at `%AD%`/`%AB%` *and* directly to `G36/G37` regions), Object (`%TO`), and Delete (`%TD` — clears `%TA`/`%TO` dictionaries only; **never deletes `%TF` file attributes**).
  - Parses `.FileFunction`, `.FilePolarity`, `.SameCoordinates`, `.Part`, `.AperFunction`, `.DrillTolerance`, `.FlashText`, `.N` (single or multi-net comma list, plus empty/`N/C`), `.P` (2- or 3-field `<refdes>,<pin>[,<function>]`), `.C`, and X3 component attributes (`.CRot`, `.CMnt`, `.CMPN`, `.CVal`, `.CFtp`, `.CHgt`).
  - Parses Cadence Allegro `G04 ================== begin FILE IDENTIFICATION RECORD` headers (`Layout Name`, `Film Name`, `File Origin`, `Mode: Positive|Negative`, and `Layer: <CLASS>/<SUBCLASS>` entries such as `ETCH/TOP`, `BOARD GEOMETRY/DESIGN_OUTLINE`, `PACKAGE GEOMETRY/ASSEMBLY_BOTTOM`) as well as companion `art_param.txt` (`OUTPUT-UNITS`, `FORMAT`, `SUPPRESS-LEAD-ZEROES`, `SUPPRESS-TRAIL-ZEROES`).
- **Gerber Drill & Rout Mapping**:
  - Files with `%TF.FileFunction,Plated,...` or `NonPlated,...` convert `D03` circular flashes into `DrillHit`s and `D01` draw/arc chains into `DrillSlot`s with exact `LayerSpan` and `Backdrill` metadata.

### 3.4 Excellon / XNC Drill & Rout Parser (`.drl` / `.rou` / `.xnc`)
- **Header & Formats**: `M48`..`%`, `FMAT,2`, `M71`/`M72`, tool tables (`T01C...` and single-digit `T1C...`, trailing-dot decimals like `T03C1.`, stripping optional feed/speed tokens, and `T0` tool unload/park), `METRIC`/`INCH`, zero suppression modes **`None` (full fixed-width digits), `LZ`, and `TZ`**, signed/negative coordinates (`Y-120.7`), explicit decimal coordinates (XNC), and fixed-point coordinates (`2:4`, `3:3`, `3:5`, `2:5`, etc.).
- **Cadence Allegro Companion Parameter Files (`nc_param.txt`, `nc_tools_auto.txt`, `ncroutebits_auto.txt`)**:
  - Automatically parses `nc_param.txt` when present in the package/folder (`INTEGER-PLACES`, `DECIMAL-PLACES`, `OUTPUT-UNITS`, `COORDINATES`, `SUPPRESS-LEAD-ZEROES`, `SUPPRESS-TRAIL-ZEROES`, `X-OFFSET`/`Y-OFFSET`) — critical because Allegro `.drl`/`.rou` headers frequently emit only `METRIC` without digit counts or zero-suppression flags (e.g., `3:5` with no zero suppression: `X00463720Y00075000`).
  - Reads `nc_tools_auto.txt` (`<dia> <P|N> <Tnn> <+tol> <-tol>`) and `ncroutebits_auto.txt` (`<dia> <Tnn>`) as supplemental tool/plating/tolerance tables.
- **Drills & Routing**:
  - `G05` drill hits (`X#Y#`).
  - Legacy `G85` linear routed slots (`X#Y#G85X#Y#`).
  - **Allegro & XNC Routing (`.rou` / `.xnc`)**: `G00` rapid move/rout mode, `G40` cutter compensation off (handled cleanly), `F#` feedrate, `M15` tool down, `G01` linear rout, `G02`/`G03` CW/CCW arc rout with `A#` radius (spanning `≤ 180°` per XNC §3.13–3.14) or `I#J#`, `M16` tool up, `M30` end → `DrillSlot` paths.
- **Metadata & Embedded Attributes**:
  - Parses XNC embedded X2 attributes tolerating optional whitespace after `;` (`; #@! TF...`, `;#@! TA...`, `; #@! TO...`, `; #@! TD...`) used by Ucamco, KiCad, and LibrePCB `.drl`/`.xnc` exports (including blind/buried layer spans and tool tolerances).
  - Parses Cadence Allegro `.drl`/`.rou` comments: `;FILE : ... layers TOP and BOTTOM` / `layers TOP to BOTTOM` (layer span) and `;T01 Holesize 1. = 0.250000 Tolerance = +0.000000/-0.000000 PLATED|NON_PLATED MM Quantity = 1860` (authoritative plating status & tolerances even when plated and non-plated files share a full `M48` tool table), plus legacy inline comments (`;TYPE=NON_PLATED`, `;FILE_FORMAT=...`).
- **Smart Auto-Detection + Import Dialog + Live Override**:
  - Format resolution priority: (1) explicit header/XNC directives → (2) companion `nc_param.txt` → (3) bounding-box scoring of candidate `(units, int:dec, None|LZ|TZ)` against loaded Gerber copper/outline extents.
  - Editable both in the **Import Review Dialog** prior to loading and via the per-file **Excellon Format Override** popover in the UI (re-parsing the drill/rout layer live without reloading the rest of the board).

### 3.5 Layer Auto-Classification Priority
1. **`.gbrjob` `FilesAttributes` + `MaterialStackup`** when a job file is present in the package (enriching matching files without dropping unlisted ones).
2. **Gerber `%TF.FileFunction` / XNC `; #@! TF.FileFunction`** (correctly classifying non-English filenames like `Composant.gbr` / `Cuivre.gbr`).
3. **EDA Header Identification Comments** — Cadence Allegro `G04 FILE IDENTIFICATION RECORD` (`Layer: <CLASS>/<SUBCLASS>`), Allegro Excellon `;FILE` / `;Tnn Holesize` plating & span comments, and IPC-D-356A `BOARD LAYER INFORMATION` stackup hints. When multiple Allegro `G04 Layer:` entries appear in one file (e.g., `Assembly_bot.art` listing both `PACKAGE GEOMETRY/ASSEMBLY_BOTTOM` and `BOARD GEOMETRY/DESIGN_OUTLINE`), classify by highest-specificity primary class (`ETCH/*` > `SOLDERMASK`/`PASTEMASK`/`SILKSCREEN` > `ASSEMBLY`/`FAB`/`DRILL` drawings > `BOARD GEOMETRY/DESIGN_OUTLINE` alone).
4. **EDA Filename & Extension Heuristics** covering Cadence Allegro (`.art`, `.drl`, `.rou`, `_01_TOP`, `_08_BOTTOM`, `_Board_outline`, `_Assembly_top/bot`, `_NCLEGEND`, `-1-8-np`), KiCad, Altium/Protel (`.gtl`, `.gbl`, `.gts`, `.gbs`, `.gto`, `.gbo`, `.gtp`, `.gbp`, `.gm1`, `.gko`, `.g1`..`.gN`, `.drl`, `.xln`, `.xnc`), Eagle, OrCAD, and LibrePCB.
5. Fallback to `LayerRole::Unknown` (never silently dropped; user can override in the Import Review Dialog).

### 3.6 Resilient Error Handling & Structural Warnings
- Never panic on malformed, truncated, or non-standard CAM files.
- Collect structured `ParseWarning` records (file, line number, severity, category, message) — including missing `M02*` EOF truncation, unclosed board profile gaps, zero-size apertures **actually flashed or stroked on physical imaging layers** (never warning on valid `C,0` used for `Outline`/`Component`/`VScore`/`Drawing`, nor on dummy `C,0` apertures merely selected prior to `G36*`), self-intersecting region cut-ins, and inferred Excellon formats — surfaced in an expandable UI diagnostics drawer.

---

## 4. GPU Renderer (`pcb-render`)

### 4.1 Coordinate Precision & Rebasing
- Camera center and zoom live in `f64` on the CPU.
- Static GPU vertex and instance buffers store coordinates rebased relative to `board_origin_nm` before casting to `f32` (~60 nm precision across a 1-meter board; zero jitter at `< 0.1 mm` zoom).

### 4.2 Single-Pass Reverse-Order `Stencil8` Hybrid Pipeline
All visible layers execute inside **one single `wgpu::RenderPass`** targeting linear `Rgba8Unorm` + `TextureFormat::Stencil8` (`1×` direct during interactive pan/zoom for 180–360+ FPS; `4×` MSAA 100 ms after motion settles and for headless golden renders):
- **Instanced Analytic SDF Pipeline**:
  - Renders standard flashes (circles, rectangles, obrounds, regular polygons, center-hole rings), trace segments (capsules), tight oriented circular arcs, and drill hits via GPU instancing.
  - Evaluates exact analytic SDFs at per-sample positions using WGSL **`@interpolate(perspective, sample)`**, avoiding fractional alpha-conflation seams on abutting segments and eliminating 1px Clear-polarity ghost rings across Vulkan, DX12, and Metal drivers.
  - **Cosmetic Hairlines for `0`-Width Metadata Strokes**: On `Outline`, `Component`, and `VScore` layers, intentional `C,0` draws/arcs and `ComponentPin` flashes clamp to a cosmetic 1–2 px screen-space stroke width / marker dot so profile and courtyard geometry stays visible; on physical copper/mask/silk layers, `0`-size primitives render nothing.
- **Transformed Triangulated Mesh Pipeline (Regions, Slots & Instanced `%AM%` Macros)**:
  - Normalizes lossless `pcb-ir::Region` contours via `pcb-geom` (`i_overlay`, `0.5–1 µm` arc chordal tolerance) and tessellates `Region`s, curved `DrillSlot`s, and each unique resolved `%AM%` macro aperture **once** in parallel via `rayon` (`lyon_tessellation`) into static vertex/index buffers.
  - Draws `%AM%` macro flashes and `BlockInstance` regions with per-instance 2D similarity transforms (`LS → LM → LR + offset`), avoiding mesh duplication on boards with thousands of macro pads (e.g., Allegro rounded-rect SMD macros).
  - Uses **`cull_mode: None`** so odd-parity mirrored instances (`Mirror::X` / `Mirror::Y`) render identically without backface culling; mirrored `TraceArc` instances flip CW ↔ CCW winding in the SDF shader / instance builder.
- **Reverse Painter's-Order Stencil, Morton Spatial Chunking & `BlockInstance` Rendering**:
  - Contiguous same-polarity SDF and macro runs are 2D Morton-sorted and split into 256-item spatial chunks with tight AABBs so zooming in culls off-screen geometry, while adjacent visible chunks coalesce on the fly during reverse-order traversal to minimize draw calls when zoomed out.
  - Within each layer (iterated back-to-front), primitives execute in **reverse painter's order** against a 7-bit stencil slot (`1..=127`, with an in-pass stencil reset preserving bit 7 when `>127` layers are visible) using `NotEqual(slot)` → `Replace(slot)`. `Paint` pipelines blend `color_premul` once (`PREMULTIPLIED_ALPHA_BLENDING`), preventing translucent self-overlap double-blending, while `Mask` pipelines stamp stencil with `ColorWrites::empty()` to enforce exact `%LPC*%` Clear cutouts per MSAA sample.
  - `BlockInstance` nodes (`%AB%` / `%SR%`, including nested `%AB%` with composed similarity transforms) replay their block's pre-built draw runs in reverse order with XOR'd Paint/Mask selection when `invert_polarity` is true—requiring zero duplicate GPU geometry buffers.

### 4.3 Transient `Stencil8` Targets, Negative/Profile Clipping & Cached Blit
- **Compact Viewport Targets**: Allocates only transient `4×` MSAA `Rgba8Unorm` + `4×` `Stencil8` + `1×` `Stencil8` (`StoreOp::Discard`) and one persistent `1× Rgba8Unorm` resolved viewport texture—eliminating per-layer offscreen `R8Unorm` atlases and cutting VRAM and memory bandwidth dramatically on HiDPI/4K displays.
- **`BoardProfile` Bit-7 Clipping & Semantic Inversion**:
  - When any visible layer requires profile clipping, `BoardProfile` is stamped once into stencil bit 7 (`0x80`).
  - Legacy `%IPNEG*%` (`image_polarity == Clear`), semantic negative copper planes (`LayerRole::Copper` with `FilePolarity::Negative`), and negative solder mask resist film (`render_mask_film`) pre-lock outside-profile samples via bit 7, flip Paint/Mask roles for primitives, and finish with a single stencil-tested fullscreen fill.
- **Dirty Key Caching & 1:1 Blit**:
  - Static frames (camera, viewport, MSAA state, and visible layer display properties unchanged) skip the geometry pass completely and blit the cached `1× Rgba8Unorm` texture via `textureLoad` indexed by viewport UV.

### 4.4 Headless Visual Regression Harness
- `pcb-render` exposes a windowless offscreen entry point (`render_board_to_rgba`, supporting hardware adapters and software/WARP fallback in headless CI) used by `cargo test -p pcb-render`.
- **Golden PNG Comparison Protocol**: Because Ucamco's 8 reference `.png` renders in `gerber-layer-format-test-files_en.zip` are binary orange `(255, 92, 38)` on black `(0, 0, 0)` captures with arbitrary asymmetric margins, the harness extracts each golden PNG's non-black content bounding box `(span_w, span_h)`, renders the Gerber file's exact world bounding box into a matching `(span_w, span_h)` offscreen viewport, binarizes rendered coverage, and asserts strict IoU similarity plus 1-px dilated edge tolerance against all 8 reference renders.
- **Local Fixture Discovery**: Integration and golden-image tests reading from the gitignored `reference/` directory run automatically when those fixtures are present on disk and skip cleanly if absent.

---

## 5. Native UI & UX (`pcb-ui`)

> **Visual Reference (Non-Binding):** Interactive HTML layout explorations live in [`docs/mockups/gui_mockups.html`](./mockups/gui_mockups.html) (**Concept D · Hybrid Workbench** is the chosen direction). Treat these strictly as **design mockups and ideas, not pixel-for-pixel final truth**—adapt layouts, spacing, and widgets idiomatically to native `egui`.

### 5.1 Viewport Controls & Shortcuts
- Smooth cursor-centered scroll zoom; middle-click, right-click, or `Space + Left-click` drag pan.
- Default keyboard shortcuts (all customizable via `config.toml`, see §5.6):
  - `F`: Fit board (or active selection) to view.
  - `V`: Flip board view (mirror X for bottom-side inspection).
  - `G`: Toggle auto-scaling grid (`mm` / `mil`).
  - `M`: Toggle measurement ruler (`Shift+M` cycles Point-to-Point vs. Minimum Edge Gap mode).
  - `Tab` / `Shift+Tab`: Cycle forward / backward through overlapping features under the last single-click point.
  - `Ctrl+F`: Focus component / net / aperture search.
  - `Ctrl+K` or `/`: Open Command & Jump Palette (jump to `(x, y)`, layer, component, net, or tool).
  - `1`–`9` / `Alt+Click`: Quick layer visibility / Solo toggle.
  - `Esc`: Clear selection / dismiss popups / cancel active tool.

### 5.2 Workspace Layout & Left Rail / Drawer (Hybrid Workbench)
- **Top Toolbar**: `File → Import…` trigger, board summary, render mode switcher (`CAM X-Ray` in v0.1; `Realistic 2D` / `Rev Diff` in M1.5+), tool toggles (`Ruler`, `Flip`, `Grid`), and `Ctrl+K` Command & Jump trigger.
- **Left Activity Rail + Collapsible Compact Drawer**:
  - Slim vertical icon rail switching between **Layers** and **Drills & Apertures**, with a collapse toggle (`«`) to reclaim full canvas width.
  - **Layers View**:
    - Quick view presets: **Top**, **Bot**, **Copper**, **Drills**, **All**.
    - Drag-to-reorder stackup; **compact single-line rows by default** showing visibility dot, **Solo (`S`)** toggle (`Alt+Click`), color swatch, layer name, `NEG` badge (on semantic negative copper planes), quick `Film` toggle (on solder mask layers), `⚙` Excellon format override button (on NC drill/rout layers), and a disclosure chevron (`▸`/`▾`).
    - **Click-to-Expand Layer Details**: Clicking a layer row (or its chevron) expands an inline detail drawer showing `LayerRole` + copper index / drill span badge (`L1 Sig`, `1–10 PTH`, `2–9 Buried`), primitive count, source filename, polarity, live **Opacity** slider, and contextual format/mask actions.
  - **Drills & Apertures View**:
    - Summary histogram of all drill tools (finished diameter in `mm`/`mil`, PTH/NPTH/Blind/Buried/Backdrill badge, hit count, slot count, smallest-tool callout) and Gerber apertures (`Dnn`, shape/macro, flash/draw count).
    - Clicking any tool or aperture row **highlights all matching instances** across the viewport and offers "Zoom to Next".
- **Right Dock**: Permanent `Inspector` tab (plus `DRC` tab in Milestone 3).

### 5.3 Feature Inspector & Overlapping Selection (Right Panel / Hover HUD)
- Backed by `pcb-geom` per-layer `rstar` R-trees built over `pcb-ir` (transforming queries into `%AB%`/`%SR%` block local space without flattening).
- Evaluates hits in **reverse draw order**, respecting Clear polarity (`%LPC*%`), legacy `%IPNEG*%`, and semantic `FilePolarity::Negative` copper planes so erased copper or anti-pad voids are never falsely selected as metal.
- **Overlapping Feature Disambiguation**:
  - **Single-click** immediately selects the **topmost visible** feature at the cursor and caches the ordered stack of all overlapping visible hits beneath that point.
  - **`Tab` / `Shift+Tab`** after a single-click cycles forward/backward through the cached overlapping hit stack, updating both the canvas highlight and the Inspector live (with a compact `Hit i/N` pager in the Inspector header).
  - **Double-click** at a coordinate with multiple overlapping features opens a cursor-anchored **Overlapping Hits** popup listing each hit (layer color swatch, feature type/title, layer name, and net) for direct selection (`↑`/`↓`, hover preview, click to lock, `Esc` to dismiss).
- Selecting or hovering highlights the feature on canvas and displays:
  - Layer name, role, and drill span (if applicable).
  - Feature type (`Pad`, `Trace`, `Arc`, `Region`, `Drill`, `Slot`, `Component`) and `AperFunction` badge (e.g., `SMD Pad (SMDef)`).
  - Exact coordinates & dimensions in both `mm` and `mil`.
  - Aperture ID / trace width / finished drill diameter, tolerance, and plating status.
  - Gerber X2/X3 metadata: net name (`.N`), component refdes (`.C`), pin (`.P`), value (`.CVal`), MPN (`.CMPN`), and footprint (`.CFtp`).

### 5.4 Dual-Mode Measurement Ruler (`M`)
Powered by `pcb-geom` so interactive measurement shares the exact same geometry engine as Milestone 3 DRC:
1. **Point-to-Point Mode**: Magnetic snap to pad centers, drill/slot centers, trace/arc endpoints, and profile vertices, displaying `ΔX`, `ΔY`, angle, and Euclidean distance in `mm` and `mil`.
2. **Minimum Edge-to-Edge Gap Mode**: Click Feature A then Feature B to compute and render the exact shortest clearance vector between their outer copper/drill boundaries in `mm` and `mil`.

### 5.5 Status Bar & Diagnostics Drawer
- Live cursor coordinates (`mm` and `mil`), unit toggle, active flip state (`TOP VIEW` / `BOTTOM FLIPPED`), zoom level, and frame time / FPS counter.
- Expandable **Parse Warnings & Diagnostics** drawer listing import issues with click-to-filter by file and click-to-jump when coordinates are associated.

### 5.6 User Configuration (`config.toml`)
- Persistent, human-editable TOML configuration file loaded from the standard OS config path (`%APPDATA%\gerber-toolkit\config.toml` on Windows, `~/.config/gerber-toolkit/config.toml` on Linux, `~/Library/Application Support/gerber-toolkit/config.toml` on macOS).
- Missing files or omitted keys fall back cleanly to built-in defaults; syntax or unknown-value errors never block startup and instead surface a non-fatal warning in the Diagnostics drawer.
- **v0.1 Sections**:
  - `[keybindings]` — customizable bindings for all viewport, tool, navigation, and selection actions (`fit_view`, `flip_view`, `toggle_grid`, `ruler_toggle`, `ruler_cycle_mode`, `cycle_overlap_next`, `cycle_overlap_prev`, `command_palette`, `search`, `cancel`, etc.).
  - `[units]` — default primary display unit (`mm` | `mil`), coordinate decimal precision, and grid snap/spacing defaults.
  - `[viewport]` — zoom sensitivity, invert scroll zoom, default grid visibility, and pan button preference.
  - `[appearance]` — UI theme (`dark` | `light` | `system`), default per-`LayerRole` RGB color palette and default layer opacities, and initial panel layout/density preferences.
- **Extensibility (Milestone 1.5–4)**: Structured to cleanly host future sections such as `[diff]` (added/removed/unchanged colors), `[preview]` (default Realistic 2D finish/mask overrides), and `[drc]` (default fab-house rule deck path).

---

## 6. Acceptance Criteria

### 6.1 Automated & Visual Rendering Accuracy
1. **Ucamco Golden PNG Suite (`cargo test -p pcb-render`)**: Automated headless cropped-bbox IoU + 1-px edge-tolerance comparison passes against all 8 official Ucamco reference renders in `gerber-layer-format-test-files_en.zip` (`Two_square_boxes`, `A_drill_file`, `Polarities_and_Apertures`, `Block_with_different_orientations`, `Nested_blocks`, `sample_macro`, `SMD_prim_20`, `SMD_prim_21`).
2. **Multi-Layer Planes & Cut-Ins**: Accurate rendering of `pcb-fabrication-data-test-file-1_en.zip` (4-layer) and `pcb-fabrication-data-test-file-2_en.zip` (10-layer HDI with inner planes, `%LPC*%` anti-pads, `G36/G37` regions, and 5 distinct PTH/NPTH/blind/buried Gerber drill spans), plus legacy `%IPNEG*%` negative copper planes and Ucamco §4.10.4.3 opposite-wound multi-contour `G36/G37` unioning.
3. **Gerber X3 + `.gbrjob` + Non-English Filenames**: Zero-config classification, stackup ordering, and X2/X3 metadata inspection on `kit-dev-coldfire-xilinx`, `li-ion-charger` (`Composant.gbr` / `Cuivre.gbr`), and `stickhub`.
4. **Excellon / XNC Drills & Curved Routs**: Accurate hole and linear/arc slot rendering across `xnc-format-test-files_en.zip` (`Rout.xnc`, KiCad `; #@!` buried/PTH/NPTH `.drl`) and LibrePCB classic Excellon packages (`can2usb`, `Hydro_Battery_Charger`).
5. **Transforms, Panelization & Far-Origin Precision**: Verified on rotated/mirrored/scaled `%AB%` blocks, nested `%AB%` blocks, `%SR%` step-and-repeat panels, stroked non-circular apertures, `G75` 360° full-circle arcs, and boards offset `+1000 mm` from `(0, 0)` (including `i_overlay` `i64 ↔ i32` rebasing).
6. **Cadence Allegro 23.1 Real-World Package (`reference/samples/allegro-3306707-12/`)**: Clean import, `G04` + `nc_param.txt` auto-detection (`3:5` metric, no zero suppression), aligned `.art` copper/outline/assembly + `.drl` plated/non-plated drills + `.rou` plated slots, and clean staging of `.ipc` (IPC-D-356A) in the Import Review Dialog.

### 6.2 Performance & Scalability
- **Parallel Non-Blocking Import**: Layer parsing, `pcb-geom` region normalization, and mesh tessellation execute in parallel across layers via `rayon` off the UI thread (with progress feedback on dense multi-layer HDI packages) so import time scales cleanly with available CPU cores and board complexity without freezing the UI.
- **Frame Rate**: Maintain **≥ 60 FPS** (target **120 FPS**) during continuous pan/zoom on integrated graphics, and `< 2 ms` composite-only frame times when toggling layers, colors, or mask-film inversion.
- **High-Zoom & Seam Stability**: Zero floating-point vertex jitter at `< 0.1 mm` zoom, zero abutting-segment conflation seams, and zero Clear-polarity ghost halos.

### 6.3 Usability
- Dropping any `.zip` manufacturing archive from `reference/ucamco/test-files/` onto the window loads, classifies, orders, and displays the stackup cleanly with zero required configuration.
- Opening `reference/samples/allegro-3306707-12/` via `File → Import…` (folder, `.zip`, or individual files) populates the Import Review Dialog with accurate Allegro `G04` + `nc_param.txt` (`3:5` metric, `None` zero suppression) settings, allows per-file overrides before committing, and supports single-click + `Tab` / double-click overlap disambiguation and `config.toml` keybinding customization.
