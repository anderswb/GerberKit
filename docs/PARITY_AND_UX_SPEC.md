# GerberKit — Format Parity & Workbench UX Specification

**Status:** Implemented  
**Parent Document:** [SPEC.md](./SPEC.md)  
**Scope:** Real-world Gerber/Excellon CAM parser parity, native `.gkproj` project files, per-layer transforms, and workbench UX improvements across `pcb-ir`, `pcb-import`, `pcb-drc`, `pcb-render`, and `pcb-ui`.

---

## Section Index
| Section | Lines |
|---|---|
| 1. Objective, Scope & Architectural Invariants | L24-L61 |
| 2. Data Model Extensions (`pcb-ir`) | L62-L276 |
| 3. Workstream A — Excellon / NC Drill & Rout Parser Parity | L277-L368 |
| 4. Workstream B — Pick & Place (PnP) Parser & Visual Overlay Parity | L369-L374 |
| 5. Workstream C — Gerber RS-274X / RS-274D Parser Parity | L375-L434 |
| 6. Workstream D — Native Project Files (`.gkproj`) & Transforms | L435-L551 |
| 7. Workstream E — Verified UI/UX & CAM Workbench Improvements | L552-L723 |
| 8. Verification & Test Harness Fixes | L724-L741 |
| 9. Appendix A — Complete Traceability & Triage Matrix | L742-L870 |

---

## 1. Objective, Scope & Architectural Invariants

This specification defines the implemented design for closing real-world Gerber and Excellon CAM parser gaps, adding native project persistence and per-layer manipulation, and resolving codebase-verified UI/UX and CAM-ergonomics issues in `pcb-ui`.

### 1.1 In Scope

1. **Data Model (`pcb-ir`):** New layer roles (`Cutout`, `KeepOut`), per-layer transforms (`LayerTransform`, baked on apply) and arbitrary negative inversion, unambiguous Gerber vs. Excellon coordinate format formatters, and format-agnostic parse statistics sidecars.
2. **Workstream A — Excellon / NC Drill & Rout Parser Parity (`pcb-import`):** Eliminate phantom drill hits; implement `G87`, `G32`/`G33`, `G93`, `M25`/`M01`/`M02` pattern replay, `M70`/`M80`/`M90` axis transforms, `TnnX..Y..`, rout-state reset, modal routing (`G00`/`G01`/`G02`/`G03`/`M14`), header/decimal/encoding tolerances, generic external tool tables, undefined-tool fallback sizing, and whole-file content sniffing.
3. **Workstream C — Gerber RS-274X / RS-274D Parser Parity (`pcb-import`):** `D4–D9`, `G04`/`G4` anywhere (including `%` inside comments), modal legacy transforms (`%IR`/`%MI`/`%SF`/`%AS`/`%IO`/`%RO`/`%IJ`/`%KO`) applied to aperture shapes and stroke widths, RS-274D detection with hairline dummy apertures, interpolation/EOF tolerances, macro scientific notation / omitted trailing args / exposure `2` (invert), `%IF` include files, full diagnostics, content sniffing, and clear-polarity bbox exclusion.
4. **Workstream D — Native Project Files (`.gkproj`) & Workbench Operations (`pcb-ir`, `pcb-geom`, `pcb-render`, `pcb-ui`):** Native TOML `.gkproj` save/load, per-layer transforms (translate/rotate/mirror/scale), arbitrary negative inversion, single-layer reload/unload, two-object per-layer alignment, marquee multi-select, center-to-center flash distance, `Inch` display unit, and Gerber/Drill code statistics reports.
5. **Workstream E — Verified UI/UX & CAM Workbench Improvements (`pcb-ui`, `pcb-drc`, `pcb-render`):** Embedded-viewport double-window fix (`UX-01`), unified modal backdrop (`UX-02`), persistent thin scrollbars (`UX-03`), button/toggle/naming/shortcut consistency (`UX-04`, `UX-06`, `UX-07`, `UX-08`), Light-theme canvas preset & black-band fix (`UX-09`), Pre-Flight severity unification + canvas markers + plain-language copy + inline fix (`UX-05`, `CAM-03`, `JR-08`, `Flow-2`), Import dialog right-docked drawers + live mini-preview + unambiguous `LZ`/`TZ` labels + Auto-fit highlighting + Advisor row-linking + Companion Files + multi-outline selector (`UX-10`, `CAM-01`, `CAM-02`, `CAM-07`, `CAM-08`, `CAM-09`, `JR-05–07`, `JR-10`, `Flow-1`), Top-preset @ 60% default view + origin datum + board W×H (`CAM-04`, `CAM-10`), Drills/Apertures/Nets/Layers/Inspector upgrades (`CAM-05`, `CAM-06`, `CAM-11`, `UX-11`, `JR-03`, `JR-04`, `JR-09`, `#100`), Diff toolbar replacement + New board name (`UX-12`, `JR-11`), Welcome quick-start + sample board + live Settings preview (`JR-01`, `JR-02`, `Flow-4`).

### 1.2 Explicitly Out of Scope (Deferred)

The following items from the initial parity and UX audits are **deliberately deferred** out of this specification:

| Deferred Capability | Source IDs | Reason / Target |
|---|---|---|
| Pick & Place (PnP) parser overhaul, CSV/Altium/KiCad/gEDA, body outlines & world-space refdes | `#9–#12`, `#30–#31`, `#63–#69`, `#90–#92` | Extracted to dedicated [PNP_SPEC.md](./PNP_SPEC.md) for later implementation. |
| Headless CLI (`pcb-cli`) & all CLI export flags | `#17`, `#97`, `#98` | Deferred to future Export & CLI specification (Milestone 4). |
| Image, Vector, Report & CAM Writers (PNG, PDF, SVG, PostScript, RS-274X, Excellon, layer merge, Sign-off Report HTML/PDF, Pre-Flight/Diff CSV) | `#18–#22`, `CAM-03` (export), `Flow-3` | Deferred to future Export & CLI specification. |
| Legacy / Niche Exports & Printing (ISEL NCP, gEDA PCB, DXF, native Print) | `#93–#96` | Non-goal / deferred. |
| Legacy TinyScheme (`.gvp`) project import/export | `#23` (`.gvp` format) | Replaced by native TOML `.gkproj` (Section 6.1). |
| Interactive CAM Geometry Editing (delete objects & re-save modified RS-274X) | `#72` | GerberKit remains a read-only inspection/verification workbench. |
| C ABI & programmatic IR mutation/writer API | `#76`, `#77` | Out of scope; Rust crates remain internal workspace libraries. |
| Strict CVE abort on unparseable PnP rotation | `#92` | GerberKit intentionally stays tolerant (skip row + warn) rather than aborting the file. |

### 1.3 Architectural Invariants & Split-on-Touch Guidance

- **Strict Layering:** `pcb-import`, `pcb-geom`, `pcb-drc`, and `pcb-diff` MUST NOT depend on `wgpu` or `egui`. All parsers normalize into `pcb-ir`. Shared 2D geometry (`i128` predicates, `i_overlay`, `rstar`, snapping, distance) lives exclusively in `pcb-geom`.
- **Integer Nanometer Precision:** All coordinates, dimensions, and transform translations remain exact `i64` nanometers (`PointNm`), rebased relative to `Board::board_origin_nm` before `f32` GPU upload.
- **Parallel Off-UI Parsing:** All file parsing, `.gkproj` loading, and single-layer reloads execute on `rayon` / background worker threads, never blocking `eframe::App::update`.
- **Format-Agnostic Core IR:** Wire-level quirks (Gerber G/D/M histograms, Excellon comment logs, `%IN`/`%LN`/`%PF`/`%IC`) live in typed sidecars attached to `Layer`, keeping core geometry structs clean.
- **No Regression of GerberKit Advantages:** Preserve Gerber X2/X3 attributes, nested `%AB`, explicit decimal coordinates, parenthesized macro expressions, exact convex-hull sweeps, Excellon X2 `; #@!`, mixed PTH/NPTH split, Allegro/PADS companion tables, Auto-fit scoring, trailing-zero inference, Allegro `M00` stepping, whitespace-aligned PnP tables, bottom-only PnP files, Revision Diff, Pre-Flight, Realistic 2D, and IPC-D-356.
- **Strict Clean-Room Rule:** NEVER copy any source code, test files, Gerber/Excellon fixtures, or data files from any third-party GPL/copyrighted repository. Every implementation and every regression test fixture MUST be written from scratch as minimal synthetic files/strings.

---

## 2. Data Model Extensions (`pcb-ir`)

### 2.1 `LayerRole::Cutout` & `LayerRole::KeepOut` (`CAM-07`)

Extend `LayerRole` in `crates/pcb-ir/src/layer.rs`:

```rust
pub enum LayerRole {
    // ... existing variants ...
    Outline { edge_plated: bool },
    /// Internal milled cutouts, slots, or routed tabs separated from the outer board profile.
    Cutout,
    /// Mechanical / routing / copper keep-out boundary (non-profile).
    KeepOut,
    // ...
}
```

- `LayerRole::uses_cosmetic_zero_width` MUST return `true` for `Cutout` and `KeepOut`.
- `LayerRole::is_physical_imaging_layer` returns `false` for both.
- `crates/pcb-import/src/allegro.rs`: Reclassify `BOARD GEOMETRY/CUTOUT` (and `NCROUTE`/`ROUT`/`SLOT` outline drawings when a distinct primary outline exists) to `LayerRole::Cutout` instead of `LayerRole::Outline`. Reclassify `ROUTE KEEPOUT` / `PACKAGE KEEPOUT` / `KEEPOUT` to `LayerRole::KeepOut`.
- `crates/pcb-import/src/profile.rs`: Reconstruct `BoardProfile::outer` exclusively from the designated primary `LayerRole::Outline` layer; merge closed loops from `LayerRole::Cutout` layers into `BoardProfile::cutouts`. Never allow a `Cutout` or `KeepOut` layer to overwrite `BoardProfile::outer`.
- `crates/pcb-ui/src/config.rs`: Add `cutout: [u8; 3]` (default `[230, 150, 60]`) and `keep_out: [u8; 3]` (default `[200, 95, 160]`) to `LayerColorsConfig`.

### 2.2 Per-Layer Transforms & Arbitrary Inversion (`#24`, `#25`, `#70`)

Add `LayerTransform` to `crates/pcb-ir/src/transform.rs` and attach it to `Layer`:

```rust
/// Non-destructive user-applied per-layer geometric transform.
/// Applied in order: Scale -> Mirror -> Rotate (around layer origin) -> Translate.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct LayerTransform {
    /// Translation in integer nanometers.
    pub translate_nm: PointNm,
    /// Rotation in microdegrees CCW (UI offers 0/90/180/270 presets + free angle).
    pub rotation_udeg: i32,
    /// Mirror mode (`None`, `X`, `Y`, `XY`).
    pub mirror: MirrorMode,
    /// Independent X/Y scale factors (default `1.0`, range `0.001..=1000.0`).
    pub scale_x: f64,
    pub scale_y: f64,
}

impl Default for LayerTransform {
    fn default() -> Self {
        Self {
            translate_nm: PointNm::ZERO,
            rotation_udeg: 0,
            mirror: MirrorMode::None,
            scale_x: 1.0,
            scale_y: 1.0,
        }
    }
}
```

Extend `LayerDisplay` in `crates/pcb-ir/src/layer.rs`:

