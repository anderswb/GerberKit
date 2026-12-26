# GerberKit — Pick & Place (PnP) & Component Overlay Specification

**Status:** Implemented  
**Parent Document:** [SPEC.md](./SPEC.md)  
**Related:** [PARITY_AND_UX_SPEC.md](./PARITY_AND_UX_SPEC.md) (deferred from Workstream B)

---

## 1. Objective & Scope

This specification defines full Pick & Place (centroid / XY) import parity and world-space component body/refdes visualization across `pcb-ir`, `pcb-import`, `pcb-render`, and `pcb-ui`.

### In Scope
- RFC-4180 CSV, semicolon, tab, and whitespace-aligned PnP tokenizer with ISO-8859-1 fallback (`#9`, `#90`, `#91`).
- Multi-EDA layouts: Protel/Altium 11-column, KiCad CSV/`.pos`, gEDA `PcbXY` (`.xy`), Eagle `.mnt`/`.mnb`, and Allegro `!`/whitespace tables (`#10`, `#30`).
- Per-value unit suffixes and file-level unit directives (`#11`, `#68`).
- Per-row side splitting (`<name> (top)` / `<name> (bottom)`), 30% valid-row threshold, tolerant bad-rotation row skipping, and content-based PnP detection with binary guard (`#12`, `#31`, `#69`, `#92`).
- Rotated component body outlines (from `Pad X/Y` or imperial/metric chip codes), pin-1 markers, and mirror-safe world-space refdes labels (`#63`–`#67`).

### Clean-Room Invariant
- **Zero code, test files, or fixtures may be copied from any third-party GPL/copyrighted repository.** All parsers and regression fixtures must be written from scratch as minimal synthetic test strings in `crates/pcb-import/src/pnp.rs` / `crates/pcb-import/tests/`.

---

## 2. Data Model Extensions (`pcb-ir`)

Extend `ComponentMeta` in `crates/pcb-ir/src/meta.rs`:

```rust
pub struct ComponentMeta {
    pub rotation_udeg: Option<i32>,
    pub mount: Option<MountType>,
    pub mpn: Option<SymbolId>,
    pub value: Option<SymbolId>,
    pub footprint: Option<SymbolId>,
    pub height_nm: Option<i64>,
    /// Reference point (e.g., Altium `Ref X/Y`), if distinct from centroid `Mid X/Y`.
    #[serde(default)]
    pub ref_pos_nm: Option<PointNm>,
    /// Pin-1 pad position (e.g., Altium `Pad X/Y`), drives body size & pin-1 indicator.
    #[serde(default)]
    pub pad_pos_nm: Option<PointNm>,
    /// Inferred or explicit component body `(width_nm, height_nm)` in local unrotated frame.
    #[serde(default)]
    pub body_size_nm: Option<(i64, i64)>,
}
```

---

## 3. Tokenizer, Encoding & Multi-EDA Layouts (`pcb-import`)

Target modules: `crates/pcb-import/src/pnp.rs`, `crates/pcb-import/src/classify.rs`, `crates/pcb-import/src/loader.rs`.

### 3.1 RFC-4180 CSV / Semicolon Tokenizer & ISO-8859-1 Fallback (`#9`, `#90`, `#91`)

- Implement a streaming tokenizer supporting:
  - Auto-detected delimiter per file: comma `,`, semicolon `;`, tab `\t`, or whitespace-aligned columns (preserving existing Allegro/Protel `.txt` support).
  - Quoted fields `"..."` with escaped double quotes `""`, embedded delimiters, and trimmed outer whitespace.
- **Encoding (`#91`):** Attempt `std::str::from_utf8(bytes)` first; on `Utf8Error`, decode each byte as ISO-8859-1 (`bytes.iter().map(|&b| b as char).collect::<String>()`) so `µ`, `Ω`, `±`, `°` in component values/comments are preserved instead of becoming `U+FFFD`.

### 3.2 Supported Layouts (`#10`, `#30`)

Support header-name mapping first (case-insensitive normalized aliases), with positional fallbacks for header-less files:
1. **Protel / Altium 11-Column CSV/TXT (`#10`):** `Designator, Footprint, Mid X, Mid Y, Ref X, Ref Y, Pad X, Pad Y, Layer, Rotation, Comment` (both quoted CSV and whitespace-aligned).
2. **KiCad CSV / `.pos` (`#30`):** `Ref, Val, Package, PosX, PosY, Rot, Side` (and whitespace-aligned `.pos` with `### Module positions` header).
3. **gEDA `PcbXY` (`.xy`, `#30`):** 7-column CSV `RefDes, Description, Value, X, Y, Rotation, Side` (default unit `mil`, comment lines starting with `#`).
4. **Eagle `.mnt` / `.mnb` (`#31`):** Whitespace-separated `Ref X Y Rot Value Package` (side inferred from `.mnt` = Top / `.mnb` = Bottom).
5. **Allegro `!`-delimited / whitespace centroid files** (existing support preserved).

