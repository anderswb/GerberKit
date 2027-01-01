# ODB++ Importer Specification (`pcb-import`)

> **Status:** Draft v1 (Branch: `feat/odb-importer`)
> **Spec Reference:** ODB++Design Format Specification, Version 8.1 Update 3 (February 2021) — extracted in `reference/odb/docs-md/` (gitignored; see `reference/odb/README.md`).
> **Corpus:** 22 real-world ODB++ archives in `reference/samples/packages/` (KiCad, Cadence Allegro, Altium Designer, Siemens Xpedition; v6.3–v8.1).

---

## 1. Goals & Architectural Invariants

1. **Zero `pcb-render` churn:** Normalize all ODB++ geometry, stackup, drills, profile, components, and netlists directly into existing `pcb-ir` types (`Board`, `Layer`, `LayerRole`, `ApertureShape`, `Primitive`, `BoardProfile`, `ComponentMeta`, `LogicalNetlist`).
2. **Layering:** `pcb-import` never touches `wgpu`. Shared 2D polygon ops (`i_overlay`, loop normalization) use `pcb-geom`.
3. **Parallel & lossless:** Parse layers in parallel with `rayon` off the UI thread; preserve exact `i64` nanometers (`PointNm`), lossless `Contour` arcs, and non-fatal diagnostics (`Vec<Diagnostic>`).
4. **No panics on real-world quirks:** Every parser is tolerant of missing optional fields, trailing whitespace, `\r\n`/`\n` endings, legacy ODB++ v6/v7 files without `UNITS=`, and mixed-case paths.

---

## 2. Dependencies & Container Formats

### New Workspace Dependencies (Phase 1)
Add to workspace `Cargo.toml` and `crates/pcb-import/Cargo.toml` (run `cargo fetch` outside sandbox when adding):
- `flate2` — `.gz` / `.tgz` / `.tar.gz` decompression.
- `tar` — `.tar` / `.tgz` / `.tar.gz` archive reading.
- **Unix `.Z` (LZW compress):** Implement a small (~80–120 LOC) pure-Rust decoder in `odb/lzw.rs` (`0x1f 0x9d` magic, 9–16 bit variable-width LZW + block-mode clear code `256`). Required by real-world Allegro exports (`zaius-lv-card.odb.zip` has 18 `.Z` files).

### Supported Input Containers
1. Unpacked ODB++ directory (root or single-nested folder containing `matrix/matrix`).
2. `.zip` / `.odb.zip` archive (direct or nested directory; also detect `.tgz`/`.tar.gz` wrapped inside a `.zip` if present).
3. `.tgz` / `.tar.gz` / `.tar` / `.odb.tgz` archive.

### VFS Abstraction (`odb/vfs.rs`)
```rust
pub struct OdbVfs {
    /// Normalized lowercase relative paths (forward slashes, stripped root prefix) -> raw bytes.
    /// Transparently resolves `<path>`, `<path>.Z`, and `<path>.gz`.
}
```
- **Root detection:** Locate `matrix/matrix` anywhere in the archive/directory; strip its parent prefix as the ODB++ root.
- **Transparent decompression:** `vfs.read_text("steps/pcb/layers/top/features")` checks exact path first, then `.Z` (LZW decode), then `.gz` (gzip decode).
- **Line endings & encoding:** Normalize `\r\n`, `\n\r`, `\r`, `\n` via `crate::lines`; decode ASCII/Latin-1 lossily without panicking on high bytes in comments/attributes.

---

## 3. Core ODB++ Semantics & Coordinate Math

### 3.1 Units (Critical ODB++ Rule)
- **Coordinates** (`L`, `P`, `A`, `T`, `OB`/`OS`/`OC`, `stephdr`, `components`, `eda`):
  - `UNITS=MM` → `1 unit = 1_000_000 nm`
  - `UNITS=INCH` (default if `UNITS=` omitted in v6/v7 and `misc/info`) → `1 unit = 25_400_000 nm`
- **Standard symbol parameters & `P` resize factors:**
  - **1/1000 of the active unit!**
  - Under `UNITS=MM` (or trailing `M` on `$n` line) → **microns** (`1 unit = 1_000 nm`)
  - Under `UNITS=INCH` (or trailing `I` on `$n` line) → **mils** (`1 unit = 25_400 nm`)
- **Per-symbol override (`$n <name> [I|M]`):** Trailing `I` or `M` overrides the file's `UNITS=` for that symbol entry only (`docs-md/05-layer-entities.md`, p. 176).

