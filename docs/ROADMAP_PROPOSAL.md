# Import Robustness & Workflow Roadmap (Proposal)

**Status:** Implemented — Tier A (A1–A2), Tier B (B1–B9, including auto-save sessions, source hashing, session-based Recent, and UI PNG/SVG export in [EXPORT_AND_SESSIONS_SPEC.md](./EXPORT_AND_SESSIONS_SPEC.md)), and Tier C items from [PARITY_AND_UX_SPEC.md](./PARITY_AND_UX_SPEC.md) are implemented (PDF export and CLI front end remain deferred).

This proposal covers how GerberKit should read imperfect real-world Gerber and Excellon files, plus a few viewer workflow features. Effort estimates: **S** = under 1 day, **M** = 1–3 days, **L** = more than 3 days.

## 1. Scope

GerberKit stays a **read-only viewer and checker**. The following are **deferred** and not covered here:

- Anything that writes or changes manufacturing data: RS-274X or Excellon writers, layer merging, object deletion and saving, DXF and other CAM exports, and a public API for building boards in code.
- **Pick-and-place parsing.** A full rework of the PnP parser comes later as its own spec: CSV tokenizer, header-based columns, unit suffixes, and splitting files into top and bottom.

Per-layer transforms and image export are **in scope as view-only features**:

- A transform is stored on the layer and applied on read. The source data never changes.
- An export is a picture of the view, not a manufacturing file.

## 2. Guiding rules

### 2.1 Nothing invented, nothing silently dropped

The parser must never create geometry that isn't in the file. It must also never discard geometry without telling the user.

### 2.2 Every non-standard or unrecognised input is reported

Each input falls into one of three categories:

| Category | Example | Parser action | User sees |
|---|---|---|---|
| **Understood but non-standard.** We can interpret it confidently. | `G02` with no I/J; aperture `D5`; whitespace in `X 100` | Interpret it the obvious way. | A **Warning** with the file, line and how it was interpreted. |
| **Ambiguous.** Interpreting it needs a guess. | Missing `%FS`/`%MO`; undefined drill tool size; Excellon number format | Use a heuristic. | A **Warning**, plus an entry in `ImportPlan::provenance` / `advisor_notes` explaining the guess, which the user can override. |
| **Not understood.** | Unknown G/M/`%` codes, machine-only Excellon codes, unknown header lines | Consume it without changing geometry or state. | An **Info** if it can't affect geometry (for example, machine codes). A **Warning** if it might (for example, an unknown code on a line with coordinates). |

Duplicate diagnostics are combined per file and code ("`G81` ignored ×42, first at line 118") so the list stays readable.

### 2.3 Self-made test fixtures

We build our own committed library of small, purpose-written Gerber and Excellon files under `tests/fixtures/{gerber,excellon}/`:

- Each file exercises one behaviour.
- Each file comes with an expectation: primitive counts, bbox, and the expected diagnostics.
- The library grows with every parser fix and is checked in CI. Unlike `reference/samples/`, it is always present.

## 3. Tier A: must include (correctness)

### A1. Excellon parser robustness (M–L)

Rework the body parser around one rule: **a hit happens only on an explicit coordinate line.** Everything else either has a defined meaning or is reported as not understood (§2.2).

- Machine-only codes (`G07`, `G34`–`G48`, `G81`–`G84`, `M45`/`M47`/`M97`/`M98` text) are consumed as Info notes and never become hits.
- `G87` routed slot and `G32`/`G33` routed circle (CW/CCW) are output as rout geometry.
- `G93` zero set is applied as an origin offset.
- Pattern record and replay: `M25` / `M01` / `M02X..Y..`, including `R` repeats.
- Axis transforms `M70` (swap), `M80` (mirror X) and `M90` (mirror Y) apply to every coordinate that follows.
- On `T01X..Y..`, the tool is selected **and** the hole is drilled. A tool change resets rout mode, tool-down and I/J.
- Modal `G01`/`G02`/`G03` with modal I/J/A; `G00` while the tool is down routes; `M14` counts as tool-down.
- CR-only and LF+CR line endings; `M48`/`%`/`M95`/`M30` are recognised when followed by trailing text.
- In the header, `T0C..` is an unload, not a tool.
- Warn on: a missing end of file, a file with no hits or routes, a tool size ≤ 0 or unreasonably large, a tool number out of range.

### A2. Gerber correctness (M)

