# Gerber Revision Diff Tool Specification (Milestone 1.5)

**Status:** Implemented (Milestone 1.5)  
**Parent Document**: [SPEC.md](./SPEC.md)

---

## Section Index
| Section | Lines |
|---|---|
| 1. Objective & Scope | L22-L54 |
| 2. Crate Layout & Layering | L55-L86 |
| 3. Data Model (`pcb-diff`) | L87-L256 |
| 4. Algorithms & Semantics (`pcb-diff`) | L257-L340 |
| 5. GPU Visual Diff Architecture (`pcb-render`) | L341-L399 |
| 6. Execution Lifecycle & Parallelism | L400-L415 |
| 7. Desktop UI Integration (`pcb-ui`) | L416-L462 |
| 8. Verification & Acceptance Criteria | L463-L479 |

---

## 1. Objective & Scope

Provide a fast, accurate **Gerber Revision Diff** workflow allowing hardware engineers to compare two manufacturing packages (**Rev A — Baseline** vs. **Rev B — Target**) at 60–120 FPS on the GPU while backed by an exact integer-polygon boolean XOR engine that produces a navigable, zero-false-positive change list.

**In Scope (Milestone 1.5):**
- Introduce a dedicated **`crates/pcb-diff`** crate depending strictly on `pcb-ir`, `pcb-geom`, `rayon`, and `serde` (zero `wgpu` or `egui` dependencies) so `pcb-ui` and `pcb-cli diff` share one canonical diff engine.
- **Import Review Dialog Integration (`pcb-import` / `pcb-ui`)**:
  - `ImportMode::Diff` (`Compare (Diff)`) selectable whenever a board is already loaded (works for both full packages and 1–2 individual Gerbers/NC files).
  - Inline **`Compare With (Old Layer)`** dropdown column pre-populated by deterministic auto-matching, letting the engineer verify or override New ↔ Old layer links before committing.
- **Instant GPU Visual Diff (`pcb-render`)**:
  - **Per-Pair Exact Compositing** supporting `Old`, `New`, `Overlay` (`Added` / `Removed` / dimmed `Unchanged`), and **`Diff Only`** (`Added` / `Removed` only, `Unchanged` hidden) without cross-layer cancellation when multiple diff pairs are visible simultaneously, while unlinked `Only Old` / `Only New` reference layers render in their normal `CamXRay` colors.
  - **Quick A/B Blink Mode** (instant `Space` toggle and optional auto-blink timer with zero geometry re-rasterization on cached single-pair views).
- **Board Alignment / Registration**:
  - Default `(0, 0)` direct origin matching.
  - One-click **Profile-BBox Auto-Align** (bottom-left or center).
  - Manual `(ΔX, ΔY)` offset entry and interactive **2-Point Snap Alignment** (reusing `pcb_geom::find_nearest_snap_indexed`).
