# IPC-D-356 / 356A / 356B Netlist Importer & Toolset Integration Specification

**Status:** Implemented  
**Parent Document**: [SPEC.md](./SPEC.md)

---

## Section Index
| Section | Lines |
|---|---|
| 1. Purpose, Scope & Evidence Basis | L32-L59 |
| 2. Standard Lineage & Revision Support | L60-L80 |
| 3. File-Level Structure | L81-L115 |
| 4. Record Type Catalogue | L116-L148 |
| 5. Parameter & Comment Records | L149-L209 |
| 6. Test Point Records: Column Map | L210-L263 |
| 7. Field Semantics & Per-Field Deviations | L264-L317 |
| 8. Extended Records (IPC-D-356A & IPC-D-356B) | L318-L357 |
| 9. Units, Scaling & Coordinates | L358-L376 |
| 10. Tool Dialects & Known Deviations | L377-L397 |
| 11. Format, Revision & Dialect Detection | L398-L425 |
| 12. Three-Level Tolerant Parser Pipeline | L426-L444 |
| 13. Unified `pcb-ir` Data Model | L445-L600 |
| 14. Toolset Integration | L601-L663 |
| 15. Diagnostics, Import Summary & Strict Mode | L664-L699 |
| 16. Test Corpus & Acceptance Criteria | L700-L731 |
| 17. Open Questions & Clauses Requiring Purchased IPC-D-356B | L732-L758 |
| 18. Sources | L759-L762 |

---

## 1. Purpose, Scope & Evidence Basis

The importer reads any file claiming to be **IPC-D-356**, **IPC-D-356A**, or **IPC-D-356B**—or any common vendor dialect thereof—and normalizes it into a canonical `LogicalNetlist` (`pcb-ir`) so `pcb-geom`, `pcb-drc`, `pcb-ui`, and `pcb-cli` can overlay, inspect, pre-flight, and verify bare-board electrical connectivity against Gerber and Excellon/XNC data.

**In Scope:**
- Parsing all three revisions (`IPC-D-356`, `IPC-D-356A`, `IPC-D-356B`) and known EDA vendor dialects (Cadence Allegro/OrCAD, Altium Designer, KiCad, Siemens/Mentor PADS, DownStream CAM350, EAGLE/Fusion, P-CAD, NI Ultiboard, gEDA/pcb-rnd, FAB 3000) into one unified `pcb-ir` data model.
- Automatic detection of format, revision, units, bottom-side layer number, solder-mask convention, and writer dialect from file contents, with user overrides.
- Tolerant 3-level parsing that recovers from real-world column shifts, blank-for-zero digits, short/long lines, and encoding quirks while recording every deviation as a structured diagnostic.
- Full toolset integration across `pcb-ir`, `pcb-geom`, `pcb-import`, `pcb-drc` (Pre-Flight Audit + Milestone 2 netlist verification), `pcb-ui` (Import Review Dialog, Feature Inspector enrichment for RS-274X boards, Nets & Test Points panel, `Ctrl+K` Jump Palette, and toggleable canvas Test-Point / Ratsnest overlay), and `pcb-cli`.

**Out of Scope:**
- Writing/exporting IPC-D-356 files *(though the data model preserves raw record text and original `file_name` fields so an exporter can be added later)*.
- Bed-of-nails fixture or flying-probe test-program generation.
- ODB++, IPC-2581, and GenCAD importers *(separate specs, designed to populate the same `LogicalNetlist` IR)*.

### Evidence Basis & Confidence Labels
This specification is synthesized from public documentation (IPC's free preview of Revision B, AN40 for Revision A, DownStream's primer, CAD-tool docs, open-source readers/writers) **and** direct empirical inspection of production EDA exports (e.g., Cadence Allegro 23.1). It has not been checked against the purchased IPC-D-356B standard. Each format rule carries a confidence label:

| Label | Meaning | Implementation Policy |
|---|---|---|
| **`[V]` Verified** | Two independent public sources agree, or one source plus real exporter code / production sample | Hard-code as the default |
| **`[S]` Single source** | One public source only | Implement behind a named constant / well-scoped rule |
| **`[I]` Inferred** | Reading between sources, or observed heuristic only | Implement as a configurable heuristic |

**Design Stance:** No file is rejected for a formatting deviation that leaves net and position unambiguous. Every deviation emits a structured diagnostic (§15). `MUST`, `SHOULD`, and `MAY` follow RFC 2119.

---

## 2. Standard Lineage & Revision Support

Three revisions exist, and **Revision A** is what almost every CAD tool writes. The base test record (columns 1–57) is identical in the original and Revision A, so one parser covers both.

| Revision | Released | Self-Identification | What It Defines | Seen in Practice |
|---|---|---|---|---|
| **IPC-D-356** | March 1992 | No `VER`, or `P  VER   IPC-D-356` | Comment (`C`), parameter (`P`), test records (`3x7`), end record (`999`). One record per test point. | CAM350, EAGLE ULP, older KiCad, Allegro option |
| **IPC-D-356A** | January 1998 | `P  VER   IPC-D-356A` | Adds `VER`, `IMAGE` sections & step-and-repeat (`309`), `NNAME` long-net aliases, continuations (`017`, `027`, `088`, `099`), blind/buried vias (`307`), conductors (`378`), adjacency (`379`), outlines (`389`), passives (`370`, `380`), non-test features (`390`) | Altium, Allegro, PADS, KiCad, DipTrace, Ultiboard, FAB 3000 |
| **IPC-D-356B** | October 2002 (61 pp.) | `P  VER   IPC-D-356B` | Test-area & non-test-area records, generalized complex padstack records up to col 89, polygon copper & negative polygons, new shape syntax from col 58, end-point marking, new measurement records (`350`, `371`, `381`), six new parameters | Rare in real CAD exports; occasionally quoted by fabricators |