```rust
pub struct LayerDisplay {
    pub color_rgb: [u8; 3],
    pub opacity: f32,
    pub visible: bool,
    /// Negative solder-mask resist film mode (`1 - coverage` clipped to `BoardProfile`).
    pub render_mask_film: bool,
    /// Arbitrary per-layer visual polarity inversion (renders dark as clear and vice versa
    /// within the board/layer bounds). Orthogonal to `file_polarity`.
    #[serde(default)]
    pub inverted: bool,
}
```

Extend `Layer` in `crates/pcb-ir/src/layer.rs`:

```rust
pub struct Layer {
    // ... existing fields ...
    #[serde(default)]
    pub transform: LayerTransform,
    #[serde(default)]
    pub parse_stats: Option<LayerParseStats>,
    #[serde(default)]
    pub legacy_meta: Option<LegacyGerberMeta>,
}
```

- `LayerTransform::is_identity(&self) -> bool` checks `translate_nm == ZERO`, `rotation_udeg == 0`, `mirror == None`, `(scale_x - 1.0).abs() < 1e-9`, `(scale_y - 1.0).abs() < 1e-9`.
- **Bake-on-Apply Strategy (Zero Shader / R-Tree Overhead):** Store `LayerTransform` on `Layer` for `.gkproj` persistence, UI display, and Reset. When the user applies a transform (or loads a `.gkproj` with a non-identity transform), bake the affine transform directly into the layer's `primitives` (and `apertures`/arc handedness) using a helper in `pcb-ir`/`pcb-import`, then rebuild only that layer's GPU mesh, R-tree, and `Board::recompute_bounds()`. On `Reset`, re-parse that single layer from disk (reusing §6.3 single-layer reload) and reset `Layer::transform = LayerTransform::default()`. This requires **zero** WGSL shader changes and **zero** inverse-transform logic in `pcb-geom` or `pcb-diff`.

### 2.3 Rectangular Aperture Holes (`#84`)

Rather than modifying `ApertureShape`, WGSL SDF shaders, and `pcb-diff` flattening, lower any standard Gerber aperture (`C`, `R`, `O`, `P`) with a two-parameter rectangular hole (`hx > 0` and `hy > 0`) directly into `ApertureShape::Macro(MacroGeometry)` during Gerber parsing in `crates/pcb-import/src/gerber.rs` (constructing the outer polygon and subtracting the centered `hx × hy` rectangle via `i_overlay`). Single-parameter round holes continue using the existing fast SDF path. This works automatically across `pcb-render`, `pcb-geom`, and `pcb-diff` with zero IR or shader changes.

### 2.4 Component Body & Pin-1 Geometry

*Deferred to [PNP_SPEC.md](./PNP_SPEC.md) §2.*

### 2.5 Unambiguous Coordinate Format Labels (`CAM-01`)

Because Gerber `%FSLA` means **leading zeros omitted** while Excellon `METRIC,LZ` means **leading zeros kept (trailing suppressed)**, `CoordinateFormat::short_label()` MUST NEVER be displayed as a bare `LZ`/`TZ` string in user-facing UI or parse logs.

Add explicit formatters to `CoordinateFormat` in `crates/pcb-ir/src/coords.rs`:

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormatDialect {
    Gerber,
    Excellon,
}

impl CoordinateFormat {
    /// Unambiguous compact badge, e.g. `"MM 3:5 (omit leading 0s)"` or `"IN 2:4 (keep leading 0s)"`.
    pub fn unambiguous_label(&self, dialect: FormatDialect) -> String { /* ... */ }

    /// Full human-readable description for popovers, tooltips, and parse logs.
    pub fn verbose_zero_mode(&self, dialect: FormatDialect) -> &'static str {
        match (dialect, self.zero_suppression) {
            (_, ZeroSuppression::None) => "No zero suppression (fixed width)",
            (FormatDialect::Gerber, ZeroSuppression::Leading) =>
                "Leading zeros omitted (Gerber FSLA)",
            (FormatDialect::Gerber, ZeroSuppression::Trailing) =>
                "Trailing zeros omitted (Gerber FSTA)",
            (FormatDialect::Excellon, ZeroSuppression::Leading) =>
                "Leading zeros omitted / trailing kept (Excellon TZ)",
            (FormatDialect::Excellon, ZeroSuppression::Trailing) =>
                "Trailing zeros omitted / leading kept (Excellon LZ)",
        }
    }

    /// Renders a live parse example, e.g. `"X012345 -> 12.345 mm"`, using the active display unit.
    pub fn sample_parse_preview(&self) -> (String, i64) { /* ... */ }
}
```

*Important semantic rule:* Internally, `ZeroSuppression::Leading` ALWAYS means **leading zeros are omitted** (so `"12345"` is right-aligned to the decimal digits), and `ZeroSuppression::Trailing` ALWAYS means **trailing zeros are omitted** (so `"12345"` is left-aligned to the integer digits). Excellon's `LZ` header keyword maps to `ZeroSuppression::Trailing` (trailing omitted, leading kept) and `TZ` maps to `ZeroSuppression::Leading` (leading omitted, trailing kept). Every UI popover and log message MUST state both the plain-English behavior AND the wire keyword in parentheses (e.g. `Leading zeros kept / trailing omitted (Excellon LZ)`), plus a live parsed coordinate example (`X012345 → 12.345 mm`).

### 2.6 Parser Statistics & Legacy Metadata Sidecars (`#32`, `#33`, `#85`, `#88`)

Add to `crates/pcb-ir/src/meta.rs` (or a new `crates/pcb-ir/src/stats.rs` re-exported from `lib.rs`):

```rust
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GerberCodeStats {
    /// Counts of every observed G-code (`G01`, `G02`, `G03`, `G04`, `G36`, `G37`, `G74`, `G75`, ...).
    pub g_codes: BTreeMap<u16, u64>,
    /// Counts of D01 (draw), D02 (move), D03 (flash), and per-aperture selection/usage.
    pub d01_count: u64,
    pub d02_count: u64,
    pub d03_count: u64,
    /// Per `ApertureId`: `(flash_count, draw_count, move_count)`.
    pub aperture_usage: BTreeMap<u32, (u64, u64, u64)>,
    /// Counts of M-codes (`M00`, `M01`, `M02`, ...).
    pub m_codes: BTreeMap<u16, u64>,
    pub unknown_codes: u64,
    pub error_count: u64,
    pub warning_count: u64,
    /// `true` if file lacked embedded `%AD` definitions and was rendered with RS-274D dummy apertures.
    pub is_rs274d: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DrillCodeStats {
    pub g_codes: BTreeMap<u16, u64>,
    pub m_codes: BTreeMap<u16, u64>,
    pub repeat_count: u64,
    pub detected_format_string: String,
    /// Per tool number `Tnn`: `(diameter_nm, hit_count, slot_count, route_count, finished_or_drill_note)`.
    pub tool_usage: BTreeMap<u32, DrillToolStats>,
    /// Captured `;` comments and `M45`/`M47`/`M97`/`M98` operator text, capped at 256 entries.
    pub comments: Vec<String>,
    /// Bookkeeping notes (`DETECT`, `ATC`, `VER`, `TCST`, spindle `S`, `AFS`, `BLKD`, `SBK`, `SG`).
    pub machine_notes: Vec<String>,
    pub error_count: u64,
    pub warning_count: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DrillToolStats {
    pub diameter_nm: i64,
    pub hit_count: u64,
    pub slot_count: u64,
    pub route_count: u64,
    pub total_slot_length_nm: i64,
    pub from_external_table: bool,
    pub synthesized_default: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum LayerParseStats {
    Gerber(GerberCodeStats),
    Drill(DrillCodeStats),
}

/// Legacy RS-274X metadata directives (`%IN`, `%LN`, `%PF`, `%IC`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LegacyGerberMeta {
    pub image_name: Option<String>,    // %IN
    pub plotter_film: Option<String>,  // %PF
    pub image_polarity_cmd: Option<String>,
    /// Per-primitive or active `%LN` level name interned via `SymbolId` (stored on `FeatureMeta::level_name`).
    pub level_names: Vec<String>,
}
```

Also add `pub level_name: Option<SymbolId>` to `FeatureMeta` (`#85`).

### 2.7 Pre-Flight & Parse Warning Severity Alignment (`UX-05`)

Ensure a single severity contract between `pcb-import` (`ParseWarning`) and `pcb-drc` (`PreflightFinding`):
- When `pcb-import` infers an Excellon format via `AutoBBox`, emit `WarningSeverity::Warning` (not `Info`), matching `PF017` (`PreflightSeverity::Warning`).
- Every Pre-Flight UI surface (banner, status-bar pill, drawer tab, drawer header) MUST compute counts from the exact same `PreflightReport::counts() -> (usize, usize, usize)` (`errors`, `warnings`, `infos`).

---

## 3. Workstream A — Excellon / NC Drill & Rout Parser Parity (`pcb-import`)

Target modules: `crates/pcb-import/src/excellon/{mod.rs, header.rs, body.rs, format.rs, tooltable.rs}` and `crates/pcb-import/src/lines.rs`.

### 3.1 Line-Ending Normalization (`#48`)

Before line-by-line scanning or line-number tracking in both `excellon.rs` and `gerber.rs`, normalize all line endings into a shared iterator:
- `\r\n` → single newline
- `\n\r` (legacy LF+CR) → single newline
- Standalone `\r` (classic Mac / older NC controllers) → single newline
- Line numbers reported in `ParseWarning::line` MUST reflect 1-based physical lines under this unified splitter.

### 3.2 Explicit Command Dispatch & Eliminating Phantom Hits (`#1`, `#62`, `#88`)

Replace the current fallback (`excellon.rs:1035` — any unmatched line containing `X` or `Y` emits a drill hit) with a strict command-dispatch table:

1. **Swallow-and-note machine codes (NEVER emit hits):**
   - G-codes: `G04` (dwell), `G07` (override current tool feed/speed), `G34`–`G48` (cutter compensation / vision / machine calibration), `G81`–`G84` (canned cycles / vision registration).
   - M-codes: `M45` (long operator message), `M47` (operator message), `M97` (canned text along X), `M98` (canned text along Y). Record the text payload into `DrillCodeStats::comments`.
   - Header/machine bookkeeping tokens (`#88`): `DETECT`, `ATC`, `VER`, `TCST`, `AFS`, `BLKD`, `SBK`, `SG`, and spindle speed `S<digits>` / feed `F<digits>` / retract `Z<digits>` / `H<digits>` / `C<digits>` outside tool defs. Record in `DrillCodeStats::machine_notes` and increment `g_codes`/`m_codes`.
2. **Coordinate-only lines:** Only emit a drill hit (in drill mode) or route segment (in rout mode) when the line begins with a valid coordinate axis (`X`, `Y`), `R` (repeat), `G00`–`G03`, `G05`, `G85`, `G87`, `G32`/`G33`, or `Tnn` followed by coordinates (`#7`).
3. **Unknown lines:** If a line starts with an unrecognized G/M code or garbage token, log a `WarningCategory::Syntax` warning with line number and skip it — NEVER treat stray `X`/`Y` characters inside unknown commands or comments as drill coordinates.
4. **Validation warnings (`#62`):**
   - Warn if file ends without `M30` or `M00`.
   - Warn if file parses with 0 hits and 0 routes.
   - Warn if a tool diameter is `<= 0` or `>= 10_000` (in file units).
   - Validate tool numbers in `1..=9998`; strip OrCAD trailing junk after `Tnn` (e.g., `T01F00S00` or `T10950` where `T` is followed by non-standard suffixes only if `> 9998` — warn and reject out-of-range tool numbers instead of silently truncating `T10950` to `T109`).
   - Log unknown header directives as `Info`/`Warning`.

