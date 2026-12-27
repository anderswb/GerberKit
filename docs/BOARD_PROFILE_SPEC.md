# Board Profile Detection, Interactive Override & DRC Scoping Specification

**Status:** Implemented  
**Parent Document:** [SPEC.md](./SPEC.md)  
**Related Specs:** [DRC_SPEC.md](./DRC_SPEC.md), [PREFLIGHT_SPEC.md](./PREFLIGHT_SPEC.md), [PARITY_AND_UX_SPEC.md](./PARITY_AND_UX_SPEC.md)

---

## 1. Objective & Scope

Many real-world manufacturing packages—especially vendor evaluation kits—do not ship a clean, standalone Gerber outline layer:
- **Noisy outline layers** (e.g. `TI_ALTIUM_GERBER_NCDRILL_TIDA-010216_TIDCGB3`): the mechanical/outline file contains the board outline *plus* an outer drawing border, title block, dimension lines touching board corners (T-junctions), or legend boxes.
- **No dedicated outline layer** (e.g. `ADI_ALLEGRO_GERBER_NCDRILL_ev-adf4371sd2z_gerbers`): the board outline is drawn inside a fabrication drawing (`fab1.art`), silkscreen, or copper layer alongside fab notes and drill tables.

Because `BoardProfile` drives geometric DRC (`pcb-drc`), Realistic 2D substrate clipping and inverted-layer stenciling (`pcb-render`), PNG/SVG export bounds, and board W×H / lower-left origin datum (`pcb-ui`), an incorrect or missing outline degrades the entire toolchain.

**In Scope:**
1. **Smarter automatic `BoardProfile` detection** (`pcb-geom` + `pcb-import`): junction-aware closed-loop extraction, copper/drill overlap scoring (replacing naive "largest area wins"), and cross-layer fallback guessing when no dedicated outline layer yields a valid profile.
2. **Always-visible Board Profile overlay** (`pcb-ui`): shown by default in the viewport, clearly distinguishing outer edge, internal cutouts, and provenance (`Auto` / `Guessed` / `Custom` / `Missing`).
3. **Interactive Board Outline tool** (`pcb-ui`): three workflows supporting both **outer outline** and **internal cutouts**—(a) click-to-pick closed loop on any visible layer, (b) build outline/cutout from selected existing lines/arcs, and (c) simple 2-click hand-drawn rectangle fallback—plus Reset to Auto and Clear.
4. **DRC scoped to inside `BoardProfile` by default** (`pcb-drc`, `pcb-ui`, `pcb-cli`): exclude exterior fab notes, legends, and title-block graphics by default when a closed `BoardProfile` exists, with an explicit override (`check_outside_profile` / `--include-outside-profile`).
5. **Persistence & CLI parity** (`pcb-ui` `.gkproj`, `pcb-cli`): lossless persistence of user-defined profiles in `.gkproj` and full CLI benefit from both smarter auto-detection and saved `.gkproj` overrides.

**Out of Scope:**
- Arbitrary freehand polygon/arc CAD drafting (the hand-draw fallback is intentionally a fast 2-click axis-aligned rectangle).
- Editing or exporting modified Gerber outline files back to disk.

---

## 2. Data Model (`pcb-ir`)

