# Agent Notes: Gerber, Excellon & CAM Formats (`pcb-import`, `pcb-ir`)

Read when editing `crates/pcb-ir` or Gerber/Excellon/Allegro/PADS parsers in `crates/pcb-import`. For IPC-D-356, DRC, and corpus testing, see `ipc356-and-drc.md`.

## Spec & IR Hygiene
- Keep `docs/*_SPEC.md` as **vertical feature/format specs** (not per-crate mirrors).
- Keep `pcb-ir` core structs **format-agnostic**; isolate wire quirks in optional lossless sidecars (`NetlistExtras::Ipc356`, `Layer::parse_stats: Option<LayerParseStats>`, `Layer::legacy_meta: Option<LegacyGerberMeta>`).
- **Unambiguous coordinate format labels:** `ZeroSuppression::Leading` ALWAYS omits leading zeros; `Trailing` ALWAYS omits trailing zeros (Excellon `LZ` → `Trailing`, `TZ` → `Leading`). Never show bare `LZ`/`TZ` in UI/logs — use `CoordinateFormat::unambiguous_label(dialect)` / `verbose_zero_mode(dialect)` (`FormatDialect::Gerber` | `Excellon`).
- **Baked `LayerTransform`:** Store `Scale → Mirror → Rotate → Translate` in `Layer::transform` (`.gkproj` persistence / Reset) and bake into primitives/apertures on apply (`pcb-ir/src/transform.rs`) — zero shader/inverse overhead downstream.
- Cross-check format specs against real EDA exports in `reference/samples/` (e.g. Allegro 23.1 `S0`–`S3` inversion); tag unverified clauses `[V]`/`[S]`/`[I]`.

## Exact Gerber Semantics
- Parse from raw `&[u8]` with lossy UTF-8/Windows-1252 comments (Ucamco `Example_1`/`Example_2` have raw `0x96` in `G04`).
- Keep legacy `image_polarity` (`%IPPOS*%`/`%IPNEG*%`) separate from semantic `file_polarity` (`%TF.FilePolarity` / `.gbrjob` / Allegro `Mode: Negative`).
- `%LS%` → `%LM%` → `%LR%` around `(0, 0)`; compose nested `%AB%` non-commutatively (`R(a)·M_x = M_x·R(-a)`); odd-parity mirror flips `TraceArc` CW ↔ CCW and mesh winding.
- `%AM%` `exposure` is an expression (e.g. `1-$6`), rotates around `(0, 0)`; `exposure == 0` clears only within that macro.
- `%AB%` under `%LPC*%` recursively toggles polarity; `%SR%` steps `+Y` then `+X`; `%TD` clears `%TA`/`%TO` only (never `%TF`).
- `%TO.N` accepts comma-separated nets (`NetRef::Nets`), empty (`Unconnected`), or `N/C` (`NoConnect`); `%TO.P` supports optional 3rd `function` field.
- `ApertureId` is sequential (not raw `Dnn`) so legacy `Dnn` redefinitions stay safe.
- Normalize `\r\n`, `\n\r`, `\r`, `\n` via `pcb-import/src/lines.rs` for consistent 1-based line numbers.
- Warn on `C,0` only when flashed/stroked on physical imaging layers (never `Outline`/`Cutout`/`KeepOut`/`Component`/`VScore`/`Drawing`, nor before `G36*`). RS-274D without `%AD` gets zero-diameter hairline dummy apertures (`GerberCodeStats::is_rs274d = true`). Exclude `Polarity::Clear` from `Layer::bbox`.

## Excellon / XNC / Allegro / PADS Semantics
- Tolerate optional whitespace after `;` in XNC attributes (`; #@! TF...`). Support `T0`, single-digit `T1`, `FMAT,2`, `M71`/`M72`, negative coords, trailing-dot diameters (`T03C1.`), and `G02`/`G03` `A` radius (`≤ 180°`).
- Mixed PTH/NPTH drills: track `LayerRole::Drill.mixed_plating`, `.gbrjob` `MixedPlating`, and XNC `TA.AperFunction` (`MechanicalDrill` vs. plated); auto-split into `<name> (PTH)` / `<name> (NPTH)` in `import_plan`.
- Board outline (`profile.rs`): build `BoardProfile::outer` solely from primary `LayerRole::Outline`; merge closed `LayerRole::Cutout` loops into `BoardProfile::cutouts` (`KeepOut` ignored). Filter exterior Altium `.GM1` text/dim loops: require `outer` area `≥ 1 mm²` (`50 µm` snap fallback if `5 µm` finds no loop), keep `cutouts` strictly inside `outer` via `pcb_geom::point_in_ring`, keep `is_closed = true` when a valid `outer` loop exists (downgrade stray open chains to `Info`).
- `.gbrjob` `FilesAttributes` can be partial — enrich matches without dropping unlisted files.
- Allegro `G04 Layer:`: rank primary classes (`ETCH/*`, masks, silk, `ASSEMBLY`/`FAB` > `NCLEGEND`/`DrillMap` > `Mechanical`) ahead of `BOARD GEOMETRY/DESIGN_OUTLINE`; extract leading layer numbers from `ETCH/L<N>_*` and `Film Name:` (`L3-POWER`, `*_L4`) before trailing digits; infer `CopperKind::Plane`/`Signal`.
- PADS `.pho` & multi-EDA classification: handle short/numeric names (`top`/`bottom`/`lay<N>`/`L<N>`/`METAL-01..N`/`<board>-1..N.pho`, `TM`/`BM`/`TS`/`BS`/`TP`/`BP`/`PSM`/`SSM`/`PSS`/`SSS`/`PST`/`DD`, Mentor `21`/`22`/`23`/`26`/`28`/`29`), RF Near/Far Side (`SM-NS`/`SLK-NS`), Altium `.gd*`/`.gg*`/`.gm2..32`/`.gp*`; sniff `M48` in `.pho` before Gerber fallback (`ROUTE_NC.PHO`). In `loader.rs`, promote highest-numbered `Inner` copper to `CopperSide::Bottom` on sequentially numbered boards and refine `<from>-<to>` drill spans (`Blind`/`Buried`) once `copper_count` is known.
- **PADS `.rep` / Excellon `Auto-fit` / Provenance:** Parse PADS `Drill Sizes Report` (`.rep`, mils when Gerbers are `%MOIN*`, `x`/`-` plating) into `companion.drill_tools`; detect `G04` EDA signatures (`PADS Layout`, etc.) after `.gbrjob`/`%TF.GenerationSoftware`/Allegro `G04`. Infer `ZeroSuppression::Trailing` when variable-length coords start with `'0'` (`001435` vs `00115748`); in `AutoBBox` scoring, reject `int_digits + dec_digits < max_coord_digits` under Trailing/None, penalize drill spans `> 1.25×` Gerber board span, and inherit Gerber `%MO` units for staging preview fallback. Record new heuristics/workarounds in `ImportPlan::provenance` and deduplicated `ImportPlan::advisor_notes` (sync parse-time resolutions back into `active_plan`).