### 3.3 Routed Slots (`G87`) & Routed Circles (`G32`/`G33`) (`#2`, `#3`)

- **`G87` (Routed Slot):** Syntax `G87X<x>Y<y>` (or with modal X/Y). Draws a routed slot (`Primitive::TraceSegment` with `FeatureKind::Slot` and active tool diameter) from `current_pos` to `(x, y)`, then updates `current_pos = (x, y)`. Increments `DrillCodeStats::g_codes[87]` and tool `slot_count` + `total_slot_length_nm`.
- **`G32` (CW Routed Circle) / `G33` (CCW Routed Circle):** Syntax `G32X<x>Y<y>A<r>` (or with `I`/`J` center offset or diameter/radius parameter per Excellon spec, specifying the circle center `X,Y` and radius `A` or current tool-to-center distance). Emit a full 360° `Primitive::TraceArc` (`start == end`, `center`, `clockwise = (code == 32)`, active tool diameter, `FeatureKind::Slot`). Update `current_pos`.

### 3.4 Zero Set (`G93`) & Pattern Record/Replay (`M25`/`M01`/`M02`) (`#4`, `#5`)

- **`G93X<x>Y<y>` (Zero Set):** Sets `zero_offset = PointNm::new(x, y)` (in raw parsed coordinates before `M70`/`M80`/`M90`). All subsequent absolute coordinates add `zero_offset`. Does NOT emit a drill hit.
- **Pattern Record & Replay (`M25` / `M01` / `M02X..Y..`):**
  - Maintain `pattern_recording: bool`, `pattern_buffer: Vec<PatternOp>` (capturing hits, slots, routes, `R` repeats, and active tool changes), and `pattern_origin: PointNm`.
  - `M25`: Starts recording (`pattern_recording = true`, clears `pattern_buffer`). Operations during recording are executed immediately AND appended to `pattern_buffer`.
  - `M01`: Ends pattern recording (`pattern_recording = false`).
  - `M02X<dx>Y<dy>` (and optional `M02` with `M70`/`M80`/`M90` step-and-repeat modifiers): Replays every operation in `pattern_buffer` translated by `(dx, dy)` (accumulating step offset across chained `M02` lines; bare `M02` without X/Y ends the pattern block and resets step offset). Does NOT emit a standalone phantom hit at `(dx, dy)`.
  - Support `R<count>X<dx>Y<dy>` repeat inside both normal body and recorded patterns; increment `DrillCodeStats::repeat_count`.

### 3.5 Axis Transforms (`M70`, `M80`, `M90`) (`#6`)

Maintain modal transform flags in Excellon body state (reset on `M02` pattern end or `M08` end-of-step):
- `M70`: Toggle/enable X↔Y axis swap (`swap_axes = true`).
- `M80`: Mirror X (`mirror_x = true`, negate X).
- `M90`: Mirror Y (`mirror_y = true`, negate Y).
Apply `(swap_axes, mirror_x, mirror_y)` consistently to every parsed coordinate `(x, y)` and arc offset `(i, j)` (flipping arc CW/CCW when an odd number of reflections/swaps is active).

### 3.6 Combined Tool Select + Coordinate & Rout-State Reset (`#7`, `#8`)

- **`T01X1234Y5678` (`#7`):** When parsing a `T<num>` token in the body, do NOT `continue` to the next line. Advance the line cursor past `T<num>` (and any inline `F`/`S`/`C` modifiers) and continue parsing remaining `G`/`X`/`Y` tokens on the same line so the hit/move executes with the newly selected tool.
- **Rout-State Reset on Tool Change (`#8`):** Whenever a new tool is selected via `T<num>` in the body, reset `rout_mode = false`, `tool_down = false`, `interp_mode = Drill`, and clear modal `I`/`J`/`A`.

### 3.7 Modal Routing, `G00` Tool-Down, `M14`, and Arc Edge Cases (`#51`, `#52`, `#53`, `#89`)

- **Modal `G01`/`G02`/`G03` (`#51`):** Track `rout_interp: RoutInterp` (`Linear`, `ArcCw`, `ArcCcw`) plus modal `last_i`, `last_j`, `last_a`. Bare `X..Y..` (or `X..Y..I..J..` / `X..Y..A..`) lines while `rout_mode && tool_down` continue using the active `rout_interp` and modal `I`/`J`/`A`.
- **`G00` with Tool Down (`#52`):** If `G00X..Y..` occurs while `tool_down == true`, emit a routed linear segment (`TraceSegment`) from `current_pos` to target instead of treating it as a rapid move; if `tool_down == false`, treat as a rapid move.
- **`M14` (`#53`):** Treat `M14` (Z-axis rout with depth control) identically to `M15` (`tool_down = true`).
- **Arc Radius `A` Edge Cases (`#89`):**
  - If `2 * |A| < chord_length`, emit a `WarningCategory::Syntax` warning and clamp `|A| = chord_length / 2` (semicircle).
  - If `start == end` with explicit `A > 0`, emit a full 360° routed circle (center offset by `A` perpendicular to tangent or per Excellon spec) and log a warning if ambiguous, rather than a zero-radius degenerate arc.

### 3.8 Header, Format & Syntax Tolerances (`#49`, `#50`, `#54–#61`)

- **Implicit Decimal in Tool Diameter (`#49`):** In `TnnC<val>`, if `<val>` contains neither `.` nor `,`, parse it using the active header `CoordinateFormat` (integer/decimal digits + zero suppression) rather than as a raw integer float.
- **Large Inch Diameter Heuristic (`#50`):** In `TnnC<val>` when units are `Inches`, if parsed diameter `>= 4.0 in` (4000 mil), divide by `1000.0` (interpreting as mils) and emit a `WarningCategory::InferredFormat` warning.
- **`ICI,ON` / `ICI,OFF` (`#54`):** Parse `ICI,ON` (incremental mode = `true`) and `ICI,OFF` (incremental mode = `false`) in header and body (case-insensitive, ignoring whitespace).
- **`M71` / `M72` in Body (`#55`):** Match `M71` (Metric) and `M72` (Inch) even with trailing comments or other tokens on the same line. Switching `M71`↔`M72` MUST switch BOTH `units` AND active digit format (defaulting Inch to `2:4`, restoring saved Metric digits e.g. `3:3`). If `M71` appears *after* tool definitions in a file that lacked a header `METRIC` directive, rescale previously defined inch-assumed tool diameters to millimeters and warn.
- **Trailing Text on Control Lines (`#56`):** Match `M48`, `%`, `M95`, `M30` as leading tokens (stopping before `;`, whitespace, or comments) instead of requiring exact whole-line equality.
- **`;FILE_FORMAT = N:M` (`#57`):** Parse case-insensitively with optional whitespace around `=` and `:` only inside the header (`in_header == true` or before first body coordinate); when present, mark `FormatOrigin::FileHeader` and disable `AutoBBox` override.
- **Tool Redefinition (`#58`):** Keep the **first** definition for a given `Tnn`; if redefined later with a different diameter, keep the first and emit a `WarningCategory::Syntax` warning (if identical, ignore silently).
- **`T0C..` in Header (`#59`):** Treat `T0` / `T00` (even with `C..`) as spindle unload, NOT a real tool — never insert tool `0` into the tool table.
- **Comma Decimal Separator (`#60`):** Accept `,` as a decimal separator in coordinates and tool diameters (`X1,5` → `1.5`, `C0,8` → `0.8`) when not separating named parameters like `METRIC,TZ`.
- **`FMAT,1` Rejection (`#61`):** Emit a `WarningSeverity::Error` diagnostic `"Excellon Format 1 (FMAT,1) is unsupported"` (still attempt best-effort parse or mark layer errored so it is never silently misparsed as Format 2).

### 3.9 External Generic Tool Table & Undefined Tool Default (`#26`, `#27`)

- **Generic Tool Table (`#26`):** Add `crates/pcb-import/src/excellon_tools.rs` (or submodule) parsing plain-text tool files with lines `T<nn> <diameter>[mm|in|mil]` (ignoring `#`/`;` comments, checking duplicate `Tnn` with warnings). Allow attaching an external tool file in the Import / Edit Stackup dialog (per drill layer or board-wide) and storing its path in `.gkproj`.
- **Undefined Tool Default Formula (`#27`):** When a body selects `T<n>` that is absent from the file header and external tool tables, look up the external table first; if still missing, synthesize diameter `(16 + 8 * n) mil` (clamped to `[16 mil, 500 mil]`), mark `DrillToolStats::synthesized_default = true`, and emit a `WarningCategory::ImplicitDrillTools` warning — NEVER assign diameter `0`.

### 3.10 Whole-File Excellon Sniffing & Binary Guard (`#28`, `#47`)

Update `crates/pcb-import/src/classify.rs`:
- **Binary Guard (`#47`):** Reject files containing NUL (`0x00`) or > 2% non-printable control bytes (outside `\t`, `\r`, `\n`, `0x20..=0x7E`, and valid UTF-8 / ISO-8859-1 high bytes) for Gerber, Excellon, and PnP auto-detection unless explicitly forced by the user.
- **Whole-File Excellon Sniffing (`#28`):** Do not restrict `M48` sniffing to the first 20 lines / 4 KB. Scan up to 64 KB (skipping leading `;` comment banners) and recognize header-less Excellon files that contain `T<digits>` + `X`/`Y` coordinates + (`%` or `M30` or `G85`) without `D01`/`D02`/`D03`/`*` Gerber terminators. Support `.exc`, `.txt`, `.nc`, `.cnc`, `.drd`, `.drl`, `.xln`, `.tap`, `.rou`.

---

## 4. Workstream B — Pick & Place (PnP) Parser & Visual Overlay Parity

*Deferred to [PNP_SPEC.md](./PNP_SPEC.md).* (Note: separating existing companion files from fabrication stackup in the Import dialog and Layers panel remains in scope under §7.6 `CAM-08`.)

---

## 5. Workstream C — Gerber RS-274X / RS-274D Parser Parity (`pcb-import`)

Target modules: `crates/pcb-import/src/gerber/{mod.rs, lexer.rs, extended.rs, commands.rs, transforms.rs}`, `crates/pcb-import/src/gerber_macro.rs`, `crates/pcb-import/src/classify.rs`.

### 5.1 Aperture Codes `D4–D9`, Undefined D-Code State & Bare Coordinates (`#13`, `#35`, `#36`)

- **`D4–D9` Selection (`#13`):** Allow any `D >= 4` (not just `D >= 10`) to select an aperture in `D<n>*` blocks. When `%ADD<4..=9>` or `D<4..=9>` is encountered, accept it and emit a `WarningCategory::Syntax` (`Info`/`Warning`) noting legacy D-code `< 10`.
- **Undefined D-Code State (`#35`):** Selecting an undefined `Dnn` MUST set `current_aperture = Some(SelectedAperture::Undefined(nn))` (clearing the previous valid aperture). Subsequent `D01` draws or `D03` flashes while `Undefined` are skipped with a rate-limited diagnostic (except in RS-274D mode, §5.4) instead of silently drawing with the previous aperture.
- **Bare Coordinates Before First D-Code (`#36`):** Initialize modal lamp state to `LampState::Off` (move). A coordinate block `X..Y..*` encountered before any `D01`/`D02`/`D03` updates `current_pos` as a move without drawing.