Extend [`BoardProfile`](file:///c:/Projects/gerber-toolkit/crates/pcb-ir/src/board.rs#L51-L57) with format-agnostic provenance metadata:

```rust
/// How the active [`BoardProfile`] was obtained.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ProfileSource {
    /// Reconstructed automatically from a dedicated `LayerRole::Outline` layer.
    #[default]
    Auto {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        layer_name: Option<String>,
    },
    /// Heuristically inferred from a non-outline layer (e.g. Fab/Drawing/Silkscreen)
    /// because no dedicated outline layer produced a valid closed loop.
    Guessed {
        layer_name: String,
    },
    /// User picked a closed loop from an existing layer.
    UserPicked {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        layer_name: Option<String>,
    },
    /// User built the profile from manually selected strokes/arcs.
    UserSelected,
    /// User hand-drew a fallback rectangle.
    UserDrawn,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardProfile {
    pub outer: Contour,
    pub cutouts: Vec<Contour>,
    pub is_closed: bool,
    #[serde(default)]
    pub source: ProfileSource,
}
```

**Invariants:**
- `#[serde(default)]` on `source` keeps existing serialized data backward-compatible.
- `BoardProfile::source` is purely semantic/provenance metadata; all downstream geometry consumers (`pcb-geom`, `pcb-render`, `pcb-drc`) continue operating on `outer` and `cutouts`.
- Helper methods on `BoardProfile`: `is_guessed() -> bool`, `is_user_override() -> bool`, `source_label() -> String`.

---

## 3. Loop Extraction & Smarter Auto-Detection (`pcb-geom` + `pcb-import`)

### 3.1 Shared Junction-Aware Loop Extractor (`pcb-geom` or `pcb-import::profile`)

Move/expose a pure, reusable loop-extraction module so **auto-detection** and the **UI Pick Loop / Build From Selection** tools share identical geometry logic:

1. **Collect stroke/region geometry** from a `&Layer` (or a slice of `(LayerId, prim_idx)`):
   - `Region` contours and `full_circle` arcs are already closed loops.
   - `TraceSegment` and non-full `TraceArc` primitives become undirected graph edges `(start, end)`.
2. **Vertex snapping & junction-aware graph construction**:
   - Cluster endpoints within `snap_tol_nm` (primary `5 µm`, fallback `50 µm`; user-selectable up to `500 µm` in "From Selection" mode) using a spatial grid/R-tree.
   - Split segments at T-junctions where another segment's endpoint lies within `snap_tol_nm` of an edge interior (handles dimension witness lines and fab-note arrows touching the middle of a board edge).
   - Iteratively prune degree-1 dangling spurs (open dimension ticks, text strokes, leader lines) before cycle extraction—this immediately eliminates open annotations without disturbing closed loops.
3. **Closed cycle extraction**:
   - Extract simple closed cycles from the pruned planar graph using half-edge / minimal-turn-angle face walking (preserving exact `ContourSegment::Line` and `ContourSegment::Arc` geometry).
   - Discard degenerate loops with enclosed area `< MIN_OUTER_AREA2_NM2` (`1 mm²`).
   - Return `ExtractedLoops { closed: Vec<Contour>, open_chains: usize, first_open_endpoint: Option<PointNm> }`.

### 3.2 Copper & Drill Overlap Scoring (Replacing "Largest Area Wins")

Given candidate closed loops `L_1 .. L_k` and a reference set of **board content geometry** (copper layer bboxes/sample points + drill hit centers, collected across all `LayerRole::Copper` and `LayerRole::Drill` layers):

For each candidate loop `L` with area `A(L)`:
- Compute `covered_ratio(L)` = fraction of board content sample points (drill centers + copper primitive/bbox centers) lying inside `L` (`point_in_ring`).
- Compute `fill_tightness(L)` = `area(content_bbox_inside_L) / A(L)` (clamped to `[0.0, 1.0]`).
- **Filtering & ranking**:
  1. If board content exists, reject loops with `covered_ratio(L) < 0.50` (eliminates exterior legend boxes, title-block tables, and fab-note frames that contain zero or negligible copper/drills).
  2. Among loops covering the board content (`covered_ratio >= 0.85`, or highest coverage bucket), prefer the **tightest enclosing loop** (highest `fill_tightness`, equivalently smallest area that still encloses the board's copper + drills). This guarantees that when a drawing border *surrounds* the PCB (larger area, low `fill_tightness`), the actual PCB outline (high `fill_tightness`) wins over the title-block border.
  3. If a board has **no** copper or drill layers at all (e.g. single-file outline inspection), fall back to largest enclosed area.
- **Cutout classification**:
  - Any other candidate loop `C != outer` that lies strictly inside `outer` (`point_in_ring`) and does **not** enclose the bulk of board copper/drills (and has area `>= 0.25 mm²`) is kept as an internal cutout—merged with any closed loops from dedicated `LayerRole::Cutout` layers.
  - Loops *outside* `outer` (title blocks, vector text letters, legends) are discarded.

### 3.3 Cross-Layer Fallback Guessing

When `reconstruct_board_profile_with_cutouts` finds no `LayerRole::Outline` layer—or the outline layer produces no valid closed loop:
1. Only run fallback guessing if the board has at least one `Copper` or `Drill` layer (do not guess on a single standalone silk/drawing file).
2. Scan candidate non-outline layers in priority order:
   - `LayerRole::Drawing` / `LayerRole::Mechanical` / `LayerRole::Fab` (e.g. Allegro `fab1.art`, Altium `.GM2`..`.GM32`)
   - `LayerRole::Silkscreen`
   - `LayerRole::SolderMask` / `LayerRole::Copper` (only for explicit stroked/outline loops, never solid copper pour regions)
3. Extract closed loops and score with §3.2. Accept the best candidate only if it meets strict confidence thresholds:
   - `covered_ratio >= 0.90` (encloses at least 90% of copper/drill content)
   - `fill_tightness >= 0.35` (rules out huge drawing sheets)
   - `outer_bbox` is within `1.5×` of the copper+drill bbox span in both X and Y.
4. Emit `BoardProfile { outer, cutouts, is_closed: true, source: ProfileSource::Guessed { layer_name } }`, plus an `Info`/`Warning` diagnostic in `Board::warnings` and `ImportPlan::advisor_notes` explaining which layer was guessed.

### 3.4 Pre-Flight Audit Integration (`pcb-drc::preflight`)

- **`PF001` (Missing Board Outline)**: Keep existing error/warning when `board.profile.is_none()`, and wire its UI quick action to open **Define Board Outline…**.
- **Guessed Profile Notice**: When `board.profile` has `ProfileSource::Guessed { layer_name }`, emit a Pre-Flight finding (`Info` or `Warning`, e.g. `PF021` or an advisory variant under `PF001`) stating: *"Board outline was guessed from `<layer_name>` — verify or override before fabrication"*, with quick actions:
  - **Edit Outline…** (opens Define Board Outline tool)
  - **Confirm Outline** (promotes `Guessed` → `UserPicked` so the warning clears and persists in `.gkproj`).

---

## 4. DRC Scoping: Inside Board Profile by Default (`pcb-drc`)

### 4.1 Rule Deck Option & Wire Schema

Add `check_outside_profile: bool` to `DrcRunOptions` ([`crates/pcb-drc/src/rules.rs`](file:///c:/Projects/gerber-toolkit/crates/pcb-drc/src/rules.rs#L414)) and `WireRunOptions`:

```rust
pub struct DrcRunOptions {
    pub same_net_filtering: bool,
    pub via_max_drill_nm: i64,
    pub max_violations_per_rule: usize,
    pub arc_tolerance_nm: i64,
    /// When `false` (default) and a closed `BoardProfile` is present, features
    /// completely outside `BoardProfile::outer` (e.g. fab notes, title blocks,
    /// layer legends) are excluded from DRC checks.
    pub check_outside_profile: bool,
}
```
- `Default::default()` sets `check_outside_profile: false`.
- `WireRunOptions` uses `#[serde(default)]` so all existing custom preset TOMLs deserialize cleanly as `false`.

### 4.2 Exact Geometric Filtering Semantics

When `board.profile` has a valid `outer_profile` ring **and** `!deck.options.check_outside_profile`:

Define a shared helper on `DrcContext` (backed by `pcb_geom`):
- `is_bbox_and_poly_outside_outer(bbox: BBoxNm, poly: &PolygonNm) -> bool`
- `is_point_or_disk_outside_outer(center: PointNm, radius_nm: i64) -> bool`

**Rule: exclude ONLY features completely outside `outer_profile`:**
- **Completely outside** means: `bbox` does not intersect `outer_bbox`, OR (none of the feature's vertices/sample points lie inside/on `outer_profile` AND none of its boundary edges intersect `outer_profile` AND `outer_profile` is not inside the feature).
- **Straddling / touching the board edge**: **RETAINED** (not excluded) so edge-clearance and overhang violations (e.g. copper or silkscreen crossing the board edge, drill clipping the edge) are still caught!
- **Inside an internal cutout**: **RETAINED** (filtering tests `outer_profile` only; features inside a cutout are real cutout-clearance violations).
- **No `BoardProfile` (`None`)**: Filtering is inactive; all features are checked as before.

### 4.3 Subsystem Coverage in `pcb-drc`

Apply the `DrcContext` filter consistently across every DRC category:
1. **Copper (`prep.rs`, `copper.rs`, `morpho/copper_width.rs`, `morpho/acid_trap.rs`)**: Filter `PreparedCopperLayer::polys` during `DrcContext::build` when `!deck.options.check_outside_profile && outer_profile.is_some()`. Because `copper.rs`, `drills/`, `mask/`, and `morpho/` all consume `ctx.copper_layers`, filtering in `prep.rs` handles copper clearance, copper-to-edge, copper-to-cutout, copper-to-keepout, min trace width, copper slivers, and acid traps in one place.
2. **Drills (`drills/mod.rs`, `drills/annular.rs`, `drills/aspect.rs`, `drills/clearances.rs`)**: Skip drill hits/slots whose circular/capsule footprint lies completely outside `outer_profile` (retaining drills near/straddling the edge or inside cutouts).
3. **Solder Mask (`mask/mod.rs`, `mask/checks.rs`, `morpho/mask_silk.rs`)**: Filter flattened mask openings completely outside `outer_profile`.
4. **Silkscreen (`silk.rs`, `morpho/mask_silk.rs`)**: Filter silkscreen primitives/flattened shapes completely outside `outer_profile` (eliminates `"GTO"` / `"GBO"` layer-name text and title-block silkscreen noise).

**Reporting & UI:**
- Record `excluded_outside_profile: bool` (and optionally count of skipped exterior features) in `DrcReport` metadata so the DRC drawer and CLI summary can show a subtle note: *"Filtered to inside board outline"* (or *"Including exterior features"* when overridden).
- Add a checkbox in **DRC Rules Dialog** (`Options` section): **"Check features outside board outline"** (default unchecked).

---

## 5. Always-Visible Board Profile Overlay (`pcb-ui`)

### 5.1 Visibility & Controls

- **Default ON**: `show_board_profile: bool` defaults to `true` (stored in `UserConfig` / `.gkproj`).
- **Layers Panel** (*Overlays & Companions* section, alongside Nets / Components):
  - Add a **Board Profile** row with visibility eye toggle, provenance badge (`Auto`, `Guessed` in WCAG-AA amber, `Custom`, or `Missing` in amber), and a compact **Edit** button that launches the Board Outline tool.
- **Menu & Shortcuts**:
  - `View → Show Board Profile` toggle.
  - `Tools → Define Board Outline…` (also in Command Palette).

### 5.2 Viewport Rendering (`viewport/overlays/`)

Render `BoardProfile` cleanly in world space over the GPU canvas whenever `show_board_profile` is enabled (and always while the Outline tool is active):
- **Outer profile**:
  - `Auto` / `UserPicked` / `UserSelected` / `UserDrawn`: crisp theme-aware accent hairline (e.g. cyan `#22D3EE` on dark canvas / `#0284C7` on light canvas, `1.5 px` screen width, subtle dashed or solid stroke with faint outer halo for contrast over bright copper).
  - `Guessed`: WCAG-AA amber dashed stroke (`#F59E0B` dark / `#B45309` light) so the user immediately notices it is a heuristic guess.
- **Internal cutouts**:
  - Secondary accent dashed stroke (e.g. magenta/violet `#E879F9` dark / `#A21CAF` light) with subtle interior diagonal hatch or corner ticks while in Edit mode, clearly distinguishing cutouts from the outer boundary.
- **Edit-mode exterior dimming**:
  - While the **Define Board Outline** tool is active and an outer profile exists, optionally tint the region outside `outer` (or draw a bold highlight around `outer`) so inside vs. outside is unmistakable.

---

## 6. Interactive Board Outline Tool (`pcb-ui`)

Entering **Define Board Outline** switches the canvas into a dedicated, non-blocking tool mode (`InputMode::DefineOutline`) with a compact floating toolbar anchored at the top-center of the viewport. Normal pan (middle/right drag), zoom (scroll), and Layers panel visibility toggles remain fully usable so the user can turn on `fab1.art`, `GM1`, or silkscreen layers while working.

### 6.1 Toolbar Structure

```text
[ Target: (Outer) | (Cutout) ]   [ Mode: (Pick Loop) | (From Lines) | (Draw Rect) ]   [ Reset Auto ] [ Clear ] [ Done ]
```

### 6.2 Mode 1: Pick Loop *(Default — fastest for `TIDA-010216` and `ev-adf4371sd2z`)*
- Lazily caches `extract_closed_loops` per visible layer (invalidated on layer transform/reload).
- **Hover**: Hit-tests reconstructed closed loops on all currently visible layers (prioritizing the active layer if overlapping) and highlights the hovered loop with a bright preview stroke + tooltip (`Layer name · W × H · N segments`).
- **Left-click**:
  - When `Target == Outer`: sets the clicked loop as `BoardProfile::outer`, sets `source = ProfileSource::UserPicked { layer_name }`, and re-filters any existing cutouts to keep only those strictly inside the new `outer`.
  - When `Target == Cutout` (or `Shift+Click`): if clicking an existing cutout, removes it; otherwise, if the clicked loop lies strictly inside `outer`, adds it to `BoardProfile::cutouts`. (If `outer` is not yet defined, shows a brief inline hint: *"Set outer outline first"*.)

### 6.3 Mode 2: From Lines *(For broken, gapped, or multi-layer outlines)*
- User selects existing `TraceSegment` / `TraceArc` / `Region` primitives across any visible layer(s) using click, `Ctrl+Click` (toggle), or marquee box drag.
- Includes a **"Chain Connected"** toggle/button and a **Snap Tolerance** selector (`0.05 mm` | `0.20 mm` | `0.50 mm`): clicking one stroke with Chain Connected enabled automatically selects all transitively connected strokes on that layer within tolerance.
- **Live preview**: runs the loop chainer on the selected primitives in real time:
  - If a valid closed loop forms: previews it in green and enables **"Apply as Outer"** / **"Add as Cutout"**.
  - If open gaps remain: highlights the open endpoint(s) with amber markers and enables a **"Close Gap"** option (connects the two open endpoints with a straight segment when exactly one open chain exists) or prompts the user to select missing segments / increase tolerance.
- On apply: sets `source = ProfileSource::UserSelected` and clears the temporary line selection.

### 6.4 Mode 3: Draw Rectangle *(Fallback — 2-click simplicity)*
- **Interaction**:
  1. **Click 1**: sets corner 1 (reuses existing magnetic snap `find_nearest_snap_indexed` when snap is enabled, so the user can snap to fiducials, drill centers, or copper/silk corners).
  2. **Move cursor**: shows live dashed rectangle preview with W×H readout in the active display unit (`mm` / `mil` / `in`).
  3. **Click 2**: commits the axis-aligned rectangle immediately (4 `ContourSegment::Line` segments in `i64` nm) and exits the drag—Done!
  - `Esc` during drag cancels the current rectangle; `Esc` when idle exits Outline mode.
- When `Target == Outer`: sets `BoardProfile::outer` with `source = ProfileSource::UserDrawn` and re-filters cutouts.
- When `Target == Cutout`: adds the drawn rectangle to `BoardProfile::cutouts` (validated inside `outer`).

### 6.5 Downstream Refresh on Any Profile Change

Whenever `BoardProfile` is modified, reset, or cleared:
1. Sync `BoardRenderer` (rebuilds GPU `Stencil8` bit-7 substrate mask for Realistic 2D & inverted-layer clipping).
2. Recompute board W×H display and `BoardLowerLeft` origin datum (`board_ops.rs`).
3. Re-run Pre-Flight Audit (`run_preflight`).
4. Mark existing geometric DRC report as stale (showing a subtle *"Outline changed — Re-run DRC"* prompt in the DRC drawer/pill).
5. Mark the active project dirty (`.gkproj` autosave / unsaved indicator).

---

## 7. Persistence (`.gkproj`) & CLI (`pcb-cli`)

### 7.1 `.gkproj` Schema (`crates/pcb-ui/src/project.rs`)

Add an optional `[board_profile]` table to `ProjectFile` (backward-compatible `#[serde(default, skip_serializing_if = "Option::is_none")]`):

```toml
[board_profile]
source = { kind = "user_drawn" } # or user_picked / user_selected
outer = [
  { kind = "line", start = [0, 0], end = [50000000, 0] },
  # ... exact i64 nm Line / Arc segments
]
cutouts = [
  [
    { kind = "line", start = [10000000, 10000000], end = [20000000, 10000000] },
    # ...
  ]
]
```

- **When written**: Always written when `board.profile` is a user override (`UserPicked`, `UserSelected`, `UserDrawn`) or an explicit `Cleared` state (`override_none = true`). When `Auto` or `Guessed` (unmodified), omit `[board_profile]` so reopening re-runs auto-detection cleanly.
- **When loaded**: Applied after importing layers (and after baking any saved `LayerTransform`s), overriding auto-detection before Pre-Flight and GPU sync.
- Also persist `show_board_profile: bool` in view settings.

### 7.2 `pcb-cli` Integration (`crates/pcb-cli`)

1. **Smarter auto-detection**: `pcb-cli check`, `diff`, and `export` automatically use the improved `pcb-import::profile` engine (copper/drill overlap scoring, junction-aware chaining, cross-layer fallback).
2. **DRC outside-profile flag**: `pcb-cli check` defaults to `check_outside_profile = false` (inside profile only) and exposes `--include-outside-profile` to override it.
3. **`.gkproj` profile reuse**: Support passing a `.gkproj` file (or `--profile-from <path.gkproj>`) to `pcb-cli check` / `export` / `diff` so CI/CD pipelines can reuse a saved manual outline override from the desktop app without needing to touch vendor Gerbers.
   *(If `pcb-ir` or a shared small helper holds the profile TOML struct, `pcb-cli` can read `[board_profile]` from `.gkproj` without depending on `pcb-ui`!)*
4. **Report visibility**: Add `profile_source: Option<String>` and `drc_filtered_to_profile: bool` to `CheckSummaryReport` (JSON / Markdown / SARIF summary).

---

## 8. Implementation Phases & Verification Plan

### Suggested Delivery Phases
1. **Phase 1 — IR + Loop Extraction + Smarter Auto-Detection (`pcb-ir`, `pcb-geom`, `pcb-import`)**:
   - `ProfileSource` on `BoardProfile`.
   - Junction-aware loop extractor (`extract_closed_loops`, `chain_selected_segments`).
   - Copper/drill overlap scoring + cross-layer fallback guessing.
   - Unit tests + reference regression tests (skipped when `reference/` absent) for `TI_ALTIUM_GERBER_NCDRILL_TIDA-010216_TIDCGB3.zip` and `ADI_ALLEGRO_GERBER_NCDRILL_ev-adf4371sd2z_gerbers.zip`.
2. **Phase 2 — DRC Inside-Profile Scoping + Pre-Flight (`pcb-drc`)**:
   - `DrcRunOptions::check_outside_profile` (default `false`) + wire/preset schema.
   - `DrcContext` exterior-feature filtering across copper, drills, mask, silkscreen, and morphological checks (retaining edge-straddling and cutout-interior features).
   - Pre-Flight notice + quick actions for `Guessed` / `Missing` profiles.
   - Unit tests covering exterior legends, straddling traces/drills, cutout violations, and `check_outside_profile = true`.
3. **Phase 3 — UI Overlay, Interactive Outline Tool & `.gkproj` (`pcb-ui`)**:
   - Default-ON Board Profile overlay + Layers panel row + View/Tools menu entries.
   - `DefineOutline` mode: Pick Loop (outer + cutout), From Lines (with Chain Connected + snap tolerance + gap preview), 2-Click Draw Rectangle (with magnetic snap), Reset Auto, Clear.
   - DRC Rules dialog checkbox ("Check features outside board outline").
   - `.gkproj` persistence + downstream refresh (GPU stencil, W×H, Pre-Flight, DRC stale flag).
4. **Phase 4 — CLI Parity (`pcb-cli`)**:
   - `--include-outside-profile` flag on `pcb-cli check`.
   - `--profile-from <file.gkproj>` (or direct `.gkproj` profile extraction without depending on `pcb-ui`).
   - JSON/Markdown summary fields + e2e CLI tests.