### 3.2 Orientation (`orient_def` 0–9) → `ApertureTransform`
ODB++ pad/text rotation is **clockwise (CW)**; mirroring is **X-axis (`x -> -x`) applied AFTER rotation** (`docs-md/01-format-specification.md`, p. 36; `05-layer-entities.md`, p. 179).

`pcb-ir`'s `ApertureTransform` applies **Scale → Mirror → Rotate-CCW**. Using the exact algebraic identity $M_x \cdot R_{\text{cw}}(\theta) = R_{\text{ccw}}(\theta) \cdot M_x$:

| `orient_def` | ODB++ Meaning | `ApertureTransform.mirror` | `ApertureTransform.rotation_udeg` (CCW) |
| :--- | :--- | :--- | :--- |
| `0` / `1` / `2` / `3` | CW `0°` / `90°` / `180°` / `270°`, no mirror | `Mirror::None` | `0` / `-90°` (`270°`) / `180°` / `-270°` (`90°`) |
| `4` / `5` / `6` / `7` | CW `0°` / `90°` / `180°` / `270°`, then X-mirror | `Mirror::X` | `0°` / `+90°` / `+180°` / `+270°` |
| `8 <deg>` | CW `<deg>`, no mirror | `Mirror::None` | `(-deg).rem_euclid(360.0)` → microdegrees |
| `9 <deg>` | CW `<deg>`, then X-mirror | `Mirror::X` | `(+deg).rem_euclid(360.0)` → microdegrees |

*(Note: `orient_def` `8` and `9` represent ~67% of all pads in the 22-board corpus — required in Phase 2.)*

### 3.3 Polarity & Surfaces
- **Layer polarity (`matrix/matrix` `POLARITY=`):** `POSITIVE` → `FilePolarity::Positive`, `NEGATIVE` → `FilePolarity::Negative`.
- **Feature polarity:** `P` → `Polarity::Dark`, `N` → `Polarity::Clear`.
- **Surfaces (`S <polarity> <dcode> ... SE`):**
  - Contains one or more contours delimited by `OB <x> <y> <I|H>` ... `OE` (`OS` line segment, `OC <xe> <ye> <xc> <yc> <cw>` arc segment).
  - Islands (`I`) and Holes (`H`) may be nested (`Island A > Hole B > Island C`). Lower each surface into `PrimitiveKind::Region { contours }` preserving exact arc segments; handle island/hole nesting consistently with `pcb-geom::normalize` (even-odd / `i_overlay` boolean parity).
- **Arcs (`A` and `OC`):** When `start == end`, always a full 360° circle (`full_circle: true`); `cw == 'Y'` → `clockwise: true`.

---

## 4. `matrix/matrix` → `pcb-ir` Stackup & `LayerRole` Mapping

Parse `STEP { COL, NAME, ID }` and `LAYER { ROW, CONTEXT, TYPE, NAME, POLARITY, START_NAME, END_NAME, ADD_TYPE }` sorted by `ROW`:

| ODB++ `TYPE` | `CONTEXT` | Mapped `LayerRole` | Notes |
| :--- | :--- | :--- | :--- |
| `SIGNAL` | `BOARD` | `LayerRole::Copper { index, side, kind: Some(Signal) }` | Assign 1-based copper `index` in `ROW` order; first = `Top`, last = `Bottom`, middle = `Inner`. |
| `POWER_GROUND` | `BOARD` | `LayerRole::Copper { index, side, kind: Some(Plane) }` | Included in copper `index` numbering; `POLARITY=NEGATIVE` preserved in `FilePolarity`. |
| `MIXED` | `BOARD` | `LayerRole::Copper { index, side, kind: Some(Mixed) }` | Included in copper `index` numbering. |
| `SOLDER_MASK` | `BOARD` | `LayerRole::SolderMask { side, index }` | Infer `Top`/`Bottom` from position relative to copper stack (above L1 = Top, below Ln = Bottom) + name fallback. |
| `SOLDER_PASTE` | `BOARD` | `LayerRole::Paste { side }` | Same stack-position + name side inference. |
| `SILK_SCREEN` | `BOARD` | `LayerRole::Silkscreen { side, index }` | Same stack-position + name side inference. |
| `DRILL` | `BOARD` | `LayerRole::Drill { plated, mixed_plating, span, kind: Drill }` | Resolve `START_NAME`/`END_NAME` against copper layer names → `ThroughHole` / `Blind` / `Buried`. Check `tools` `TYPE=PLATED|NON_PLATED|VIA` & `.drill` attr; split mixed PTH/NPTH. |
| `ROUT` | `BOARD` | `LayerRole::Drill { plated: false, span, kind: Rout }` | Or `LayerRole::Cutout` if non-plated internal milling; start with `DrillLayerKind::Rout` + `DrillSlot`. |
| `COMPONENT` | `BOARD` | `LayerRole::Component { side, layer_index }` | `comp_+_top` / `comp_+_bot` (parsed in Phase 5 into `ComponentMeta`). |
| `DIELECTRIC` | `BOARD` | *(Stackup metadata only; no graphic layer)* | Skip graphic import; retain for stackup thickness/material metadata. |
| `DOCUMENT`, `MASK`, `MISC` | `MISC` or `BOARD` | `LayerRole::Drawing(DrawingKind::Other)` | Imported as optional/unchecked by default in `ImportPlan` unless user enables. |