### 5.2 `G04`/`G4` Comments Anywhere & Whitespace Tolerance (`#14`, `#44`)

- **Block-Level `G04`/`G4` Scanner (`#14`):** Rewrite the block tokenizer so that whenever `G04` or `G4` (followed by non-digit or end-of-block) appears at the start OR mid-block (after another command), everything up to the next `*` is consumed as a comment — **including any `%` characters inside the comment** (never splitting an extended command on a `%` inside `G04 ...%...*`). If EOF is reached before `*`, log `"Unterminated G04 comment"`.
- **Whitespace After Command Letters (`#44`):** Skip ASCII spaces/tabs between axis/command letters (`X`, `Y`, `I`, `J`, `D`, `G`, `M`) and their numeric sign/digits (`X 100` → `X100`).

### 5.3 Modal Legacy Image Transforms (`#15`, `#78–#83`, `#86`)

Replace the post-hoc single-value transform pass in `gerber.rs` with a **modal 2D legacy transform state** tracked per object as commands appear:

- **`%MI` (Mirror Image), `%SF` (Scale Factor A/B), `%OF` (Offset A/B), `%AS` (Axis Select `AXBY` / `AYBX` / `BXAY` / `BYAX`):**
  - `%AS` (`#82`): Detect axis swap whenever `AY` or `BX` appears in either slot.
  - Apply modal `%MI`, `%SF`, `%OF`, `%AS` to every primitive emitted *after* the directive — transforming BOTH coordinates/arc centers AND flashed aperture shapes (including non-uniform `SF` scale on circle→ellipse/polygon, rectangle/obround width/height, macro polygons, and arc/line stroke widths).
  - `%LS` and `%SF` (`#86`): Compose `%SF` (image-level scale) with `%LS` (aperture-level scale) multiplicatively on aperture dimensions and positions.
- **`%IR` (Image Rotation, `#15`, `#83`) & `%RO` (Non-Standard Layer Rotation, `#81`):**
  - `%IR` accepts `0`, `90`, `180`, `270`; any other angle logs a `WarningSeverity::Error` (`#83`) and does not rotate.
  - `%RO<angle>*%` applies arbitrary CCW rotation in degrees to the image.
  - Apply `%IR`/`%RO` to BOTH primitive positions AND aperture shapes (rotating rectangles, obrounds, polygons, and macros).
- **`%IO` (Image Offset, `#80`):** Apply file-level image offset `A`/`B` to all coordinates in the layer.
- **`%IJ` (Image Justify, `#79`):** Store A/B justify mode (`L` lower-left, `C` center, or explicit offset). After parsing, compute the dark-object bbox and translate all layer primitives to satisfy `%IJ`.
- **`%KO` (Knockout, `#78`):** Support `%KOC` (clear/dark polarity) fixed-rectangle knockouts and border-from-bbox knockouts (`%KOD,border*%`) by emitting the corresponding `Clear`/`Dark` rectangular `Region` primitive at the point of invocation (or post-parse for bbox-relative knockouts).

### 5.4 RS-274D Detection & Hairline Dummy Apertures (`#16`)

- If a Gerber file completes parsing with **zero** `%AD` aperture definitions and at least one `Dnn` (`nn >= 4`) selection + `D01`/`D03` operation:
  - Flag `GerberCodeStats::is_rs274d = true` and emit a `WarningCategory::ZeroSizeAperture` warning: `"RS-274D file detected (no embedded aperture table); rendering undefined apertures as cosmetic hairlines"`.
  - Synthesize zero-diameter `ApertureShape::Circle { diameter_nm: 0, hole: None }` entries for each referenced `Dnn` and mark those primitives to render as cosmetic hairlines (`1.5 px` screen width) so the file is immediately visible instead of blank.

### 5.5 Interpolation, EOF & Include-File Tolerances (`#37–#39`, `#43`)

- **`G02`/`G03` Without `I`/`J` (`#37`):** If an arc draw (`D01`) in `G02`/`G03` specifies neither `I` nor `J` (and neither was explicitly given as 0 in the block), fall back to a straight `TraceSegment` (linear interpolation) and emit a `WarningCategory::Syntax` note instead of a degenerate zero-radius arc.
- **`G10`/`G11`/`G12` (`#38`):** Treat legacy 10×/0.1×/0.01× linear interpolation codes as switching interpolation mode back to `Linear` (like `G01`) with a `WarningCategory::Syntax` note, preventing stuck `G02`/`G03` arc mode.
- **`M00`/`M01` & Post-`M02` Data (`#39`):** Recognize `M00` and `M01` as valid EOF markers (no spurious `"Missing M02"` warning). If non-whitespace data follows `M02` (concatenated Gerber files), continue parsing to EOF and log an `Info` diagnostic.
- **`%IF<filename>*%` Include Files (`#43`):** Resolve relative to the parent Gerber file's directory (blocking path traversal outside the import root / archive), recursively parse up to a hard depth limit of **10**, and warn on missing files or exceeded depth.

### 5.6 Aperture Macro Enhancements (`#40–#42`)

In `crates/pcb-import/src/gerber_macro.rs`:
- **Omitted Trailing Parameters (`#40`):** For all macro primitives (`1`, `2`/`20`, `21`, `22`, `4`, `5`, `6`, `7`), fill omitted trailing optional parameters (such as rotation angle or hole diameter) with `0.0` instead of silently dropping the primitive.
- **Scientific Notation (`#41`):** Extend `parse_primary` to accept exponent notation (`1e-3`, `2.5E+2`) while guarding against the legacy `0X` multiplication operator (only consume `e`/`E` as exponent when followed by optional `+/-` and at least one digit).
- **Exposure `2` — Toggle / Invert (`#42`):** When evaluating macro primitives in order with `i_overlay`, map exposure `0` → boolean difference (clear), `1` → boolean union (dark), and `2` → boolean XOR (invert/toggle against accumulated macro geometry).

### 5.7 Diagnostics, Sniffing, Metadata & Clear-Polarity BBox (`#29`, `#34`, `#45–#47`, `#85`, `#87`)

- **Full Diagnostics (`#34`, `#45`, `#46`):** Replace silent `_ => {}` arms with structured `ParseWarning` emissions for: unknown `G`/`M`/`%` codes, unrecognized characters, invalid `D00`, out-of-range D-codes (`< 4` in `%AD` or `> 999_999`), `%FS` integer/decimal counts `> 6`, missing `L`/`T` in `%FS` (EagleCAD bug — default to `Leading` + warn), partial `%FS` (copy X digits to Y if Y omitted + warn), missing `%FS`/`%MO` (emit explicit parser warning), signed `I`/`J` in single-quadrant `G74`, `G37` without active `G36`, macro parse failure, and invalid `%IR` angle.
- **Whole-File Gerber Content Sniffing (`#29`):** Extend `classify.rs` beyond the first 4 KB literal check to recognize `%FSLI`, `%FSDA`, Eagle `%FSAX...`, `%FSLA`/`%FSTA`, `%MOIN`/`%MOMM`, `%ADD`, `%LP`, `%AM`, and RS-274D files (presence of `D01*`/`D02*`/`D03*` + `X`/`Y` digits + `*` terminators), supporting `.gbx`, `.grb`, `.gdo`, `.off`, etc.
- **Legacy Metadata (`#85`):** Capture `%IN` (image name), `%PF` (plotter film), `%IC`, and modal `%LN` (level name attached to `FeatureMeta::level_name`) and display them in Layer Info and Inspector.
- **Clear-Polarity BBox Exclusion (`#87`):** Exclude `Polarity::Clear` primitives when computing `Layer::bbox` so large clear knockout/erase frames do not inflate board extents or break `Fit View (F)`.

---

## 6. Workstream D — Native Project Files (`.gkproj`), Per-Layer Transforms & Workbench Operations

### 6.1 Native TOML Project File (`.gkproj`) (`#23`)

Add `crates/pcb-ui/src/project.rs` (or `crates/pcb-import/src/project.rs` for headless reuse) implementing versioned TOML project persistence.

```toml
schema_version = 1
board_name = "3305546-12 - rev B"
render_mode = "cam_xray"          # "cam_xray" | "realistic_2d"
origin_mode = "gerber_zero"       # "gerber_zero" | "board_lower_left" | "user_datum"
user_datum_nm = [0, 0]
external_tool_table = "tools.txt" # optional relative path

[[layers]]
path = "art/TOP.art"              # stored relative to .gkproj directory when possible
role = { Copper = { index = 1, side = "Top", kind = "Signal" } }
visible = true
opacity = 0.60
color_rgb = [220, 68, 55]
file_polarity = "Positive"
render_mask_film = false
inverted = false

[layers.format_override]          # omitted if using file header / companion
units = "Millimeters"
integer_digits = 3
decimal_digits = 5
zero_suppression = "Leading"

[layers.transform]                # omitted when identity
translate_nm = [0, 0]
rotation_udeg = 0
mirror = "None"
scale_x = 1.0
scale_y = 1.0
```

- **File Menu & Shortcuts:**
  - `File → New Project` (closes current board & resets session state)
  - `File → Open Project…` (`Ctrl+Shift+O`, `.gkproj` filter; also supports drag-and-drop of `.gkproj` onto the window)
  - `File → Save Project` (`Ctrl+S`) / `File → Save Project As…` (`Ctrl+Shift+S`)
  - Track `.gkproj` paths in `UserConfig::recent_imports` and display dirty indicator (`*`) in window title when layer order, visibility, colors, transforms, or overrides change after last save.
- **Path Resolution:** Resolve layer paths relative to the `.gkproj` file's parent directory first, falling back to absolute paths; if any referenced file is missing on open, report it in the Import / Parse Log drawer with a `"Locate Missing File…"` action.

### 6.2 Per-Layer Transforms (`#24`, `#25`)

Add a **"Layer Transform…"** action in the Layers panel context menu and `Layers → Transform Layer…` menu:
- **Controls:**
  - Translate `X` / `Y` (formatted and editable in active display unit `mm` / `mil` / `in`)
  - Rotate presets: `0°`, `90°`, `180°`, `270°` + custom angle input (degrees CCW)
  - Mirror toggles: `Mirror X`, `Mirror Y`
  - Scale `X` / `Y` (with `"Lock X/Y"` checkbox, default locked)
  - Scope selector: **`Active Layer`** | **`All Visible Layers`**
  - Buttons: **`Reset`**, **`Cancel`**, **`Apply`** (live preview on canvas while editing; Cancel reverts)
- **Visual Indicator:** Any layer with `!transform.is_identity()` shows a small transform badge/icon in the Layers row with tooltip summarizing offset/rotation/mirror/scale.
- **Persistence:** Stored in `Layer::transform` and serialized in `.gkproj`.

### 6.3 Arbitrary Negative Inversion, Single-Layer Reload & Unload (`#70`, `#71`)