- **D-codes:** allow `D4`–`D9` as apertures when defined, with a warning. Selecting an undefined D-code makes it current, so later draws are skipped and reported instead of reusing the previous shape.
- **Comments:** `G04`/`G4` anywhere in a block is a comment that runs to `*`. A `%` inside a comment does not split the block.
- **RS-274D:** detect files with no aperture definitions and draw the D-codes they use as cosmetic hairlines, with an Advisor note.
- **Legacy tolerance:**
  - Bare coordinates before the first D-code act as a move.
  - `G02`/`G03` with no I/J becomes a line, with a warning.
  - `G10`/`G11`/`G12` mean linear interpolation.
  - Whitespace is allowed between a letter and its value.
- **Macros:**
  - Primitives missing trailing parameters are padded with 0 and a warning.
  - Exponent notation is accepted in macro numbers.
  - Exposure `2` toggles.
- **Legacy image transforms:** `%IR`/`%MI`/`%SF`/`%AS` are applied to aperture **shapes and stroke widths**, modally per object, reusing the `%LS`/`%LM`/`%LR` matrix path. This is the largest item in A2.
- **Diagnostics:**
  - Replace silent `_ => {}` arms with §2.2 diagnostics: unknown codes, invalid `D00`, more than 6 FS digits, unterminated comment, `%FS` with no L/T, missing `%FS`/`%MO`.
  - `M00`/`M01` count as end of file.
  - Keep stopping at `M02`, but warn when significant data follows it.

## 4. Tier B: should include (workflow)

| # | Feature | Notes | Effort |
|---|---|---|---|
| B1 | **Session files** | Save and restore everything the user adjusted on a board. See §4.1. | M |
| B2 | **Per-layer transforms** | Translate, 90° rotation, mirror and scale stored on the layer and applied on read (`i128` math), with "apply to visible layers". Lines up misregistered drill files. Saved in the session. | M |
| B3 | **Per-layer invert** | Rename the solder-mask **"Film"** button to **"Inv"** and offer it on every layer. It is a display flag, saved in the session. | S |
| B4 | **Reload / unload a single layer** | Layer context menu items that wrap the existing `OverwriteMatching` and exclude paths. | S |
| B5 | **Image export** | First PNG through `HeadlessRenderer` from the UI (File → Export Image). Then SVG from the vector IR. PDF only if there is demand. A CLI front end stays deferred to Milestone 4 (`pcb-cli`). | M → L |
| B6 | **Better file detection** | Sniff the whole file for header-less Excellon, Eagle-style `%FSAX`, and RS-274D files with no `%`. Reject binary content in files classified as Gerber. | S–M |
| B7 | **Tool table and undefined tools** | A generic `Tnn <dia>` tool file as a companion source. Give undefined tools a plausible size with a warning (not 0). Read `C0125` using the header number format. Treat diameters ≥ 4 in as mils, with a warning. | S–M |
| B8 | **Code reports** | Count G/D/M codes per layer during the parse. Shown as a "Codes" tab next to the drill/aperture histogram, with drill rows also keyed by T-number. Includes the §2.2 diagnostics. | M |
| B9 | **Small measurement and UX items** | Centre-to-centre distance between two flashes; inch as a third display unit. | S |

### 4.1 Session files (B1)

A session records **what was loaded and how the user adjusted it**, never the geometry itself. Opening a session re-imports the original files and applies the adjustments again. CAM files are never modified.

#### Contents

A TOML file with the `.gkproj` extension:

- `version` (see Versioning below).
- The source paths, plus each source file's size and content hash.
- Only the overrides the user made: layer role, Excellon format, polarity, excluded files.
- Per-layer display: colour, alpha, visibility, order, invert (Inv).
- Per-layer transforms (B2).
- View: render mode, units.

Anything left on automatic is not stored. It is worked out again at load time, so improvements to the importer still apply when an older session is reopened.

```toml
version = 1

[source]
paths = ["Rev_B_gerbers.zip"]
hashes = [{ size = 482113, sha256 = "…" }]

[view]
render_mode = "realistic_2d"
units = "mm"

[[layer]]
file = "board.GTS"
inverted = true

[[layer]]
file = "drill.drl"
format = { units = "inch", digits = "2:4", zeros = "leading" }
transform = { dx = 0.0, dy = -1.27, rotate = 0, mirror_x = false }
```

#### Two ways a session is stored

