# GerberKit — Agent Instructions

Check `docs/CODEBASE_MAP.md` before searching (indexes code modules + `docs/` specs).

## 1. Repository & Git Rules
- **Author:** `Anders Brandt <anderswb@gmail.com>` on `main`.
- **License:** **AGPL-3.0** (`LICENSE`, `Cargo.toml`, `README.md`, `pcb-ui` Welcome/About); preserve Lucide Icons ISC/MIT attribution (`crates/pcb-ui/assets/icons/LICENSE`, About).
- **Never commit `reference/`** (private/Ucamco archives); tests reading it must skip when absent.
- **Hygiene:** Track `Cargo.lock`; preserve binary CAM fixtures via `.gitattributes`. No machine-local paths (`%USERPROFILE%`). Keep `.github/workflows/ci.yml` and governance docs aligned; check `git status --short --untracked-files=all` for strays.

## 2. Toolchain, Builds & Test Policy
- **Windows:** Rust `1.100.1` (`edition = "2024"`, `rust-version = "1.95"` — `gen` reserved), MSVC 2022. Fallback `cargo`: `%USERPROFILE%\.cargo\bin\cargo.exe`. Missing `link.exe`: `cmd /c "\"C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools\VC\Auxiliary\Build\vcvars64.bat\" >nul && <cmd>"`.
- **Deps:** Pinned versions in `Cargo.toml`. Keep `[profile.dev.package."*"] opt-level = 2`. Run `cargo fetch` outside the sandbox only when changing deps.
- **Checks:** Iterate crate-scoped: `cargo check -p <c> --offline --message-format=short`, `cargo clippy -p <c> --offline --message-format=short -- -D warnings`, `cargo test -p <c> --offline <t> -- -q`. Do **not** auto-run the full 4-check gate; before committing/wrapping up, remind the user and ask to run `.\scripts\ci.ps1`.

## 3. Token-Efficiency & Workflow Gates
- **Visual QA Opt-In:** Never auto-run `ui-visual-qa` / `--capture-ui`; ask first (minimal `--filter`/`--theme`).
- **Large Files:** Before non-trivial edits to `[SPLIT-ON-TOUCH]` files (`>50 KB`, `docs/CODEBASE_MAP.md`), remind the user and ask whether to split them.
- **Targeted Reads:** Use `CODEBASE_MAP.md` Quick Index + line ranges, grep or check `## Section Index` before reading large `docs/*_SPEC.md`, and prefer `git diff --stat` or path-scoped diffs.

## 4. Core Architecture Invariants
- **Layering:** `pcb-import` never touches `wgpu`; parsers normalize to `pcb-ir`. Shared 2D geometry (`i128` predicates, `i_overlay`, `rstar`, hit-test, snap, edge-gap) lives in `pcb-geom`.
- **IR/Modules:** Thin `src/lib.rs` facades. Format-agnostic `pcb-ir` structs (wire quirks in sidecars like `NetlistExtras::Ipc356`). Tag unimplemented specs `**Status:** Planned`. No wall-clock import-time assertions; keep import parallel (`rayon`) off the UI thread.

## 5. On-Demand Subsystem Notes
Read **only** relevant note(s):
- **Map & Specs:** `docs/CODEBASE_MAP.md`
- **Gerber/Excellon/Allegro/PADS (`pcb-import`, `pcb-ir`):** `docs/agent-notes/import-and-formats.md`
- **IPC-D-356, DRC & Corpus (`pcb-import`, `pcb-drc`):** `docs/agent-notes/ipc356-and-drc.md`
- **Geometry/Render/Diff (`pcb-geom`, `pcb-render`, `pcb-diff`):** `docs/agent-notes/geometry-and-render.md`
- **UI (`pcb-ui`):** `docs/agent-notes/ui-and-egui.md` + `docs/GUI_STYLE_GUIDE.md` (both required)

## 6. Continuous Fine-Tuning
- **Budget:** `AGENTS.md` **≤ 40 lines / ≤ 4.0 KB**; each `docs/agent-notes/*.md` **≤ 60 lines / ≤ 6.0 KB**. No changelogs/dates/one-off notes.
- **Routing:** Repo-wide in `AGENTS.md`; crate lessons in `docs/agent-notes/*.md`; module/`>50 KB` updates in `CODEBASE_MAP.md`. High-signal durable lessons only (edit in place, 1-in/1-out). Apply factual/user corrections directly (note at wrap-up); propose policy changes first.