---

## 5. Phased Implementation Roadmap (Token-Budgeted)

Each phase is scoped to **1 focused AI session** with crate-scoped verification (`cargo check/clippy/test -p pcb-import --offline`). Start a fresh conversation (or `/compact`) between phases.

### Phase 1 — Container VFS, Compression, & Matrix/Step Metadata
- **Files:** `crates/pcb-import/src/odb/{mod.rs, lzw.rs, vfs.rs, structured.rs, matrix.rs}`
- **Deliverables:**
  - `Cargo.toml` + `crates/pcb-import/Cargo.toml`: add `flate2`, `tar` (run `cargo fetch` outside sandbox).
  - Pure-Rust Unix `.Z` LZW decoder (`lzw.rs`) with unit tests.
  - `OdbVfs` supporting directory, `.zip`, `.tgz`/`.tar.gz`/`.tar`, nested `.tgz` inside `.zip`, and transparent `.Z`/`.gz` file reads.
  - Structured text parser (`KEY=VAL` + `SECTION { ... }`), `misc/info`, `matrix/matrix`, `stephdr` (units, datum, `STEP-REPEAT` records).
  - `LayerRole` & drill-span resolution from `matrix/matrix`.
- **Verification:** Unit tests + `reference` test opening all 22 local ODB++ archives and asserting non-empty steps, copper stackup, and valid `LayerRole`s.

### Phase 2 — Standard Symbols, Features (`L`/`P`/`A`/`S`), Profile & Drills
- **Files:** `crates/pcb-import/src/odb/{symbols.rs, features.rs, profile.rs, drill.rs}`
- **Deliverables:**
  - Standard symbol parser & lowering (`symbols.rs`) covering Appendix A (`r`, `s`, `rect`, `rect...xr/xc`, `oval`, `oval_h`, `di`, `oct`, `hex_l`/`hex_s`, `donut_r`/`donut_s`/`donut_sr`/`donut_rc`/`donut_o`, `thr`/`ths`/`s_ths`/`s_tho`/`sr_ths`/`rc_ths`/`rc_tho`/`o_ths`/`oblong_ths`, `el`, `tri`, `bfr`/`bfs`, `hole`, `moire`, and stencil shapes `hplate`/`rhplate`/`fhplate`/`radhplate`/`dshape`/`cross`/`dogbone`/`dpac`). Emit `ApertureShape::Circle/Rectangle/Obround/Polygon` where exact, and `ApertureShape::Macro(MacroGeometry)` for parametric/holed/thermal shapes.
  - Feature file parser (`features.rs`): `UNITS=`, `$n` (with `I`/`M` overrides), `@n`/`&n` attribute lookup tables, `L` (round/square cap), `P` (including `-1 <sym> <resize>` and `orient_def` 0–9), `A` (CW/CCW + 360°), `S` (`OB`/`OS`/`OC`/`OE`/`SE` islands & holes).
  - Step `profile` → `BoardProfile` (`ProfileSource::Explicit`, outer + cutouts).
  - Drill & rout layer parser (`drill.rs`): `tools` file (`TYPE`, `FINISH_SIZE`, `DRILL_SIZE`) + `.drill` feature attribute → `DrillHit` / `DrillSlot` + mixed PTH/NPTH splitting.
- **Verification:** Unit tests for unit scaling, `orient_def` 0–9 math, standard symbols, surfaces; integration test parsing all 22 local archives with 0 panics and non-empty bboxes.

