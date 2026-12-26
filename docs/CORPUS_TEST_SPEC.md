# Importer & Pre-Flight Corpus Test Harness Specification

**Status:** Implemented  
**Parent Document:** [SPEC.md](./SPEC.md)

## 1. Purpose & Goals

The local test corpus in `reference/samples/eval-kits/` (reproducible via [scripts/fetch_samples.py](../scripts/fetch_samples.py) and [docs/SAMPLE_SOURCES.md](SAMPLE_SOURCES.md)) contains 65+ real-world PCB manufacturing packages from Texas Instruments, Analog Devices, Olimex, BeagleBoard, and open-source test suites across Cadence Allegro, Altium Designer, PADS, KiCad, and Eagle.

This specification defines an **independent, agentic ground-truth test harness** with three phased goals:

1. **Phase 1 — Importer & Layer-Classification Verification (Primary):**
   * Independently label each package's files **without running `pcb-import`** (preventing confirmation bias).
   * Run `pcb-import` (`stage_paths` / `stage_raw_files` + `import_plan`) against the independent ground-truth JSONs to measure real accuracy on **file kind detection** (`DetectedFileKind`), **layer role guessing** (`LayerRole`), **polarity** (`FilePolarity`), **Excellon format** (`ExcellonFormat`), and **IPC-D-356 netlist detection**.
   * Catch unit / zero-suppression scaling bugs (10×, 25.4×) via bounding-box sanity bounds.
   * Expose real blind spots in `pcb-import`'s classifier so heuristics can be improved systematically.
2. **Phase 2 — Pre-Flight Audit (`pcb-drc::preflight`) Regression (Implemented):**
   * Record and verify expected `PF001`–`PF020` findings per board on the same corpus (`crates/pcb-drc/examples/preflight_corpus.rs` and `crates/pcb-drc/tests/reference_preflight.rs`).
3. **Phase 3 — Headless Render & Format-Parity Smoke Tests (Future):**
   * Verify `pcb-render` headless rasterization and ODB++ / IPC-2581 parity against Gerber layers on dual-format packages.

---

## 2. Independent Agentic Ground-Truth Workflow (Repeatable Process)

Never bootstrap ground-truth expectations from `pcb-import`'s own output — doing so rubber-stamps the importer's mistakes. Instead, follow this repeatable 4-step workflow whenever adding new boards to the corpus:

### Step 1: Extract Raw Package Dossiers (No `pcb-import` Involved)
Run the lightweight Python extractor (`scripts/extract_corpus_headers.py`) over `reference/samples/eval-kits/`. For each `.zip` archive (recursing into nested manufacturing `.zip` files), it writes a compact text dossier containing:
* Exact relative file paths and sizes
* First ~25 header lines of every text/Gerber/Excellon/IPC-D-356/param/readme file (`G04` comments, `%TF.FileFunction`, `%TF.FilePolarity`, `M48`/Excellon headers, `art_param.txt`, `nc_param.txt`, `.gbrjob`, fab/stackup notes)

### Step 2: Independent Agentic Labeling
Fan out AI agents (or subagents) over the raw dossiers — **strictly without invoking `pcb-import`** — using the following classification rules:
1. **Locate the board's manufacturing set:** If a vendor archive contains a nested Gerber/fabrication `.zip` or subfolder (e.g., `DC1900A.zip` → `DC1900A_Gerber.zip`, or `SK-TDA4VM_SPRR438.zip` → per-board Gerber zips), set `nested_path` to that nested `.zip` or subfolder.
2. **Classify every file from raw evidence (priority order):**
   * Explicit Gerber X2 `%TF.FileFunction` / `%TF.FilePolarity` or `.gbrjob` metadata
   * Explicit Allegro `G04 Layer:` / `G04 *` comments or `art_param.txt` / `nc_param.txt`
   * Readme / fabrication notes / stackup text files inside the archive
   * Standard EDA filename conventions (Altium `.GTL`/`.GBL`/`.G1`..`.Gn`/`.GTS`/`.GBS`/`.GTO`/`.GBO`/`.GTP`/`.GBP`/`.GM1`/`.GKO`, KiCad `*-F_Cu.gbr`, Allegro `*.art`, PADS `*.pho`, Excellon `.drl`/`.txt`/`.xln`/`.rou`, IPC-D-356 `.ipc`/`.356`)
