# CAM Intake Pre-Flight Audit Specification (Milestone 1.5)

**Status:** Implemented (Milestone 1.5)  
**Parent Document**: [SPEC.md](./SPEC.md)

---

## 1. Objective & Scope

Provide an automated, load-time **CAM Intake Pre-Flight Audit** that catches the most common fabrication holds ("Engineering Questions" / EQs) the moment a manufacturing package is loaded—before an engineer sends files to a fab house or runs full geometric DRC.

**In Scope (Milestone 1.5):**
- Introduce the **`crates/pcb-drc`** crate with a `preflight` module depending strictly on `pcb-ir` and `pcb-geom` (plus `rayon`), with zero GPU or UI dependencies so `pcb-ui` and the future `pcb-cli` share one canonical engine.
- Fast structural, registration, stackup, and Gerber/Excellon hygiene checks (`PF001`–`PF024`) completing in `< 25 ms` on dense multi-layer boards.
- Non-blocking execution on the background import thread, automatic re-evaluation on live Excellon format overrides and incremental layer merges, and manual re-run via `Tools → Pre-Flight Audit`.
- Interactive UI surfacing: slim dismissible viewport banner, status-bar badge, and a two-tab bottom drawer (`Pre-Flight` | `Parse Warnings`) with click-to-jump, feature highlighting, and contextual quick actions.

**Out of Scope (Deferred to Milestones 2–4):**
- Physical net extraction and open/short verification (Milestone 2).
- Pairwise clearance, annular ring, copper sliver, and solder mask dam geometric DRC (Milestone 3).
- Fab-house rule decks and persistent waiver files (`pcb-drc-waivers.toml`) (Milestone 4).

---

## 2. Crate Layout & Layering

```text
crates/
└── pcb-drc/
    ├── Cargo.toml           # depends on: pcb-ir, pcb-geom, rayon, serde
    └── src/
        ├── lib.rs           # re-exports preflight API (and future netlist/drc modules)
        └── preflight.rs     # PreflightReport, PreflightFinding, PreflightRuleId, run_preflight()
```

**Architectural Invariants:**
- `pcb-drc` never imports `wgpu`, `egui`, or `pcb-render`.
- All spatial and geometric queries reuse `pcb-geom` (`i64` nm coordinates, `i128` predicates, `LayerSpatialIndex`, `normalize_region`).
- `run_preflight(&Board, &[LayerSpatialIndex]) -> PreflightReport` is pure, deterministic, and side-effect-free (making it directly usable in unit tests and `pcb-cli`).

---