- **Invert Layer (`#70`):** Add `"Invert Display (Negative)"` toggle in the Layers row right-click menu and `Layers` menu, toggling `LayerDisplay::inverted`. In `pcb-render/src/pipeline/cam_pass.rs`, when `inverted == true`, invert the stenciled layer coverage (`1.0 - alpha`) clipped to `BoardProfile` (or layer bbox if no profile exists). Distinct from `render_mask_film` (which is specific to negative solder masks).
- **Single-Layer Reload (`#71`):** Add `"Reload Layer from Disk"` (`F5` for active layer, plus right-click menu) that re-parses only that single source file on the background worker using its current `format_override`, `role`, `display`, and `transform`, then atomically swaps the `Layer` in `Board` and rebuilds only that layer's GPU mesh & R-tree.
- **Single-Layer Unload (`#71`):** Add `"Unload / Remove Layer"` in the Layers row right-click menu (with undoable confirmation if dirty) that removes the layer from `Board::layers`, recomputes bounds and drill/aperture stats, and updates GPU resources without reopening Edit Stackup.

### 6.4 Two-Object Per-Layer Alignment (`#73`)

Add `Tools → Align Layer by Two Objects…`:
1. User selects a reference feature (flash/pad/drill center `P_target`) on **Layer B** (locked target).
2. User clicks `"Align Another Layer to Selection"` (or enters Align mode) and clicks a matching feature (`P_source`) on **Layer A** (moving layer).
3. Computes `delta = P_target - P_source` (in exact `i64` nm), previews the shifted Layer A live on the canvas, and offers **`Apply to Layer A`**, **`Apply to All Visible Layers`**, or **`Cancel`**.
4. Adds `delta` to `Layer::transform.translate_nm`.

### 6.5 Marquee (Box) Multi-Select & Center-to-Center Flash Distance (`#74`, `#75`)

- **Marquee Multi-Select (`#74`):**
  - Holding `Shift + Left-Drag` on the canvas (when not in Ruler mode) draws a translucent selection rectangle.
  - On release, query `pcb-geom` R-trees across visible layers for all primitives intersecting the box (or fully enclosed when dragging left-to-right vs. intersecting right-to-left, or standard intersection with clear status hint).
  - Store `multi_selection: Vec<SelectedPrimitive>` in `GerberKitApp` and highlight all selected primitives with the cyan selection stroke.
  - **Inspector Aggregate View:** When `multi_selection.len() > 1`, the Inspector displays:
    - Count by primitive type (e.g., `14 Traces, 6 Flashes, 2 Drills`)
    - **Total trace/arc length sum** (in active display unit)
    - Combined bounding box (`W × H`, `Min X/Y`, `Max X/Y`)
    - Distinct layers & nets represented
- **Center-to-Center Flash / Drill Distance (`#75`):**
  - When **exactly 2** flashes/drills are selected (via `Shift+Click` second object or marquee of 2 items), automatically display a **"Selection Distance"** card in the Inspector AND offer `Tools → Measure Center-to-Center` showing exact `Center-to-Center D`, `ΔX`, `ΔY`, `Angle`, plus `Edge-to-Edge Gap` (reusing `pcb-geom/src/distance.rs`).

### 6.6 Display Units: `Inch` (`#99`)

Extend `DisplayUnit` in `crates/pcb-ui/src/config.rs`:

```rust
pub enum DisplayUnit {
    Mm,
    Mil,
    Inch,
}
```

- Add `inch_decimals: u8` (default `4`) to `UnitsConfig`.
- Add `nm_to_inch(nm: i64) -> f64` (`nm as f64 / INCH_NM as f64`) in `crates/pcb-ir/src/coords.rs`.
- Update the status-bar unit switcher (`mm` / `mil` / `in`) and `Settings → Units` so all coordinates, Inspector dimensions, drill tables, rulers, and board W×H format cleanly in `in` when selected (continuing to show active unit only per `GUI_STYLE_GUIDE.md` §1).

### 6.7 Gerber & Drill Code Statistics Reports (`#32`, `#33`)

Add a **"Code Statistics"** view accessible via `Tools → Gerber & Drill Code Report…` (and a `"Report"` button at the top of the Drills / Apertures panels):
- **Gerber Tab (`#32`):** Per-layer breakdown from `GerberCodeStats`:
  - G-code frequency table (`G01`, `G02`, `G03`, `G04`, `G36`, `G37`, `G74`, `G75`, …)
  - D-code summary (`D01` draws, `D02` moves, `D03` flashes) and M-code counts (`M00`, `M01`, `M02`)
  - Unknown code count, warning/error counts, RS-274D flag, `%IN`/`%PF` metadata
  - Per-aperture usage table showing **both Flash (`D03`) and Draw (`D01`) counts** plus totals
- **Drill Tab (`#33`):** Per-drill-layer breakdown from `DrillCodeStats`:
  - Detected format string (using unambiguous format label), `R` repeat count, G/M code frequency table
  - Per-**T-number** (`T01`, `T02`, …) usage table: diameter, hits, slots, routed segments, total slot length, source (Header / Companion / External / Synthesized Default)
  - Scrollable **Comment & Machine Note Log** (`;` comments, `M45`/`M47`/`M97`/`M98`, `DETECT`/`ATC`/`VER`)

---

## 7. Workstream E — Verified UI/UX & CAM Workbench Improvements

Every item below has been verified against `crates/pcb-ui/src/`. Pure screenshot-harness artifacts are excluded from UI changes and fixed in `capture.rs` (Section 8.2).

### 7.1 Modal Windowing, Embedded Fallback Fix & Backdrop Unification (`UX-01`, `UX-02`)

- **Fix `UX-01` (Double "Keyboard Shortcuts" Window):** In `crates/pcb-ui/src/app/modals.rs:112-131`, remove the nested `egui::Window::new("Keyboard Shortcuts")` inside the `ViewportClass::Embedded` fallback branch of `ctx.show_viewport_immediate(...)` — render contents directly inside `egui::CentralPanel::default().show(ctx, ...)` in both `Immediate` and `Embedded` branches (matching `settings_dialog.rs` and `import_dialog.rs`).
- **Windowing Strategy (`UX-02` + `GUI_STYLE_GUIDE.md` §5):**
  - **Keep Settings, Import / Edit Stackup, and Keyboard Shortcuts as OS tool windows** via `ctx.show_viewport_immediate(...)`, centered relative to the parent viewport with at least a `48 px` inset from screen edges when spawned.
  - **True In-Window Modals (Welcome, About, Confirmations):** Use `egui::Modal::new(...)` centered on the full main window with a unified `45%` translucent dark scrim (`Color32::from_black_alpha(115)`) painted on `Order::Middle` covering **all panels AND the `wgpu` canvas** uniformly in both Dark and Light themes.

### 7.2 Scrollbars & Overflow Affordances (`UX-03`)

- In `apply_theme` (`crates/pcb-ui/src/app/mod.rs`), configure `style.spacing.scroll`:
  - `floating = false` (or `floating = true` with `bar_width = 7.0`, `floating_allocated_width = 8.0`, `dormant_handle_opacity = 0.45`, `dormant_background_opacity = 0.15`) so overflowing `ScrollArea`s ALWAYS display a visible thin scrollbar handle even when not hovered.
- Apply `ScrollBarVisibility::VisibleWhenNeeded` consistently on: Settings pages, Keyboard Shortcuts modal, Import table, Layers tree, Command Palette list, Diff changes list, and Pre-Flight drawer.
- Add a subtle `12 px` bottom alpha-fade gradient painted over the bottom edge of `ScrollArea`s whenever `scroll_offset.y + viewport_h < content_h - 1.0`.
- Remember per-tab scroll offsets in Settings (`settings_dialog.rs`) and give Settings a comfortable default height (`660 px`) so common tabs fit cleanly.

### 7.3 Button Hierarchy, Toolbar States, Glossary Naming & Shortcuts (`UX-04`, `UX-06`, `UX-07`, `UX-08`)

- **Primary CTA Helper (`UX-04`):** Add `widgets::primary_button(ui, label)` and `widgets::danger_outline_button(ui, label)` in `crates/pcb-ui/src/widgets.rs` (zero hover/active expansion per `GUI_STYLE_GUIDE.md` §4).
  - Use `primary_button` for the single primary action in every dialog: `"Import Board"` / `"Apply Changes"`, `"Save & Apply"` (Settings), `"Apply"` (Format Popovers), `"OK"` (Welcome / About), `"Start Diff"`.
  - Style `"Reset All"` in Settings as `danger_outline_button` (red outline + red text, theme-aware) separated by a `ui.separator()` from `"Reset Section"`.
- **Toolbar Affordances (`UX-06`):**
  - Distinguish stateful toolbar toggles (`Grid (G)`, `Realistic (R)`, `Ruler (M)`) from primary CTAs using a subtle sunken/pressed border+tinted fill style (`widgets::toolbar_toggle_button`) rather than bright solid accent blue.
  - Append a small down-caret (`v` / Lucide `chevron-down` icon — avoiding missing Unicode glyphs) to the Realistic 2D finish selector (`Green · ENIG (Gold)`).
  - Keep the board title as plain text with a subtle file/board icon (never framed like a button).
- **Consistent Feature Glossary (`UX-07`):** Standardize labels across menus, toolbar, palette, and drawers:
  - Revision diff: **`Compare Revisions…`** (everywhere: `File` menu, `Tools` menu, Command Palette, toolbar)
  - Command search button: **`Command Palette (Ctrl+K)`** (consistent whether a board is loaded or empty)
  - Parse diagnostics: **`Parse Log`** (`Parse Log (N)` in tab/menu/status bar)
- **Uniform Right-Aligned Shortcuts (`UX-08`):** Replace all inline `[V]`, `[Ctrl+B]`, `[M]` brackets in `crates/pcb-ui/src/app/menu.rs` and `(F)`, `(V)` parentheses in `crates/pcb-ui/src/panels/palette.rs` with right-aligned grey shortcut text (using custom row layout for menu checkboxes/radios so they align identically with `Button::shortcut_text`).

### 7.4 Light Theme Polish, Light Canvas Preset & Contrast Audit (`UX-09`)

- **Remove Black Banner Bands (Confirmed Bug):** In `crates/pcb-ui/src/app/mod.rs:1450-1451`, replace `egui::Frame::NONE.inner_margin(Margin::symmetric(6, 3))` on the Pre-Flight banner container with `egui::Frame::NONE.fill(ctx.style().visuals.panel_fill).inner_margin(Margin::symmetric(6, 3))` so the `wgpu::Color::BLACK` clear color never bleeds through around the banner in Light theme.
- **Theme-Following Default Canvas Background:**
  - Add `CanvasBgPreset::AutoTheme` (default) alongside `Custom` in `AppearanceConfig` (`config.rs`).
  - When `AutoTheme` is active:
    - **Dark Theme:** Existing navy gradient `[8, 10, 14]` → `[16, 28, 48]`.
    - **Light Theme:** Crisp light drafting gradient `[244, 245, 247]` → `[230, 233, 238]` (`#F4F5F7` → `#E6E9EE`).
  - Users can still override with custom Solid or Gradient colors in `Settings → Appearance`.
  - Ensure `canvas_bg_is_dark` drives grid lines, ruler contrast, selection halos, and refdes label halos so overlays remain high-contrast on light canvas.
- **WCAG AA Contrast Audit (≥ 4.5:1):** Darken light-mode warning/advisor amber from `rgb(180, 95, 0)` / `rgb(161, 98, 7)` to `rgb(146, 64, 14)` (`#92400E`, contrast ~6.5:1 on white/light-grey) across `import_dialog.rs` and `panels/preflight.rs`.

### 7.5 Pre-Flight Severity Unification, Canvas Markers, Plain Language & Inline Fix (`UX-05`, `CAM-03`, `JR-08`, `Flow-2`)