3. **Exclude non-imaging files cleanly:** Set `include: false` for companion parameter files (`CompanionParam`), PDFs, BOMs, STEP models, CAD source (`.PcbDoc`, `.brd`, `.dsn`), and readmes.
4. **Emit one JSON file per board** into `tests/corpus/<vendor>/<board>.json` with `"status": "agent_labeled"`.

#### Reusable Subagent Prompt Template
```text
You are independently authoring ground-truth PCB layer classification manifests for `gerberkit`.
DO NOT run `pcb-import` or read `crates/pcb-import/src/classify.rs`. Base every classification strictly on the raw archive dossier (filenames, folder paths, Gerber G04/%TF headers, .gbrjob, nc_param.txt, Excellon headers, and readme/fab notes).

For each archive in your assigned batch:
1. Identify the manufacturing file set (setting `nested_path` if the Gerbers live inside a nested `.zip` or subfolder).
2. Classify every relevant manufacturing & companion file using the exact `schema_version: 1` JSON format from `docs/CORPUS_TEST_SPEC.md`.
3. Write `tests/corpus/<vendor>/<id>.json` with `"status": "agent_labeled"` and concise `"notes"` citing the evidence (e.g., "Altium 4-layer stackup from G04 + extensions").
```

### Step 3: Run `pcb-import` Against the Ground Truth
Run the Rust corpus verifier:
```bash
cargo run -p pcb-import --example corpus_runner -- --verify --include-agent-labeled
```
It passes every archive through `pcb-import` (`stage_raw_files` + `import_plan`), compares `kind`, `role`, `include`, `polarity`, `excellon_format`, and `board_summary` against the independent JSONs, and prints a structured scoreboard and field-by-field diff report.

### Step 4: Adjudicate Mismatches & Promote to `verified`
For every mismatch between `pcb-import` and the agent-authored JSON:
* If `pcb-import` guessed wrong → fix the classifier/parser in `crates/pcb-import` (or mark the manifest `"xfail"` with `known_issues` until fixed).
* If the agent misread an ambiguous file → correct the JSON manifest.
* Once clean, promote `"status"` from `"agent_labeled"` to `"verified"` so `cargo test -p pcb-import --test corpus` guards it permanently against regressions.

---

## 3. Repository Layout & Open-Source Hygiene

Vendor archives are copyrighted third-party deliverables and **must never be committed to Git**. Only the lightweight JSON expectation manifests (filenames, layer roles, and summary metrics — no board geometry) are committed:

```text
tests/corpus/
├── ti/
│   ├── LAUNCHXL-F280049C_SPRR421.json
│   └── ...
├── adi/
│   ├── DC1900A.json
│   └── ...
└── oshw/
    ├── beaglebone_black.json
    └── ...

reference/samples/eval-kits/            # GITIGNORED — downloaded via scripts/fetch_samples.py
```

* **Graceful CI / Contributor Skipping:** `crates/pcb-import/tests/corpus.rs` iterates over `tests/corpus/**/*.json`. If `reference/<archive>` does not exist on disk, that test case is skipped cleanly so `cargo test --workspace` always passes in CI and on fresh clones.

---

## 4. JSON Expectation Schema (`schema_version: 1`)

All enum variants (`DetectedFileKind`, `LayerRole`, `FilePolarity`, `DetectionSource`, `ExcellonFormat`) serialize directly using `pcb-ir` and `pcb-import`'s existing `serde` representations so the schema never drifts from Rust types:

* **`DetectedFileKind`:** `"Gerber"` | `"NcDrill"` | `"NcRout"` | `"PickAndPlace"` | `"GerberJob"` | `"NetlistIpc356"` | `"CompanionParam"` | `"Unknown"`
* **`LayerRole`:**
  * `{"Copper": {"index": 1, "side": "Top", "kind": null}}` (`side`: `"Top"` | `"Inner"` | `"Bottom"`; `kind`: `null` | `"Signal"` | `"Plane"` | `"Mixed"` | `"Hatched"`)
  * `{"SolderMask": {"side": "Top", "index": 1}}`
  * `{"Silkscreen": {"side": "Top", "index": 1}}`
  * `{"Paste": {"side": "Top"}}`
  * `{"Component": {"side": "Top", "layer_index": 1}}`
  * `{"Outline": {"edge_plated": false}}`
  * `{"VScore": {"side": null}}`
  * `{"Drill": {"plated": true, "span": "ThroughHole", "kind": "Drill"}}` (`span`: `"ThroughHole"` | `{"Blind": {"from": 1, "to": 2}}` | `{"Buried": {"from": 2, "to": 3}}` | `{"Backdrill": {"from": 1, "to": 2}}`; `kind`: `"Drill"` | `"Rout"` | `"Mixed"`)
  * `{"Drawing": "Assembly"}` (`"DrillMap"` | `"Fabrication"` | `"Assembly"` | `"Mechanical"` | `"Array"` | `"Other"`)
  * `"Unknown"`
* **`FilePolarity`:** `"Positive"` | `"Negative"`

### Example Manifest

```json
{
  "schema_version": 1,
  "id": "ti/LAUNCHXL-F280049C_SPRR421",
  "archive": "samples/eval-kits/ti/LAUNCHXL-F280049C_SPRR421.zip",
  "nested_path": null,
  "status": "agent_labeled",
  "eda_tool": "Altium",
  "notes": "4-layer C2000 LaunchPad; Altium Gerber + Excellon drill.",
  "board_summary": {
    "copper_layers": 4,
    "has_outline": true,
    "has_drill": true,
    "has_ipc356": false,
    "min_total_primitives": 100
  },
  "files_match_mode": "subset",
  "files": [
    {
      "path": "Gerber/LAUNCHXL-F280049C.GTL",
      "include": true,
      "kind": "Gerber",
      "role": { "Copper": { "index": 1, "side": "Top", "kind": null } },
      "polarity": "Positive"
    },
    {
      "path": "Gerber/LAUNCHXL-F280049C.TXT",
      "include": true,
      "kind": "NcDrill",
      "role": { "Drill": { "plated": true, "span": "ThroughHole", "kind": "Drill" } }
    }
  ],
  "warnings": {
    "max_errors": 0
  },
  "preflight": null
}
```

### Field Reference

| Field | Required | Description |
| :--- | :---: | :--- |
| `schema_version` | Yes | Always `1`. |
| `id` | Yes | Unique board identifier (`<vendor>/<name>`). |
| `archive` | Yes | Path relative to `reference/`. |
| `nested_path` | No | Optional nested `.zip` or subfolder inside `archive` (supports chaining with `::` for doubly-nested zips). |
| `status` | Yes | `"agent_labeled"`, `"verified"`, or `"xfail"`. |
| `eda_tool` | No | `"Allegro"`, `"Altium"`, `"PADS"`, `"KiCad"`, `"Eagle"`, or `"Unknown"`. |
| `board_summary` | Yes | High-level invariants (`copper_layers`, `has_outline`, `has_drill`, `has_ipc356`, optional `bbox_mm`, optional `min_total_primitives`). |
| `files_match_mode` | No | `"exact"` (every staged manufacturing file must be listed) or `"subset"` (assert all listed files; report unlisted ones as info). |
| `files` | Yes | Per-file expectations (`path`, `include`, `kind`, `role`, optional `polarity`, `excellon_format`, `detection_source`). |
| `warnings` | No | Optional `max_errors` budget. |
| `preflight` | No | Reserved for Phase 2 (`PF001`–`PF014`). |
| `known_issues` | No | Required when `status == "xfail"`. |

---

## 5. Runner CLI & Cargo Integration Test

