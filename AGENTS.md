# Gerber Toolkit — Agent Instructions & Project Learnings

Authoritative design specs live in `docs/SPEC.md` and `docs/MILESTONE_1.md`.
Interactive GUI mockups in `docs/mockups/gui_mockups.html` (Concept D · Hybrid Workbench) are non-binding visual references only.

## 1. Repository & Git Rules
- **Author/Committer:** Repo-local Git config is set to `Anders Brandt <anderswb@gmail.com>` on branch `main`.
- **Never commit `reference/`:** `/reference/` is intentionally gitignored (`reference/samples/` contains private board data; `reference/ucamco/` contains Ucamco-copyrighted specs and test archives). Use them locally for testing/verification, and make integration tests reading `reference/` skip gracefully when the directory is absent.
- **Keep `Cargo.lock` tracked** (this is an end-user desktop + CLI application workspace).
- **Preserve CAM fixture bytes:** `.gitattributes` marks `.gbr`, `.art`, `.drl`, `.rou`, `.xnc`, `.ipc`, `.gbrjob`, `.zip`, `.pdf`, `.png` as binary/`-text`.

## 2. Build, Toolchain & Crate Stack
- **Toolchain (Windows):** Rust `1.100.1` (`edition = "2024"`, `rust-version = "1.95"` — note `gen` is a reserved keyword), MSVC Visual Studio Build Tools 2022. If `cargo` is not on the shell `PATH`, invoke `C:\Users\abr\.cargo\bin\cargo.exe`.
- **Offline Builds/Tests:** Run `cargo test --workspace --offline` once dependencies are cached. Only run `cargo fetch` outside the sandbox when adding or updating crates.
- **Pinned Compatible Versions (`Cargo.toml`):**
  - `eframe` / `egui` / `egui-wgpu` `0.37` (tracks `wgpu` `30`)
  - `i_overlay` `9`, `rstar` `0.12`, `lyon_tessellation` `1`
  - `zip` `7`, `rfd` `0.17`, `image` `0.25`, `toml` `1`, `directories` `6`, `pollster` `1`
- **`i_overlay 9` API & Range Notes:**
  - Integer inputs must stay within `[-2^(N-2), 2^(N-2)-1]` — for `Overlay<i32>`, validate rebased coordinates against `±(2^30 - 1)` (`±1.07 m`), not `i32::MAX`.
  - Use `ring.simplify(FillRule::NonZero, IntOverlayOptions::<u64>::default())` and `Overlay::<i32>::from_subj_and_clip(&a, &b).overlay(OverlayRule::..., FillRule::NonZero)`.
- **`egui 0.37` API notes:**
  - Use `egui::Panel::top/bottom/left/right(...).show(ui, ...)` and `egui::CentralPanel::default().show(ui, ...)` (not deprecated `show_inside`).
  - `egui::DroppedFile::path()` is a method returning `&Path` (not a field).

## 3. Architecture & Hard Invariants
- **Strict Layering:** `pcb-import` parsers never touch `wgpu`; everything normalizes into `pcb-ir`. Shared 2D geometry (`i128` predicates, `i_overlay` normalization, `rstar` R-trees, polarity-aware hit-testing, magnetic snapping, pairwise minimum edge-to-edge gap) lives in `pcb-geom` so `pcb-ui`, `pcb-render`, `pcb-drc`, and `pcb-cli` share one source of truth.
- **`i64` nm + `i_overlay` `i32` Rebasing:** `pcb-ir` stores coordinates in `i64` nanometers (`1 nm` resolution). Always rebase contours relative to their local `i64` bbox center before casting to `i_overlay`'s `i32` coordinates and restore the `i64` offset afterward (prevents overflow on `+1000 mm` far-origin boards).
- **Lossless `Region` + Two-Step `G36/G37` Union:** Store lossless exact line+arc `Contour`s in `pcb-ir::Region`. Normalize per consumer tolerance (`0.5–1 µm` GPU, `≤ 50–100 nm` DRC) by simplifying **each `D02`-separated contour individually** via `FillRule::NonZero` first (preserving cut-ins), then unioning across contours (required for Ucamco §4.10.4.3 opposite-wound overlapping contours).
  - When linearizing `ContourSegment::Arc`, always short-circuit `!full_circle && start == end` (valid `G74` 0° arc) before sweep-angle wrapping so it never expands into a spurious 360° circle.
- **Exact Gerber Semantics:**
  - Parse Gerber & Excellon from raw `&[u8]` with lossy UTF-8/Windows-1252 comment decoding (Ucamco `Example_1`/`Example_2` contain raw `0x96` bytes in `G04`).
  - Keep legacy `image_polarity` (`%IPPOS*%`/`%IPNEG*%`) separate from semantic `file_polarity` (`%TF.FilePolarity` / `.gbrjob` / Allegro `Mode: Negative`).
  - `%LS%` → `%LM%` → `%LR%` transform order around `(0, 0)`; compose nested `%AB%` transforms non-commutatively (`R(a) · M_x = M_x · R(-a)`); odd-parity mirror flips `TraceArc` CW ↔ CCW and mesh winding.
  - `%AM%` primitive `exposure` is an arithmetic expression (e.g., `1-$6`), rotates around `(0, 0)`, and `exposure == 0` clears only within that macro.
  - `%AB%` flashed under `%LPC*%` recursively toggles polarity; `%SR%` steps `+Y` then `+X`.
  - `%TD` clears `%TA`/`%TO` only — never `%TF`.
  - `%TO.N` may contain multiple comma-separated nets (`NetRef::Nets`) as well as empty (`Unconnected`) or `N/C` (`NoConnect`); `%TO.P` supports optional 3rd `function` field.
  - `ApertureId` is a sequential internal index (not raw `Dnn`) so legacy `Dnn` redefinitions stay safe.
  - Only warn on zero-size apertures (`C,0`) when actually flashed/stroked on physical imaging layers (never on `Outline`/`Component`/`VScore`/`Drawing`, nor when selected before `G36*`).
- **Excellon / XNC / Allegro Semantics:**
  - Tolerate optional whitespace after `;` in XNC attributes (`; #@! TF...`).
  - Support `T0`, single-digit `T1`, `FMAT,2`, `M71`/`M72`, negative coords, trailing-dot tool diameters (`T03C1.`), and `G02`/`G03` `A` radius (`≤ 180°`).
  - `.gbrjob` `FilesAttributes` can be partial (enrich matched paths without dropping unlisted files).
  - Allegro `G04 Layer:` classification must rank primary classes (`ETCH/*`, masks, silk, `ASSEMBLY`) ahead of `BOARD GEOMETRY/DESIGN_OUTLINE`.
- **GPU Rendering & Golden Tests (`pcb-render`):**
  - WGSL has no `@builtin(sample_pos)` — use `@interpolate(perspective, sample)` / `@interpolate(linear, sample)` (or `@builtin(sample_mask)`) for `4×` MSAA binary SDF coverage.
  - Use `cull_mode: None` on the transformed region/macro mesh pipeline for odd-parity mirrored instances.
  - Render `C,0` strokes/pins on `Outline`/`Component`/`VScore` layers as cosmetic 1–2 px screen-space hairlines/markers.
  - Ucamco's 8 golden `.png` files are binary `(255, 92, 38)` on `(0, 0, 0)` with arbitrary margins: compare by cropping each golden PNG to its non-black content bbox, rendering the Gerber world bbox to that exact pixel span, binarizing, and checking IoU + 1-px edge tolerance.
  - Do not hardcode fixed wall-clock import-time assertions; keep import parallel (`rayon`) and off the UI thread.