- **Single Source of Truth & Banner Lifecycle (`UX-05`):**
  - Banner, status-bar pill, and drawer tab ALL read `(errors, warnings, infos)` from `PreflightReport::counts()`.
  - Status-bar pill is the persistent indicator (`1E 1W 1I` or `Pre-Flight OK`).
  - The top Pre-Flight banner appears automatically once after import (if `errors + warnings > 0`) and **auto-collapses into the status-bar pill after 6 seconds** (paused while hovered) or immediately on dismiss `×`, reclaiming canvas height.
- **Canvas Visual Markers (`CAM-03`):**
  - Selecting a Pre-Flight finding row in the drawer:
    1. Renders a **pulsing high-contrast ring + crosshair** at `finding.location_nm` on the canvas (`viewport.rs`), with a callout tag (`PF003`).
    2. For registration/extent findings (`PF003`, `PF004`), overlays a dashed bounding-box comparison of the board profile vs. the offending drill/layer extents.
    3. Offers a one-click **"Solo Layer"** toggle (or auto-solos on double-click / `"Jump to Location"`).
- **Expandable Check Checklist (`CAM-03`):**
  - Turn the `"20 checks run"` label into a clickable toggle that expands a compact pass/fail/skipped checklist of all `PF001`–`PF020` checks.
- **Plain-Language Copy & "Why It Matters" (`JR-08`):**
  - Add `pub plain_summary: &'static str` and `pub why_it_matters: &'static str` to each `PreflightFinding` rule in `crates/pcb-drc/src/preflight.rs` (e.g., for `PF003`: *"The drill holes appear much larger or smaller than the board outline — a fab house would drill holes in the wrong places."*).
  - Rename `"Fix NC Format"` action button to **`Fix Drill Units & Format…`**.
- **Inline Workbench Fix Flow (`Flow-2`):**
  - Clicking **`Fix Drill Units & Format…`** on a drill-format finding (`PF003`, `PF017`) opens a **docked side card next to the canvas** (rather than popping the full Import modal) containing the Drill Format editor (units, digits, zero suppression, live sample coordinate).
  - Clicking **`Apply & Re-Check`** re-parses only that drill layer on the worker thread, updates the canvas immediately, and re-runs Pre-Flight in-place so the user sees the finding turn green without leaving the workbench.

### 7.6 Import / Edit Stackup Dialog Overhaul (`UX-10`, `CAM-01`, `CAM-02`, `CAM-07`, `CAM-08`, `CAM-09`, `JR-05–07`, `JR-10`, `Flow-1`)

- **Full-Width Table + Right-Docked Inspector/Preview Pane (`UX-10`, `Flow-1`):**
  - Replace the top-stacked drawers (which squeezed the table down to 11 rows) with a horizontal split:
    - **Left (65% width):** Full-height file table with stretching `File` and `Layer Role` columns (eliminating empty right-side dead space).
    - **Right (35% width, resizable):** Tabbed / contextual side pane housing:
      1. **Live Mini-Preview (`Flow-1`, `CAM-02`):** Lightweight 2D `egui::Painter` preview (~80 lines) rendering the staged board outline contour/bbox and drill hit dots using the points already computed during `AutoBBox` staging (no pre-import copper rendering), displaying **alignment metrics** (`Hits inside outline: 98.7%`, `BBox ratio: 1.00×`). Updates immediately when a drill format is adjusted.
      2. **Advisor** / **Layer Info** / **Format Card** contextual views (never pushing the table down).
- **Unambiguous Format Labels (`CAM-01`):**
  - Use `CoordinateFormat::unambiguous_label(dialect)` and `verbose_zero_mode(dialect)` in table cells, Format popovers, and Parse Log.
  - Display a live parsed coordinate example inside the Format card (`Raw: X012345 → Parsed: 12.345 mm`).
- **Auto-Fit Visual Highlighting & Review Gate (`CAM-02`, `JR-07`):**
  - Render `Auto-fit*` cells in theme-aware amber with a warning icon (`!`) and per-row `"Confirm"` check toggle.
  - When unresolved `AdvisorLevel::Attention` items or unconfirmed `Auto-fit*` drill files exist, label the primary CTA **`Import Board (N to review)`** and show a concise inline 1-line confirmation banner/popover before proceeding (or let the user mark items reviewed).
  - When `"Import Board"` is disabled (0 files staged), show an inline hint / `.on_disabled_hover_text("Add at least one file to import")`.
- **Clickable Advisor Row-Linking (`JR-06`):**
  - Store `affected_file_indices: Vec<usize>` on each `AdvisorNote` in `crates/pcb-import/src/plan.rs`.
  - Clicking an Advisor item highlights and scrolls to all affected rows in the file table, which also display a small amber warning badge.
- **Multiple Board Outlines & Primary Outline Selector (`CAM-07`):**
  - When more than one staged file is classified as `LayerRole::Outline`, emit an `AdvisorLevel::Attention` note and display an inline radio selector: `Primary Outline: (o) Board_outline.art  ( ) Cutout.art` with a one-click `"Reclassify others as Cutout"` button.
- **Separate "Companion Files" Section (`CAM-08`):**
  - Partition the Import table into two visual sections:
    1. **Fabrication Stackup** (Copper, Mask, Silkscreen, Paste, Outline, Cutout, Drills — with stackup order arrows and polarity controls).
    2. **Companion Files** (Pick & Place, IPC-D-356 Netlist, `.gbrjob`, External Tool Tables, Readme/Drawings — NO stackup order arrows and NO Positive/Negative polarity buttons).
  - In the main **Layers panel**, move Pick & Place components out of `TOP SIDE` / `BOTTOM SIDE` into a dedicated **`OVERLAYS & COMPANIONS`** section with an eye toggle + `"Refdes"` label toggle.
- **Explicit File Polarity vs. Display Mode (`CAM-09`):**
  - In Import Layer Info and Format/Polarity tooltips, separate **`File Polarity`** (`Positive — openings drawn` / `Negative — material cleared`) from **`Canvas Display`** (`Resist film (inverted)` vs. `Raw film`).
- **Column Header Tooltips & Edit-Mode Copy (`JR-05`, `JR-10`):**
  - Add plain-English `.on_hover_text(...)` tooltips to every Import table column header (`Include`, `Order`, `File`, `Layer Role`, `Span`, `Polarity`, `Format`, `Format Source`, `Role Source`) and Polarity buttons.
  - In Edit Stackup mode (`is_edit_mode == true`), change footer copy from `"33 / 33 files selected for import"` to **`"33 / 33 files in board"`**.
  - Next to `"Auto-Sort Stackup"`, display a subtle status label: **`Auto-sorted`** or **`Manual order`**.

### 7.7 Viewport Defaults, Origin Datum, Board W×H & Shift+Click Solo (`CAM-04`, `CAM-10`)

- **Post-Import Default View (`CAM-10`):**
  - Change `AppearanceConfig::default_layer_opacity` from `0.85` to **`0.60`**.
  - Add `AppearanceConfig::default_load_preset: LoadLayerPreset` (`TopSide` default | `AllLayers`).
  - Under `TopSide` (default), on board import enable visibility for: `Top Copper (L1)`, `Top Solder Mask`, `Top Silkscreen`, `Outline` / `Cutout`, and `Drills`; keep inner/bottom layers unchecked (with one-click **`All`**, **`Top`**, **`Bottom`** preset buttons at the top of the Layers panel).
  - Add optional **"Outline-only unselected masks"** toggle (or subtle 35% opacity on mask layers in CAM X-Ray) so copper, ratsnest, and cyan selection halos (`2 px` stroke + dark/light contrast halo) stay clearly visible.
  - Add **`Shift+Click`** on a copper/mask/silk layer in the Layers panel for **"Solo + Adjacent"** (solos the clicked layer plus its immediately adjacent stackup neighbors and drills).
- **Origin Datum Selector & Board W×H (`CAM-04`):**
  - Add an origin dropdown in the status bar next to live `X / Y`: **`Origin: Gerber (0,0)`** | **`Board Lower-Left`** | **`Custom Datum`** (with `"Set Datum on Canvas…"` click action). Display coordinates relative to the active origin.
  - Display board dimensions (`W 92.4 × H 81.0 mm`, computed from `BoardProfile` or `Board::bbox`, formatted in active display unit) beside the board name in the top toolbar.

### 7.8 Left Rail, Layers Tree, Drills & Apertures, Nets & Inspector (`CAM-05`, `CAM-06`, `CAM-11`, `UX-11`, `JR-03`, `JR-04`, `JR-09`, `#100`)

- **Left Rail (`JR-03`):** Replace bare 3-letter `LAY`/`DRL`/`APR`/`NET` text buttons with **Lucide icons + compact labels** (`Layers`, `Drills`, `Apertures`, `Nets`) on a slightly wider rail (`56 px`) or horizontal icon+label tab strip at the top of the left drawer, keeping hover tooltips.
- **Layers Tree (`JR-04`, `CAM-05`):**
  - Display human-readable role labels by default (`Silkscreen · Top`, `Copper · L1`, `Drill · PTH (L1–L8)`), with a `"Compact badges"` toggle in the Layers header for users who prefer `GBR SS T` / `NC PTH`.
  - Replace the faint `"S"` solo column with a crisp high-contrast **target/crosshair Lucide icon** (visible in both Dark and Light themes) and tooltip `"Solo layer (Alt+Click) · Shift+Click for adjacent"`.
  - Add a `?` legend popover button in the Layers header explaining Solo, Film, Invert, and badge codes.
  - Show drill spans (`L1–L8`, `L1–L2 Blind`, `L3–L6 Buried`, `Backdrill L8–L6`) in the Layers tree AND in a new `Span` column in the Import table.
- **Drills Panel (`CAM-05`, `CAM-06`):**
  - Add a compact **Drill Span Stackup Bar** at the top of the Drills panel visualizing each drill file's vertical span across `L1..LN`, flagging any drill span that does not match valid copper layer indices.
  - Expand the Drills table columns: **`Tool`** (`T01`, …), **`Diameter`** (plus finished/drill note if available), **`Tol`** (if present), **`Type`** (`PTH`/`NPTH`), **`Span`** (`L1–L8` shown explicitly even for Through-Hole), **`Holes`**, **`Slots`** (auto-hidden when all rows have `0` slots), **`Slot Len`** (shown when slots exist), **`Aspect`** (`board_thickness / diameter` when `.gbrjob` thickness is available, amber highlight if `> 10:1`).
  - Add a **Summary Footer Row**: `Total: 931 (PTH 926 · NPTH 5)`.
  - Clicking a drill row highlights its hits AND temporarily dims non-drill layers to 25% opacity (toggleable / clears on deselect).
- **Apertures Panel (`CAM-11`):**
  - Provide a **flat sortable table** view (default, with a `"Group by Layer"` toggle): columns `D-Code`, `Shape`, `Size`, `Layer`, `Flashes (D03)`, `Draws (D01)` — sortable by any column, click row to highlight all instances.
- **Nets Panel & Inspector Sync (`CAM-11`):**
  - Unify selection state via `enum ActiveSelection { Primitive(usize), Multi(Vec<SelectedPrimitive>), Net(NetId), PreflightFinding(usize) }` so selecting a net in the Nets panel or a finding in Pre-Flight immediately updates the right-hand Inspector.
  - Classify auto-generated unnamed net patterns (`^N\d+$`, `^Net-\(`, `^NET_\d+$`, `^\$\d+$`) under **"Unnamed"** rather than **"Named"** in the Nets filter.
  - Add tooltip `"2 pins, 2 vias"` on the `(2p/2v)` count badge.
