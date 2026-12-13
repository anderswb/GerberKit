# GerberKit — Agent Instructions

Check `docs/CODEBASE_MAP.md` before searching the workspace. Authoritative specs live in `docs/` (`SPEC.md`, `MILESTONE_1.md`, `IPC356_SPEC.md`, `PREFLIGHT_SPEC.md`, `DIFF_SPEC.md`, `SETTINGS_SPEC.md`, `CORPUS_TEST_SPEC.md`, `GUI_STYLE_GUIDE.md`).

## 1. Repository & Git Rules
- **Author/Committer:** Repo-local Git config is `Anders Brandt <anderswb@gmail.com>` on branch `main`.
- **License:** **AGPL-3.0** (`LICENSE`, `license = "AGPL-3.0-only"` in `Cargo.toml`, reflected in `README.md` and `pcb-ui` Welcome/About modals; keep Lucide Icons ISC/MIT attribution in `crates/pcb-ui/assets/icons/LICENSE` and About modal intact).
- **Never commit `reference/`:** Gitignored (private board data + Ucamco-copyrighted archives). Tests reading `reference/` must skip gracefully when absent.
- **Keep `Cargo.lock` tracked**; preserve binary CAM fixtures via `.gitattributes`.
- **Public Repo Hygiene:** Never commit personal/machine-local paths (use `%USERPROFILE%`), keep `.github/workflows/ci.yml` and governance docs aligned, and verify `git status --short --untracked-files=all` has no stray artifacts.

## 2. Toolchain, Builds & Test Policy
- **Toolchain (Windows):** Rust `1.100.1` (`edition = "2024"`, `rust-version = "1.95"` — `gen` is reserved), MSVC Build Tools 2022. If `cargo` is missing from `PATH`, use `%USERPROFILE%\.cargo\bin\cargo.exe`. If `link.exe` is not found, wrap with: `cmd /c "\"C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools\VC\Auxiliary\Build\vcvars64.bat\" >nul && <cargo command>"`.
- **Pinned Versions (`Cargo.toml`):** `eframe`/`egui`/`egui-wgpu` `0.37` (`wgpu` `30`), `i_overlay` `9`, `rstar` `0.12`, `lyon_tessellation` `1`, `zip` `7`, `rfd` `0.17`, `image` `0.25`, `toml` `1`, `directories` `6`, `pollster` `1`. Keep `[profile.dev.package."*"] opt-level = 2`. Only run `cargo fetch` outside the sandbox when adding/updating crates.
- **Targeted Iteration, Pre-Commit Reminder (Token Hygiene):**
  - During development, iterate with **crate-scoped** checks (`cargo check -p <crate> --offline`, `cargo test -p <crate> --offline <test> -- -q`) rather than running the full workspace suite on every edit.
  - Do **not** run the full 4-check workspace CI gate (`cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --offline -- -D warnings`, `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --offline`, `cargo test --workspace --offline`) automatically after every small change.
  - **Before committing (or when wrapping up a task where the full suite hasn't run yet), explicitly remind the user** that the full 4-check workspace suite has not been run yet and ask whether they want to run it now.

## 3. Token-Efficiency & Workflow Gates
- **Visual QA is Opt-In:** Never run headless UI screenshot captures (`ui-visual-qa` / `--capture-ui`) automatically. Only run when explicitly asked, or **ask the user first** (proposing a minimal `--filter` / `--theme`) if a major layout/theme change warrants visual verification.
- **Remind to Split Large Files on Touch:** Before making non-trivial edits to any `[SPLIT-ON-TOUCH]` file (`>50 KB`, listed in `docs/CODEBASE_MAP.md`), **remind the user** that the file is large and ask whether they want to split it into focused submodules while touching it.
- **Read Only What You Need:** Use `docs/CODEBASE_MAP.md` and targeted line ranges instead of reading whole 50–120 KB files or large spec docs.

## 4. Core Architecture Invariants
- **Strict Layering:** `pcb-import` never touches `wgpu`; all parsers normalize into `pcb-ir`. Shared 2D geometry (`i128` predicates, `i_overlay` normalization, `rstar` R-trees, hit-testing, snapping, edge-gap) lives in `pcb-geom`.
- **Module & IR Hygiene:** Keep crate `src/lib.rs` files as thin re-export facades. Keep `pcb-ir` core structs format-agnostic (isolate wire quirks in sidecars like `NetlistExtras::Ipc356`). Tag unimplemented specs with `**Status:** Planned`. Do not hardcode wall-clock import-time assertions; keep import parallel (`rayon`) and off the UI thread.

## 5. On-Demand Subsystem Notes
Read **only** the note relevant to the crate(s) you are editing:
- **Codebase & File Index:** `docs/CODEBASE_MAP.md`
- **Importers, Formats & Corpus (`pcb-import`, `pcb-ir`, `pcb-drc`):** `docs/agent-notes/import-and-formats.md`
- **Geometry, GPU Shaders & Golden Tests (`pcb-geom`, `pcb-render`, `pcb-diff`):** `docs/agent-notes/geometry-and-render.md`
- **Desktop UI, `egui 0.37` & Visual Design (`pcb-ui`):** `docs/agent-notes/ui-and-egui.md` and `docs/GUI_STYLE_GUIDE.md` (read both before any UI changes)