### 3.3 Per-Value Unit Suffixes & File-Level Units (`#11`, `#68`)

- Parse every numeric coordinate (`Mid X/Y`, `Ref X/Y`, `Pad X/Y`) with an optional trailing unit suffix (case-insensitive, optional space):
  `nm`, `um`/`µm`, `mm`, `cm`, `dm`, `m`, `km`, `mil`/`mils`/`th`, `cmil`, `dmil`, `in`/`inch`/`"`.
- Convert each value to exact `i64` nanometers using its explicit suffix when present; otherwise use the file-level unit.
- **File-Level Unit Detection (`#68`):** Recognize `# X,Y in <unit>` (gEDA), `## Unit = <unit>` (KiCad `.pos`), `* Data units = <unit>` (Allegro), and column header units (`Mid X (mm)`, `PosX (mil)`). Default unit: `mil` for gEDA `.xy`, `mm` for KiCad/generic CSV unless overridden in Import dialog.

### 3.4 Per-Row Side Splitting, 30% Threshold & Content Sniffing (`#12`, `#31`, `#69`, `#92`)

- **Per-Row Side Split (`#12`):** Parse the side column per row (`t`/`top`/`f`/`front`/`f.cu` → `Side::Top`; `b`/`bot`/`bottom`/`back`/`b.cu` → `Side::Bottom`). When a single PnP file contains both top and bottom components, `loader.rs` splits it into two `LayerRole::Component` layers: `<filename> (top)` (`Side::Top`) and `<filename> (bottom)` (`Side::Bottom`). Single-side (including bottom-only) files emit only that side's layer.
- **30% Valid-Row Threshold (`#69`):** Count non-empty, non-comment, non-header candidate rows. If fewer than 30% parse into valid components (or 0 parse), return `PnpParseError::LowYield` so `classify.rs` can fall back or emit a `WarningSeverity::Warning`.
- **Bad Rotation Tolerance (`#92`):** Log a `WarningCategory::Syntax` warning with line number and skip the affected row rather than aborting the whole file.
- **Content-Based Detection (`#31`):** Classify `.xy`, `.pos`, `*-pos.csv`, `.mnt`, `.mnb`, `.cpl`, and generic `.csv`/`.txt` files as `DetectedFileKind::PickAndPlace` when they pass the binary guard, lack Gerber/Excellon markers, and match refdes + centroid/header keywords.

---

## 4. Component Body Outlines, Pin-1 Markers & World-Space Refdes (`#63`–`#67`)

- **Body Sizing (`#63`, `#65`):**
  1. If `Pad X/Y` is present and distinct from `Mid X/Y`: compute body box from `2 * |pad - mid|` in local frame and mark Pin-1 toward `Pad X/Y`.
  2. Else if footprint matches imperial/metric chip codes (`0201`, `0402`, `0603`, `0805`, `1206`, `1210`, `1812`, `2010`, `2512`, or `C0805`/`R0603` prefixes): infer `(L, W)` in inches (`0805` → `0.08 × 0.05 in`).
  3. Else fallback to `1.2 × 0.8 mm` nominal body.
- **Rotated Geometry (`#64`, `#66`):** Emit strokes in the component layer rotated by `ComponentMeta::rotation_udeg`: rectangular body outline with pin-1 chamfer/bar (or circle with pin-1 ray for round/polar footprints) plus center crosshair.
- **World-Space Refdes Labels (`#67`):** Render reference designators (`R12`, `U4`, `C103`) as screen-space overlay text anchored at visible component centroids in `pcb-ui/src/viewport/overlays.rs`:
  - Auto-LOD: only draw when projected screen size `>= 18 px`, culled to viewport bounds via `rstar`.
  - Mirror-safe: always right-reading regardless of `Flip View (V)`.
  - Toggleable via the Companion Overlay controls (`Show Refdes Labels`, default `true`).

---

## 5. Verification Strategy

Write brand-new minimal synthetic unit tests in `crates/pcb-import/src/pnp.rs` covering:
- Quoted Altium 11-column CSV with `mil`/`mm` suffixes and escaped `""` comments.
- KiCad CSV and `.pos` whitespace format.
- gEDA `.xy` 7-column format with `# X,Y in mil`.
- Eagle `.mnt`/`.mnb` and ISO-8859-1 `µ`/`Ω` comments.
- Mixed Top/Bottom splitting vs. bottom-only files.
- `< 30%` valid-row rejection and bad-rotation single-row skip.
- Chip-code body inference (`0805`), `Pad X/Y` body sizing, and rotation transform.
