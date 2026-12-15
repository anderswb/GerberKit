# GerberKit — Physical Netlist Extraction, Highlighting & Verification Specification (Milestone 2)

**Status:** Implemented  
**Parent Document:** [SPEC.md](./SPEC.md)  
**Related:** [IPC356_SPEC.md](./IPC356_SPEC.md), [PREFLIGHT_SPEC.md](./PREFLIGHT_SPEC.md), [SETTINGS_SPEC.md](./SETTINGS_SPEC.md)

---

## 1. Objective & Scope

This specification defines **Milestone 2: Physical Netlist Extraction, Interactive Net Highlighting, and Physical-vs-Logical Netlist Verification** across `pcb-ir`, `pcb-geom`, `pcb-drc`, `pcb-render`, and `pcb-ui`.

### 1.1 In Scope
1. **Shared Vector Flattening (`pcb-geom`):** Move painter's-order `i_overlay` layer flattening (`flatten_layer` + primitive-to-polygon helpers) from `pcb-diff` into `pcb-geom` so `pcb-diff` and `pcb-drc` share a single source of truth.
2. **Physical Netlist IR (`pcb-ir`):** Format-agnostic `PhysicalNetlist`, `PhysicalNet`, `CopperIsland`, `ViaBridge`, and `PhysicalNetId` types.
3. **Physical Net Extraction Engine (`pcb-drc::netlist`):**
   - Parallel (`rayon`) per-layer copper flattening via `i_overlay` (resolving dark/clear polarity, `%SR%`/`%AB%` blocks, and negative planes).
   - **NPTH copper cutting:** Non-plated through holes and routed slots subtract from copper islands on the layers they traverse (splitting traces/pours physically, never bridging layers).
   - **Configurable touching tolerance:** Default `1 µm` (`1_000 nm`), adjustable in `Settings → Netlist`, so nearly-touching legacy geometry connects within tolerance.
   - **Multi-layer Union-Find stitching:** `rstar` R-tree broad-phase + exact polygon intersection across copper layers via plated `DrillHit` / `DrillSlot` spans (`ThroughHole`, `Blind`, `Buried`, and **backdrill-trimmed** spans).
   - **Progress & cancellation:** Atomic `cancel: &AtomicBool` and progress callback (`completed_stages / total_stages`, stage label) for non-blocking background execution.
4. **Physical-vs-Logical Verification (`pcb-drc::netlist::verify` & `pcb-drc::preflight`):**
   - Verify extracted physical connectivity against **IPC-D-356 (`Board::netlist`)** and/or **Gerber X2 (`%TO.N` / `%TO.P`)**.
   - Detect **Opens** (`PF021`), **Shorts** (`PF022`, including shorted `N/C` / `Unconnected` pads), and **Unmatched Netlist Pads** (`PF023`).
   - Support selecting a single logical source or verifying **all** available logical sources when multiple are present.
5. **GPU X-Ray Net Highlighting (`pcb-render`):**
   - CAM X-Ray mode dims non-highlighted board layers via GPU uniform and renders the highlighted `PhysicalNet`'s exact resolved copper islands + plated drills/vias in crisp 100% per-layer color. (Applies to **CAM X-Ray mode only**, not Realistic 2D.)
6. **Desktop UI Integration (`pcb-ui`):**
   - Non-blocking background extraction after board load with status-bar / Pre-Flight progress indicator.
   - New **Settings → Netlist** category (`[netlist]` in `config.toml`): auto-extract toggle, touching tolerance (`µm`), and multi-netlist verification preference.
   - Canvas **`Ctrl + Left-Click`** to highlight the physical net under the cursor, plus a **short Right-Click context menu** with **`Highlight Net`** / **`Clear Net Highlight`**.
   - Unified **Nets panel** showing extracted physical nets on Gerber-only boards as well as logical/named nets.
   - **Inspector Net Stackup / Layer Span** cross-sectional diagram when a physical net is selected.
   - **Modal choice dialog** when multiple logical netlists (e.g., IPC-D-356 + Gerber X2) are detected, asking the user which one to verify (or All), plus asynchronous `PF021`–`PF023` Pre-Flight findings with canvas markers and jump-to-location.