* **Runner (`crates/pcb-import/examples/corpus_runner.rs`):**
  * `cargo run -p pcb-import --example corpus_runner -- --verify` (checks `"verified"` manifests)
  * `--include-agent-labeled` (also evaluates `"agent_labeled"` manifests and prints the full scoreboard + per-file diffs)
  * `--include-xfail` (also checks `"xfail"` manifests and flags any that now pass)
  * `--filter <substr>` (runs only boards whose `id` matches `<substr>`)
* **Cargo Integration Test (`crates/pcb-import/tests/corpus.rs`):**
  * Automatically discovers all `tests/corpus/**/*.json` with `"status": "verified"`, skips missing local archives gracefully, and fails on any regression.


---

## 6. Corpus Benchmark & Classifier Improvements Log

Measured across **58 independent agent-labeled vendor EVMs** (`24 ADI`, `33 TI`, `1 BeagleBone Black` — **1,142 files**, **0 import errors / 0 panics**):

| Run | Boards Passing (100%) | File Kind Match | Layer Role Match | Summary Copper Mismatches |
| :--- | :---: | :---: | :---: | :---: |
| **Baseline (pre-fix)** | 0 / 58 | 934 / 1,142 (81.8%) | 697 / 1,142 (61.0%) | 21 |
| **Iteration 1** (PADS `.pho`, Altium `.gd`/`.gg`/`.gm`, CompanionParam, PnP, Allegro ranks) | 15 / 58 | 1,123 / 1,142 (98.3%) | 967 / 1,142 (84.7%) | 4 |
| **Iteration 2** (Allegro leading `L<N>_*` & `GROUND`, PADS `21/22/23/26/28/29`, `<board>-1..N.pho`, M48-in-`.pho`, `<from>-<to>` drill spans) | 29 / 58 | 1,132 / 1,142 (99.1%) | 1,063 / 1,142 (93.1%) | 0 |
| **Iteration 3** (`PastemaskTop`/`Bottom`, `.gp*` Plane, `-NS`/`-FS` Near/Far Side, Allegro `Film Name` layer/PANEL/FAB fallback) | **32 / 58** | **1,132 / 1,142 (99.1%)** | **1,075 / 1,142 (94.1%)** | **0** |

### Classifier Improvements Implemented (`crates/pcb-import`)
* **`classify.rs`:**
  * Added **PADS `.pho`** naming conventions: `top`/`bottom`/`lay<N>`/`layer<N>`/`L<N>`/`METAL-01..N`/`<board>-1..N.pho`, `TM`/`BM`/`SMTOP`/`SMBOT`/`PSM`/`SSM`, `TS`/`BS`/`SSTOP`/`SSBOT`/`SILKTOP`/`SILKBOTTOM`/`PSS`/`SSS`, `TP`/`BP`/`PMTOP`/`PMBOT`/`PASTEMASKTOP`/`PASTEMASKBOTTOM`/`PST`/`STENCIL-01..02`, `DD`/`DD001*`/`DRILLDRAWING`, and Mentor Graphics PADS numeric codes (`21`=SM Top, `22`=Paste Bot, `23`=Paste Top, `26`=Silk Top, `28`=SM Bot, `29`=Silk Bot).
  * Added RF Near/Far Side conventions (`SM-NS`/`SM-FS`, `SLK-NS`/`SLK-FS`).
  * Added **Altium** `.gd1`–`.gd9` / `.gg1`–`.gg9` (`Drawing(DrillMap)`), `.gm2`–`.gm32` (`Drawing(Mechanical)`), `.gpt`/`.gpb` (`Drawing(Other)`), and `.gp<N>` (`CopperKind::Plane`).
  * Added **EDA companion report/log detection** (`DetectedFileKind::CompanionParam` with `include: false`) for `.rep`, `.lst`, `.apr`, `.apr_lib`, `.drr`, `.extrep`, `.ldp`, `.rul`, `.log`, `art_aper.txt`, `*_art_param.txt`, `*_nc_param.txt`, and `photoplot.log`/`ncdrill.log`.
  * Added **Altium Pick-and-Place** detection (`Pick Place for *.csv/*.txt`, `*_pick_and_place.txt`).
  * Added **M48 Excellon content sniffing inside `.pho` files** (e.g., `ROUTE_NC.PHO` → `NcRout`).
  * Added `blind`/`buried` `<from>-<to>` drill span parsing.