- **Background `i_overlay` Vector XOR Change Detection (`pcb-diff`)**:
  - Exact layer flattening (expanding `%SR%`/`%AB%`, resolving Dark/Clear painter's order, `%IPNEG*%`, and semantic negative copper) so benign EDA export churn (aperture renumbering, draw-order shuffling, split vs. merged pours) produces **zero false positives**.
  - Sub-micron arc-linearization sliver filtering and spatial clustering into navigable `DiffRegion`s (`N`/`P` keyboard navigation).
- **Structured Stackup & Drill Diff**:
  - Layer presence/polarity/board-outline dimension delta.
  - Drill & rout hit/slot diff (added, removed, resized, plating/span changed) and tool histogram delta table.
- **Desktop UI Integration (`pcb-ui`)**:
  - Contextual Diff bar, Diff-aware Layers panel (global `[Old | New | Overlay | Diff Only]` switcher + per-pair overrides + `Only Old` reference context kept visible by default), Drill Diff tab, and bottom Changes drawer with click-to-jump and canvas highlight boxes.

**Out of Scope (Deferred to Later Milestones):**
- Split-curtain wipe slider, dual side-by-side viewports, and Realistic 2D A/B diffing (future UI enhancement).
- Gerber X2/X3 semantic attribute diffing (netlist/component metadata changes) — pairs naturally with Milestone 2 netlist extraction.
- Rotation/scale alignment between revisions (only integer `(dx, dy)` translation is supported in v1).
- Headless CLI report generation (`pcb-cli diff` JSON/SARIF/Markdown/CSV/PNG thumbnails) — implemented in `crates/pcb-cli` directly atop `pcb-diff` and `pcb-render::HeadlessRenderer`.

---

## 2. Crate Layout & Layering

```text
crates/
├── pcb-diff/
│   ├── Cargo.toml           # depends on: pcb-ir, pcb-geom, rayon, serde, rstar
│   └── src/
│       ├── lib.rs           # Public API re-exports & DiffConfig
│       ├── align.rs         # AlignmentOffset, profile bbox auto-align, 2-point helper
│       ├── matching.rs      # Deterministic Rev A <-> Rev B layer pairing & overrides
│       ├── flatten.rs       # Exact layer -> canonical Vec<PolygonNm> flattening (i_overlay)
│       ├── xor.rs           # Boolean XOR (Added / Removed), sliver filter, R-tree clustering
│       └── drill_diff.rs    # Drill/rout hit & slot matching + tool histogram delta
├── pcb-render/
│   └── src/
│       ├── diff.rs          # DiffStyle, DiffPalette, DiffChannelMask, DiffStyleUniform
│       ├── shaders/
│       │   └── diff.wgsl    # Overlay & A/B Blink composite shader
│       └── pipeline.rs      # RenderMode::DiffOverlay & RenderMode::DiffBlink passes
└── pcb-ui/
    └── src/
        └── diff_mode.rs     # DiffSessionState, background XOR worker, diff panels & toolbar
```

**Architectural Invariants:**
- `pcb-diff` never imports `wgpu`, `egui`, or `pcb-render`.
- All coordinates remain `i64` nanometers (`1 nm` resolution); `i_overlay` operations rebase locally to `i32` via `pcb-geom` and validate against `±(2^30 - 1)` (`±1.07 m`).
- The exact same `AlignmentOffset { dx_nm, dy_nm }` is applied to both the GPU renderer (world-space shift of Rev B) and `pcb-diff` (geometry shift of Rev B), guaranteeing visual overlay and vector XOR regions never disagree.
- Every `pcb-diff` entry point is pure, deterministic, and cancellable via `Arc<AtomicBool>`.

---

## 3. Data Model (`pcb-diff`)

### 3.1 Configuration & Alignment

```rust
/// Integer nanometer translation applied to Rev B to align it onto Rev A's coordinate frame:
/// `p_in_A_frame = p_in_B + offset`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct AlignmentOffset {
    pub dx_nm: i64,
    pub dy_nm: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProfileAlignAnchor {
    BottomLeft,
    Center,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffConfig {
    /// Arc linearization chordal tolerance for vector XOR flattening (default: 500 nm = 0.5 µm).
    pub arc_tol_nm: i64,
    /// Minimum effective feature width (2 * area / perimeter) below which tiny arc-chord
    /// slivers are ignored (default: 1_000 nm = 1.0 µm).
    pub sliver_width_tol_nm: i64,
    /// Minimum polygon area below which tiny fragments are ignored (default: 1_000_000 nm² = 1 µm²).
    pub min_area_nm2: u128,
    /// Spatial clustering distance for grouping nearby XOR polygons into a single
    /// navigable `DiffRegion` (default: 500_000 nm = 0.5 mm).
    pub cluster_distance_nm: i64,
    /// Position tolerance for matching Rev A and Rev B drill hits/slots (default: 1_000 nm = 1.0 µm).
    pub drill_pos_tol_nm: i64,
    /// Diameter tolerance for classifying a matched drill as unchanged vs. resized (default: 1_000 nm).
    pub drill_diam_tol_nm: i64,
}
```

### 3.2 Layer Pairing

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum LayerPairKind {
    Matched { rev_a: usize, rev_b: usize },
    OnlyInA { rev_a: usize },
    OnlyInB { rev_b: usize },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MatchConfidence {
    ExactRole,
    FilenameHeuristic,
    ManualOverride,
    Unmatched,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayerPair {
    pub id: usize,
    pub kind: LayerPairKind,
    pub confidence: MatchConfidence,
    /// Human-readable display label (e.g., "Top Copper", "Drill (PTH)").
    pub label: String,
    /// True if Rev A and Rev B disagree on `file_polarity` or `image_polarity`.
    pub polarity_changed: bool,
}
```

### 3.3 Vector XOR Change Regions & Layer Diff Result

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DiffRegionKind {
    /// Material present only in Rev B (`B \ A`).
    Added,
    /// Material present only in Rev A (`A \ B`).
    Removed,
    /// Clustered region containing both added and removed material (e.g., moved trace/pad).
    Modified,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffRegion {
    pub id: usize,
    pub pair_id: usize,
    pub kind: DiffRegionKind,
    pub bbox: BBoxNm,
    pub center: PointNm,
    pub added_area_nm2: u128,
    pub removed_area_nm2: u128,
    pub added_polygon_count: usize,
    pub removed_polygon_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum LayerDiffStatus {
    Identical,
    Changed {
        region_count: usize,
        added_area_nm2: u128,
        removed_area_nm2: u128,
    },
    OnlyInA,
    OnlyInB,
    /// Emitted when a layer pair cannot be flattened (e.g., `SpanOverflow` > ±1.07 m).
    Error(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayerDiffResult {
    pub pair_id: usize,
    pub status: LayerDiffStatus,
    pub regions: Vec<DiffRegion>,
    pub compute_ms: u32,
}
```

### 3.4 Drill & Board Summary Diff

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DrillChangeKind {
    Added,
    Removed,
    Resized { old_diam_nm: i64, new_diam_nm: i64 },
    PlatingOrSpanChanged,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DrillDiffItem {
    pub kind: DrillChangeKind,
    pub is_slot: bool,
    pub location_nm: PointNm,
    pub diameter_nm: i64,
    pub layer_a: Option<usize>,
    pub layer_b: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DrillToolDelta {
    pub diameter_nm: i64,
    pub plated: bool,
    pub span: LayerSpan,
    pub count_a: usize,
    pub count_b: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DrillDiffSummary {
    pub items: Vec<DrillDiffItem>,
    pub tool_deltas: Vec<DrillToolDelta>,
    pub added_count: usize,
    pub removed_count: usize,
    pub resized_count: usize,
    pub attribute_changed_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardDiffSummary {
    pub profile_bbox_a: Option<BBoxNm>,
    pub profile_bbox_b: Option<BBoxNm>,
    pub profile_dimensions_changed: bool,
    pub pairs: Vec<LayerPair>,
    pub layer_results: Vec<LayerDiffResult>,
    pub drill_diff: DrillDiffSummary,
}
```

---

## 4. Algorithms & Semantics (`pcb-diff`)

### 4.1 Deterministic Layer Pairing (`matching.rs`)

Given `board_a` and `board_b`, layers are paired in three ordered passes:
1. **Exact Physical Role Pass**: Match layers with identical canonical `LayerRole` (excluding `Unknown` and `Drawing(Other)`):
   - `Copper { index, side, .. }` (ignoring optional `CopperKind` differences so a `Signal` vs `Mixed` reclassification still pairs)
   - `SolderMask { side, index }`, `Silkscreen { side, index }`, `Paste { side }`, `Component { side, layer_index }`, `Outline { .. }`, `VScore { side }`
   - `Drill { plated, span, kind }`
   - `Drawing(kind)` for specific drawing kinds (`DrillMap`, `Fabrication`, `Assembly`, `Mechanical`, `Array`)
   - When multiple layers share a role on one side, break ties by normalized filename stem similarity.
2. **Filename Heuristic Pass**: For remaining unmatched layers, normalize filenames by lowercasing, stripping extensions and revision tokens (`_rev[a-z0-9]+`, `_v[0-9]+`, `[-_]r[0-9]+`, ISO dates), and match highest token-overlap pairs above a `0.6` threshold.
3. **Unmatched Pass**: Remaining layers emit `OnlyInA` or `OnlyInB`.

Sort `LayerPair`s in canonical PCB stackup order (Top Silk → Top Paste → Top Mask → Copper L1..Ln → Bottom Mask → Bottom Paste → Bottom Silk → Drills → Outline → Component/Drawing → Unknown) so the Layer Pairs rail reads like a real stackup.

### 4.2 Alignment & Registration (`align.rs`)

- **Default**: `AlignmentOffset { dx_nm: 0, dy_nm: 0 }`.
- **Auto-Align Profile BBox**:
  - Uses `board.profile.as_ref().map(|p| p.bbox)` when both boards have a closed profile, falling back to the union of `Copper` bboxes.
  - `ProfileAlignAnchor::BottomLeft`: `dx = bbox_a.min.x - bbox_b.min.x`, `dy = bbox_a.min.y - bbox_b.min.y`.
  - `ProfileAlignAnchor::Center`: aligns integer midpoints of `bbox_a` and `bbox_b`.
- **2-Point Snap Alignment**:
  - User clicks point `p_a` on Rev A (snapped via `find_nearest_snap_indexed` to Rev A's visible layers) and corresponding point `p_b` on Rev B (snapped to Rev B's visible layers in Rev B's unshifted coordinates).
  - Sets `AlignmentOffset { dx_nm: p_a.x - p_b.x, dy_nm: p_a.y - p_b.y }`.

### 4.3 Exact Layer Flattening (`flatten.rs`)

To guarantee zero false positives from benign EDA export churn, each layer in a matched pair is flattened to canonical physical coverage polygons `Vec<PolygonNm>` before XOR:

1. **Block & Transform Expansion**:
   - Traverse primitives in forward painter's order.
   - Expand `Primitive::BlockInstance` (`%SR%` stepped `+Y` then `+X`, and nested `%AB%` blocks) with exact non-commutative similarity composition (`Scale → Mirror → Rotate → Translate`) and recursive polarity toggling (`Dark ↔ Clear`) under `%LPC*%`.
2. **Primitive → Polygon Conversion** (at `config.arc_tol_nm`):
   - `Flash`: Circle, Rectangle, Obround, RegularPolygon (with optional hole subtracted), and `%AM%` macro (already boolean-resolved in `pcb-geom`), transformed by `ApertureTransform`.
   - `TraceSegment` / `TraceArc`: Capsule/rounded-cap or rectangular-stroked sweep matching Gerber aperture stroke semantics (skipping zero-size apertures on physical layers; converting cosmetic `C,0` outline/vscore strokes to a thin nominal `10 µm` width *only* on `Outline`/`VScore`/`Drawing` layers so outline changes are detectable in vector XOR).
   - `Region`: Normalized via `pcb_geom::normalize_region_contours(&contours, config.arc_tol_nm)` (individual `NonZero` simplification per `D02` contour, then union).
   - `DrillHit` / `DrillSlot`: Circle / capsule or curved-arc slot polygon.
3. **Painter's-Order Polarity Evaluation**:
   - Batch contiguous same-polarity polygons and apply `boolean_union_polygons` (for `Dark`) or `boolean_diff_polygons` (for `Clear`) via `i_overlay` with `i64 ↔ i32` rebasing.
   - **Fast Path (All-Dark Layers)**: Most signal copper, silkscreen, paste, and drill layers contain zero `Clear` primitives; batch-unioning all polygons in a single `i_overlay` pass avoids sequential overhead.
4. **Image & Semantic Polarity Resolution**:
   - If `layer.image_polarity == ImagePolarity::Negative` (`%IPNEG*%`), or if `layer.role` is `Copper` with `layer.file_polarity == FilePolarity::Negative`, subtract the flattened dark coverage from the closed `BoardProfile` polygon (or union bbox fallback if profile is missing) so physical copper is compared directly.
   - Apply `AlignmentOffset` (`dx_nm, dy_nm`) to Rev B's vertices before XOR.

### 4.4 Boolean XOR, Sliver Filtering & Clustering (`xor.rs`)

Given flattened `polys_a` and `polys_b` (already aligned to Rev A's coordinate frame):

1. **Exact Integer XOR**:
   - `added_polys = boolean_diff_polygons(&polys_b, &polys_a)` (`B \ A`)
   - `removed_polys = boolean_diff_polygons(&polys_a, &polys_b)` (`A \ B`)
   - *(Shortcut: if `polys_a` and `polys_b` have identical bounding boxes and identical canonical sorted vertex lists, return `LayerDiffStatus::Identical` immediately without running `i_overlay`.)*
2. **Sub-Micron Sliver Filter**:
   - For each resulting polygon `p`, compute exact `area_nm2: u128` (outer ring minus holes via `ring_signed_area2_i128`) and outer `perimeter_nm: u128`.
   - Discard `p` if `area_nm2 < config.min_area_nm2` **or** effective width `2 * area_nm2 / perimeter_nm.max(1) < config.sliver_width_tol_nm as u128`.
   - This eliminates false-positive hair-thin slivers caused by two EDA versions exporting the same arc with different segment splits or rounding `0.0001 mm` endpoints.
3. **Spatial Clustering (`rstar` + Union-Find)**:
   - Insert every surviving `Added` and `Removed` polygon's `BBoxNm` (expanded by `config.cluster_distance_nm / 2`) into an `rstar::RTree`.
   - Union all pairs whose expanded bounding boxes intersect.
   - Each connected component becomes one `DiffRegion`:
     - Only added polygons → `DiffRegionKind::Added`
     - Only removed polygons → `DiffRegionKind::Removed`
     - Both → `DiffRegionKind::Modified`
   - Compute `bbox`, `center`, `added_area_nm2`, and `removed_area_nm2`.
4. **Deterministic Ordering**:
   - Sort `DiffRegion`s within each layer by total changed area descending (or top-to-bottom / left-to-right spatial order — default: **spatial reading order** `(-center.y / 5mm, center.x / 5mm)` so stepping with `N`/`P` sweeps smoothly across the board without jarring camera teleports).

### 4.5 Drill & Rout Diff (`drill_diff.rs`)

Independently of polygon XOR, extract all `DrillHit` and `DrillSlot` primitives across all `LayerRole::Drill` layers of Rev A and Rev B (shifting Rev B by `AlignmentOffset`):
- Index Rev B holes in an `rstar::RTree` by center point (and slot start/end midpoint).
- For each Rev A hole/slot, query Rev B within `config.drill_pos_tol_nm`:
  - No match → `DrillChangeKind::Removed`.
  - Match found (consume nearest unmatched Rev B hit):
    - If `|diam_a - diam_b| > config.drill_diam_tol_nm` → `DrillChangeKind::Resized`.
    - Else if `plated` or `span` differs → `DrillChangeKind::PlatingOrSpanChanged`.
    - Else → unchanged.
- Any remaining unmatched Rev B holes/slots → `DrillChangeKind::Added`.
- Aggregate `DrillToolDelta` grouped by `(diameter_nm, plated, span)` sorted by diameter ascending.

---

## 5. GPU Visual Diff Architecture (`pcb-render`)

### 5.1 Render Modes & Uniforms (`pcb-render/src/diff.rs`)

Extend `pcb_render::RenderMode`:
```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum RenderMode {
    #[default]
    CamXRay,
    Realistic2D,
    DiffOverlay,
    DiffBlink,
}
```

Add `DiffStyle` and GPU uniform `DiffStyleUniform`:
```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum DiffPalette {
    /// Green = Added (#22C55E), Red = Removed (#EF4444), Slate = Unchanged (#64748B).
    #[default]
    ClassicRedGreen,
    /// Colorblind-safe Okabe-Ito: Blue = Added (#0072B2), Vermilion = Removed (#D55E00), Gray = Unchanged (#808080).
    ColorblindBlueOrange,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DiffStyle {
    pub palette: DiffPalette,
    pub show_added: bool,
    pub show_removed: bool,
    pub show_unchanged: bool,
    /// Opacity of unchanged geometry in Overlay mode (0.0..=1.0, default 0.35).
    pub unchanged_opacity: f32,
    /// In `DiffBlink` mode (or when holding Space in Overlay mode): `false` = Rev A, `true` = Rev B.
    pub blink_show_b: bool,
}
```

### 5.2 Single-Pass Channel-Packed `Stencil8` & Per-Pair Exact Compositing

Reuses the existing `Rgba8Unorm` + `Stencil8` target (`1×` interactive / `4×` MSAA settled):

1. **Per-Pair Exact Diff Compositing**:
   - Reference layers (`Old`, `New`, `OnlyInOld`, `OnlyInNew`) render with standard `CamXRay` colored compositing so context layers (e.g. Old Outline, New Silkscreen) retain their natural colors and opacity.
   - Each visible pair in `Overlay` or `DiffOnly` mode renders its **Old** layer into `ColorWrites::RED` and its **New** layer (shifted by `AlignmentOffset`) into `ColorWrites::GREEN` in a single `Stencil8` pass (`1..=127` per-layer slots, bit `0x80` for `BoardProfile`), then composites its exact per-pair delta (`unchanged = min(a, b)`, `removed = max(a - b, 0)`, `added = max(b - a, 0)`) into the output.
   - Compositing per pair prevents cross-layer cancellation when multiple diff pairs are visible simultaneously (e.g. Top Copper + Bottom Copper both in `Diff Only`), while keeping the `< 0.1 ms` cached uniform-only fast path when toggling `Old`/`New`/`Overlay`/`Diff Only`/palette/blink on a single active diff pair.
2. **Composite Shader (`diff.wgsl`)**:
   - Samples `(a, b) = textureLoad(resolved_tex, pixel, 0).rg` (indexed by `in.uv * textureDimensions(resolved_tex)` so `egui-wgpu` non-zero viewport offsets work cleanly).
   - Linearizes sRGB palette colors when `target_format.is_srgb()`.
   - Supports `Overlay` (Added + Removed + dimmed Unchanged), `DiffOnly` (Added + Removed only, Unchanged hidden), and `Old` / `New` blink views.

### 5.3 GPU Driver & Backend Verification
- Keep `@interpolate(perspective, sample)` (never `@builtin(sample_mask)`).
- Add `diff_pipelines_compile_on_all_available_gpu_backends` in `pcb-render` verifying compilation across every non-CPU `wgpu` adapter (Intel Iris Xe Vulkan/DX12 + discrete GPU).

---

## 6. Execution Lifecycle & Parallelism

1. **Entering Diff Mode**:
   - If a board is already loaded, it becomes **Rev A** (`Arc<Board>` + `Vec<LayerSpatialIndex>`).
   - User opens **Rev B** via `File → Compare Revisions…` (or `Tools → Gerber Diff…`, or drag-and-drop with "Compare as Rev B"), staging through the standard **Import Review Dialog** so Excellon format/role overrides work identically for Rev B.
2. **Immediate GPU Availability**:
   - The moment Rev B finishes importing, `match_layers(&board_a, &board_b)` runs synchronously (`< 1 ms`), the viewport switches to `RenderMode::DiffOverlay` showing the first matched copper layer pair (e.g., Top Copper), and interactive 60–120 FPS panning/zooming is immediately live.
3. **Background Vector XOR Worker**:
   - Immediately spawns a background worker with a cancellation token (`Arc<AtomicBool>`) and `mpsc::Sender<DiffWorkerMessage>`:
     - Runs `compute_drill_diff` first (`< 5 ms`) and sends `DrillDiffReady`.
     - Computes `LayerDiffResult` across all matched layer pairs in parallel via `rayon`, prioritizing the currently visible layer pair first, and streaming `LayerResultReady(LayerDiffResult)` messages as each pair completes.
     - Sends `AllComplete`.
   - Changing `AlignmentOffset`, swapping `A ↔ B`, or manually overriding a layer pair cancels the in-flight worker via `AtomicBool::store(true)` and launches a fresh job (only recomputing affected pairs when a single manual pairing changes).

---

## 7. Desktop UI Integration (`pcb-ui`)

### 7.1 Entry Points & Menus
- **`File → Compare Revisions…`** and **`Tools → Gerber Diff…`** (enabled when a board is loaded; when no board is loaded, prompts to open Rev A first).
- **`View → Diff Mode`** submenu when active (`Overlay`, `A/B Blink`, `Swap Rev A ↔ Rev B`, `Exit Diff Mode`).
- **Top Toolbar**: Compact `Diff` button/indicator when active.

### 7.2 Contextual Diff Controls Bar
Rendered as a slim bar directly above the viewport while Diff Mode is active:
- **View Mode**: `[Overlay]` `[Blink]` + Auto-Blink selector (`Off` / `1 Hz` / `2 Hz`) + active revision badge (`Showing: Rev A` / `Rev B` when blinking).
- **Visibility Chips**: `[+ Added]` `[- Removed]` `[= Unchanged]` + compact opacity slider + Colorblind palette toggle.
- **Alignment Control**: `Align: (0.000, 0.000 mm)` button opening a popover with:
  - `Reset Origin (0, 0)`
  - `Auto-Align Profile BBox (Bottom-Left)` / `(Center)`
  - `2-Point Snap Align…` (enters interactive pick mode: Step 1 click point on Rev A → Step 2 click matching point on Rev B, with live snap indicator and `Esc` cancel)
  - Manual `ΔX` / `ΔY` numeric inputs in active display units (`mm` / `mil`).
- **Change Navigation**: `[◀ P]` `3 / 18` `[N ▶]` + `[Swap A↔B]` + `[Exit Diff]`.

### 7.3 Left Rail in Diff Mode
Adapts the Layers panel cleanly for Diff Mode while preserving collapsible drawer behavior:
- **`Layers` (Diff Pairs) Tab**:
  - Top global view switcher: `[Old]` `[New]` `[Overlay]` `[Diff Only]` + quick presets (`Linked`, `Changed`, `All`, `Off`).
  - Lists every `LayerPair` in stackup order with eye toggle, solo (`S`), compact **per-pair mode override** (`Auto` / `Old` / `New` / `Overlay` / `Diff Only` so you can e.g. show Top Copper `Diff Only` alongside `New` Silkscreen), and status pill:
    - Green `Identical`
    - Amber/Red `12Δ` (change region count)
    - Blue `Only Old` (kept visible by default as reference context for partial imports) / Purple `Only New`
    - Spinner `…` while background XOR is running
  - Expanding a pair row shows Old filename, New filename, polarity mismatch warning (if any), and a dropdown to re-link the Old layer post-import.
- **`Drill Diff` Tab**:
  - Summary banner (`+4 Added · -2 Removed · 1 Resized`).
  - Tool histogram delta table (`Diameter | Plated | Span | Old | New | Δ`).
  - Clickable list of `DrillDiffItem`s that jump the camera to `location_nm` and highlight the hole/slot.

### 7.4 Bottom Drawer (`Changes` Tab)
- Adds a **`Changes (N)`** tab to the collapsible bottom drawer when Diff Mode is active:
  - Filter chips: `All`, `Added`, `Removed`, `Modified` + current-layer-only toggle.
  - Scrollable list of `DiffRegion`s showing pair label, kind badge (`[ADD]`, `[DEL]`, `[MOD]`), center `(x, y)`, and changed area (`mm²` or `mil²`).
  - Clicking a row (or pressing `N` / `P`) jumps and zooms the camera to `region.bbox` (with comfortable padding), ensures that layer pair is visible, and draws a crisp dashed highlight rectangle around `region.bbox` on the canvas.

### 7.5 Keyboard Shortcuts (Diff Mode)
- `N` / `P`: Jump to next / previous `DiffRegion`.
- `Space`: In `DiffBlink` mode, toggles Rev A ↔ Rev B (pausing auto-blink); in `DiffOverlay` mode, press-and-hold peeks Rev A cleanly (or toggles blink).
- `1` / `2` / `3`: Toggle `Added` / `Removed` / `Unchanged` channels.
- `Esc`: Cancels 2-Point Snap Alignment if active.

---

## 8. Verification & Acceptance Criteria

1. **Unit Tests (`crates/pcb-diff`)**:
   - **Export-Churn Invariance**: Diff two Gerbers representing identical physical geometry with renumbered apertures (`D10` → `D42`), reversed draw order, and a split `G36/G37` pour vs. single pour → assert `LayerDiffStatus::Identical` (`0` regions).
   - **Exact Geometry Detection**: Add a trace, remove a pad, move a via by `0.25 mm`, and shift a clear-polarity thermal relief → assert exact `Added`, `Removed`, and `Modified` `DiffRegion` counts, kinds, and bboxes.
   - **Polarity & Negative Planes**: Diff two `FilePolarity::Negative` copper layers (with `BoardProfile`) where an anti-pad is added → assert copper is reported as `Removed` (not `Added`).
   - **Sliver Suppression**: Diff a `10 mm` circular flash against a 64-segment polygonal approximation within `0.5 µm` → assert `0` false-positive regions.
   - **Alignment Round-Trip**: Shift all Rev B coordinates by `(+12.345 mm, -6.789 mm)` → verify `auto_align_profile` recovers `(-12_345_000, +6_789_000)` and subsequent XOR reports `LayerDiffStatus::Identical`.
   - **Drill Diff**: Verify detection of added, removed, resized (`0.30 mm → 0.25 mm`), and `PTH → NPTH` holes and slots.
   - **Cancellation**: Verify triggering `AtomicBool` aborts a multi-layer diff cleanly.
2. **GPU & Golden Render Tests (`crates/pcb-render`)**:
   - `diff_pipelines_compile_on_all_available_gpu_backends`: Verify `DiffOverlay` and `DiffBlink` pipelines compile on every non-CPU `wgpu` adapter (Intel Vulkan/DX12 + discrete GPU).
   - Headless golden pixel test: Render two synthetic boards with known added/removed/unchanged rectangles in `DiffOverlay` and verify exact RGB pixel classifications (green in added-only, red in removed-only, muted slate in overlap, background elsewhere) for both `ClassicRedGreen` and `ColorblindBlueOrange`.
   - Verify `DiffBlink` toggles cleanly between Rev A and Rev B pixel outputs without geometry re-upload.
3. **Reference Suite Regression (skips gracefully if `reference/` is absent)**:
   - Self-diff Ucamco `Example_1`, `Example_2`, and Allegro production packages (`board_a == board_b`) → assert **0** `DiffRegion`s and **0** `DrillDiffItem`s across all layers.
   - Self-diff with synthetic `(dx, dy)` shift + `auto_align_profile` → assert **0** `DiffRegion`s.