### 1.2 Architectural Invariants
- **Strict Layering:** `pcb-geom` and `pcb-drc` MUST NOT depend on `wgpu` or `egui`.
- **Integer Nanometer Precision:** All copper islands, drill polygons, tolerances, and bounding boxes remain exact `i64` nanometers (`PointNm`, `BBoxNm`, `PolygonNm`).
- **Non-Blocking UI:** Extraction and verification always run on background threads (`rayon`), never blocking `eframe::App::update`.
- **Clean-Room Tests:** All unit and integration tests use minimal synthetic boards constructed in Rust; never copy third-party CAM fixtures.

---

## 2. Shared Geometry Flattening (`pcb-geom`)

Move `crates/pcb-diff/src/flatten.rs` into `crates/pcb-geom/src/flatten.rs` and re-export from `pcb-geom/src/lib.rs` (and re-export in `pcb-diff/src/flatten.rs` so `pcb-diff` public/internal APIs remain unchanged).

Required public entry points in `pcb-geom::flatten`:
- `flatten_layer(layer, profile, fallback_bbox, arc_tol_nm, cancel) -> Result<Vec<PolygonNm>, FlattenError>`
- `flatten_drill_primitive(prim, arc_tol_nm) -> Vec<PolygonNm>`: converts a single `PrimitiveKind::DrillHit` (circle) or `PrimitiveKind::DrillSlot` (stroked capsule/arc path) into canonical `PolygonNm` (used for both NPTH subtraction and PTH intersection).
- `inflate_polygons(polys: &[PolygonNm], delta_nm: i64) -> Vec<PolygonNm>` (or `rstar` AABB expansion + `pcb_geom::distance` / `i_overlay` offset): used when `touch_tolerance_nm > 0` to bridge sub-micron gaps safely.

---

## 3. Physical Netlist Data Model (`pcb-ir`)

Create `crates/pcb-ir/src/physical_netlist.rs` and re-export from `crates/pcb-ir/src/lib.rs`:

```rust
/// Stable 0-based index into [`PhysicalNetlist::nets`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct PhysicalNetId(pub u32);

/// One connected copper polygon island on a single copper layer after polarity
/// resolution and NPTH subtraction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CopperIsland {
    pub layer_idx: usize,
    /// 1-based copper layer index (`LayerRole::Copper { index, .. }`).
    pub copper_layer_index: u16,
    pub polygon: PolygonNm,
    pub bbox: BBoxNm,
    /// Source `(layer_idx, prim_idx)` dark copper primitives contributing to this island.
    pub source_primitives: Vec<u32>,
}

/// Plated drill hit or slot that bridges copper layers across its effective span.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViaBridge {
    pub layer_idx: usize,
    pub prim_idx: u32,
    pub center_nm: PointNm,
    pub diameter_nm: i64,
    pub is_slot: bool,
    /// Effective 1-based `(from_copper, to_copper)` plated span after backdrill trimming.
    pub effective_span: (u16, u16),
    /// Exact flattened geometry (circle or slot) for GPU highlight rendering.
    pub polygon: PolygonNm,
}

/// One electrically connected physical net across copper layers and plated drills.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhysicalNet {
    pub id: PhysicalNetId,
    /// Display name resolved from IPC-D-356 or Gerber X2 (`%TO.N`), or `None` (`"Net #N"`).
    pub resolved_name: Option<String>,
    /// Indices into [`PhysicalNetlist::islands`].
    pub island_indices: Vec<u32>,
    /// Indices into [`PhysicalNetlist::bridges`].
    pub bridge_indices: Vec<u32>,
    /// Sorted, deduplicated 1-based copper layer indices touched by this net.
    pub copper_layers: Vec<u16>,
    pub bbox: Option<BBoxNm>,
}

/// Complete extracted physical connectivity graph for a [`Board`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhysicalNetlist {
    pub nets: Vec<PhysicalNet>,
    pub islands: Vec<CopperIsland>,
    pub bridges: Vec<ViaBridge>,
    /// Parallel to `islands`: maps `island_idx -> PhysicalNetId`.
    pub island_to_net: Vec<PhysicalNetId>,
    /// Parallel to `bridges`: maps `bridge_idx -> Option<PhysicalNetId>`.
    pub bridge_to_net: Vec<Option<PhysicalNetId>>,
    /// Extraction tolerance used (in nanometers).
    pub touch_tolerance_nm: i64,
}
```