- **Inspector Polish & Extended Properties (`UX-11`, `JR-09`, `#100`):**
  - Move `"Polarity: Dark"` inside the **Geometry** card; tuck `"Draw #0"` behind a collapsible `"Advanced"` row.
  - Add explanatory tooltips on `"Tented / Masked"` (`"Via covered by solder mask"`), `"Access"` (`"Which side a bed-of-nails test probe can contact"`), and `"Polarity"`.
  - Hide the FPS counter from the status bar by default; expose `"Show FPS Counter (Debug)"` in `Settings → Viewport` (`ViewportConfig::show_fps: bool`, default `false`).
  - Add missing Inspector geometry details (`#100`):
    - **Arcs:** Start angle, end angle, sweep angle (`°`), and direction (`CW`/`CCW`).
    - **Regions:** Vertex count + expandable vertex coordinate list (capped/scrollable).
    - **Drilled Slots:** Exact slot length (center-to-center and overall).
    - **Macros:** Template name + expandable primitive breakdown list.
    - **Legacy Gerber:** `%LN` level name when present (`#85`).

### 7.9 Diff Mode Toolbar Replacement & Discoverability (`UX-12`, `JR-11`)

- **Discoverability (`JR-11`):**
  - Add **`File → Compare Revisions…`** (`Ctrl+D` or unassigned if conflicting) and a compact **`Compare`** button next to the board title in the main toolbar.
- **Swap Toolbars in Diff Mode (`UX-12`):**
  - While Diff mode is active, **replace** the standard top toolbar with a single, clean grouped **Diff Toolbar** (no double stacked toolbars):
    - **Boards:** `Old: <old_name>  <>  New: <new_name>` (`JR-11`, using ASCII/Lucide swap icon)
    - **View:** `Old` | `New` | `Overlay` | `Diff Only` | `Blink`
    - **Filter:** `+ Added` | `- Removed` | `= Unchanged`
    - **Tools:** `Align` | `Swap` | `Colorblind`
    - **Navigate:** `<  567 Δ  >` + **`Exit Diff`**
  - Add `.on_disabled_hover_text(...)` to every disabled control (e.g., `"Realistic 2D is unavailable during Revision Diff"`, `"All layer pairs are already visible"`, `"No per-layer display overrides to reset"`).
- **First-Use Coach Mark (`JR-11`):**
  - On the user's first Diff session (`UserConfig::seen_diff_coach_mark: bool`), show a single dismissible inline tip strip explaining `Overlay` (superimposed Old/New) vs. `Diff Only` (exact vector XOR changes) and `N`/`P` change navigation.

### 7.10 Welcome Screen, Sample Board & Live Settings Preview (`JR-01`, `JR-02`, `JR-10`, `Flow-4`)

- **Welcome Screen (`JR-01`):**
  - Keep `"Don't show this again"` unchecked by default (`show_welcome_on_startup: true`).
  - Add a compact 3-step quick start (**1. Import Gerbers/Drills → 2. Check Pre-Flight → 3. Compare Revisions**) and an **`Open Sample Board`** button loading a minimal built-in synthetic 2-layer demo board (~40 lines of inline Gerber + Excellon strings: outline, 4 pads + 2 traces, top mask, top silk, 4 drills).
  - Move the legal notice into a collapsible `"Notice & Disclaimer"` section.
- **Empty Workspace (`JR-02`):**
  - Show **`Open Sample Board`** alongside **`Import… (Ctrl+O)`** and the existing **`Recent`** list.
  - When `board.is_none()`, the Inspector panel displays `"No board loaded"` instead of `"Click any feature on the canvas…"`.
- **Live Settings Preview & Disabled Explanations (`Flow-4`, `JR-10`):**
  - Snapshot `saved_config: UserConfig` when opening Settings.
  - Visual changes (Theme, Canvas Background, Layer Opacity, Layer Colors, Diff Palette, Units) apply **immediately** to the live workspace as the user edits.
  - **`Save & Apply`** persists to `config.toml`; **`Cancel`** (or window close `×`) restores `saved_config` cleanly.
  - Remove redundant `"Apply ... to currently loaded board on Save"` checkboxes (since preview is live) — or where any option requires a loaded board, add an inline muted explanation `"Load a board to enable"`.

---

## 8. Verification & Test Harness Fixes

### 8.1 Clean-Room Synthetic Fixtures

**Zero code, test files, or fixtures are copied from third-party GPL/copyrighted repositories.** Minimal synthetic Gerber and Excellon regression tests live in `crates/pcb-import/tests/excellon_parity.rs` and `crates/pcb-import/tests/gerber_parity.rs` covering every P0/P1/P2 parser rule:
- **Excellon:** `G87`, `G32`/`G33`, `G93`, `M25`/`M01`/`M02` + `R` repeat, `M70`/`M80`/`M90`, `T01X..Y..`, rout-state reset, `M14`, `G00` tool-down, `M71`/`M72` rescale, `CR`-only line endings, comma decimals, generic tool table.
- **Gerber:** `D4–D9`, mid-block `G04` with `%`, modal `%IR`/`%MI`/`%SF`/`%AS`/`%IO`/`%RO`/`%IJ`/`%KO` on shapes, RS-274D hairline fallback, `G02`/`G03` without `I/J`, macro omitted params / scientific notation / exposure `2`, rectangular holes, `%IF` include recursion guard, clear-polarity bbox exclusion.

### 8.2 `capture.rs` Headless Screenshot Harness Fixes

Fix the 4 capture-harness artifacts discovered during verification so future UI reviews see accurate renders:
1. Move the simulated pointer to `(0, 0)` (off the menu bar) after pressing `Escape` at the end of the `dark` capture pass (`capture.rs:793-809`) so `"Help"` is never stuck highlighted in `light/*` captures.
2. Send a simulated `Event::PointerMoved` over the board canvas before capturing board views so the status bar shows real world coordinates instead of `X 0.000 Y 0.000`.
3. Capture `02_welcome_modal.png` with `show_welcome_on_startup: true` (matching real first-run defaults so `"Don't show this again"` is unchecked).
4. Label synthetic Pre-Flight QA fixtures clearly when `capture_show_sample_preflight()` injects a demo `PF003` finding.

---

## 9. Appendix A — Complete Traceability & Triage Matrix

### A.1 CAM Parser & Feature Parity Matrix (`#1`–`#100`)

