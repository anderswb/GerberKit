# GerberKit — Geometric DRC / DFM Rules, Presets & Verification Specification (Milestone 3)

**Status:** Milestone 3a + 3b, Persistent Waivers (`pcb-drc-waivers.toml`), & 11 Built-In Fab Presets Implemented  
**Parent Document:** [SPEC.md](./SPEC.md)  
**Related:** [PREFLIGHT_SPEC.md](./PREFLIGHT_SPEC.md), [BOARD_PROFILE_SPEC.md](./BOARD_PROFILE_SPEC.md), [NETLIST_SPEC.md](./NETLIST_SPEC.md), [SETTINGS_SPEC.md](./SETTINGS_SPEC.md), [EXPORT_AND_SESSIONS_SPEC.md](./EXPORT_AND_SESSIONS_SPEC.md), [GUI_STYLE_GUIDE.md](./GUI_STYLE_GUIDE.md)

---

## Section Index
| Section | Lines |
|---|---|
| 1. Objective & Scope | L23-L60 |
| 2. Crate Layout | L61-L90 |
| 3. Rule Deck Data Model (`pcb-drc::rules`) | L91-L229 |
| 4. Preset System & Persistence (`pcb-drc::presets`) | L230-L416 |
| 5. DRC Rules & Presets Window UI (`pcb-ui`) | L417-L467 |
| 6. Geometric DRC Engine (`pcb-drc::drc`) | L468-L554 |
| 7. Results UI, Canvas Overlay & Inspector (`pcb-ui`) | L555-L579 |
| 8. Phased Implementation Plan | L580-L595 |

---

## 1. Objective & Scope

This specification defines GerberKit's **Design Rule Check (DRC / DFM) system** across `pcb-drc`, `pcb-geom`, and `pcb-ui`:

1. **Structured Rule Deck & Preset System (`pcb-drc::rules`, `pcb-drc::presets`):**
   - A versioned, human-editable TOML rule deck (`DrcRuleDeck`) covering Copper, Drills & Annular Rings, Solder Mask, Silkscreen, and Board/Profile constraints.
   - Global rules with **optional Outer vs. Inner copper splits** on key copper and annular-ring rules.
   - **Curated built-in read-only presets** (`Default (Standard Fab)`, `Fine-Pitch / HDI`, `IPC-6012 Class 3`) alongside **custom user presets** stored as individual `.toml` files in `<app_config_dir>/drc_presets/`, with Import/Export and optional `.gbrjob` `DesignRules` seeding.
   - Active preset & override persistence in `config.toml` (`[drc]`) and `.gkproj` (`[drc]`).
2. **DRC Rules & Presets Window (`pcb-ui`):**
   - A resizable OS tool window modeled directly on the **Settings** dialog (`show_viewport_immediate`, left category navigation rail, right scrollable content pane, buffered `Cancel` / `Save` / `Save & Run DRC` footer) plus a top preset management bar.
3. **On-Demand Geometric DRC Engine (`pcb-drc::drc`):**
   - **Milestone 3a (Distance & Containment):** Copper-to-copper clearance, copper-to-board-edge & internal cutout clearance, annular ring (PTH / via, outer / inner), drill-to-copper (across exact `LayerSpan` + backdrill trimming), NPTH-to-copper, drill-to-drill, drill-to-edge, `AperFunction`-aware solder mask checks (`CuDef` vs. `SMDef`, tented vias), and silkscreen-over-pad / drill / edge checks.
   - **Milestone 3b (Morphological & Offsetting — implemented):** Minimum trace width (`DRC050`), copper slivers (`DRC051`), acute acid-trap angles (`DRC052`), solder mask bridge/dam width (`DRC053`), and minimum silkscreen line width (`DRC054`).
4. **Interactive Results & Canvas Visualization (`pcb-ui`):**
   - Non-blocking background execution (`rayon`) with progress & cancellation.
   - A dedicated **`DRC`** tab in the existing bottom Diagnostics drawer (`Pre-Flight | DRC | Parse Warnings`), status-bar summary pill, Inspector violation view, and canvas witness gap overlays.

### 1.1 Architectural Invariants