## 3. Data Model (`pcb-drc::preflight`)

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PreflightSeverity {
    Error,   // Likely fab hold / broken manufacturing output
    Warning, // Suspicious or incomplete package; verify before fab
    Info,    // CAM hygiene / best-practice notice
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PreflightRuleId {
    PF001MissingOutline,
    PF002UnclosedOutline,
    PF003DrillRegistrationMismatch,
    PF004LayerExtentsOutsideProfile,
    PF005SameCoordinatesMismatch,
    PF006NegativeCopperWithoutProfile,
    PF007MissingSolderMask,
    PF008MissingDrillsOnMultilayer,
    PF009TruncatedFile,
    PF010ZeroSizePhysicalAperture,
    PF011SelfIntersectingCutIn,
    PF012PaintedPadsDetected,
    PF013DuplicateLayerRole,
    PF014EmptyPhysicalLayer,
    PF015ImplicitDrillTools,
    PF016ZeroDiameterDrillTool,
    PF017InferredExcellonFormat,
    PF018UnclassifiedLayer,
    PF019LegacyNegativeImagePolarity,
    PF020MisalignedNetlist,
    PF021NetlistOpen,
    PF022NetlistShort,
    PF023UnmatchedNetlistPad,
    PF024GuessedOutline,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PreflightQuickAction {
    /// Open the inline live Excellon format popover for `layer_idx` in the Layers panel.
    OpenExcellonFormatOverride { layer_idx: usize },
    /// Expand and focus `layer_idx` in the Layers panel.
    FocusLayer { layer_idx: usize },
    /// Open the interactive Define Board Outline tool.
    OpenDefineOutline,
    /// Promote a heuristically guessed board outline to a confirmed user outline.
    ConfirmGuessedOutline,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreflightFinding {
    pub rule_id: PreflightRuleId,
    pub severity: PreflightSeverity,
    pub title: String,
    pub detail: String,
    pub layer_idx: Option<usize>,
    pub file: Option<String>,
    pub location_nm: Option<PointNm>,
    /// Optional `(layer_idx, prim_idx)` pairs highlighted on the canvas when selected.
    pub affected_features: Vec<(usize, usize)>,
    pub quick_action: Option<PreflightQuickAction>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PreflightReport {
    pub findings: Vec<PreflightFinding>,
    pub checks_run: usize,
    pub error_count: usize,
    pub warning_count: usize,
    pub info_count: usize,
}
```

Findings are sorted deterministically: `Error` → `Warning` → `Info`, then by `rule_id`, then by `layer_idx`.

---

## 4. Pre-Flight Rule Catalog

### 4.1 Board Outline & Profile

| ID | Rule | Severity | Trigger & Details |
|---|---|---|---|
| **PF001** | **Missing Board Outline** | `Error` | No layer with `LayerRole::Outline` exists **and** `board.profile` is `None`. Suppressed for single-file quick inspection (when `board.layers.len() == 1`). |
| **PF002** | **Unclosed Board Outline** | `Error` | An `Outline` layer exists (or `board.profile` was attempted), but `board.profile.as_ref().is_none_or(|p| !p.is_closed)` or outer contour has zero enclosed area. Captures the open endpoint `location_nm` from profile reconstruction (`WarningCategory::ProfileGap`) so clicking jumps directly to the gap. Attaches `OpenDefineOutline`. |
| **PF024** | **Guessed Board Outline** | `Warning` | No dedicated `Outline` layer produced a valid closed loop, so `board.profile` was heuristically inferred (`ProfileSource::Guessed`) from another layer (e.g. Fab/Drawing/Silkscreen). Attaches `ConfirmGuessedOutline` (and `OpenDefineOutline` in UI) so the engineer can verify or override the perimeter before fabrication. |

### 4.2 Registration & Coordinate Alignment

| ID | Rule | Severity | Trigger & Details |
|---|---|---|---|
| **PF003** | **Drill Registration / Scale Mismatch** | `Error` | Compares each `LayerRole::Drill` layer's `bbox` against the reference board envelope (`BoardProfile` bbox if closed, else union of `Copper` bboxes). Fires when any of the following hold: (a) drill bbox does not intersect the reference envelope expanded by `2 mm`, (b) drill bbox width or height exceeds `2.5×` the reference envelope (classic `mm`/`in` or missing-decimal scale blowup), or (c) drill bbox spans `< 0.1×` of reference envelope while containing `>= 10` hits (classic `10×` shrink from wrong `int:dec` or `LZ`/`TZ`). Attaches `PreflightQuickAction::OpenExcellonFormatOverride { layer_idx }`. |
| **PF004** | **Layer Extents Outside Profile** | `Warning` | When a closed `BoardProfile` exists, checks each physical imaging layer (`Copper`, `SolderMask`, `Paste`, `Silkscreen`). Fires if its `bbox` extends more than `2.0 mm` outside the profile bbox (excluding intentionally panelized/legend drawing layers). Reports the farthest out-of-bounds corner as `location_nm` and attaches `FocusLayer`. |
| **PF005** | **Mismatched `%TF.SameCoordinates` GUID** | `Warning` | If two or more Gerber layers declare `%TF.SameCoordinates,<GUID>*` and their GUIDs disagree, warns that files may come from different EDA export revisions or coordinate origins. *(Uses `same_coordinates_id: Option<SymbolId>` stored on `pcb_ir::Layer` during Gerber X2 parsing.)* |

### 4.3 Stackup Completeness & Polarity

| ID | Rule | Severity | Trigger & Details |
|---|---|---|---|
| **PF006** | **Negative Copper Without Closed Profile** | `Error` | Any `LayerRole::Copper` layer has `file_polarity == FilePolarity::Negative`, and `board.profile.as_ref().is_none_or(|p| !p.is_closed)`. Without a closed outline, fabs cannot determine the physical copper boundary of a negative plane. |
| **PF007** | **Missing Solder Mask** | `Warning` | `board.layers.len() > 1` and a `CopperSide::Top` (or `Bottom`) layer is present, but no `LayerRole::SolderMask` exists for that side. |
| **PF008** | **Missing Drill File on Multi-Layer Board** | `Warning` | Board contains `>= 2` distinct `LayerRole::Copper` layers, but zero `LayerRole::Drill` layers (neither Excellon/XNC nor Gerber-format drill). |
| **PF013** | **Duplicate / Conflicting Layer Role** | `Warning` | Two or more layers claim the exact same physical role slot (e.g., two `Copper { side: Top, index: 1 }` or two `SolderMask { side: Top, index: 0 }` layers). |
| **PF014** | **Empty Physical Layer** | `Info` | A `Copper`, `SolderMask`, `Silkscreen`, `Paste`, or `Drill` layer was imported with `0` primitives (and no `%SR%`/`%AB%` content). |

### 4.4 File Integrity & CAM Hygiene

| ID | Rule | Severity | Trigger & Details |
|---|---|---|---|
| **PF009** | **Truncated File (Missing `M02*` / `M30`)** | `Error` | Synthesizes any `WarningCategory::Truncation` warnings emitted during import into a top-level Pre-Flight error per affected file. |
| **PF010** | **Zero-Size Aperture on Physical Layer** | `Warning` | Synthesizes `WarningCategory::ZeroSizeAperture` warnings (already guarded so `Outline`/`Component`/`VScore`/`Drawing` layers never false-positive), grouping per layer with count and first `location_nm`. |
| **PF011** | **Self-Intersecting `G36/G37` Cut-In** | `Warning` | Synthesizes `WarningCategory::SelfIntersectingCutIn` warnings with jumpable `location_nm`. |
| **PF012** | **Painted Pads Heuristic** | `Info` | Scans `Copper` layers for legacy "painted" (stroked-fill) pads: clusters of `>= 4` parallel, closely-spaced `TraceSegment`s of identical width whose bounding box is compact (`<= 5 mm × 5 mm`) and overlaps a `SolderMask` opening (when mask is present). Capped at reporting up to 20 sample locations per layer to keep memory and runtime bounded. |
| **PF015** | **Comment-Only Drill Tools (`TOOL-SELECT NO`)** | `Warning` | Synthesizes `WarningCategory::ImplicitDrillTools` when an Excellon drill file omits standard `TnnC<dia>` / `Tnn` tool calls and relies on `; Holesize` header comments + implicit/`M00` tool stepping. Recommends re-exporting with Auto Tool Select (`TOOL-SELECT YES`) for reliable automated fab intake. |
| **PF016** | **Zero-Diameter Drill Tool** | `Warning` | Flags drill layers containing `DrillHit`/`DrillSlot` primitives with `diameter <= 0`, jumping to the first zero-diameter hole. |
| **PF017** | **Inferred Excellon Format** | `Warning` | Synthesizes `WarningCategory::InferredFormat` when an Excellon file lacks explicit decimals/format headers and forces format guessing, attaching `OpenExcellonFormatOverride`. |
| **PF018** | **Unclassified Layer** | `Info` | In multi-file packages, flags non-empty layers with `LayerRole::Unknown` and attaches `FocusLayer`. |
| **PF019** | **Legacy Negative Image Polarity (`%IPNEG*%`)** | `Warning` | Flags layers using deprecated Gerber `%IPNEG*%` image polarity (`image_polarity == Polarity::Clear`). |
| **PF020** | **Misaligned IPC-D-356 Netlist** | `Warning` | Samples up to 200 registered netlist padstacks against copper/drill spatial indices (`0.25 mm` tolerance) and warns if `< 50%` align. |
| **PF021** | **Netlist Open (Disconnected Net)** | `Error` | Physical copper/via connectivity verification (Milestone 2, see [NETLIST_SPEC.md](./NETLIST_SPEC.md)) found a logical net split across two or more disconnected physical copper islands. |
| **PF022** | **Netlist Short (Bridged Nets)** | `Error` | Physical connectivity verification found a single physical copper island bridging two or more distinct logical nets. |
| **PF023** | **Unmatched Netlist Pad** | `Warning` | A logical netlist pad does not land on any copper feature on its expected layer. |

---

## 5. Execution & Lifecycle

1. **Background Import (`start_background_import` in `pcb-ui`)**:
   - After `import_plan(&plan)` and parallel `LayerSpatialIndex::from_layer` construction complete on the worker thread, run `run_preflight(&board, &spatial_indices)` on the same worker thread and return `PreflightReport` inside `CompletedImport`.
   - Zero UI thread stall; results arrive in the exact same frame the board becomes visible.
2. **Incremental Merge (`Append` / `OverwriteMatching`)**:
   - Re-run `run_preflight(board, &self.spatial_indices)` immediately after `merge_board` updates the spatial indices.
3. **Live Excellon Format Override (`LayerPanelAction::OverrideExcellon`)**:
   - Re-run `run_preflight(board, &self.spatial_indices)` right after reparsing the drill layer. Fixing an Excellon scale/zero-suppression mismatch immediately clears `PF003` and updates the banner/badge in real time.
4. **Manual Trigger (`Tools → Pre-Flight Audit`)**:
   - Re-runs `run_preflight` on the active board and opens the bottom drawer on the `Pre-Flight` tab.
5. **Single-File Guard**:
   - When only 1 layer is loaded (e.g., inspecting a single standalone Gerber), multi-layer stackup completeness checks (`PF001`, `PF007`, `PF008`) are automatically suppressed so single-file viewing stays noise-free.

---

## 6. Desktop UI Integration (`pcb-ui`)

### 6.1 Dismissible Viewport Pre-Flight Banner
- Rendered as a slim bar at the top of the `CentralPanel` (or just below `top_toolbar`) **only when** `report.error_count > 0 || report.warning_count > 0` and not dismissed for the current `board_gen`.
- Color-coded accent: red-tinted if `error_count > 0`, amber-tinted if warnings only.
- Displays concise summary (e.g., `Pre-Flight: 1 Error, 2 Warnings — Drill registration mismatch · Unclosed outline`) plus **`Review`** (opens bottom drawer on `Pre-Flight` tab) and **`×`** (dismisses banner for this board load).
- When `error_count == 0 && warning_count == 0`, no banner is shown.

### 6.2 Status Bar Pill
- Right side of the bottom status bar displays a compact clickable pill alongside `Diagnostics (M)`:
  - Green `Pre-Flight: OK` when `0` errors and `0` warnings.
  - Amber/Red `Pre-Flight: 1E 2W` when findings exist.
- Clicking toggles the bottom drawer directly to the `Pre-Flight` tab.

### 6.3 Two-Tab Bottom Drawer (`Pre-Flight` | `Parse Warnings`)
- Extends the existing collapsible `diagnostics_drawer` into two tabs:
  - **`Pre-Flight (N)`**: Severity filter chips (`All`, `Errors`, `Warnings`, `Info`) + scrollable findings list.
  - **`Parse Warnings (M)`**: Existing raw parse-warning table with file filter.
- Each Pre-Flight finding row displays:
  - Severity badge (`[ERROR]`, `[WARN]`, `[INFO]`) + Rule ID (`PF003`)
  - Title & detail text (plus filename when layer-specific)
  - **`Jump`** button (when `location_nm` is present): centers & zooms camera (`jump_camera_to`) and highlights `affected_features` on the canvas.
  - Contextual quick action button when present:
    - `Fix NC Format` → opens the left Layers drawer and expands `format_popover_layer = Some(layer_idx)`.
    - `Focus Layer` → opens the left Layers drawer and expands/ensures visibility for `layer_idx`.

### 6.4 Menu Bar
- Add **`Pre-Flight Audit`** under **`Tools`** (enabled when a board is loaded).

---

## 7. Verification & Acceptance Criteria

1. **Unit Tests (`crates/pcb-drc/src/preflight.rs`)**:
   - Synthetic positive + negative test cases for every rule (`PF001`–`PF014`).
   - Verify single-file guard suppresses `PF001` / `PF007` / `PF008` when `board.layers.len() == 1`.
   - Verify deterministic finding sort order (`Error` → `Warning` → `Info`).
   - Verify `PF003` catches `10×` scaled drills, `25.4×` inch/mm mismatches, and far-shifted drills, while passing properly registered drills with zero false positives.
2. **Reference Suite Regression Tests (skip gracefully if `reference/` is absent)**:
   - Run `run_preflight` on Ucamco `Example_1`, `Example_2`, and Allegro production packages to confirm zero spurious `Error` findings on valid production boards and verify execution stays `< 25 ms`.
3. **UI / Live Override Verification**:
   - Deliberately mis-set an Excellon layer's format via `Fmt` → confirm `PF003` appears with `Fix NC Format` → restore format → confirm `PF003` clears immediately.