- Keep `PhysicalNetlist` separate from `Board` (or as a `#[serde(skip)]` / runtime artifact managed by `pcb-drc` and `pcb-ui`) so `.gkproj` and `Board` serialization stay lean and unchanged.

---

## 4. Physical Net Extraction Algorithm (`pcb-drc::netlist`)

Create `crates/pcb-drc/src/netlist/` (`mod.rs`, `extract.rs`, `verify.rs`, `tests.rs`).

### 4.1 Extraction Options & Progress
```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExtractionConfig {
    /// Arc linearization tolerance in nm (default: `1_000` nm = 1 µm).
    pub arc_tol_nm: i64,
    /// Copper-to-copper / copper-to-drill touching tolerance in nm (default: `1_000` nm = 1 µm).
    pub touch_tolerance_nm: i64,
}

#[derive(Debug, Clone)]
pub struct ExtractionProgress {
    pub completed: usize,
    pub total: usize,
    pub stage: &'static str,
}
```

### 4.2 Extraction Pipeline
1. **Collect Stackup & Drills:**
   - Identify all `LayerRole::Copper { index, .. }` layers sorted by `index` (1..=N). Let `max_copper = N`.
   - Partition drill primitives (`DrillHit`, `DrillSlot`) across all `LayerRole::Drill` layers into:
     - **NPTH cutouts** (`!plated`, or `LayerRole::Cutout` if routed): collect flattened polygons + their `(from, to)` copper layer span (`ThroughHole` → `1..=N`, `Blind`/`Buried` → `from..=to`).
     - **Backdrills** (`is_backdrill == true` or `LayerSpan::Backdrill { from, to }`): collect `(center_nm, diameter_nm, from, to)` so any co-located PTH drill has its effective plated span trimmed to exclude the backdrilled layers.
     - **Plated bridges** (`plated && !is_backdrill`): compute `effective_span: (u16, u16)` after subtracting any overlapping backdrill at the same center (within `max(r_pth, r_bd)`). If a backdrill removes the entire span (≤ 0 remaining layers), skip bridging.