Dates and the Revision B change list are **`[V]`** (from IPC's ANSI preview pages). IPC states that Revision B is not strictly backward-compatible with A and that `P  VER` distinguishes them.

**Tiered Revision Strategy:**
- **IPC-D-356 & IPC-D-356A:** Complete first-class support.
- **IPC-D-356B Tier 1:** Covers everything B shares with A (header, net, refdes, pin, hole, access, location, `NNAME`, `307`, basic `378`, `379`, `389`, `999`) plus `P  VER IPC-D-356B`, B-header parameters (`SOURCE`, `SECONDARY_SIDE_LAYER`, etc.), columns 18–20, column 32 end-point flags, and lines up to 96 columns.
- **IPC-D-356B Tier 2:** Token-level capture of B-only syntax from column 58 onward and unknown B op-codes (`I-OPCODE-B`), stored verbatim without failing import. Full Tier 2 decoding requires the purchased standard (exact clauses listed in §17).

*(Historical note: The 80-column card image, `C`/`P` record classes, and `999` terminator inherit from the older IPC-D-350 family **`[I]`**, explaining legacy parameters like `DIM`.)*

---

## 3. File-Level Structure

A file is a sequence of fixed-width ASCII records, nominally 80 columns each. Real files routinely violate the 80-column rule, so the importer treats 80 columns as a hint, never a validity gate.

| Aspect | Standard Says | Real Files Do | Importer MUST |
|---|---|---|---|
| **Line length** | Exactly 80 columns in 356/356A **`[V]`**; up to 89 in 356B **`[V]`** | Trailing blanks stripped (3–79 chars); lines > 80 on field overflow | Right-pad working copy to 96 columns in memory; accept any length |
| **Line endings** | Revision B has a line-termination clause | CRLF, LF, bare CR, mixed | Accept all three, mixed |
| **Unterminated records** | Card-image heritage allows unterminated 80-byte records **`[I]`** | Rare | If no `\r`/`\n` exists and `bytes.len() % 80 == 0`, split every 80 bytes |
| **Encoding** | ASCII; `CODE` switches comments & `TITLE`/`NUM`/`REV` **`[V]`**; B allows 2-byte chars in comments | ASCII, Windows-1252, UTF-8 (with/without BOM), Shift-JIS in comments | Parse from raw `&[u8]`. Strip UTF-8 BOM. Decode UTF-8, fall back to Windows-1252. Never fail on a byte |
| **Tabs** | Not allowed | Appear after hand editing | Raise `W-TAB`, parse that line with Level 2 token parser (§12) |
| **Case** | Uppercase | Lowercase `c` or `p` in col 1 | Accept either |
| **Blank lines** | Not defined | Common at EOF | Ignore |
| **End of file** | `999` record **`[V]`** | Sometimes missing, or followed by junk / Ctrl-Z (`0x1A`) | Stop at `999`; drop trailing Ctrl-Z; non-blank text after `999` raises `W-TRAILING`; missing `999` raises `W-NOEOF` (maps to `WarningCategory::Truncation`) |
| **File extension** | None defined | `.ipc`, `.356`, `.d356`, `.ipc356`, `.net`, `.txt` | Detect by extension **and** content sniffing (§11) |

### Record Classes (Columns 1–3) **`[V]`**
- `C  ` (or `c  `): Comment
- `P  ` (or `p  `, tolerate `P `): Parameter
- `3nn`: Primary data record
- `0nn`: Continuation of the nearest preceding primary record
- `999`: End of job

### Section Order
Revision A prescribes this order **`[S]`** (Revision B reorders header to `JOB`, `VER`, `SOURCE`, `CODE`, `TITLE`, `NUM`, `REV` **`[S]`**), **and the importer MUST NOT depend on it**:
1. Header parameters (`JOB`, `CODE`, `UNITS`, `TITLE`, `NUM`, `REV`, `VER`)
2. `P  IMAGE PRIMARY` (`NNAME` aliases, test records, conductors, outlines, passives)
3. `P  IMAGE <n>` (`n = 2..9999`): one `309` translation record each
4. `P  IMAGE PANEL`: panel-level aliases, test records, conductors, outlines, adjacency
5. `999`

Most CAD exports omit `P  IMAGE` entirely; all records before any `IMAGE` directive belong to `PRIMARY`.

---

## 4. Record Type Catalogue

Five record types cover 95% of Gerber-tool value (`317`, `327`, `P`, `C`, `999`). All other known records are parsed for graphics, stackup spans, passives, or adjacency, and unknown records are preserved raw.

| Code | Continuation | Meaning | Since | Importer Action |
|---|---|---|---|---|
| `C  ` | — | Comment | 356 | Keep text; mine for writer signature, Allegro stackup/units, and alias hints |
| `P  ` | — | Parameter | 356 | Parse (§5) |
| `317` | `017` | Through-hole feature (pin, via, mounting hole) | 356 | Parse fully (§6) |
| `327` | `027` | Surface-mount pad feature | 356 | Parse fully (§6) |
| `337`, `347` | — | Tooling feature, tooling hole **`[S]`** | 356 | Parse as test record (`Ipc356RecordKind::ToolingFeature` / `ToolingHole`) |
| `367` | `067` | Non-plated tooling / mechanical hole | 356 | Parse as test record (`Ipc356RecordKind::ToolingHole`, default unplated) |
| `307` | `027`, `017` | Blind or buried via with start/end layer | A | Parse fully (§8) into `Ipc356TestAccess::Span` |
| `099` | — | Assigned test-point / fixture channel for preceding record | A | Parse probe side & `(x, y, z)`, keep tester field raw |
| `088` | — | Soldermask clearance of preceding record | A | Keep raw (layout not publicly documented) |
| `309` | — | Stepped-image translation (mirror, CW rot, offset) | A | Parse into `PanelImageTransform` (§8) |
| `378` | `078` | Conductor segments (and 356B polygons) for one net/layer | A / B | Parse lazily to `Ipc356Conductor` (§8) |
| `379` | `079` | Net adjacency list | A | Parse symmetrically into `LogicalNetlist::adjacencies` (§8) |
| `389` | `089` | Board, panel, score, or fabrication outline | A / B | Parse to `Ipc356Outline` (§8) |
| `370` | `070` | In-board (embedded) resistor, capacitor, or inductor | A | Parse 2-terminal passive (nets, locations, R/C/L, layer, name) |
| `380` | `080` | On-board resistor, capacitor, or inductor | A | Same as `370` |
| `390` | `090` | Non-test feature (fiducial, tooling, hi-pot, impedance) | A | Parse type name, layer, location, size; keep test values raw |
| `350` | `050`, `051` | Controlled-impedance measurement | B | Keep raw |
| `371`, `381` | `071`, `081` | Additional passive-component records | B | Keep raw |
| `999` | — | End of job | 356 | Stop reading |

### General Rules for Unlisted Codes
- Any `3x7` (`x` = digit) uses the §6 test-record layout. Middle digit class: `1` PTH, `2` SMD, `3` tooling feature, `4` tooling hole, `6` NPTH tooling hole **`[S]`**, `5`/`7`/`8`/`9` specialized test.
- Any `0nn` continues the nearest preceding primary record; the last two digits need not match (`027` legally follows `317`/`307`, `017` can follow `327` **`[S]`**). Comments between parent and continuation do not break the link.
- Any other unknown code raises `W-OPCODE` (in 356/356A) or `I-OPCODE-B` (in 356B) once per distinct code, and the line is stored in `raw_records`.

---

## 5. Parameter & Comment Records

### Parameter Layout (`P  `)
Column 1 is `P`, columns 2–3 are blank (tolerate 1 blank), keyword starts at column 4, value starts around column 10 through column 72 **`[V]`**. Parse by token from column 4 onward:
1. If text starts with `NNAME` (or vendor `CNAME`/`PNAME`/`LNAME`), apply the alias rule below.
2. Otherwise keyword = first whitespace-delimited token (case-insensitive), value = trimmed remainder.
3. Unknown keywords are stored in `header.other_params` and raise `I-PARAM`.

| Keyword | Value | Since | Importer Action |
|---|---|---|---|
| `JOB` | Job name / board path | 356 | Store; fallback for `BoardSpecs::project_id` |
| `CODE` | Character-set switch (`00` = ASCII) | 356 | Store |
| `UNITS` | `SI`, `CUST`, `CUST 0`, `CUST 1`, `CUST 2` (plus vendor `MM`/`INCH`) | 356 | Sets units (§9). A second differing `UNITS` raises `E-UNITS2` and keeps the first |
| `TITLE`, `NUM`, `REV` | Title, part number, revision | 356 | Store; enrich `BoardSpecs::project_revision` |
| `DIM` | `N` (or `A`) | 356 | Ignore **`[I]`** |
| `arrayDim` | `N` | KiCad | Ignore; **KiCad fingerprint `[V]`** |
| `VER` | `IPC-D-356`, `IPC-D-356A`, `IPC-D-356B` | A | Sets `declared_revision` (§11) |
| `IMAGE` | `PRIMARY`, `PANEL`, or integer `2..9999` | A | Switches active image section |
| `NNAME` | Alias + long net name | A | Alias dictionary (below) |
| `CNAME`, `PNAME`, `LNAME` | Vendor aliases for component, pin, layer | Vendor | Optional alias dictionaries (same parsing as `NNAME`) |
| `REMOVED_CONDUCTORS` | `Lnn` (cols 19–21) + 14-char net (cols 27–40) | A | Mark `(net, layer)` as having incomplete `378` graphics |
| `SOURCE` | Originating system | B | Store; use for dialect detection |
| `SECONDARY_SIDE_LAYER` | Bottom copper layer number **`[I]`** | B | Use as bottom-side access code (§7) |
| `TEST`, `GRID_UNITS`, `ADJACENCY`, `BOARD_THICKNESS` | B-only syntax (not public) | B | Store raw |

### Long Net Names (`P  NNAME`)
Because columns 4–17 hold only 14 characters, long net names are aliased **`[V]`**. Standard layout: `P  NNAME` in cols 1–8, 5-char alias in cols 9–13, blank in col 14, full name in cols 15–72.

**Five conventions observed in the field (importer MUST accept all five):**

| Convention | `P` / `C` Record Example | Net Field in Data Records | Writers | Label |
|---|---|---|---|---|
| Keyword is part of alias | `P  NNAME00001 LONG_NAME` | `NNAME00001` | PADS script, Allegro SKILL, gEDA pcb | **`[V]`** |
| Bare 5-char suffix (`M` + base-36) | `P  NNAMEM0001 LONG_NAME` | `M0001` | KiCad | **`[V]`** |
| Bare 5-char suffix (`m` + digits) | `P  NNAMEm0000 FLASH_IO1_MISOX` | `m0000` | **Cadence Allegro 23.1** (verified in `3306707-12.ipc`!) | **`[V]`** |
| Space-separated / unpadded alias | `P  NNAME NNAME7 LONG_NAME` or `P  NNAME7 LONG_NAME` | `NNAME7` | Script exporters | **`[S]`** |
| Alias table in `C  ` comments | `C  ... NNAME00001 LONG_NAME` | `NNAME00001` | Older Allegro (per `delta-gerber`) | **`[S]`** |

**Alias Resolution Rules:**
1. On a `P` record starting with `NNAME`: if a space immediately follows `NNAME`, the next token is the alias and the remainder is the full name; otherwise the text between `NNAME` and the next blank is the suffix, and the next token/remainder is the full name.
2. Multi-line continuation: if a subsequent `P  NNAME` line repeats the same alias (or has blank alias / leading `+`), append to the previous full name.
3. Register **both** `NNAME` + suffix **and** the bare suffix as keys for the full name.
4. In `C` records, matching `NNAME<suffix> <name>` registers both keys at lower priority than `P` records.
5. Resolve aliases **after the entire file is read** (definitions usually precede use, but not always).
6. A bare-suffix key resolves only if no real unaliased net has that exact name.
7. Flag any 58-character KiCad resolved name as `tail_truncated = true` (KiCad keeps only the last 58 chars **`[V]`**).
8. Conflicting definitions for one alias, or an unresolved `NNAME...` alias, raise `W-ALIAS`.

### Comment Records (`C  `) & Vendor Metadata Mining
Columns 1 is `C` (or `c`), text normally cols 4–72 (accept col 2 to EOL). Mine comments for:
- **Writer fingerprints** (§10).
- **Cadence Allegro header metadata** (verified in Allegro 23.1 `3306707-12.ipc`, enriches `BoardSpecs` when `.gbrjob` is absent):
  - `C  Unit of Measure: millimeter|mil|inch` (fallback unit hint)
  - `C  Number of etch Layers: <N>` → `BoardSpecs::copper_layer_count`
  - `C  Board Thickness(mils): <val>` → `BoardSpecs::total_thickness_nm`
  - `C  BOARD LAYER INFORMATION` table (`Layer Name`, `Material`, `Type`, `Film Type`, `Layer Number`) → `BoardSpecs::material_stackup`
- **P-CAD / utility hints**: `C  Units: inch|mm`, `C  Offset: (x, y)`.
- **Pin aliases**: `C  PIN <refdes>-<alias> <real_pin>` **`[S]`** (optional).

---

## 6. Test Point Records: Column Map (`3x7`, `307`, `017`, `027`, `067`)

Every `3x7` test record, `307` via record, and `017`/`027`/`067` continuation shares one 80-column layout **`[V]`** (1-based inclusive):

| 1-Based Cols | 0-Based Slice | Width | Field | Content |
|---|---|---|---|---|
| **1–3** | `0..3` | 3 | Operation code | `317`, `327`, `367`, `307`, `337`, `347`, `017`, `027`, `067` |
| **4–17** | `3..17` | 14 | Net name | Left-justified, no spaces. `N/C` or blank = unconnected single-point net |
| **18–20** | `17..20` | 3 | Unassigned / 356B | Blank in 356/356A. Revision B: complex-record end-point designator (keep raw) |
| **21–26** | `20..26` | 6 | Reference designator | Left-justified (`U12`, `VIA`, or blank) |
| **27** | `26..27` | 1 | Separator | `-` (or blank when no pin) |
| **28–31** | `27..31` | 4 | Pin | Left-justified alphanumeric (`4`, `AC24`, `SH1`, or blank) |
| **32** | `31..32` | 1 | Mid-point flag | `M` = mid-net point, blank = end point. Revision B adds end-point letters here |
| **33** | `32..33` | 1 | Hole marker | `D` if drilled, else blank |
| **34–37** | `33..37` | 4 | Hole diameter | Digits (blanks = leading zeros), in `0.0001 in` or `0.001 mm` |
| **38** | `37..38` | 1 | Plating | `P` plated, `U` unplated |
| **39** | `38..39` | 1 | Access marker | `A` |
| **40–41** | `39..41` | 2 | Access code | `00` both sides, `01` primary (top), `nn` layer `nn` |
| **42** | `41..42` | 1 | X marker | `X` |
| **43** | `42..43` | 1 | X sign | `+`, `-`, or blank (`+`) |
| **44–49** | `43..49` | 6 | X location | Digits (blanks = leading zeros) |
| **50** | `49..50` | 1 | Y marker | `Y` |
| **51** | `50..51` | 1 | Y sign | `+`, `-`, or blank (`+`) |
| **52–57** | `51..57` | 6 | Y location | Digits (blanks = leading zeros) |
| **58** | `57..58` | 1 | X-size marker | `X` (optional from col 58 onward) |
| **59–62** | `58..62` | 4 | Feature X size | Digits |
| **63** | `62..63` | 1 | Y-size marker | `Y` |
| **64–67** | `63..67` | 4 | Feature Y size | Digits; blank or `0000` means round (diameter = X size) |
| **68** | `67..68` | 1 | Rotation marker | `R` |
| **69–71** | `68..71` | 3 | Rotation | `000`–`360` CCW |
| **72** | `71..72` | 1 | Unassigned | Blank |
| **73** | `72..73` | 1 | Soldermask marker | `S` |
| **74** | `73..74` | 1 | Soldermask code | `0`, `1`, `2`, `3` (see §7 Soldermask quirk!) |
| **75–80** | `74..80` | 6 | Unassigned / `307` span | Blank, or in `307`: `Lnn` start layer (75–77) + `Lnn` end layer (78–80) |

Everything from column 58 onward is optional. In Revision B, columns 58+ may use the B shape syntax (circle, rectangle, rounded rectangle, bullet, donut) and extend to column 89; try fixed layout first and retain unrecognized text as `raw_b_tail`.

### Reference Test Lines (Use as First Unit Tests)
```text
00000000011111111112222222222333333333344444444445555555555666666666677777777778
12345678901234567890123456789012345678901234567890123456789012345678901234567890
317GND              U12   -4    D0350PA00X+012500Y+008750X0600          S0
327VCC_3V3          C145  -1          A01X+036438Y+041688X0360Y0300R270 S0
317NNAME00001       VIA        MD0120PA00X+020000Y-001500X0240          S3
327N/C              J3    -12         A06X+005000Y+005000X0250Y0800R000 S0
367N/C                          D1250UA00X+002000Y+002000X1250          S0
307SIG23            VIA        MD0060PA01X+009750Y+062880               S0L01L02
027SIG23            VIA               A01X+009750Y+062880X0120          S0
317Clk65            U2    -5    D 400PA00X  23000Y  12000X 600Y 600
999
```

---

## 7. Field Semantics & Per-Field Deviations

### Net Name
- Trim trailing blanks. Preserve exact case **and** keep a case-folded key (KiCad upper-cases all names **`[V]`**).
- `N/C` (case-insensitive) or blank = unconnected. **Each unconnected record MUST become its own single-point net** (`NetKind::Unconnected`, never merged into one net named `"N/C"`).
- **Anonymous CAM netlists**: When every named net matches `^\$?[A-Za-z]*\d+$` and no refdes is present (e.g., CAM350 extracted from Gerber **`[V]`**), tag nets as `NetKind::Anonymous` (usable for connectivity, not net naming).
- **Silent truncation**: If a file has zero `NNAME` definitions and at least one net fills all 14 columns, raise `W-TRUNC` (Ultiboard and old KiCad silently truncate **`[V]`**).
- **Sanitised characters**: KiCad replaces non-ASCII/non-printable chars with `?` **`[V]`** (handled by tiered matching in §14).

### Reference Designator & Pin
- Standard widths: 6-char refdes, 4-char pin. Missing `-` in col 27 MUST NOT reject the record (KiCad omits `-` when pin is empty **`[V]`**).
- `VIA` in refdes marks `is_via = true` **`[V]`**. `NOREF` and `NPIN` placeholders mean no designator **`[S]`**.
- `(refdes, pin)` is **not** unique across records (complex padstacks use `317`+`017`/`027`, and panels repeat via `309`).

### Mid-Point Flag (`M`)
- `M` in col 32 marks a mid-net node (KiCad sets it on every via and unnamed pad **`[V]`**). Store it for UI/test-point inspection; **ignore it for electrical connectivity**.

### Hole Diameter & Plating
- 4-digit max is `9999` (`0.9999 in` / `9.999 mm`); KiCad clamps larger holes to `9999` **`[V]`** → set `clamped_max = true` and raise `W-CLAMP`.
- **Hole size is advisory**: EAGLE's ULP had a 10× drill scale bug prior to 2.0.2 **`[V]`**. Take authoritative drill diameters from Excellon/Gerber drill hits and raise `I-HOLE` if they differ by `> 10%`.
- Missing plating letter defaults to `Plated` for `317`/`307` and `Unplated` for `367`.
- `D` on a `327` record is non-standard **`[S]`**; accept it and treat as via-in-pad.

### Access Code & Bottom-Layer Resolution
- `A00` = both sides (through), `A01` = primary (top), `Ann` = copper layer `nn` **`[V]`**.
- **Bottom-side number varies by tool**: KiCad, Allegro, and P-CAD write the copper layer count (`A08` on an 8-layer board **`[V]`**), while some legacy tools write `A02` regardless of layer count **`[I]`**.
- Resolve `bottom_layer` in strict priority order:
  1. User override
  2. `P  SECONDARY_SIDE_LAYER` (356B)
  3. Copper layer count from loaded Gerber set / `.gbrjob` / Allegro `C  Number of etch Layers`
  4. Highest layer number seen in any access code, `307`, or `378` record
- If only `A00`/`A01`/`A02` appear while `378` conductors reference layers `> 2`, raise `W-ACCESS`.
- In `307` records, the `LnnLnn` layer pair takes precedence over `Ann` **`[S]`**.

### Location
- Sign + 6 digits (`±99.9999 in` or `±999.999 mm`). Blank sign = `+`; blanks inside digits = leading zeros.
- Exactly `±999999` raises `W-CLAMP` (KiCad clamps far-origin boards **`[V]`**).
- Tolerate explicit decimal points (e.g., `X+12.345`) by parsing as floating-point in base units (`mm`/`in`), and tolerate a missing `Y` marker (`X+009750+062880` **`[S]`**) in Level 2.
- Y is positive upward. Origin often differs from Gerber origin → handled by registration (§14).

### Feature Size, Shape & Rotation
- `X` alone, or `Y == 0`, = `Circle { diameter_nm }` **`[V]`**.
- `X > 0` and `Y > 0` with `X != Y` = `Rectangle { width_nm, height_nm, rotation_udeg }`.
- `X == Y > 0` = **`RoundOrSquare`** (CAM350 writes `X = Y` for round pads **`[V]`**; disambiguate from the matched Gerber aperture).
- `9999` raises `W-CLAMP`.
- **Rotation sense**: Standard is CCW **`[S]`**, but KiCad writes the negated angle **`[V]`**. Store `rotation_sense_known = false` until verified against the matched Gerber pad.

### Soldermask (`S0`–`S3`) & Real-World Inversion Quirk
- **IPC-D-356A Standard (`MaskPresence`) `[V]`**: `S0` = no mask (exposed both sides), `S1` = masked on Primary/Top, `S2` = masked on Secondary/Bottom, `S3` = masked on Both sides (tented). Absent = `Unknown` (never `S0`).
- **Real-World Inversion Quirk (`MaskOpening`) `[V]`**: Verified directly in Cadence Allegro 23.1 (`3306707-12.ipc`): tented vias carry `S0`, top SMD pads (`A01`) carry `S1`, bottom SMD pads (`A08`) carry `S2`, and unmasked PTH pins (`A00`) carry `S3`—encoding **mask openings** instead of mask coverage!
- **Rule**: Store the raw `SolderMaskCode` (`S0`–`S3`) on each record **and** auto-detect `SolderMaskConvention` (`MaskPresence` vs `MaskOpening` vs `Unknown`) on `NetlistHeader` by checking whether `327` top SMD pads (`A01`) predominantly carry `S1` (`MaskOpening`) vs `S0`/`S2` (`MaskPresence`).

---

## 8. Extended Records (IPC-D-356A & IPC-D-356B)

### Conductor: `378`, continuation `078` **`[V]`**
- Cols 1–3: `378` (start) / `078` (continue). Cols 4–17: net/alias. Col 19–21: `Lnn` layer. Col 23+: free-form token stream.
- First token of `378` is always the aperture: `X<n>` (round diameter `n`) or `X<n>Y<m>` (rectangular).
- Subsequent tokens are modal coordinates `X<±n>Y<±n>` (omitted axis retains previous value). Space = draw segment; `*` = pen-up move (new chain).
- `078` carries coordinates only, inheriting net, layer, aperture, and modal `(X, Y)`.
- On an unrecognized 356B arc/polygon token, end the current chain, raise `W-CONDTOK` once per file, and continue.

### Adjacency: `379`, continuation `079` **`[S]`**
- Col 4+: subject net followed by space-separated adjacent net names (aliases allowed). `079` resumes in col 4.
- Store symmetrically (`A` adjacent to `B` implies `B` adjacent to `A`). Used to prioritize near-short checks, never to suppress shorts.

### Outline: `389`, continuation `089` **`[V]`**
- Same token grammar as `378`/`078`. Cols 4–17 hold outline type (`BOARD_EDGE`, `PANEL_EDGE`, `SCORE_LINE`, `OTHER_FAB`). Cols 19–21 are blank in 356A and hold a raw data-type tag in 356B. Aperture is display-only; centerline is the edge.
- `BOARD_EDGE` steps with `PRIMARY`; `PANEL_EDGE` does not; `SCORE_LINE`/`OTHER_FAB` step only if in `PRIMARY`.

### Blind & Buried Vias: `307` + `027`/`017` **`[V]`**
- Section 6 layout through col 74 (pad size blank), then `Lnn` start layer in cols 75–77 and `Lnn` end layer in cols 78–80. A blind via is followed by `027` describing its surface pad; a buried via has none.

### Complex Padstack Records: `017` / `027` / `067` **`[V]`**
Verified in Allegro 23.1 (`3306707-12.ipc`) and AN40:
```text
317GND              MECH1 -1   M      A01X+087600Y+052900X4800Y         S3
017GND              MECH1 -1   M      A08X+087600Y+052900X7000Y         S3
017GND                    -    MD4200PA00X+087600Y+052900
```
- Group a primary record (`3x7`/`307`) and all immediately following `017`/`027`/`067`/`088`/`099` continuations into **one `NetlistPadstack`** with one electrical node and multiple surface `NetlistTestPoint`s + one merged `hole`!

### Stepped Image: `309` **`[S]`**
- Cols 5–6: `MY` (mirror X → -X and reverse layers `n → copper_count + 1 - n`), cols 8–11: `Rnnn` (**clockwise** rotation `000`/`090`/`180`/`270`), cols 13–20: `X±nnnnnn`, cols 21–28: `Y±nnnnnn`.
- Transform order: **Mirror → CW Rotate → Offset**. Only `PRIMARY` is stepped; `PANEL` is not.

### Assigned Test Point (`099`), Passives (`370`/`070`, `380`/`080`), Non-Test Features (`390`/`090`) **`[S]`**
- **`099`**: Attaches to parent test record. Tester assignment in cols 22–37 (scheme char `X`/`C`/`B`/`P`/`S`/`R`, kept raw), tester side `Tnn` in 39–41, probe `X`/`Y` in 42–57, optional `Z` depth in 59–66, `I####` image in 68–72, 356B multi-test in 74–75.
- **`370`/`070` (in-board) & `380`/`080` (on-board) passives**: 2 records per component (one per terminal): net (4–17), `Ann` (19–21), terminal `X`/`Y` (23–38), kind `R`/`C`/`L` (col 40), nominal/low/high `####E±d` (42–48, 50–56, 58–64), name (66–79); continuation adds centroid (40–55), body `X####Y####` (57–66), layer `Lnn` (68–70). **Suppresses false shorts between the two joined nets in §14.**
- **`390`/`090` non-test features**: Type name in 4–17 (`MARK_PASS`, `MARK_FAIL`, `SUPPORT_POST`, `TOOL_EDGE`, `TOOL_FIXTURE`, `TOOL_TESTER`, `SHORTING_BLOCK`, `TRANSFER_POINT`, `ALIGN_POINT`, `IMPEDANCE_TEST`, `IMPED_TEST_REF`, `HYPOT_TEST`, `HYPOT_REF`), `Lnn` (19–21, `L00` = all), `X`/`Y` (23–38), size (40–49, accept `X` or `Y` in col 45), raw tail (50+).

---

## 9. Units, Scaling & Coordinates

All lengths convert immediately to exact **`i64` nanometers (`1 nm` resolution)**:

| `P  UNITS` Value | Linear Scale per Count | Angle | Confidence |
|---|---|---|---|
| `CUST` or `CUST 0` | `0.0001 in` = **`2,540 nm`** | Degrees | **`[V]`** |
| `CUST 1` | `0.001 mm` = **`1,000 nm`** | Degrees | **`[V]`** |
| `CUST 2` | `0.0001 in` = **`2,540 nm`** | Radians | **`[S]`** |
| `SI` or `SI 0` | `0.001 mm` = **`1,000 nm`** | Degrees / Radians unconfirmed | **`[I]`** |
| `SI 1` | `0.001 mm` = **`1,000 nm`** | Radians | **`[I]`** |
| Missing | Assume `CUST 0` (`2,540 nm`), raise `W-NOUNITS` | Degrees | **`[V]`** |

- Collapse spaces when matching (`CUST0` and `CUST  0` both match). Also accept vendor `MM`/`INCH`/`MILS` and comment hints (`C  Units:`, Allegro `C  Unit of Measure:`) only when `P  UNITS` is absent.
- Under radian unit modes (`CUST 2` / `SI`), read an integer `0..=360` in the 3-digit rotation field as degrees and raise `I-ANGLE`.
- **Scale validation against Gerber/drill data**: Compare netlist bbox against drill/copper bbox. If they agree within 2%, accept; otherwise test scale factors `{25.4, 1/25.4, 10, 0.1, 254, 1/254}`. If a unique factor matches, raise `W-SCALE` (and Pre-Flight `PF015`) and offer a one-click unit/scale override—never mutate coordinates silently.

---

## 10. Tool Dialects & Known Deviations

Fingerprints inform diagnostics and defaults; they never disable recovery paths.

| Writer | Fingerprint | Known Deviations & Habits | Label |
|---|---|---|---|
| **KiCad** (current) | `P  arrayDim   N`, `P  CODE  00`, `.d356` | Always `CUST 0`; upper-cased names; non-ASCII → `?`; `P  NNAMEM0001` bare alias; 58-char tail truncation; refdes/pin cut to 6/4; blank col 27 if no pin; `VIA`+`M`; bottom = copper count; `307`+`027` blind/buried; **negated rotation**; clamps at `9999`/`±999999`; padded to 80 | **`[V]`** |
| **KiCad** (older) | `P  arrayDim   N` without `JOB`/`VER` | No `NNAME`; last-14-char net truncation; unpadded lines; plain 356 | **`[S]`** |
| **Cadence Allegro** (`ipc356_out`) | `C  IPC-D-356 Output File from Allegro` **or** `Ouptut` (legacy typo) | 356 or 356A; `P  NNAMEm0000 FULL` bare alias **`[V]`** (or comment aliases in older builds **`[S]`**); multi-line `017` asymmetric PTH pads + drill **`[V]`**; **`S0`–`S3` inverted as mask openings** **`[V]`**; rich `C  BOARD LAYER INFORMATION` stackup table **`[V]`** | **`[V]`** |
| **Allegro SKILL** | `.ipc`, `P  NNAME#####` | Keyword-as-alias `NNAME#####` | **`[S]`** |
| **Altium Designer** | `Fabrication Testpoint Report for <board>.ipc` | 356A; imperial or metric; absolute or relative origin; optional `378`/`379`/`389` and `307` | **`[V]`** |
| **EAGLE / Fusion ULP** | `C  IPC-D-356 generated by EAGLE` | Plain 356, no `P` header; **untruncated long net names shifting all columns**; unpadded; omits `N/C`; drill scale changed in ULP 2.0.2 | **`[V]`** |
| **DownStream CAM350** | `C  CAM350 V<x>`, `P  JOB   CAM350`, `P  DIM   N` | Blank signs & blank leading zeros (`X  23000`, `D 400P`); round pads written as `X = Y`; numeric anonymous nets when extracted from Gerber; pad-centre drift up to 20–40 mil | **`[V]`** |
| **PADS** (script) | `C  end alias section` | 356A; `NNAME<n>` keyword-as-alias | **`[S]`** |
| **P-CAD** | `C  ... IPC-D-356A netlist export utility`, `C  Units:`, `C  Offset:` | Blank sign with zero-padded digits (`X 040685`); bottom = layer count (`A08`) | **`[S]`** |
| **NI Ultiboard** | None known | 14-char silent net truncation; no alias; no unit option | **`[V]`** |
| **gEDA / pcb-rnd** | None known | `CUST 0`/`CUST 1`; `NNAME` + 5 chars; spaces → `_` | **`[S]`** |
| **FAB 3000 / CAM** | Numeric nets, blank refdes | Anonymous netlist; endpoints-only or all points | **`[V]`** |

---

## 11. Format, Revision & Dialect Detection

Run on the first 200 non-blank lines plus a full op-code census:

### Content Sniffing (`classify::detect_file_kind`)
Accept as `DetectedFileKind::NetlistIpc356` if extension is `.ipc`/`.356`/`.d356`/`.ipc356`, **or** (for `.net`/`.txt`/extensionless) when **both** hold:
- `>= 90%` of sampled non-blank lines start with `C`/`c`, `P`/`p`, or three ASCII digits.
- At least one line starts with `317`, `327`, or `999`.

### Revision Detection (First Match Wins)
Store both `declared_revision` and `inferred_revision`; disagreeing values raise `I-REVMISMATCH`.
1. `P  VER` contains `356B` → **B**
2. Any B-only parameter (`SOURCE`, `TEST`, `GRID_UNITS`, `ADJACENCY`, `SECONDARY_SIDE_LAYER`, `BOARD_THICKNESS`) → **B**
3. Any trimmed line `> 80` cols whose op-code is **not** a `3x7` test record → **B (low confidence)**
4. `P  VER` contains `356A` → **A**
5. Any A-only construct (`IMAGE`, `NNAME`, `0nn`, `307`, `309`, `37x`, `38x`, `39x`) → **A**
6. Otherwise → **Original 356**

| Behavior Switched by Revision | 356 & 356A | 356B |
|---|---|---|
| Cols 18–20 of test records | Ignored | Stored raw (`endpoint_designator`) |
| Col 32 | `M` or blank | `M`, blank, or end-point letter |
| Col 58 onward | Fixed `X####Y####R###` + `S#` | Fixed tried first; unrecognized tail kept as `raw_b_tail` |
| Max useful column | 80 | 96 |
| Unknown `3nn`/`0nn` op-codes | `W-OPCODE` | `I-OPCODE-B` (stored raw) |

---

## 12. Three-Level Tolerant Parser Pipeline (`crates/pcb-import/src/ipc356/`)

1. **Load**: Read `&[u8]`, strip BOM, split lines (CRLF/LF/CR or 80-byte card-image), drop trailing Ctrl-Z, decode UTF-8 / Windows-1252.
2. **Sniff**: Validate per §11 (fail with `E-NOT356` only if not IPC-356).
3. **Pass 1 (Streaming — Parameters & Comments)**: Collect `UNITS`, `VER`, `NNAME`/`CNAME`/`PNAME`/`LNAME`, Allegro stackup hints, and writer fingerprints across the whole file before interpreting any coordinate.
4. **Pass 2 (Streaming — Data Records)**: Pad working copy to 96 cols; parse test records (Levels 1 → 2 → 3), attach `0nn` continuations to nearest eligible parent (comments do not break attachment; orphans raise `W-ORPHAN` and parse standalone if usable), parse `309`/`370`/`380`/`379`/`389`/`390`, and **lazily** parse (or only count) `378`/`078` conductors (important for 100+ MB files!).
5. **Resolve**: Apply alias maps, split `N/C`/blank into single-point nets, group primary + continuations into `NetlistPadstack`s, infer `bottom_layer` and `SolderMaskConvention`, check `W-DUPPOINT` (two points at same location & layer on different nets), convert all numbers to `i64` nm, and compute `bbox`.
6. **Optional Panel Expansion**: Keep `PRIMARY` unexpanded by default; expand `309` transforms on demand for panel view.

### Test Record Parsing Levels
- **Level 1 (Fixed Columns)**: Valid iff col 39 == `A` + 2 digits, col 42 == `X`, col 50 == `Y`, cols 43–49 and 51–57 are `[ +-]?[ \d]+` (with ≥ 1 digit), and col 33 is `D` or blank. Strip internal spaces in numeric fields.
- **Level 2 (Anchor & Token Fallback)**: Triggered when Level 1 fails or line has tabs. Search from col 28 for `A\d{2}\s*X[ +-]?\s*\d` (with optional `D[ \d]{4}[PU ]` prefix immediately before it), parse tail (`D`, `A`, `X`, optional `Y`, optional `X`/`Y`/`R`, `S`, `LnnLnn`), recover net/refdes/pin/midpoint `M` from head (split refdes/pin at last `-`), and raise `W-SHIFT` with `(anchor_col - 39)`.
- **Level 3 (Graceful Failure)**: If no anchor matches, store line in `raw_records`, raise `E-RECORD`, and continue. One bad line never aborts import.

### Internal Net-Name Matching
`378` and `379` net keys match test-record nets after alias resolution (exact first; fall back to case-insensitive and raise `I-NETCASE`).

---

## 13. Unified `pcb-ir` Data Model (`crates/pcb-ir/src/netlist.rs`)

Attach `pub netlist: Option<LogicalNetlist>` directly to `pcb_ir::Board` (kept separate from `Board::layers` so physical copper/drill rendering, Realistic 2D Preview, Gerber Diff, and Drill Histogram are never polluted).

To keep `pcb-ir` cleanly compatible with **ODB++**, **IPC-2581**, and **Gerber X2** netlists without leaking IPC-356 wire details into other importers, `LogicalNetlist` is split into two layers:
1. **Format-Agnostic Core** (`LogicalNetlist`, `LogicalNet`, `NetlistPadstack`, `NetlistPadPoint`, `NetlistHole`, `NetlistPassive`, `NetlistRegistration`): Consumed directly by `pcb-geom`, `pcb-drc`, `pcb-ui`, and `pcb-cli`. Supports both coordinate-based matching (IPC-D-356) and direct `(LayerId, prim_idx)` primitive links (`feature_refs`, for ODB++/IPC-2581).
2. **Format-Specific Sidecar** (`extras: Option<NetlistExtras>`): `NetlistExtras::Ipc356(Box<Ipc356Extras>)` stores IPC-356-only metadata (`declared_revision`, `inferred_revision`, `mask_convention`, per-point `opcode`/`access`/`parse_level`/`probe`, `378` conductors, `389` outlines, `390` non-test features, `309` panel steps, and `raw_records`) so raw text and provenance are preserved for diagnostics and future export without forcing ODB++/IPC-2581 importers to fabricate IPC-356 fields.

```rust
/// Format that produced a `LogicalNetlist`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum NetlistSourceKind {
    IpcD356,
    IpcD356A,
    IpcD356B,
    OdbPP,
    Ipc2581,
    GerberX2,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum NetKind {
    Named,
    Anonymous,   // CAM-extracted numeric nets
    Unconnected, // Single-point N/C or blank record
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ResolvedLayer {
    Top,
    Bottom,
    Inner(u16),
    Both,
    Span { from: u16, to: u16 },
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum NetlistPadShape {
    Unknown,
    Circle { diameter_nm: i64 },
    Rectangle { width_nm: i64, height_nm: i64 },
    /// X == Y > 0 (e.g. CAM350 writes round pads as X = Y); disambiguated against Gerber aperture.
    RoundOrSquare { size_nm: i64 },
    /// Revision B shape syntax kept raw until standard clauses are implemented.
    RawB(SymbolId),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetlistHole {
    pub diameter_nm: i64,
    pub plated: bool,
    pub clamped_max: bool, // true if raw 4-digit IPC field == 9999
}

/// One accessible surface pad/point belonging to a `NetlistPadstack` (format-agnostic).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetlistPadPoint {
    pub resolved_layer: ResolvedLayer,
    pub pad_shape: NetlistPadShape,
    pub rotation_udeg: Option<i32>,
    pub rotation_sense_known: bool,
    /// `Some(true)` = mask opening (exposed), `Some(false)` = tented/covered, `None` = unknown.
    pub solder_mask_open: Option<bool>,
    /// Optional index into `Ipc356Extras::point_meta` (or future format metadata).
    pub format_meta_idx: Option<u32>,
}

/// One physical padstack / net node (primary `3x7`/`307` + merged continuations, or ODB++/IPC-2581 pin/via).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetlistPadstack {
    pub net_idx: u32,
    pub component: Option<SymbolId>,
    pub pin: Option<SymbolId>,
    pub is_via: bool,
    pub is_midpoint: bool,
    pub position_nm: PointNm, // File coordinates before registration transform
    pub hole: Option<NetlistHole>,
    pub span: Option<(u16, u16)>,
    pub points: SmallVec<[NetlistPadPoint; 1]>,
    /// Optional direct `(LayerId, prim_idx)` links populated by ODB++ / IPC-2581 / Gerber X2.
    pub feature_refs: SmallVec<[(LayerId, u32); 2]>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogicalNet {
    pub name: SymbolId,              // Resolved full name (or synthetic id for Unconnected)
    pub file_name: Option<SymbolId>, // Raw cols 4-17 text or alias when different from `name`
    pub alias_key: Option<SymbolId>,
    pub net_class: Option<SymbolId>, // Populated by ODB++ / IPC-2581 when available
    pub kind: NetKind,
    pub padstack_indices: Vec<u32>,
    pub possibly_truncated: bool,    // 14-char without NNAME
    pub tail_truncated: bool,        // 58-char KiCad alias
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetlistPassive {
    pub kind: char, // 'R', 'C', 'L'
    pub name: SymbolId,
    pub layer: u16,
    pub terminals: [(u32, PointNm); 2], // (net_idx, pos)
    pub raw_values: String,
}

/// Non-destructive registration/unit override applied on read, never baked into raw coords.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetlistRegistration {
    pub offset_nm: PointNm,
    pub mirror_y: bool,
    pub rotation_cw_deg: u16,
    pub scale_num: i64, // Default 1 (identity)
    pub scale_den: i64, // Default 1 (identity)
}

/// Format-specific sidecar data attached to `LogicalNetlist`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum NetlistExtras {
    Ipc356(Box<Ipc356Extras>),
}

/// IPC-D-356 / 356A / 356B format-specific metadata and auxiliary records.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Ipc356Extras {
    pub declared_revision: Option<NetlistSourceKind>,
    pub inferred_revision: Option<NetlistSourceKind>,
    pub writer: Option<String>,
    pub writer_evidence: Option<String>,
    pub bottom_layer: Option<u16>,
    pub mask_convention: SolderMaskConvention,
    pub point_meta: Vec<Ipc356PointMeta>, // opcode, TestAccess, SolderMaskCode, AssignedProbe, parse_level, line
    pub conductors: Vec<Ipc356Conductor>, // 378/078
    pub outlines: Vec<Ipc356Outline>,     // 389/089
    pub non_test_features: Vec<Ipc356NonTestFeature>, // 390/090
    pub panel_images: Vec<PanelImageTransform>,       // 309
    pub raw_records: Vec<RawNetlistRecord>,
}

/// Canonical board-level logical netlist (stored as `Board::netlist`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LogicalNetlist {
    pub source_filename: String,
    pub source_kind: Option<NetlistSourceKind>,
    pub copper_layer_count: Option<u16>,
    pub registration: NetlistRegistration,
    pub nets: Vec<LogicalNet>,
    pub padstacks: Vec<NetlistPadstack>,
    pub adjacencies: Vec<(u32, u32)>, // symmetric net_idx pairs
    pub passives: Vec<NetlistPassive>,
    pub bbox: Option<BBoxNm>,
    pub extras: Option<NetlistExtras>,
}
```

---

## 14. Toolset Integration (Registration, Geometry, Pre-Flight, DRC & UI)

### 14.1 Crate Integration Map
```text
crates/
├── pcb-ir/src/
│   ├── netlist.rs           # LogicalNetlist, NetlistPadstack, NetlistTestPoint, etc.
│   └── board.rs             # Add `pub netlist: Option<LogicalNetlist>` to `Board`
├── pcb-geom/src/
│   └── netlist_spatial.rs   # NetlistSpatialIndex (rstar R-tree) + vector-histogram registration
├── pcb-import/src/
│   ├── ipc356.rs            # 3-level IPC-D-356/356A/356B parser + Allegro comment stackup miner
│   ├── classify.rs          # Content sniffing (§11) for .ipc/.356/.d356/.net/.txt
│   ├── loader.rs            # Stage NetlistIpc356 with include=true; enrich BoardSpecs
│   └── lib.rs               # Parse IPC-356 in import_plan(); optional 389 BoardProfile fallback
├── pcb-drc/src/
│   ├── preflight.rs         # PF015 (registration/scale mismatch) & PF016 (layer count mismatch)
│   └── netlist_check.rs     # [Milestone 2] Physical-vs-logical Open/Short/X2 comparison
└── pcb-ui/src/
    ├── import_dialog.rs     # Enable NetlistIpc356 row, revision/units/writer display + unit override
    ├── panels.rs            # Feature Inspector IPC-356 lookup, Nets panel, Ctrl+K net/pin search
    ├── viewport.rs          # Toggleable Test-Point markers + Selected-Net highlight & ratsnest
    └── app.rs               # Hold NetlistSpatialIndex, selected net, View menu toggle
```

### 14.2 Registration to Gerber & Drill Data (`pcb-geom`)
Because IPC-356 origins frequently differ from Gerber origins (§7):
1. Gather plated-hole padstacks from `LogicalNetlist` and plated drill hits from `Board::layers` (fallback to outer-layer SMD pads vs flashed copper pads if no drills exist).
2. Test `(0, 0)` offset first (`50 µm` hole tolerance). If `>= 90%` match, accept zero offset.
3. Otherwise build a vector histogram of `(hit - point)` pairs and test the top candidate offsets; accept if `>= 90%` match and no second offset scores within 10 points **`[S]`**.
4. If still `< 90%`, repeat with Y-mirror, §9 scale factors (`25.4`, `1/25.4`, `10`, `0.1`), and `90°` rotations.
5. Present the chosen `NetlistRegistration` and score in the UI; allow manual override and never bake it destructively into raw coordinates.

### 14.3 Spatial Index (`pcb-geom::NetlistSpatialIndex`)
- `rstar::RTree` over registered `NetlistPadstack` bounding boxes (`i64` nm).
- `find_matching_padstacks(point_nm, layer_role, bottom_layer, tol_nm)` filters by side/layer compatibility (`A01` → Top, `A<bottom>` → Bottom, `A00` → any drilled layer, `Span` → included layers).
- For pad matching, prefer *"point lies inside copper feature"* over strict center-to-center distance (handles CAM350's 20–40 mil pad-center drift **`[S]`**).
- `padstacks_in_bbox(bbox)` enables fast viewport frustum culling for the test-point overlay.

### 14.4 Pre-Flight Audit (`pcb-drc::preflight`, Implemented)
*(Scale and bottom-layer ambiguity checks `W-SCALE` and `W-ACCESS` emit directly into `Board::warnings` during `pcb-import`, and `crates/pcb-drc` enforces top-level IPC-356 registration checks via `PF020` per [PREFLIGHT_SPEC.md](./PREFLIGHT_SPEC.md) and physical-vs-logical verification via `PF021`–`PF023` per [NETLIST_SPEC.md](./NETLIST_SPEC.md):)*
- **`PF015` (Error — IPC-356 Registration / Scale Mismatch)**: Fires when `netlist.bbox` fails to intersect the board profile/copper envelope (+2 mm) or differs in scale by `> 2.5×` / `< 0.1×` (reports suggested scale factor from §9 if a unique factor matches).
- **`PF016` (Warning — IPC-356 Copper Layer Count Mismatch)**: Fires when `netlist.copper_layer_count` / `bottom_layer` disagrees with the imported copper layer count (when `>= 2` copper layers are present).

### 14.5 Physical-vs-Logical Netlist Verification (`pcb-drc`, Milestone 2)
- Build physical copper islands per layer (boolean-flattened via `i_overlay`), join through plated drill spans (accounting for backdrills), and seed islands with registered `NetlistPadstack` points (`A00` seeds all spanned layers; `378` conductors optionally seed plane fragments).
- **Comparison Outputs**:
  - **Short**: One island group holds `>= 2` distinct named nets *(suppress and tag "joined by embedded component" if linked by a `370`/`380` passive; use `379` adjacency only to rank near-short candidates)*.
  - **Open**: One named net spans `>= 2` disconnected island groups.
  - **Unconnected pad touched**: An `N/C` point shares an island with any other point.
  - **Point off copper** / **Unlabelled copper** (`Info`) / **Missing hole**.
- **4-Tier Gerber X2 `.N` Matching**: (1) Exact → (2) Case-insensitive → (3) Sanitised (`?` wildcard for non-ASCII) → (4) 14-char or 58-char suffix match.
- **Advisory Cross-Checks**: Resolve `RoundOrSquare` and `rotation_sense_known` from the matched Gerber aperture; raise `I-HOLE` if hole differs `> 10%` and `I-PADSIZE` if pad differs `> 20%`.

### 14.6 Desktop UI (`pcb-ui`)
1. **Import Review Dialog**: Enable `Use` checkbox for `NetlistIpc356` (`include = true` by default); show detected revision, units, writer, and an editable unit override dropdown.
2. **Feature Inspector Enrichment**: Clicking any copper pad, via, or drill hit on RS-274X Gerbers (lacking X2 `%TO.N`/`%TO.P`) queries `NetlistSpatialIndex` and displays the matched **IPC-356 Net** (clickable to highlight), **RefDes.Pin**, **Access / Mask Status** (using detected `SolderMaskConvention`), and **Midpoint/Drill** info. Highlights any X2-vs-IPC-356 disagreement in amber.
3. **Nets & Test Points Panel**: Searchable/sortable table (`Net Name`, `Pins`, `Vias`, `Test Points`) with filter chips (`All`, `Named`, `N/C`, `Tooling`); clicking a net highlights all its nodes on canvas with `Fit Net` and expandable per-pin jump list.
4. **Command / Jump Palette (`Ctrl+K` / `Ctrl+F`)**: Search IPC-356 nets, components, and `RefDes.Pin` directly even on legacy RS-274X packages.
5. **Canvas Overlay (`View → IPC-356 Test Points`)**: Lightweight `egui::Painter` overlay culled by `NetlistSpatialIndex` (circle+crosshair for PTH/vias, square for SMD, dashed X for NPTH tooling, optional `390` markers, plus bright halo + minimum-spanning-tree **ratsnest flylines** for the selected net).

---

## 15. Diagnostics, Import Summary & Strict Mode

Only `E-NOT356` stops an import. All other diagnostics map into `Board::warnings` (`ParseWarning`), carrying code, severity, line number, column (when known), and original line text. Repeated codes are grouped with a total count (first 20 instances retained in full).

| Code | Severity | Raised When |
|---|---|---|
| `E-NOT356` | Fatal | Content sniffing fails (§11) |
| `E-RECORD` | Error | Test record fails Level 1 and Level 2 (no recoverable access/location) |
| `E-UNITS2` | Error | Second `UNITS` parameter disagrees with the first |
| `W-NOUNITS` | Warning | No `UNITS` parameter (`CUST 0` assumed) |
| `W-SCALE` | Warning | Extents disagree with Gerber/drill by a known scale factor |
| `W-CLAMP` | Warning | Coordinate `== ±999999`, or hole/pad size `== 9999` |
| `W-NOEOF` | Warning | Missing `999` terminator (`WarningCategory::Truncation`) |
| `W-TRAILING` | Warning | Non-blank text after `999` |
| `W-TAB` | Warning | Tab character in a data record |
| `W-SHIFT` | Warning | Test record required Level 2 anchor parse (reports column shift) |
| `W-OPCODE` | Warning | Unknown op-code in 356/356A file |
| `W-ORPHAN` | Warning | `0nn` continuation with no eligible parent |
| `W-ALIAS` | Warning | Conflicting/duplicate alias definition, or unresolved alias |
| `W-TRUNC` | Warning | Zero `NNAME` records and `>= 1` net fills all 14 columns |
| `W-ACCESS` | Warning | Bottom-side layer number is ambiguous |
| `W-CONDTOK` | Warning | Unrecognized token in `378`/`389` stream |
| `W-DUPPOINT` | Warning | Two points at identical location & layer on different nets |
| `I-REVMISMATCH` | Info | Declared `P  VER` and inferred revision differ |
| `I-OPCODE-B` | Info | Unknown op-code in 356B file (stored raw) |
| `I-PARAM` | Info | Unknown `P` parameter keyword |
| `I-ANGLE` | Info | Integer `0..360` rotation read as degrees under radian `UNITS` |
| `I-NETCASE` | Info | Internal `378`/`379` net matched only case-insensitively |
| `I-HOLE` | Info | Advisory hole diameter differs from drill file by `> 10%` |
| `I-PADSIZE` | Info | Feature size differs from matched Gerber pad by `> 20%` |

- **Import Summary**: Displays declared & inferred revision, units, writer (with evidence), op-code census, net counts (named/anonymous/unconnected), test points per layer, Level-2 recovery percentage, bottom-layer resolution, solder-mask convention, and diagnostic counts.
- **Strict Mode (Optional Validator)**: Promotes all `W-*` to `Error` and enforces exact 80-col lines, `JOB` first, header order, `999` last, no spaces in net names, and mandatory `-` in col 27 when a pin is present.

---

## 16. Test Corpus & Acceptance Criteria

### 16.1 Synthetic Unit Tests (`crates/pcb-import/src/ipc356.rs`)
| Test | Input Property | Expected |
|---|---|---|
| `ref_fixed` | All 8 reference records (§6) | Level 1 parse, exact `i64` nm values |
| `short_line` | Reference records with trailing blanks stripped | Identical to `ref_fixed` |
| `blank_digits` | `X  23000Y  12000X 600Y 600`, `D 400P` | Level 1 parse, exact values |
| `shift_net` | 25-character untruncated net name (EAGLE quirk) | Level 2, exact fields + `W-SHIFT` |
| `shift_refdes` | 9-character refdes | Level 2, split at last `-` + `W-SHIFT` |
| `no_dash` | `VIA` with blank col 27 | Refdes `VIA`, pin `None` |
| `no_y_marker` | `X+009750+062880` | Level 2, `Y = +62880` |
| `nc_split` | Three `N/C` records + two blank-net `367`s | Five distinct `NetKind::Unconnected` nets |
| `alias_variants` | `P  NNAME00001`, `P  NNAMEM0001`, `P  NNAMEm0000`, `P  NNAME NNAME7`, `C  NNAME...`, late definition, multi-line continuation | All resolve to full net names |
| `units_each` | `CUST`, `CUST 0`, `CUST 1`, `CUST 2`, `SI`, none, explicit decimals | Exact `2540 nm` / `1000 nm`, `W-NOUNITS` for none |
| `complex_group` | `317` + two `017` at one location (Allegro asymmetric PTH) | One `NetlistPadstack`, two surface points, one hole |
| `blind_via` | `307` (`L01L02`) + `027` | Span `(1, 2)`, one surface point |
| `mask_convention` | Allegro `S0`/`S1`/`S2`/`S3` vs literal 356A | Correctly infers `MaskOpening` vs `MaskPresence` |
| `conductor_modal` | `378GROUND` + `078` continuation | One `NetlistConductor`, modal X/Y carried, two chains |
| `adjacency_sym` | `379 A B` | Symmetric `(A, B)` and `(B, A)` |
| `image_step` | `309` with `MY`, `R090`, offset | Mirror → CW rotate → offset, layers reversed |
| `bottom_infer` | Access `00`/`01`/`06` vs ambiguous `00`/`01`/`02` + `378 L04` | `bottom = 6`; ambiguous raises `W-ACCESS` |
| `eof_and_encoding` | Missing `999`, UTF-8 BOM, CRLF, bare CR, Ctrl-Z, Latin-1 byte, unterminated 80-byte cards | Clean parse, `W-NOEOF` when missing |
| `not_356` | Gerber, Excellon, GenCAD inputs | `E-NOT356` |

### 16.2 Reference Suite & End-to-End Tests (skip gracefully if `reference/` is absent)
- **Allegro 23.1 (`reference/samples/allegro-3306707-12/netlist/3306707-12.ipc`)**: Verify `IpcD356A`, `CUST 1` (`1000 nm`), `m0000`–`m0005` resolved (`FLASH_IO1_MISOX`, etc.), `017` continuations merged onto parent padstacks, `MaskOpening` detected, 8-layer stackup extracted, and `bbox` (`0.75..119.25 mm × 0.60..81.25 mm`) aligns with Allegro `.art` Gerbers with zero `PF015`/`PF016` errors.
- **Additional corpus targets**: KiCad (current + legacy), EAGLE/Fusion ULP, Altium Testpoint Report (metric & imperial, with `378`/`379`/`389`), PADS, CAM350, gEDA/pcb-rnd, and any 356B sample.
- **Performance & Fuzzing**: 200 MB `378`-heavy file loads with conductors disabled in `< 10 s` with bounded memory; random byte flips / truncations never panic.

---

## 17. Open Questions & Clauses Requiring Purchased IPC-D-356B

Revisions **356** and **356A** are completely implementable from this specification. Full Tier 2 **IPC-D-356B** support requires purchasing IPC-D-356B (61 pp., supersedes 356/356A) for the following unpublished clauses:

| Item | IPC-D-356B Clause | Current Tier 2 Handling |
|---|---|---|
| Test-area & non-test-area op-codes | 8.1, Table 8-1 | Parsed with 356A layout through col 57 |
| Shape syntax (circle, rect, rounded-rect, bullet, donut) | 8.7.1–8.7.5 | Cols 58+ kept raw (`NetlistPadShape::RawB`) |
| Soldermask-defined edges & test-area attributes | 8.9, 8.10 | Kept raw |
| Complex record format to col 89 & end-point designator | 8.11, 8.2.2, App. F | Cols 18–20 & 81–89 kept raw; padstack grouping still works |
| Non-conductive hole op-code | 8.12, Table 8-6 | Handled via `I-OPCODE-B` raw record |
| Polygon & negative-polygon records; arcs in conductors | 10.1.11, 10.2 | Chain ends cleanly on unknown token (`W-CONDTOK`) |
| Outline data-type identifier | 10.3.3 | Stored as `Ipc356Outline::data_tag` |
| Parameters `TEST`, `GRID_UNITS`, `ADJACENCY`, `SECONDARY_SIDE_LAYER`, `BOARD_THICKNESS`, `SOURCE` | 6.11–6.16 | Stored raw (`SECONDARY_SIDE_LAYER` parsed as `u16`) |
| Field-delimited record form | 4.4 | Best-effort Level 2 token fallback |
| Measurement records `350`/`050`/`051`, `371`/`381` | 12.1, 12.3 | Stored raw |
| Complete op-code catalogue | Appendix B | Unknown codes captured cleanly as raw |

**Remaining unconfirmed 356A items:**
- Exact angle unit of `UNITS SI` (`mm` is certain).
- Layout of `088` soldermask-clearance continuation.
- Exact meaning of `DIM` and middle digits `3`/`4`/`5` in `3x7`.
- Whether `079`/`089` always start in col 4 across all writers.
- Altium's exact metric `UNITS` string and `NNAME` convention (needs one real Altium metric export).

---

## 18. Sources

- **Read in full**: IPC-D-356A Application Note AN40 (`ipc_356a_net_list.pdf`), ANSI IPC-D-356B Preview Pages (`preview_IPC+D-356B-2002.pdf`), Rich Nedbal / DownStream *IPC-D-356 Simplified*, KiCad `export_d356.cpp`, `delta-gerber` README, Unisoft CAD importers page, and local Cadence Allegro 23.1 production output (`reference/samples/allegro-3306707-12/netlist/3306707-12.ipc`).
- **Consulted via excerpts**: IPC-D-356B store summary, `pcb-tools/gerber/ipc356.py`, `pcb-guardrails`, `weft-boardchecker/src/ipc356.rs`, `pcb-rnd/import_ipcd356`, EAGLE `ipc-d-356.ulp`, Autodesk Fusion/Cadence/NI/PADS user forums, Allegro SKILL netlister, PADS extractor gist, Altium Testpoint Setup docs, CAM350 10.9 release notes, gEDA bug 996319, `hive-hwde` PR 517, `lamina` PR 15, FAB 3000 help, KiCad dev list.