| | Auto-save | User session file |
|---|---|---|
| Created by | The `[sessions] autosave` setting (default **on**) | **Save Session As…** only |
| Location | Per-user app data folder: `%APPDATA%\GerberKit\sessions\` (via `directories`) | Wherever the user chooses |
| Paths | Absolute | Relative to the `.gkproj` file. A source on another drive falls back to an absolute path, with a warning at save time. |
| Identity | Keyed on the normalised set of source paths, so re-importing the same files updates the same auto-save | The file itself |

**GerberKit never writes a file into a working folder unless the user explicitly chooses Save Session As…**

#### Commands

- **File → Open Session…** opens a `.gkproj` file.
- **File → Save Session** (`Ctrl+S`) is enabled only once the session has a user file.
- **File → Save Session As…** writes a user session file and makes it the board's session.

#### Auto-save behaviour

- **When it writes:** when the import completes, then about 2 s after each change (debounced), and on close or board switch.
- **When it stops:** once a board has a user session file, auto-save stops for that board.
- **Unsaved changes:** while a user session file has unsaved changes, the title shows "•". Closing or switching boards asks Save / Discard / Cancel.
- **Cleanup:**
  - Auto-saves are capped at the Recent limit (raised from 8 to **20**). The oldest are deleted first.
  - **Clear Recent** also deletes the auto-save files.
  - Turning `autosave` off stops new writes. Existing auto-saves are kept until Clear Recent.

#### Recent

- **Open Recent** lists sessions only: auto-saves and user session files. A board with neither (auto-save off and never saved) does **not** appear.
- When a board has a user session file, its Recent entry points to that file instead of the auto-save.
- **At startup,** entries whose session file or source files are missing are removed from Recent automatically. A removed entry's auto-save file is deleted too.
- The existing `recent_imports` list in `config.toml` (raw import paths) is dropped. It is not migrated.

#### Loading and changed sources

- **A source file's size or hash has changed:** warn and still apply every override that matches (same "report, don't stay silent" rule as §2.2).
- **A source file is missing:** load the rest and warn.

#### Versioning

- Unknown keys are ignored.
- A file with a newer **major** version is refused with a clear message, never read halfway.

#### Scope

- Version 1 covers a single board.
- The format reserves room for a later `[diff]` section (Rev A + Rev B and their alignment).

## 5. Tier C: later, when there is demand

- Box multi-select with summed lengths (fits with the Milestone 2 net work).
- `%IF` include, restricted to files inside the imported archive or folder.
- Remaining Excellon tolerances:
  - `ICI,ON/OFF` incremental input.
  - `M71`/`M72` number-format switching in the body.
  - Tolerant `;FILE_FORMAT`.
  - A warning on tool redefinition.
  - Comma decimal separator.
  - Rejecting `FMAT,1`.
  - Arc-radius warnings.
- Remaining legacy Gerber:
  - `%KO`, `%IJ`, `%IO`, `%RO`.
  - `%AS` in either slot order.
  - A warning on `%IR` angles that aren't a multiple of 90°.
  - Rectangular holes in standard apertures (needs an IR change).
  - Storing `%LN`/`%IN` metadata.
- More Inspector detail: arc sweep and direction, region vertex list, slot length, macro primitive breakdown.

## 6. Won't do (deliberate behaviour)

- **Treating `%LS` and `%SF` as one shared scale.** This isn't what the standard says, so they stay separate.
- **Leaving clear-polarity objects out of the layer bbox.** The bbox drives fitting and diff alignment, so it stays geometric.
- **Defaulting to inch when `%FS`/`%MO` is missing.** We keep the mm 3:6 default, add a warning, and let Auto-fit choose the units from the other layers.
- **Printing and PostScript.** PNG/SVG export covers these.

## 7. Suggested order

1. **A1 Excellon robustness:** fixes geometry that is currently wrong, and is self-contained. Start the fixture library here.
2. **A2 Gerber correctness:** the largest correctness block, centred on the legacy transform matrix.
3. **B6 + B7 detection and tool handling:** small steps that finish the import hardening.
4. **B1–B4 session, transforms, Inv, reload/unload:** built together, because the session file is where transforms and invert flags are saved.
5. **B5 image export** from the UI. The command-line tool stays deferred to Milestone 4.
6. **B8 + B9 code reports and small UX items.**
7. **Tier C** items as real files turn up the need.

