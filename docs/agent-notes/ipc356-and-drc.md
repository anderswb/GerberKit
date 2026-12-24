# Agent Notes: IPC-D-356, DRC & Corpus Harness (`pcb-import`, `pcb-drc`)

Read when editing IPC-D-356 parsing (`crates/pcb-import/src/ipc356/`), netlist/pre-flight/DRC logic (`crates/pcb-drc`), or the corpus test harness. For Gerber/Excellon/Allegro/PADS, see `import-and-formats.md`.

## IPC-D-356 / 356A / 356B & `LogicalNetlist` Semantics
- Keep `Board::netlist: Option<LogicalNetlist>` separate from `Board::layers` (never pollute copper/drill layers, Realistic 2D Preview, or Diff). Pair the format-agnostic core with `NetlistExtras::Ipc356(Box<Ipc356Extras>)` for lossless wire metadata (`opcode`, `378`/`389`/`390`/`309`/`099`, raw records).
- 3-level tolerant parser: L1 fixed columns → L2 `A\d\d X` anchor fallback (shifted EAGLE / tabbed / missing-`Y` records) → L3 raw capture; never abort import on one malformed line.
- Support all 5 `P  NNAME` alias conventions (incl. Allegro `P  NNAMEm0000` bare-suffix, KiCad `M0001`, `NNAME00001`); guard bare-suffix resolution only against files using the full `NNAME<suffix>` key.
- Group `017`/`027`/`067` continuations onto their parent `NetlistPadstack` (e.g. Allegro asymmetric top/bottom PTH pads + separate drill line) instead of creating duplicate net nodes; auto-detect `SolderMaskConvention` (`MaskOpening` for Allegro 23.1 vs. literal 356A `MaskPresence`).
- Store registration transforms non-destructively in `NetlistRegistration` (`Scale → MirrorY → CW Rotate → Offset`, applied on read via `i128` math).

## `pcb-drc` Specs
- Authoritative specs (check `## Section Index` / targeted ranges first): `docs/PREFLIGHT_SPEC.md`, `docs/NETLIST_SPEC.md`, `docs/DRC_SPEC.md`, and `docs/IPC356_SPEC.md`.
- Note `[SPLIT-ON-TOUCH]` files (`>50 KB`) in `pcb-drc/src/drc/` (`drills.rs`, `mod.rs`, `tests.rs`, `mask.rs`); see `docs/CODEBASE_MAP.md`.

## Corpus Testing & Sample Harness (`docs/CORPUS_TEST_SPEC.md`, `scripts/`)
- Keep vendor archives gitignored under `reference/samples/packages/` (`<VENDOR>_<EDA>_<FORMATS>_<BOARD>.zip`, built via `scripts/repackage_samples.py` from `scripts/fetch_samples.py`, indexed in `docs/SAMPLE_PACKAGES.md` and `docs/SAMPLE_SOURCES.md`).
- Never bootstrap corpus ground-truth JSONs (`tests/corpus/**/*.json`) from `pcb-import`'s own output — extract raw headers via `scripts/extract_corpus_headers.py`, label independently (`"status": "agent_labeled"`), run `cargo run -p pcb-import --example corpus_runner --offline -- --verify --include-agent-labeled`, and promote clean boards to `"status": "verified"` (checked by `crates/pcb-import/tests/corpus.rs`, which skips missing archives gracefully).
