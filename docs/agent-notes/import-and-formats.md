# Agent Notes: Importers, CAM Formats & Corpus (`pcb-import`, `pcb-ir`, `pcb-drc`)

Read this note when editing `crates/pcb-import`, `crates/pcb-ir`, or `crates/pcb-drc`.

## Spec & IR Design Hygiene
- Keep `docs/*_SPEC.md` organized as **vertical feature or external-format specs** (e.g. `IPC356_SPEC.md`, `PREFLIGHT_SPEC.md`, `DIFF_SPEC.md`, future `ODBPP_SPEC.md`) rather than per-crate mirrors that drift from Rust code.
- Keep `pcb-ir` core structs **format-agnostic** across Gerber, Excellon, IPC-D-356, ODB++, and IPC-2581; isolate format-specific wire metadata inside an optional lossless sidecar enum (e.g. `NetlistExtras::Ipc356(Box<Ipc356Extras>)`) so downstream crates never depend on one format's quirks.
- Always cross-check external format specs against real EDA exports in `reference/samples/` (vendor tools routinely contradict literal standard prose, e.g. Allegro 23.1's `S0`–`S3` inversion), and tag unverified spec clauses with confidence labels (`[V]`/`[S]`/`[I]`).

## Exact Gerber Semantics
- Parse Gerber & Excellon from raw `&[u8]` with lossy UTF-8/Windows-1252 comment decoding (Ucamco `Example_1`/`Example_2` contain raw `0x96` bytes in `G04`).
- Keep legacy `image_polarity` (`%IPPOS*%`/`%IPNEG*%`) separate from semantic `file_polarity` (`%TF.FilePolarity` / `.gbrjob` / Allegro `Mode: Negative`).
- `%LS%` → `%LM%` → `%LR%` transform order around `(0, 0)`; compose nested `%AB%` transforms non-commutatively (`R(a) · M_x = M_x · R(-a)`); odd-parity mirror flips `TraceArc` CW ↔ CCW and mesh winding.
- `%AM%` primitive `exposure` is an arithmetic expression (e.g., `1-$6`), rotates around `(0, 0)`, and `exposure == 0` clears only within that macro.
- `%AB%` flashed under `%LPC*%` recursively toggles polarity; `%SR%` steps `+Y` then `+X`.
- `%TD` clears `%TA`/`%TO` only — never `%TF`.
- `%TO.N` may contain multiple comma-separated nets (`NetRef::Nets`) as well as empty (`Unconnected`) or `N/C` (`NoConnect`); `%TO.P` supports optional 3rd `function` field.
- `ApertureId` is a sequential internal index (not raw `Dnn`) so legacy `Dnn` redefinitions stay safe.
- Only warn on zero-size apertures (`C,0`) when actually flashed/stroked on physical imaging layers (never on `Outline`/`Component`/`VScore`/`Drawing`, nor when selected before `G36*`).

## Excellon / XNC / Allegro / PADS Semantics
- Tolerate optional whitespace after `;` in XNC attributes (`; #@! TF...`).
- Support `T0`, single-digit `T1`, `FMAT,2`, `M71`/`M72`, negative coords, trailing-dot tool diameters (`T03C1.`), and `G02`/`G03` `A` radius (`≤ 180°`).
- Mixed PTH/NPTH drill files: track `LayerRole::Drill.mixed_plating`, `.gbrjob` `MixedPlating`, and XNC per-tool `TA.AperFunction` (`MechanicalDrill` vs. plated) and auto-split into independent `<name> (PTH)` and `<name> (NPTH)` layers in `import_plan`.
- Board outline reconstruction (`profile.rs`): outline layers (especially Altium `.GM1`) often include exterior vector text/dimensions (open strokes and closed letters like `'o'`/`'O'`). Enforce a minimum outer area (`≥ 1 mm²`, with `50 µm` snap fallback if `5 µm` finds no loop), filter `cutouts` with `pcb_geom::point_in_ring` so only closed loops strictly inside `outer` become cutouts, and keep `is_closed = true` whenever a valid closed `outer` loop is found (downgrading stray open annotation chains to `Info`).
- `.gbrjob` `FilesAttributes` can be partial (enrich matched paths without dropping unlisted files).
- Allegro `G04 Layer:` classification must rank primary classes (`ETCH/*`, masks, silk, `ASSEMBLY`/`FAB` > `NCLEGEND`/`DrillMap` > `Mechanical`) ahead of `BOARD GEOMETRY/DESIGN_OUTLINE`; extract leading layer numbers from `ETCH/L<N>_*` and `Film Name:` (`L3-POWER`, `*_L4`) before trailing digits, and infer `CopperKind::Plane`/`Signal`.
- PADS `.pho` & multi-EDA classification: support PADS short/numeric conventions (`top`/`bottom`/`lay<N>`/`L<N>`/`METAL-01..N`/`<board>-1..N.pho`, `TM`/`BM`/`TS`/`BS`/`TP`/`BP`/`PSM`/`SSM`/`PSS`/`SSS`/`PST`/`DD`, Mentor numeric codes `21`/`22`/`23`/`26`/`28`/`29`), RF Near/Far Side (`SM-NS`/`SLK-NS`), Altium `.gd*`/`.gg*`/`.gm2..32`/`.gp*`, and sniff `M48` inside `.pho` before Gerber extension fallback (`ROUTE_NC.PHO`). In `loader.rs`, promote the highest-numbered `Inner` copper layer to `CopperSide::Bottom` on sequentially numbered boards and refine `<from>-<to>` drill spans (`Blind`/`Buried`) once `copper_count` is known.
- **PADS & Excellon `Auto-fit` / Provenance:** Parse PADS companion `Drill Sizes Report` (`.rep`, sizes in mils when Gerbers are `%MOIN*`, `x`/`-` plating) into `companion.drill_tools` and detect `G04` comment EDA signatures (`PADS Layout`, etc.) as fallback after `.gbrjob` / `%TF.GenerationSoftware` / Allegro `G04`. Infer `ZeroSuppression::Trailing` when variable-length Excellon coordinates start with leading `'0'`s (`001435` vs `00115748`); in `Auto-fit` (`AutoBBox`) scoring, reject candidates with `int_digits + dec_digits < max_coord_digits` under Trailing/None suppression, heavily penalize drill spans `> 1.25×` the Gerber board span (prevents 10× wrong scale on origin-shifted drills), and inherit Gerber `%MO` units as staging preview fallback. Whenever adding new importer heuristics/workarounds, record them in `ImportPlan::provenance` and deduplicated `ImportPlan::advisor_notes` (and sync parse-time resolutions back into `active_plan`).

## IPC-D-356 / 356A / 356B & `LogicalNetlist` Semantics
- Keep `Board::netlist: Option<LogicalNetlist>` separate from `Board::layers` (never pollute physical copper/drill layers, Realistic 2D Preview, or Diff). Split `LogicalNetlist` into a format-agnostic core plus `NetlistExtras::Ipc356(Box<Ipc356Extras>)` for lossless IPC-356 wire metadata (`opcode`, `378`/`389`/`390`/`309`/`099`, raw records).
- Use a 3-level tolerant parser (Level 1 fixed columns → Level 2 `A\d\d X` anchor fallback for shifted EAGLE/tabbed/missing-`Y` records → Level 3 raw capture); never abort import on a single malformed line.
- Support all 5 `P  NNAME` alias conventions (including Allegro `P  NNAMEm0000` bare-suffix and KiCad `M0001` as well as `NNAME00001`), guarding bare-suffix resolution only against files that actually use the full `NNAME<suffix>` key.
- Group `017`/`027`/`067` continuations onto their parent `NetlistPadstack` (e.g. Allegro asymmetric top/bottom PTH pads + separate drill line) instead of creating duplicate net nodes, and auto-detect `SolderMaskConvention` (`MaskOpening` for Allegro 23.1 vs. literal 356A `MaskPresence`).
- Store registration transforms non-destructively in `NetlistRegistration` (`Scale → MirrorY → CW Rotate → Offset`, applied on read via `i128` math).

## Corpus Testing & Sample Harness (`docs/CORPUS_TEST_SPEC.md`, `scripts/`)
- Keep vendor archives gitignored under `reference/samples/packages/` (clean drag-and-drop `<VENDOR>_<EDA>_<FORMATS>_<BOARD>.zip` packages built via `scripts/repackage_samples.py` from `scripts/fetch_samples.py`, feature-indexed in `docs/SAMPLE_PACKAGES.md` and `docs/SAMPLE_SOURCES.md`).
- Never bootstrap corpus ground-truth JSONs (`tests/corpus/**/*.json`) from `pcb-import`'s own output — extract raw archive headers via `scripts/extract_corpus_headers.py`, label independently first (`"status": "agent_labeled"`), run `cargo run -p pcb-import --example corpus_runner --offline -- --verify --include-agent-labeled` to expose real blind spots, and promote clean boards to `"status": "verified"` (enforced by `crates/pcb-import/tests/corpus.rs`, which skips missing local archives gracefully).