* **`allegro.rs`:**
  * Extracted leading layer indices from `ETCH/L<N>_*` (e.g., `L2_GROUND`, `L9_POWER_DVDD1`, `L10_SIGNAL`) and `Film Name:` (`L3-POWER`, `*_L4`) before falling back to trailing digits.
  * Inferred `CopperKind::Plane` (`GND`/`GROUND`/`PWR`/`POWER`/`VCC`/`VDD`/`PLANE`) and `CopperKind::Signal` (`SIG`/`SIGNAL`).
  * Refined drawing rank priority (`Assembly`/`Fabrication` > `DrillMap` > `Mechanical` > `Outline`) and added `Film Name` disambiguation for `PASTE_TOP`/`PASTE_BOT`, `PANEL` (`Drawing(Array)`), `FAB`, and `ASSY`.
* **`loader.rs`:**
  * Promoted the highest-numbered `Inner` copper layer to `CopperSide::Bottom` when a board uses sequential numbering (`L1`..`LN`, `METAL-01`..`METAL-0N`) without an explicit bottom filename.
  * Refined through-hole drill spans from `<from>-<to>` filename suffixes once `copper_count` is known (`1..k` or `k..N` → `Blind`, `j..k` → `Buried`).


### Multi-EDA Expansion (25 Additional OSHW Boards — Total 83 Boards, 1,489 Files)

Added 25 independent agent-labeled boards from `tracespace`, `gerbv`, `pygerber`, Great Scott Gadgets (`HackRF One`, `Opera Cake`), Olimex (`STMP157-OLinuXino-LIME2`, `RT5350F-OLinuXino`), and `agni-samples` (`BeaglePlay`, `BeagleV-FIRE`, `BeagleBone AI`, `ADALM1000`, `RoyalBlue54L`) covering **KiCad (4–8 & X2), Eagle, OrCAD, gEDA PCB, Protel, Altium X2, and Allegro OSHW**:

| Run (26 `oshw/` Boards) | Boards Passing (100%) | File Kind Match | Layer Role Match |
| :--- | :---: | :---: | :---: |
| **OSHW Multi-EDA Baseline** | 11 / 26 | 362 / 368 (98.4%) | 325 / 368 (88.3%) |
| **Post Multi-EDA Fixes** | **21 / 26** | **363 / 368 (98.6%)** | **355 / 368 (96.5%)** |
| **Full 83-Board Corpus Total** | **54 / 83** | **1,474 / 1,489 (99.0%)** | **1,412 / 1,489 (94.8%)** |

Additional classifier improvements (`classify.rs` / `allegro.rs`):
* **KiCad `G04 #@! TF.FileFunction` / `TF.FilePolarity`:** Extended `scan_gerber_x2_file_attrs` to parse comment-embedded X2 attributes (used by KiCad 5/6 exports like `operacake` and `ATMEGA328`).
* **OrCAD classic extensions:** `.top`/`.bot` (Copper), `.smt`/`.smb` (SolderMask), `.sst`/`.ssb` (Silkscreen), `.spt`/`.spb` (Paste), `.ast`/`.asb` (Assembly), `.tap` (Excellon drill), and Gerber-format `.drd` (`DrillMap`).
* **Eagle / gEDA / Olimex conventions:** `.gml`/`.mil`/`Dimension.gbr` (`Outline`), gEDA `*.front.gbr`/`*.back.gbr`/`*.group<N>.gbr`, Olimex `Ln<N>_Cu.gbr`.
* **Allegro `OUTLINE` film disambiguation & `NcRout` non-plated default:** Recognized `Film Name: OUTLINE` over `MANUFACTURING/*`, rejected binary Altium `.DRL` databases (NUL bytes in header), and defaulted `NcRout` milling files to `plated: false` unless explicitly marked plated.