### Phase 3 — `ImportPlan`, Loader, UI & CLI Wiring *(First End-to-End Milestone)*
- **Files:** `crates/pcb-import/src/loader/{mod.rs, sources.rs}`, `crates/pcb-import/src/plan.rs`, minimal `crates/pcb-ui/src/import_dialog/` & `crates/pcb-cli/` wiring.
- **Deliverables:**
  - Auto-detect ODB++ in `stage_paths` (directory, `.zip`, `.tgz`, `.tar.gz`) and `stage_raw_files`.
  - Populate `ImportPlan` with matrix-ordered layers, EDA provenance (`misc/info`), step selection (default primary board step; expose selector when >1 step), and `CONTEXT=BOARD` vs `MISC` default visibility.
  - Parallel (`rayon`) layer parsing in `load_board_from_plan`.
  - Support `.tgz`/`.tar.gz` in file-open filters (`pcb-ui` + `pcb-cli`).
- **Verification:** All 22 local ODB++ boards load, render, diff, and run Pre-Flight & DRC in `gerberkit` and `pcb-cli`. Run full `.\scripts\ci.ps1` gate.

### Phase 4 — User-Defined Symbols, Stroke Text (`T`), Barcodes (`B`), & Step-and-Repeat
- **Files:** `crates/pcb-import/src/odb/{user_symbols.rs, text.rs, step_repeat.rs}`
- **Deliverables:**
  - Recursive `symbols/<name>/features` parser (with cycle guard) → `MacroGeometry` / `BlockDef` + `BlockInstance`.
  - `fonts/standard` stroke font parser + `T` text record lowering to `TraceSegment`s; `B` barcode rendering/fallback.
  - `stephdr` `STEP-REPEAT` array instancing (`X`, `Y`, `DX`, `DY`, `NX`, `NY`, `ANGLE`, `FLIP`, `MIRROR`) for panelized ODB++ jobs.
- **Verification:** Visual & geometry tests on `designodb_rigidflex.zip` (123 user symbols) and `TI_ODB_SK-AM62B` (22 user symbols) + synthetic `T`/`B`/`STEP-REPEAT` fixtures.

### Phase 5 — Components, Logical Netlist (`eda/data` & `cadnet`), & Optional Metadata
- **Files:** `crates/pcb-import/src/odb/{components.rs, eda.rs, netlist.rs}`
- **Deliverables:**
  - `comp_+_top` & `comp_+_bot` `components` files → `ComponentMeta` (RefDes, part/package, value, rotation, mirror, side, toeprint/pin locations, body outline from `eda/data` `PKG`).
  - `eda/data` (`NET`, `SNT`, `FID`, `PKG`, `PIN`) + `netlists/cadnet/netlist` → `LogicalNetlist` + per-primitive net/pin `MetaId` attachment (lights up Nets browser, net highlighting, and `pcb-drc` physical-vs-logical verification).
  - Optional `matrix/stackup.xml` & `steps/<step>/zones` enrichment.
- **Verification:** Netlist & component tests across all 22 local archives (all 22 have `eda/data`, `cadnet`, and `components`). Full `.\scripts\ci.ps1` gate.

---

## 6. Session Handoff Checklist (For Autonomous / Multi-Session Execution)

Before ending any phase session:
1. Run crate-scoped checks:
   - `cargo check -p pcb-import --offline --message-format=short`
   - `cargo clippy -p pcb-import --offline --message-format=short -- -D warnings`
   - `cargo test -p pcb-import --offline -- -q`
2. Update `docs/CODEBASE_MAP.md` with new `odb/` submodules and update the Phase status table below.
3. Commit cleanly on `feat/odb-importer` (never commit `reference/`).

### Phase Progress Tracker
- [x] **Phase 0:** Spec written (`docs/ODB_IMPORTER_SPEC.md`) on branch `feat/odb-importer`
- [x] **Phase 1:** Container VFS (`.zip`/`.tgz`/`.tar.gz`/dir + `.Z` LZW), `matrix/matrix`, `stephdr`, `misc/info`
- [ ] **Phase 2:** Standard symbols, `features` (`L`/`P`/`A`/`S`), `profile`, `DRILL`/`ROUT` + `tools`
- [ ] **Phase 3:** `ImportPlan`, loader, UI/CLI wiring (end-to-end loadable boards)
- [ ] **Phase 4:** User-defined symbols, stroke text (`T`), barcodes (`B`), `STEP-REPEAT`
- [ ] **Phase 5:** Components (`components`), logical netlist (`eda/data` + `cadnet`), optional `stackup.xml`/`zones`