2. **Parallel Per-Layer Flattening & NPTH Subtraction (`rayon`):**
   - For each copper layer:
     - Call `pcb_geom::flatten::flatten_layer` to resolve dark/clear polarity, blocks, and negative planes into canonical `Vec<PolygonNm>`.
     - Subtract all NPTH polygons whose span includes this copper layer via `pcb_geom::boolean_diff_polygons`. This physically splits any trace or pour severed by an NPTH hole/slot.
     - Each resulting `PolygonNm` (outer contour + its holes) becomes a `CopperIsland`.
     - Map each dark copper primitive (via its bbox / centroid in an `rstar` R-tree over the layer's islands) into `island.source_primitives` so single-primitive clicks resolve directly to a `PhysicalNetId`.
3. **Intra-Layer Tolerance Merging (when `touch_tolerance_nm > 0`):**
   - Build a per-layer `rstar` R-tree over island AABBs expanded by `touch_tolerance_nm`.
   - For candidate pairs `(i, j)` whose expanded AABBs overlap, test minimum boundary distance between `islands[i].polygon` and `islands[j].polygon` (using `pcb_geom` edge/segment distance or point-in-polygon); if `distance <= touch_tolerance_nm`, union `i` and `j` in Union-Find.
4. **Inter-Layer Plated Drill Stitching:**
   - For each `ViaBridge` with `effective_span = (from, to)`:
     - Query the `rstar` R-tree on every copper layer `k` in `from..=to` using the bridge polygon's AABB expanded by `touch_tolerance_nm`.
     - If the bridge intersects (or is within `touch_tolerance_nm` of) a `CopperIsland`, union all islands touched by this bridge together and record the bridge on that net.
5. **Finalize `PhysicalNetlist`:**
   - Group islands and bridges by Union-Find root into deterministic `PhysicalNet` entries (sorted by descending island+bridge count, then bbox min `(x, y)` for deterministic numbering).
   - Resolve `PhysicalNet::resolved_name` if a unique Gerber X2 `%TO.N` or IPC-D-356 net maps cleanly to it (otherwise `None`).
   - Provide fast lookup helpers:
     - `net_for_primitive(layer_idx, prim_idx) -> Option<PhysicalNetId>`
     - `net_at_point(layer_idx, point_nm) -> Option<PhysicalNetId>` (point-in-polygon fallback for negative planes / split regions where one primitive spans multiple islands!)

---

## 5. Physical-vs-Logical Netlist Verification (`pcb-drc::netlist::verify` & `preflight`)

### 5.1 Logical Sources & Selection
```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum LogicalNetlistSource {
    Ipc356,
    GerberX2,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum NetlistVerifyTarget {
    #[default]
    Auto,
    Ipc356Only,
    GerberX2Only,
    All,
}
```
- **Available source detection (`detect_logical_sources(board) -> Vec<LogicalNetlistSource>`):**
  - `Ipc356`: present when `board.netlist.is_some()` and `!board.netlist.as_ref().unwrap().nets.is_empty()`.
  - `GerberX2`: present when any copper primitive has `MetaTable` entry with `NetRef::Nets(..)` or `NetRef::NoConnect`.
- When **more than one** source is detected, the UI prompts the user via a **modal dialog** to choose `IPC-D-356`, `Gerber X2`, or `Verify All` (with an optional "Remember in Settings" checkbox).

### 5.2 Verification Rules (`PF021`–`PF023`)
Extend `PreflightRuleId` in `crates/pcb-drc/src/preflight/rules.rs`:
- **`PF021NetlistOpen` (`Error`)** — *Netlist Open (Disconnected Net)*:
  - A logical net (excluding `NetKind::Unconnected` / `NetRef::NoConnect` / `NetRef::Unconnected`) maps to **≥ 2 distinct `PhysicalNetId`s**.
  - Location: midpoint / first pad coordinate of the disconnected island(s); finding metadata lists the logical net name, source (`IPC-D-356` / `Gerber X2`), and island count.
- **`PF022NetlistShort` (`Error`)** — *Netlist Short (Bridged Nets)*:
  - A single `PhysicalNetId` contains pads/features belonging to **≥ 2 distinct logical nets** (including when an `N/C` / `NetKind::Unconnected` / `NetRef::NoConnect` pad is shorted to another net!).
  - Respect IPC-D-356 `NetlistPassive` (`370`/`380`) if present? No — passives connect through a component, not raw copper; two distinct nets bridged by raw copper is still a short.
  - Location: coordinate of the bridging pad/island; finding details list the shorted logical net names.
- **`PF023UnmatchedNetlistPad` (`Warning`)** — *Unmatched Netlist Pad*:
  - An IPC-D-356 padstack (`NetlistRegistration`-transformed position on its `ResolvedLayer`) does not land on any `CopperIsland` (within `touch_tolerance_nm` + pad radius fallback).
  - *Guard:* If `PF020MisalignedNetlist` already fired as a Warning, emit a single summary Info/Warning note rather than flooding with hundreds of `PF023` findings.

### 5.3 Gerber X2 Mapping Details
- Walk all dark copper primitives on copper layers whose `meta_id` has `NetRef::Nets(syms)` or `NetRef::NoConnect`.
- Map each primitive to its `CopperIsland` / `PhysicalNetId`.
- Note: A primitive with `NetRef::Nets` containing **multiple** net names (a Gerber X2 net-tie) is treated as an intentional tie and does not trigger a false short between those tied names.

---

## 6. GPU Net Highlighting in CAM X-Ray Mode (`pcb-render`)

Target files: `crates/pcb-render/src/pipeline/mod.rs`, `crates/pcb-render/src/pipeline/cam_pass.rs`, `crates/pcb-render/src/net_highlight.rs` (new submodule).

### 6.1 Rendering Semantics (CAM X-Ray Mode Only)
- Applies **only** in CAM X-Ray mode (`RenderMode::CamXRay`). Realistic 2D mode is unaffected.
- When `highlighted_net: Option<PhysicalNetId>` is `Some(net_id)`:
  1. **Dimmed Board Pass:** Pass `dim_factor: f32 = 0.18` into the CAM X-Ray layer composite uniform so all normal layers render dimmed in hardware (preserving exact dark/clear `Stencil8` behavior without touching any `LayerGpuData`).
  2. **Crisp Highlight Pass:** Render `NetHighlightGpuData` on top of the dimmed board:
     - Built on demand whenever the selected `PhysicalNetId` changes (tessellating only that single net's `CopperIsland` polygons and `ViaBridge` polygons via `lyon_tessellation`, grouped by `layer_idx`).
     - For each layer touched by the net (respecting layer visibility, or rendering visible layers at 100% alpha and hidden layers faintly at 35% alpha with a dashed/muted tint so cross-layer continuity is still legible), draw the net's triangulated polygons in that layer's `color_rgb` at **100% opacity**, followed by plated vias/drills in bright highlight accent.
- Clearing the highlight (`None`) restores `dim_factor = 1.0` and skips the highlight pass with zero rebuild cost.

---

## 7. Desktop UI Integration (`pcb-ui`)

Keep edits in `[SPLIT-ON-TOUCH]` files (`app/mod.rs`, `app/layout.rs`, `panels/inspector.rs`, `viewport/overlays.rs`) minimal by placing new UI logic in dedicated submodules:
- `crates/pcb-ui/src/netlist_worker.rs` — background `rayon` extraction + verification worker, progress channel, cancellation token.
- `crates/pcb-ui/src/panels/net_stackup.rs` — Inspector cross-sectional Net Stackup / Layer Span widget.
- `crates/pcb-ui/src/panels/netlist_modal.rs` — Multi-netlist verification choice modal.

### 7.1 Settings → Netlist (`config.toml` + `settings_dialog.rs`)
Add `NetlistConfig` to `UserConfig` in `crates/pcb-ui/src/config.rs`:
```toml
[netlist]
auto_extract_on_load = true
touch_tolerance_um = 1.0
multi_netlist_policy = "ask"   # "ask" | "ipc356" | "gerber_x2" | "all"
```
Add `SettingsCategory::Netlist` ("Netlist") to `crates/pcb-ui/src/settings_dialog.rs`:
- **Auto-extract physical nets on load** (checkbox, default `true`)
- **Copper touching tolerance (µm)** (drag value / numeric input, `0.0–50.0 µm`, default `1.0 µm`)
- **When multiple netlists are present** (combo box: `Ask every time`, `IPC-D-356 only`, `Gerber X2 only`, `Verify all`)

### 7.2 Background Extraction & Progress UX
- After board import finishes (or after per-layer transform / single-layer reload):
  - If `config.netlist.auto_extract_on_load` is `true`, immediately spawn the background `netlist_worker` (cancelling any previous in-flight extraction).
  - Status bar & Pre-Flight pill show a compact spinner / text: `"Extracting nets… (3/6)"`.
  - When extraction completes:
    - Store `PhysicalNetlist` on `GerberKitApp`.
    - Check `detect_logical_sources(board)`:
      - 0 sources → extraction complete, no netlist verification rules emitted.
      - 1 source → run verification immediately on background thread and merge `PF021`–`PF023` into `preflight_report`.
      - ≥ 2 sources → if `multi_netlist_policy == Ask`, open the **Multi-Netlist Verification Modal**; otherwise run the configured target immediately.
- If `auto_extract_on_load` is `false`, show an `"Extract Physical Nets"` button in the Nets panel and `Tools → Extract Physical Nets`.

### 7.3 Canvas Interaction (`Ctrl + Left-Click` & Right-Click Menu)
- **`Ctrl + Left-Click`** on the canvas (in `RulerMode::Off`, CAM X-Ray mode):
  - Hit-test visible copper/drill primitives at `world_pt`, resolve `PhysicalNetId` via `net_for_primitive` (with `net_at_point` fallback for split pours / negative planes).
  - Highlight that physical net (`highlighted_physical_net = Some(net_id)`), update `ActiveSelection` to show the physical net in the Inspector, and sync selection in the Nets panel.
  - `Ctrl + Left-Click` on empty space (or `Escape`) clears the net highlight.
- **Short Right-Click Context Menu** (when secondary button is clicked without dragging past pan threshold):
  - Open a compact `egui::Popup` / context menu at the cursor:
    - If hovering over a copper/drill feature on a physical net: **`Highlight Net (<name or Net #N>)`**
    - If a net is currently highlighted: **`Clear Net Highlight`**
    - (If extraction hasn't run yet: **`Extract Physical Nets`**)

### 7.4 Nets Panel & Inspector Stackup Widget
- **Nets Panel (`crates/pcb-ui/src/panels/nets.rs`):**
  - When `PhysicalNetlist` is available (even on Gerber-only boards with no IPC-D-356), list extracted physical nets with search + filter (`All`, `Named`, `Unnamed`, `Multi-Layer`, `Issues` when opens/shorts exist).
  - Clicking a net highlights it on the canvas (and double-click / Fit button zooms to its `bbox`).
- **Inspector (`crates/pcb-ui/src/panels/inspector.rs` + `net_stackup.rs`):**
  - When a copper/drill primitive is selected: show its resolved physical net name + a `"Highlight Net"` button.
  - When a `PhysicalNet` is active: show net summary (name, island count, via/drill count, total bbox) and the **Net Stackup Cross-Section** widget — horizontal bars for each copper layer `L1..LN` (highlighted where the net has copper, muted where absent) connected by vertical via/PTH bars spanning `effective_span`.

### 7.5 Multi-Netlist Modal & Pre-Flight Findings (`PF021`–`PF023`)
- **Multi-Netlist Modal (`netlist_modal.rs`):**
  - Triggered when ≥ 2 logical netlist sources are detected and policy is `Ask`.
  - Shows detected sources with net counts (e.g., `IPC-D-356 (142 nets)` and `Gerber X2 %TO.N (138 nets)`).
  - Buttons: **`Verify IPC-D-356`**, **`Verify Gerber X2`**, **`Verify All`**, **`Skip`**, plus `"Remember my choice"` checkbox.
- **Pre-Flight Integration (`panels/preflight.rs` + `viewport/overlays.rs`):**
  - `PF021` (Open), `PF022` (Short), and `PF023` (Unmatched Pad) appear in the existing Pre-Flight checklist, banner, findings drawer, and canvas markers automatically.
  - Clicking a `PF021`/`PF022` finding jumps to the offending location and optionally highlights the involved physical net(s).

---

## 8. Implementation Split (4 Independent Tasks)

| Task | Prompt File | Crates Touched | Verification Command |
|---|---|---|---|
| **Task 1** | `prompts/01_extraction.md` | `pcb-geom`, `pcb-diff`, `pcb-ir`, `pcb-drc` | `cargo test -p pcb-geom -p pcb-diff -p pcb-ir -p pcb-drc --offline` |
| **Task 2** | `prompts/02_verification.md` | `pcb-drc` | `cargo test -p pcb-drc --offline` |
| **Task 3** | `prompts/03_highlighting.md` | `pcb-render`, `pcb-ui` | `cargo check -p pcb-render -p pcb-ui --offline` & `cargo test -p pcb-render --offline` |
| **Task 4** | `prompts/04_verification_ui.md` | `pcb-ui` | `cargo check -p pcb-ui --offline` & `cargo test -p pcb-ui --offline` |