- **Strict Crate Layering:** `pcb-drc` MUST NOT depend on `wgpu`, `egui`, or `pcb-render`. Rule parsing, preset resolution, and `run_drc` live in `pcb-drc` so `pcb-cli check` reuses the exact same engine, `.toml` presets, and waivers.
- **Exact Integer Nanometers (`i64`):** All runtime rule thresholds, tolerances, measured distances, and violation witness coordinates are exact `i64` nanometers (`1 µm = 1,000 nm`). Preset `.toml` files store human-readable decimal millimeters (or optional `unit = "mil"`) and convert deterministically to `i64` nm on load.
- **High-Precision Arc Linearization:** `pcb-drc` linearizes `Contour` arcs at **`≤ 50–100 nm`** chordal tolerance (never reusing `pcb-render`'s coarser `0.5–1 µm` GPU tessellation) so discretization never introduces micron-scale clearance errors.
- **Active Display Unit Only:** Per [GUI_STYLE_GUIDE.md](./GUI_STYLE_GUIDE.md), all UI rule inputs, violation readouts, and Inspector values format exclusively in the user's active `DisplayUnit` (`mm`, `mil`, or `in`).
- **Off-UI-Thread Execution:** DRC runs strictly on demand in a background worker thread with `AtomicBool` cancellation and progress reporting; `eframe::App::update` never blocks.
- **Clean-Room Tests:** All DRC unit and integration tests construct minimal synthetic boards in Rust; no third-party CAM fixtures are copied.

### 1.2 Explicitly Out of Scope (Deferred)

| Deferred Capability | Target |
|---|---|
| Full per-layer / per-net-class clearance matrix (e.g., HV net classes, differential pair rules) | Future extension (current schema allows adding `[[net_class_rules]]` cleanly) |
| Persistent waiver files (`pcb-drc-waivers.toml`) & 11 built-in fab-house / IPC-2221 vendor decks | Implemented (`pcb-drc::waivers`, `pcb-drc::presets`, `pcb-ui`, `pcb-cli`) |
| Headless CLI (`pcb-cli check`, JSON / SARIF / Markdown / PNG thumbnails) | Implemented (`crates/pcb-cli`) |
| Morphological & offsetting checks (`DRC050`–`DRC054`: min trace width, copper slivers, acid traps, mask dam, silk width) | Implemented (`crates/pcb-drc/src/drc/morpho/`) |

---

## 2. Crate Layout

```text
crates/
├── pcb-drc/
│   └── src/
│       ├── lib.rs              # re-exports preflight, netlist, rules, presets, drc
│       ├── rules.rs            # DrcRuleDeck, category structs, RuleParam, DrcSeverity, TOML serde
│       ├── presets.rs          # Built-in presets, custom preset directory discovery, load/save/slugify, .gbrjob seeding
│       └── drc/
│           ├── mod.rs          # DrcReport, DrcViolation, DrcRuleId, DrcProgress, run_drc() orchestrator
│           ├── copper.rs       # Copper-to-copper & copper-to-edge/cutout clearance checks
│           ├── drills.rs       # Annular ring, min drill, aspect ratio, drill-to-copper/drill/edge, backdrill
│           ├── mask.rs         # Solder mask expansion, CuDef/SMDef, tented vias, exposed non-pad copper
│           ├── silk.rs         # Silkscreen-to-pad, silk-to-drill, silk-to-edge
│           └── tests.rs        # Clean-room synthetic DRC regression suite
└── pcb-ui/
    └── src/
        ├── drc_dialog/
        │   ├── mod.rs          # DrcRulesDialog state, preset bar, viewport orchestration, footer
        │   ├── categories.rs   # Per-category rule editors (Copper, Drills, Mask, Silk, Board, Options)
        │   └── tests.rs        # Dialog draft/dirty/preset-clone unit tests
        ├── app/
        │   └── drc_ops.rs      # Background DRC worker spawn/poll/cancel, preset reload, .gkproj sync
        └── panels/
            └── drc.rs          # Bottom Diagnostics drawer "DRC" tab UI & filtering
```

---

## 3. Rule Deck Data Model (`pcb-drc::rules`)

### 3.1 Core Types

Every rule is individually toggleable and carries an explicit severity so engineers can disable or downgrade a single check without losing its configured threshold:

```rust
pub const DRC_PRESET_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DrcSeverity {
    Error,
    Warning,
    Info,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DrcCategory {
    Copper,
    Drills,
    SolderMask,
    Silkscreen,
    Board,
}

/// A single distance/dimension threshold rule (stored internally in exact i64 nm).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DistanceRule {
    pub enabled: bool,
    pub severity: DrcSeverity,
    pub value_nm: i64,
}

/// A distance rule supporting an optional separate Inner Copper threshold.
/// When `inner_value_nm` is `None`, `value_nm` applies uniformly to all copper layers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CopperDistanceRule {
    pub enabled: bool,
    pub severity: DrcSeverity,
    /// Outer copper (Top / Bottom) threshold, or global threshold when `inner_value_nm` is `None`.
    pub value_nm: i64,
    /// Optional separate threshold for Inner copper layers.
    pub inner_value_nm: Option<i64>,
}

/// A ratio threshold rule (e.g. maximum drill aspect ratio).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct RatioRule {
    pub enabled: bool,
    pub severity: DrcSeverity,
    pub max_ratio: f64,
}

/// A boolean check rule (no numeric threshold).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlagRule {
    pub enabled: bool,
    pub severity: DrcSeverity,
}
```

### 3.2 Rule Categories & Fields (`DrcRuleDeck`)

```rust
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DrcRuleDeck {
    pub copper: CopperRules,
    pub drills: DrillRules,
    pub solder_mask: SolderMaskRules,
    pub silkscreen: SilkscreenRules,
    pub board: BoardRules,
    pub options: DrcRunOptions,
}
```

#### Category 1: Copper (`[copper]`)

| Field | Type | Milestone | Description |
|---|---|---|---|
| `min_clearance` | `CopperDistanceRule` | 3a | Minimum edge-to-edge clearance between distinct copper nets/islands (supports Outer vs. Inner split). |
| `to_board_edge` | `CopperDistanceRule` | 3a | Minimum clearance from copper to the closed outer `BoardProfile` contour (supports Outer vs. Inner split). |
| `to_cutout` | `CopperDistanceRule` | 3a | Minimum clearance from copper to internal milled cutouts (`BoardProfile::cutouts`). |
| `min_trace_width` | `CopperDistanceRule` | 3b *(reserved)* | Minimum conductor width (Outer / Inner). |
| `min_copper_sliver` | `DistanceRule` | 3b *(reserved)* | Minimum surviving copper island / sliver width. |
| `acid_trap_angle_deg` | *(reserved)* | 3b *(reserved)* | Acute copper junction angle threshold. |

#### Category 2: Drills & Annular Rings (`[drills]`)

| Field | Type | Milestone | Description |
|---|---|---|---|
| `min_pth_annular_ring` | `CopperDistanceRule` | 3a | Minimum annular ring around plated component/through-hole drills (supports Outer vs. Inner split). |
| `min_via_annular_ring` | `CopperDistanceRule` | 3a | Minimum annular ring around via drills (identified via X2 `AperFunction::ViaDrill` or `via_max_drill_nm` heuristic; falls back to `min_pth_annular_ring` when disabled). |
| `min_hole_size` | `DistanceRule` | 3a | Minimum finished drill diameter across all drill layers. |
| `max_aspect_ratio` | `RatioRule` | 3a | Maximum `board_thickness / hole_diameter` when `BoardSpecs::total_thickness_nm` is available (skipped with an Info note if thickness is unknown). |
| `pth_to_copper` | `CopperDistanceRule` | 3a | Minimum clearance from plated hole/slot wall to non-connected copper on every copper layer within the drill's `LayerSpan` (respecting backdrill-trimmed spans). |
| `npth_to_copper` | `DistanceRule` | 3a | Minimum clearance from non-plated hole/slot wall to *any* copper on traversed layers. |
| `drill_to_drill` | `DistanceRule` | 3a | Minimum wall-to-wall clearance between adjacent drill hits/slots (same or overlapping spans). |
| `drill_to_board_edge` | `DistanceRule` | 3a | Minimum hole-wall clearance to outer board profile and cutouts. |
| `backdrill_to_copper` | `DistanceRule` | 3a | Minimum clearance from backdrill bore to adjacent non-net copper on backdrilled layers. |

#### Category 3: Solder Mask (`[solder_mask]`)

| Field | Type | Milestone | Description |
|---|---|---|---|
| `min_mask_expansion` | `DistanceRule` | 3a | Minimum mask opening clearance around copper-defined (`CuDef` / unmarked) pads. Automatically skips `AperFunction::SmdPadSmDef` pads. |
| `max_mask_expansion` | `DistanceRule` | 3a | Optional upper bound on mask opening expansion to catch oversized openings exposing adjacent features. |
| `exposed_non_pad_copper` | `FlagRule` | 3a | Flags mask openings that expose non-pad copper belonging to a different net (e.g. a trace running through a mask opening). |
| `ignore_tented_vias` | `bool` | 3a | When `true` (default), vias with no corresponding solder mask opening are treated as intentionally tented and do not trigger `min_mask_expansion`. |
| `min_mask_bridge` | `DistanceRule` | 3b *(reserved)* | Minimum solder mask dam (web) width between adjacent mask openings. |

#### Category 4: Silkscreen (`[silkscreen]`)

| Field | Type | Milestone | Description |
|---|---|---|---|
| `to_pad` | `DistanceRule` | 3a | Minimum clearance from silkscreen ink to exposed pad openings (measured against solder mask openings when present, falling back to outer copper pads). |
| `to_drill` | `DistanceRule` | 3a | Minimum clearance from silkscreen ink to unmasked drill holes. |
| `to_board_edge` | `DistanceRule` | 3a | Minimum clearance from silkscreen ink to outer board profile / cutouts. |
| `min_line_width` | `DistanceRule` | 3b *(reserved)* | Minimum silkscreen stroke width. |

#### Category 5: Board & Edge (`[board]`)

| Field | Type | Milestone | Description |
|---|---|---|---|
| `min_slot_width` | `DistanceRule` | 3a | Minimum width of milled slots and internal cutouts. |
| `copper_to_vscore` | `DistanceRule` | 3a | Minimum copper clearance to `LayerRole::VScore` scoring lines (evaluated only when a V-Score layer is present). |

#### Category 6: Run Options (`[options]`)

| Field | Type | Default | Description |
|---|---|---|---|
| `same_net_filtering` | `bool` | `true` | Ignore copper-to-copper clearances between features on the same physical net (uses cached `PhysicalNetlist`, or runs extraction automatically as Stage 0 if not yet extracted). |
| `via_max_drill_nm` | `i64` | `450_000` (0.45 mm) | Fallback diameter threshold used to distinguish vias from component PTHs when X2 `AperFunction::ViaDrill` is absent. |
| `max_violations_per_rule` | `usize` | `500` | Per-rule cap so a misconfigured threshold on a dense board cannot stall the UI; capped rules display a `500+ (capped)` indicator. |
| `arc_tolerance_nm` | `i64` | `100` (0.1 µm) | Chordal linearization tolerance for curved contours and arcs during geometric DRC. |
| `check_outside_profile` | `bool` | `false` | When `false` (default) and a closed `BoardProfile` exists, features completely outside `BoardProfile::outer` (e.g. fab notes, drawing borders, legends) are excluded from DRC checks. Overridable per run in the DRC dialog or via `pcb-cli check --include-outside-profile` (see [BOARD_PROFILE_SPEC.md](./BOARD_PROFILE_SPEC.md)). |

---

## 4. Preset System & Persistence (`pcb-drc::presets`)

### 4.1 Preset File Format (`.toml`)

Presets are stored as clean, human-readable TOML files using **millimeters** by default (`unit = "mm"`, or optional `unit = "mil"` for hand-authored files). Values are converted to exact `i64` nanometers (`mm_to_nm` / `mil_to_nm`) when loading into `DrcRuleDeck`:

```toml
schema_version = 1

[meta]
id = "my_4layer_fab"
name = "My 4-Layer Fab"
description = "Standard 4-layer 1oz outer / 0.5oz inner rules"
based_on = "default"
unit = "mm"

[copper.min_clearance]
enabled = true
severity = "error"
value = 0.15
inner_value = 0.125

[copper.to_board_edge]
enabled = true
severity = "error"
value = 0.30

[copper.to_cutout]
enabled = true
severity = "error"
value = 0.30

[drills.min_pth_annular_ring]
enabled = true
severity = "error"
value = 0.125
inner_value = 0.15

[drills.min_via_annular_ring]
enabled = true
severity = "error"
value = 0.10

[drills.min_hole_size]
enabled = true
severity = "error"
value = 0.20

[drills.max_aspect_ratio]
enabled = true
severity = "warning"
max_ratio = 10.0

[drills.pth_to_copper]
enabled = true
severity = "error"
value = 0.25

[drills.npth_to_copper]
enabled = true
severity = "error"
value = 0.30

[drills.drill_to_drill]
enabled = true
severity = "error"
value = 0.25

[drills.drill_to_board_edge]
enabled = true
severity = "error"
value = 0.30

[drills.backdrill_to_copper]
enabled = true
severity = "error"
value = 0.25

[solder_mask]
ignore_tented_vias = true

[solder_mask.min_mask_expansion]
enabled = true
severity = "warning"
value = 0.05

[solder_mask.max_mask_expansion]
enabled = false
severity = "info"
value = 0.20

[solder_mask.exposed_non_pad_copper]
enabled = true
severity = "warning"

[silkscreen.to_pad]
enabled = true
severity = "warning"
value = 0.10

[silkscreen.to_drill]
enabled = true
severity = "warning"
value = 0.10

[silkscreen.to_board_edge]
enabled = true
severity = "info"
value = 0.15

[board.min_slot_width]
enabled = true
severity = "error"
value = 0.80

[board.copper_to_vscore]
enabled = true
severity = "warning"
value = 0.40

[options]
same_net_filtering = true
via_max_drill = 0.45
max_violations_per_rule = 500
arc_tolerance_nm = 100
```

All fields use `#[serde(default)]` against the `default` built-in preset so older or partial custom `.toml` files always load cleanly without failing when new rules are added in Milestone 3b.

### 4.2 Built-In Read-Only Presets

Three curated presets are compiled directly into `pcb-drc` (`PresetSource::BuiltIn`):

| Rule | `default`<br>**Default (Standard Fab)** | `fine_pitch_hdi`<br>**Fine-Pitch / HDI** | `ipc_class_3`<br>**IPC-6012 Class 3** |
|---|---|---|---|
| Copper Clearance (Outer / Inner) | `0.15 mm` (~6 mil) | `0.09 mm` (~3.5 mil) | `0.15 mm` |
| Copper to Board Edge / Cutout | `0.30 mm` | `0.20 mm` | `0.50 mm` |
| PTH Annular Ring (Outer / Inner) | `0.125 mm` | `0.075 mm` | `0.15 mm` |
| Via Annular Ring | `0.10 mm` | `0.075 mm` | `0.125 mm` |
| Min Hole Size | `0.20 mm` | `0.10 mm` | `0.20 mm` |
| Max Aspect Ratio | `10.0` (Warning) | `12.0` (Warning) | `8.0` (Warning) |
| PTH to Copper | `0.25 mm` | `0.15 mm` | `0.30 mm` |
| NPTH to Copper | `0.30 mm` | `0.20 mm` | `0.35 mm` |
| Drill to Drill | `0.25 mm` | `0.15 mm` | `0.30 mm` |
| Drill to Board Edge | `0.30 mm` | `0.20 mm` | `0.50 mm` |
| Backdrill to Copper | `0.25 mm` | `0.18 mm` | `0.30 mm` |
| Min Mask Expansion | `0.05 mm` (Warning) | `0.025 mm` (Warning) | `0.05 mm` (Warning) |
| Silkscreen to Pad / Drill | `0.10 mm` (Warning) | `0.05 mm` (Warning) | `0.15 mm` (Warning) |
| Silkscreen to Board Edge | `0.15 mm` (Info) | `0.10 mm` (Info) | `0.20 mm` (Info) |
| Min Slot Width | `0.80 mm` | `0.50 mm` | `0.80 mm` |
| Copper to V-Score | `0.40 mm` (Warning) | `0.30 mm` (Warning) | `0.50 mm` (Warning) |

### 4.3 Custom Preset Storage & Operations

- **Storage directory:** `<app_config_dir>/drc_presets/` (e.g. `%APPDATA%\gerberkit\drc_presets\` on Windows, matching `config.toml` via `directories::ProjectDirs`).
- **Discovery:** On startup and whenever the DRC Rules window opens, GerberKit scans `drc_presets/*.toml` and merges valid user presets after the 3 built-ins (sorted alphabetically by display name). Malformed `.toml` files are skipped with a non-fatal warning logged to the diagnostics/console rather than crashing.
- **Built-in protection:** Built-in presets are immutable. If the user edits any value while a built-in preset is selected, the top bar shows a `Modified` badge and offers:
  - **Save As New Preset…** (creates a new `.toml` in `drc_presets/` and switches to it), or
  - **Save / Save & Run DRC** (applies the modified deck to the current board/project without mutating the built-in preset).
- **Custom preset lifecycle:**
  - **New / Save As…**: Prompts inline for a name (and optional description), generates a safe filesystem slug (`<slug>.toml`, deduplicating with `-2`, `-3` if needed), and writes atomically (temp file + rename).
  - **Save** (on a modified custom preset): Overwrites its `.toml` atomically.
  - **Rename**: Updates `meta.name` (and optionally filename slug).
  - **Delete**: Confirmation prompt, then deletes `<slug>.toml` and falls back to `default`.
  - **Import `.toml`…**: Opens an `rfd` file picker, validates schema, copies into `drc_presets/` (prompting if name collides), and selects it.
  - **Export `.toml`…**: Writes the current draft deck to any user-chosen path via `rfd` save dialog (for sharing in a repo or with a fab house).
- **`.gbrjob` Seeding:** When the loaded board has non-empty `BoardSpecs::design_rules` (already parsed by `pcb-import::gbrjob`), the **`Seed from .gbrjob`** button maps `pad_to_pad_nm` / `pad_to_track_nm` / `track_to_track_nm` / `track_to_region_nm` / `region_to_region_nm` (minimum across entries, split by `Layers == "Outer"` vs. `"Inner"` if present), `min_ring_nm`, and `min_clearance_to_profile_nm` into the active draft and displays a brief inline summary of which values were populated.

### 4.4 `config.toml` & `.gkproj` Integration

- **`config.toml` (`[drc]` section):**
  ```toml
  [drc]
  default_preset_id = "default"
  ```
  New board loads start with `default_preset_id` (falling back to `"default"` if the custom preset was deleted).
- **`.gkproj` (optional `[drc]` section, backwards-compatible with `GKPROJ_SCHEMA_VERSION = 1`):**
  ```toml
  [drc]
  preset_id = "my_4layer_fab"
  # Optional inline deck stored only when the user customized rules for this board
  # without saving a named preset (or as a self-contained fallback if the preset is missing).
  custom_deck = { ... }
  ```

---

## 5. DRC Rules & Presets Window UI (`pcb-ui`)

Follows [GUI_STYLE_GUIDE.md](./GUI_STYLE_GUIDE.md) and mirrors `SettingsDialog` (`crates/pcb-ui/src/settings_dialog.rs`).

### 5.1 Entry Points

- **Menu bar:** `Tools → DRC Rules & Presets…` and `Tools → Run DRC` (`Ctrl+Shift+D`).
- **Diagnostics drawer (`DRC` tab):** `Rules…` button next to `Run DRC`.
- **Command Palette (`Ctrl+K`):** `"DRC Rules & Presets"` and `"Run DRC"`.

### 5.2 Window Layout

- Resizable OS tool window via `show_viewport_immediate` + `centered_tool_viewport_builder` (~780 × 540 pt, min `640 × 440 pt`, non-collapsible).
- **Buffered draft editing:** All edits mutate an in-memory `DrcRulesDraft` until the user clicks `Save` or `Save & Run DRC`. `Cancel`, window close (`×`), or `Escape` discards unsaved draft changes.
- **Input isolation:** Global canvas shortcuts are suppressed while the window is open.

```text
┌──────────────────────────────────────────────────────────────────────────────┐
│ DRC Rules & Presets                                                    [ × ] │
├──────────────────────────────────────────────────────────────────────────────┤
│ Preset: [ Default (Standard Fab) ▾ ]  [Built-in]                             │
│         [Save As…] [Rename] [Delete]   |   [Import…] [Export…] [From .gbrjob]│
├───────────────────┬──────────────────────────────────────────────────────────┤
│ [≡] Copper    3/3 │  Copper Clearances                                       │
│ [◎] Drills    9/9 │  ──────────────────────────────────────────────────────  │
│ [▣] Mask      2/3 │  [✓] Minimum Copper Clearance     [Error ▾]  [0.150 mm]  │
│ [T] Silk      3/3 │      Minimum gap between different nets / copper islands │
│ [▢] Board     2/2 │      [ ] Separate Inner Copper threshold                 │
│ [⚙] Options       │                                                          │
│                   │  [✓] Copper to Board Edge         [Error ▾]  [0.300 mm]  │
│                   │      Clearance from copper to outer board outline        │
│                   │      [ ] Separate Inner Copper threshold                 │
│                   │                                                          │
│                   │  [✓] Copper to Internal Cutout    [Error ▾]  [0.300 mm]  │
│                   │      Clearance from copper to milled interior cutouts    │
├───────────────────┴──────────────────────────────────────────────────────────┤
│ [Open Presets Folder]  [Reset Section]       [Cancel] [Save] [Save & Run DRC]│
└──────────────────────────────────────────────────────────────────────────────┘
```

### 5.3 Rule Row Ergonomics

- **Active unit editing:** Numeric inputs (`egui::DragValue`) edit in the active `DisplayUnit` (`mm`, `mil`, or `in`) with sensible step sizes (`0.005 mm` / `0.25 mil` / `0.0005 in`) and clamp at `>= 0`.
- **Outer / Inner split:** On `CopperDistanceRule` rows, checking `Separate Inner Copper threshold` reveals inline `Outer:` and `Inner:` inputs; unchecking collapses back to a single global value.
- **Disabled rules:** Unchecking a rule greys out its severity and numeric inputs (`add_enabled_ui(false, ...)`) while preserving its stored threshold.
- **Category badges:** Each left-rail category displays enabled count (e.g. `3/3`) in secondary text.
- **Primary CTA:** `Save & Run DRC` uses `widgets::primary_button` (disabled with tooltip *"Load a board to run DRC"* when no board is open); `Delete` uses `widgets::danger_outline_button`.
- **Both themes:** Verified in Dark and Light themes per [GUI_STYLE_GUIDE.md](./GUI_STYLE_GUIDE.md) §2.

---

## 6. Geometric DRC Engine (`pcb-drc::drc`)

### 6.1 Execution Model

```rust
pub struct DrcProgress {
    pub completed_checks: usize,
    pub total_checks: usize,
    pub current_stage: String,
}

pub fn run_drc(
    board: &Board,
    physical_netlist: Option<&PhysicalNetlist>,
    deck: &DrcRuleDeck,
    cancel: &AtomicBool,
    on_progress: impl Fn(DrcProgress) + Sync,
) -> Result<DrcReport, DrcError>;
```

- Pure, deterministic, side-effect-free, and parallelized via `rayon` across copper layers and independent rule checks.
- **Geometry foundation:** Reuses `pcb_geom::flatten::flatten_layer` (at `deck.options.arc_tolerance_nm`), `rstar` R-trees for broad-phase candidate pruning, and exact `i128` edge-to-edge distance predicates (`pcb_geom::distance`) for narrow-phase verification.
- **Same-net filtering:** When `deck.options.same_net_filtering` is `true`, copper islands on the same `PhysicalNetId` are skipped during copper-to-copper clearance checks. If a board has no extracted `PhysicalNetlist` yet, the background DRC worker runs `extract_physical_netlist` as Stage 0 before evaluating clearance rules.
- **Backdrill & drill-span awareness:** Drill-to-copper and annular-ring checks evaluate each `DrillHit` / `DrillSlot` strictly against the copper layers inside its `LayerSpan` (`ThroughHole`, `Blind`, `Buried`), trimming layers removed by any matching `Backdrill` layer.
- **Deterministic sorting:** Violations are sorted by `severity` (`Error` → `Warning` → `Info`), then `rule_id`, then `layer_idx`, then worst shortfall `(required_nm - measured_nm)` descending.

### 6.2 Violation & Report Data Model

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DrcRuleId {
    Drc001CopperClearance,
    Drc002CopperToBoardEdge,
    Drc003CopperToCutout,
    Drc010PthAnnularRing,
    Drc011ViaAnnularRing,
    Drc012MinHoleSize,
    Drc013MaxAspectRatio,
    Drc014PthToCopper,
    Drc015NpthToCopper,
    Drc016DrillToDrill,
    Drc017DrillToBoardEdge,
    Drc018BackdrillToCopper,
    Drc020MinMaskExpansion,
    Drc021MaxMaskExpansion,
    Drc022ExposedNonPadCopper,
    Drc030SilkToPad,
    Drc031SilkToDrill,
    Drc032SilkToBoardEdge,
    Drc040MinSlotWidth,
    Drc041CopperToVScore,
    // Milestone 3b (reserved):
    // Drc050MinTraceWidth, Drc051CopperSliver, Drc052AcidTrap, Drc053MinMaskBridge, Drc054MinSilkWidth
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DrcViolation {
    pub rule_id: DrcRuleId,
    pub category: DrcCategory,
    pub severity: DrcSeverity,
    pub title: String,
    pub detail: String,
    pub measured_nm: Option<i64>,
    pub required_nm: Option<i64>,
    pub layer_idx: Option<usize>,
    pub location_nm: PointNm,
    /// Exact closest-point witness segment between the two offending edges (drawn on canvas).
    pub witness_segment_nm: Option<(PointNm, PointNm)>,
    /// Optional `(layer_idx, prim_idx)` pairs highlighted on canvas when selected.
    pub affected_features: Vec<(usize, usize)>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DrcReport {
    pub preset_name: String,
    pub violations: Vec<DrcViolation>,
    pub checks_run: usize,
    pub capped_rules: Vec<DrcRuleId>,
    pub error_count: usize,
    pub warning_count: usize,
    pub info_count: usize,
    pub elapsed_ms: u64,
}
```

---

## 7. Results UI, Canvas Overlay & Inspector (`pcb-ui`)

### 7.1 Bottom Diagnostics Drawer (`Pre-Flight | DRC | Parse Warnings`)

- Adds a **`DRC`** tab to the existing collapsible bottom Diagnostics drawer (`crates/pcb-ui/src/app/layout/bottom_drawers.rs`).
- **Tab header strip:**
  - Active preset badge (e.g. `Preset: Default (Standard Fab)`).
  - `Run DRC` button (switches to `Cancel` + compact progress bar while running) and `Rules…` button (opens `DrcRulesDialog`).
  - Severity filter toggles (`Errors`, `Warnings`, `Info`) and Category filter dropdown (`All`, `Copper`, `Drills`, `Solder Mask`, `Silkscreen`, `Board`).
- **Empty / Stale states:**
  - Before first run: clean centered prompt (*"Run DRC to check clearances, annular rings, mask, and silkscreen against your active preset"*) with `Run DRC` and `Configure Rules…` buttons.
  - After board edits (layer transform, reload, format override): subtle amber *"Board changed since last DRC run — Re-run"* notice.
- **Violation table:** Monochrome data table with columns `Severity`, `Rule`, `Layer`, `Measured`, `Required`, `Delta`, `Location`. Clicking any row selects it (`ActiveSelection::DrcViolation(usize)`), pans/zooms the camera to `location_nm`, highlights `affected_features`, and opens details in the right Inspector.

### 7.2 Status Bar, Canvas Witness Overlay & Inspector

- **Status bar:** Compact DRC pill next to the Pre-Flight pill once DRC has run (e.g. `DRC: 0 errors` or `DRC: 3 errors, 2 warnings`), clicking it toggles the Diagnostics drawer directly to the `DRC` tab.
- **Canvas overlay (`viewport/overlays/annotations.rs`):**
  - Displays subtle severity-colored markers at violation locations while the `DRC` tab is active (matching Pre-Flight marker ergonomics).
  - For the selected violation, draws the exact `witness_segment_nm` gap bar with end-ticks and a compact measured-distance callout in the active unit.
- **Right Inspector (`panels/inspector/selections.rs`):**
  - Displays the selected `DrcViolation` card: rule title, severity badge, plain-language explanation, `Measured` / `Required` / `Shortfall` in active unit, layer chip, involved net names (when available), and right-click copy for coordinates and values.

---

## 8. Phased Implementation Plan

1. **Phase 1 — Rule Deck, Built-In/Custom Presets & Rules Window**
   - Implement `pcb-drc::rules` (`DrcRuleDeck`, TOML serialization with `mm`/`mil` conversion) and `pcb-drc::presets` (3 built-in presets, `drc_presets/` CRUD, Import/Export, `.gbrjob` seeding).
   - Wire `[drc]` into `config.toml` and `.gkproj`.
   - Build `DrcRulesDialog` in `pcb-ui` matching `SettingsDialog` layout and `GUI_STYLE_GUIDE.md`.
   - Add headless visual QA capture for `DrcRulesDialog` (Dark & Light) and unit tests for preset round-tripping and `.gbrjob` seeding.
2. **Phase 2 — Geometric DRC Engine (Milestone 3a)**
   - Implement `pcb-drc::drc` modules (`copper.rs`, `drills.rs`, `mask.rs`, `silk.rs`, `board` checks) with `≤ 100 nm` arc precision, `rayon` parallelism, `AtomicBool` cancellation, and witness segments.
   - Add clean-room synthetic unit tests covering every `DrcRuleId` (pass, fail, boundary, outer/inner split, `SMDef` vs. `CuDef`, tented vias, backdrills, same-net filtering).
3. **Phase 3 — Background Runner, Diagnostics `DRC` Tab, Canvas Overlay & Inspector**
   - Implement `app/drc_ops.rs` background worker with progress & cancel.
   - Add the `DRC` tab to the bottom Diagnostics drawer, status-bar pill, canvas witness segment overlay, and Inspector violation view.
   - Add headless visual QA captures for the `DRC` drawer and violation overlay.
4. **Phase 4 — Morphological & Offsetting Checks (Milestone 3b)**
   - Implement `min_trace_width`, `min_copper_sliver`, `acid_trap_angle_deg`, `min_mask_bridge`, and `min_silk_line_width` using `i_overlay` integer polygon offsetting and expose their controls in the existing `DrcRulesDialog` categories.