| # | Pri | Feature | Disposition | Spec Section |
|---|---|---|---|---|
| 1 | P0 | Swallow unknown G/M lines with X/Y | **In Scope** | §3.2 |
| 2 | P0 | `G87` routed slot | **In Scope** | §3.3 |
| 3 | P0 | `G32`/`G33` routed circle | **In Scope** | §3.3 |
| 4 | P0 | `G93` zero set | **In Scope** | §3.4 |
| 5 | P0 | `M25`/`M01`/`M02` pattern record & replay | **In Scope** | §3.4 |
| 6 | P0 | `M70`/`M80`/`M90` axis transforms | **In Scope** | §3.5 |
| 7 | P0 | `T01X..Y..` on one line | **In Scope** | §3.6 |
| 8 | P0 | Tool change resets rout state | **In Scope** | §3.6 |
| 9 | P0 | PnP CSV with quoted fields (`""`) | **Deferred** | [PNP_SPEC.md](./PNP_SPEC.md) |
| 10 | P0 | Protel/Altium 11-column PnP | **Deferred** | [PNP_SPEC.md](./PNP_SPEC.md) |
| 11 | P0 | PnP per-value unit suffixes | **Deferred** | [PNP_SPEC.md](./PNP_SPEC.md) |
| 12 | P0 | PnP per-row side split into top/bottom | **Deferred** | [PNP_SPEC.md](./PNP_SPEC.md) |
| 13 | P0 | Gerber `D4`–`D9` apertures | **In Scope** | §5.1 |
| 14 | P0 | `G04`/`G4` comment anywhere (with `%`) | **In Scope** | §5.2 |
| 15 | P0 | Modal `%IR`/`%MI`/`%SF`/`%AS` on shapes & widths | **In Scope** | §5.3 |
| 16 | P0 | RS-274D detection & hairline dummy apertures | **In Scope** | §5.4 |
| 17–22 | P1 | CLI export, PNG/PDF/SVG/PS/RS-274X/Excellon/merge | **Deferred** | §1.2 |
| 23 | P1 | Project file (native `.gkproj` TOML; no `.gvp`) | **In Scope (`.gkproj`)** | §6.1 |
| 24 | P1 | Per-layer translate X/Y | **In Scope** | §2.2, §6.2 |
| 25 | P1 | Per-layer rotate/mirror/scale + active/visible | **In Scope** | §2.2, §6.2 |
| 26 | P1 | External generic drill tool table | **In Scope** | §3.9 |
| 27 | P1 | Undefined drill tool default `(16 + 8·n) mil` | **In Scope** | §3.9 |
| 28 | P1 | Whole-file Excellon content sniffing | **In Scope** | §3.10 |
| 29 | P1 | Whole-file Gerber content sniffing | **In Scope** | §5.7 |
| 30 | P1 | gEDA `PcbXY` (`.xy`) & KiCad CSV/POS | **Deferred** | [PNP_SPEC.md](./PNP_SPEC.md) |
| 31 | P1 | Content-based PnP detection | **Deferred** | [PNP_SPEC.md](./PNP_SPEC.md) |
| 32 | P1 | Gerber G/D/M code & D01+D03 aperture report | **In Scope** | §2.6, §6.7 |
| 33 | P1 | Drill G/M/T-number/comment report | **In Scope** | §2.6, §6.7 |
| 34 | P2 | Gerber parse diagnostics (silent `_ => {}`) | **In Scope** | §5.7 |
| 35 | P2 | Undefined D-code clears previous aperture | **In Scope** | §5.1 |
| 36 | P2 | Bare coordinates before first D-code = move | **In Scope** | §5.1 |
| 37 | P2 | `G02`/`G03` without `I`/`J` → linear | **In Scope** | §5.5 |
| 38 | P2 | `G10`/`G11`/`G12` → linear | **In Scope** | §5.5 |
| 39 | P2 | `M00`/`M01` EOF + continue after `M02` | **In Scope** | §5.5 |
| 40 | P2 | Macro omitted trailing parameters → 0 | **In Scope** | §5.6 |
| 41 | P2 | Macro scientific notation (`1e-3`) | **In Scope** | §5.6 |
| 42 | P2 | Macro exposure `2` (toggle/invert) | **In Scope** | §5.6 |
| 43 | P2 | `%IF` include file (max depth 10) | **In Scope** | §5.5 |
| 44 | P2 | Whitespace after command letter (`X 100`) | **In Scope** | §5.2 |
| 45 | P2 | Missing `%FS`/`%MO` warning + partial `%FS` | **In Scope** | §5.7 |
| 46 | P2 | `%FS` missing L/T EagleCAD warning | **In Scope** | §5.7 |
| 47 | P2 | Binary-content guard (Gerber, Drill, PnP) | **In Scope** | §3.10, §4.4 |
| 48 | P2 | `CR`-only and `LF+CR` line endings | **In Scope** | §3.1 |
| 49 | P2 | Drill diameter without decimal (`C0125`) | **In Scope** | §3.8 |
| 50 | P2 | Drill diameter `≥ 4 in` mil heuristic | **In Scope** | §3.8 |
| 51 | P2 | Modal `G01`/`G02`/`G03` + modal `I/J/A` | **In Scope** | §3.7 |
| 52 | P2 | `G00` with tool down → routed line | **In Scope** | §3.7 |
| 53 | P2 | `M14` = tool down (same as `M15`) | **In Scope** | §3.7 |
| 54 | P2 | `ICI,ON` / `ICI,OFF` incremental header | **In Scope** | §3.8 |
| 55 | P2 | `M71`/`M72` format switch + late rescale | **In Scope** | §3.8 |
| 56 | P2 | Trailing text on `M48`/`%`/`M95`/`M30` | **In Scope** | §3.8 |
| 57 | P2 | `;FILE_FORMAT = N:M` header-only whitespace | **In Scope** | §3.8 |
| 58 | P2 | Drill tool redefinition keeps first + warns | **In Scope** | §3.8 |
| 59 | P2 | `T0C..` unload ignored (no tool 0) | **In Scope** | §3.8 |
| 60 | P2 | Comma decimal separator (`X1,5`) | **In Scope** | §3.8 |
| 61 | P2 | `FMAT,1` rejected with error | **In Scope** | §3.8 |
| 62 | P2 | Drill validation warnings (no EOF, 0 hits, bad dia/T#) | **In Scope** | §3.2 |
| 63–67 | P2 | PnP Pad X/Y body, chip sizing, rotation, pin-1, refdes text | **Deferred** | [PNP_SPEC.md](./PNP_SPEC.md) |
| 68 | P2 | PnP default unit & `# X,Y in <unit>` | **Deferred** | [PNP_SPEC.md](./PNP_SPEC.md) |
| 69 | P2 | PnP `< 30%` valid-row rejection | **Deferred** | [PNP_SPEC.md](./PNP_SPEC.md) |
| 70 | P2 | Arbitrary per-layer negative invert | **In Scope** | §2.2, §6.3 |
| 71 | P2 | Single-layer reload & unload | **In Scope** | §6.3 |
| 72 | P2 | Delete selected objects & save RS-274X | **Deferred** | §1.2 |
| 73 | P2 | Align layer A onto layer B via 2 objects | **In Scope** | §6.4 |
| 74 | P2 | Marquee multi-select + aggregate properties | **In Scope** | §6.5 |
| 75 | P2 | Center-to-center distance between 2 flashes | **In Scope** | §6.5 |
| 76–77 | P2 | C ABI & programmatic IR writer API | **Deferred** | §1.2 |
| 78–83 | P3 | `%KO`, `%IJ`, `%IO`, `%RO`, `%AS` any slot, bad `%IR` error | **In Scope** | §5.3 |
| 84 | P3 | Rectangular hole in standard apertures | **In Scope** | §2.3 |
| 85 | P3 | `%IN`/`%LN`/`%PF`/`%IC` metadata | **In Scope** | §2.6, §5.7, §7.8 |
| 86 | P3 | `%LS` + `%SF` combined scale | **In Scope** | §5.3 |
| 87 | P3 | Clear-polarity excluded from layer bbox | **In Scope** | §5.7 |
| 88 | P3 | Drill machine bookkeeping notes (`DETECT`, `ATC`, …) | **In Scope** | §2.6, §3.2 |
| 89 | P3 | Drill arc `A` too small / `start == end` | **In Scope** | §3.7 |
| 90 | P3 | PnP semicolon delimiter | **Deferred** | [PNP_SPEC.md](./PNP_SPEC.md) |
| 91 | P3 | PnP ISO-8859-1 comment fallback | **Deferred** | [PNP_SPEC.md](./PNP_SPEC.md) |
| 92 | P3 | Abort PnP on bad rotation | **Deferred / Rejected** | [PNP_SPEC.md](./PNP_SPEC.md) |
| 93–98 | P3 | ISEL/gEDA/DXF/Print/CLI export options | **Deferred** | §1.2 |
| 99 | P3 | `Inch` display unit | **In Scope** | §6.6 |
| 100 | P3 | Inspector arc sweep, region vertices, slot len, macro parts | **In Scope** | §7.8 |

### A.2 Workbench UX Audit Matrix (38 Findings)

| ID | Verification Verdict | Key Codebase Finding | Disposition / Spec Section |
|---|---|---|---|
| **UX-01** | `CONFIRMED BUG` | `modals.rs:112-131` nests `egui::Window` inside `Embedded` viewport fallback | **Fix** — §7.1 |
| **UX-02** | `PARTIALLY TRUE` | OS tool windows are intentional (`GUI_STYLE_GUIDE.md` §5); modal backdrop inconsistency is real | **Keep OS windows + unify modal backdrop** — §7.1 |
| **UX-03** | `CONFIRMED GAP` | Floating scrollbars hide when unhovered; no bottom edge fade | **Fix** — §7.2 |
| **UX-04** | `CONFIRMED GAP` | Only Import/Apply uses accent CTA; Save/OK/Apply/Reset All lack hierarchy | **Fix** — §7.3 |
| **UX-05** | `CONFIRMED BUG` | Banner omits Info, pill shows E/W/I, drawer shows total; `InferredFormat` Info vs Warning mismatch | **Fix** — §2.7, §7.5 |
| **UX-06** | `PARTIALLY TRUE` | Toggle/finish-chip styling confirmed; board title is already plain text (not a button) | **Fix toggles & finish caret** — §7.3 |
| **UX-07** | `CONFIRMED GAP` | Divergent names for Diff, Command Palette, and Parse Log | **Fix** — §7.3 |
| **UX-08** | `CONFIRMED GAP` | Mixed right-aligned shortcuts vs `[bracket]` and `(paren)` shortcuts | **Fix** — §7.3 |
| **UX-09** | `PARTIALLY TRUE` | Dark canvas in Light mode, black banner bands (`app/mod.rs:1450`), & amber contrast confirmed; stuck `Help` highlight is a **`capture.rs` artifact** | **Fix 3 real issues** (§7.4) + **fix `capture.rs`** (§8.2) |
| **UX-10** | `CONFIRMED GAP` | Non-stretching Import table + top-stacked drawers shrink visible rows | **Fix** — §7.6 |
| **UX-11** | `PARTIALLY TRUE` | Floating polarity line & always-on FPS confirmed; "checkbox" is a **false positive** (white drill swatch) | **Fix polarity & debug FPS toggle** — §7.8 |
| **UX-12** | `PARTIALLY TRUE` | Stacked Diff toolbar & missing disabled reasons confirmed; active diff tooltips exist | **Fix** — §7.9 |
| **CAM-01** | `CONFIRMED BUG` | Bare `LZ`/`TZ` printed identically for Gerber & Excellon; no sample coord | **Fix** — §2.5, §7.6 |
| **CAM-02** | `PARTIALLY TRUE` | Plain `Auto-fit*` styling & no preview/confirm confirmed; `PF003` in capture #23 is a **synthetic capture fixture** | **Fix styling, preview & gate** — §7.6 |
| **CAM-03** | `CONFIRMED GAP` | No canvas marker/overlay on finding select; non-expandable `20 checks run` | **Fix** — §7.5 (report export deferred §1.2) |
| **CAM-04** | `PARTIALLY TRUE` | Stuck `0.000` cursor is a **`capture.rs` artifact**; ruler ΔX/ΔY **already exists**; origin datum & board W×H are real gaps | **Add datum & board W×H** (§7.7) + **fix `capture.rs`** (§8.2) |
| **CAM-05** | `PARTIALLY TRUE` | Blind/buried/backdrill parsing **already exists**; Import/Layers/Thru-Hole span display & stackup bar are real gaps | **Fix** — §7.8 |
| **CAM-06** | `PARTIALLY TRUE` | Row-click highlight **already exists**; T-number, tol, slot len, aspect, subtotals, hide-0-slots, dim-others are real gaps | **Fix** — §7.8 |
| **CAM-07** | `CONFIRMED BUG` | `CUTOUT` mapped to `LayerRole::Outline`; no `Cutout`/`KeepOut` roles or multi-outline warning | **Fix** — §2.1, §7.6 |
| **CAM-08** | `CONFIRMED GAP` | PnP staged inside stackup with Order/Polarity and inside TOP/BOTTOM SIDE | **Fix** — §7.6 |
| **CAM-09** | `PARTIALLY TRUE` | `"Film"` toggle **already exists**; File Polarity vs. Display wording is unclear | **Fix wording** — §7.6 |
| **CAM-10** | `CONFIRMED GAP` | All layers load at 85% opacity; no Top preset default or Shift+Click solo+adjacent | **Fix** — §7.7 |
| **CAM-11** | `CONFIRMED GAP` | Nets selection doesn't drive Inspector; `N\d+` in Named; no `(2p/2v)` tooltip; Apertures collapsed | **Fix** — §7.8 |
| **JR-01** | `PARTIALLY TRUE` | Disclaimer-only Welcome confirmed; pre-checked checkbox is a **`capture.rs` artifact** | **Add quick-start & sample** (§7.10) + **fix `capture.rs`** (§8.2) |
| **JR-02** | `PARTIALLY TRUE` | Recent boards list **already exists**; sample button & Inspector empty text are real gaps | **Fix** — §7.10 |
| **JR-03** | `PARTIALLY TRUE` | Rail tooltips **already exist**; 3-letter `LAY`/`DRL`/`APR`/`NET` without icons/labels confirmed | **Fix** — §7.8 |
| **JR-04** | `PARTIALLY TRUE` | Tooltips on `"S"`/badges/`"Film"` **already exist**; faint `"S"`, short codes only, & no `?` legend confirmed | **Fix** — §7.8 |
| **JR-05** | `PARTIALLY TRUE` | Cell tooltips on Format/Sources **already exist**; header & Polarity tooltips missing | **Fix** — §7.6 |
| **JR-06** | `CONFIRMED GAP` | Advisor notes are static text with no click-to-highlight/scroll linkage to rows | **Fix** — §7.6 |
| **JR-07** | `CONFIRMED GAP` | No review-count label/confirmation on `Import Board`; no disabled reason | **Fix** — §7.6 |
| **JR-08** | `CONFIRMED GAP` | Pre-Flight lacks plain-language summaries & "Why it matters" | **Fix** — §7.5 |
| **JR-09** | `CONFIRMED GAP` | No tooltips on Inspector terms; `Draw #` always shown | **Fix** — §7.8 |
| **JR-10** | `CONFIRMED GAP` | Unexplained disabled Settings options; `"import"` wording in Edit mode; no Auto-Sort status | **Fix** — §7.6, §7.10 |
| **JR-11** | `PARTIALLY TRUE` | Diff tooltips **already exist**; missing `File` menu/toolbar entry, New board name, & coach mark confirmed | **Fix** — §7.9 |
| **Flow-1** | `CONFIRMED GAP` | No visual mini-preview or alignment score in Import dialog | **Fix** — §7.6 |
| **Flow-2** | `CONFIRMED GAP` | Pre-Flight finding → canvas marker → inline fix → re-check disconnected | **Fix** — §7.5 |
| **Flow-3** | `CONFIRMED GAP` | No Sign-off Report or Diff CSV export | **Deferred** (Export skipped) — §1.2 |
| **Flow-4** | `CONFIRMED GAP` | Settings buffers edits until Save instead of live preview with Revert/Keep | **Fix** — §7.10 |
