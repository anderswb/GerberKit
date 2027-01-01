---
name: ui-visual-qa
description: >-
  Opt-in headless HiDPI screenshot capture and visual QA for GerberKit's egui +
  wgpu UI. Only run when explicitly requested by the user, or ask first if a
  significant layout/theme change warrants visual verification.
---

# GerberKit Headless UI Visual QA

> **Token-Budget Gate (Mandatory):** Do **not** run headless UI screenshot captures automatically after UI edits. Only run this workflow when:
> 1. The user explicitly asks for UI screenshots or visual QA, **or**
> 2. You believe a significant layout/theme change warrants visual verification — in which case **ask the user first** and propose the minimal `--filter` / `--theme` scope before running.

## 1. Capture Targeted (Preferred) or Full Gallery
Always pass `--filter <csv>` (and `--theme dark|light` when only one theme is relevant) so you only render and inspect the 1–3 affected states instead of all 64 PNGs. Write into a scratch directory (never commit generated PNGs):

```powershell
cmd /c '"C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools\VC\Auxiliary\Build\vcvars64.bat" >nul && cargo run -p pcb-ui --offline -- --capture-ui <out_dir> --filter import,settings'
```

Supported flags:
- `--filter <csv>`: Case-insensitive substring filter matched against filename or view title (e.g. `import`, `settings`, `diff`, `realistic`, `menu`). Omit only when a full gallery is explicitly requested.
- `--theme dark|light`: Capture only one theme (default captures both).
- `--board <path>` and `--diff-new <path>`: Optional sample overrides (defaults to `reference/samples/3305546-12 - old` and `... - new` when present).
- Standalone wrapper scripts:
  - Windows (and WSL): `scripts/capture_ui_screenshots.ps1` (`-OutDir`, `-Board`, `-DiffNew`, `-Theme`, `-Filter`, plus `-Wsl`, `-WslDistro`, `-WslSetup`, `-Offline`).
  - Linux / WSL: `./scripts/capture_ui_screenshots.sh` (`--out-dir`, `--board`, `--diff-new`, `--theme`, `--filter`, `--offline`, `--setup`). Uses `CARGO_TARGET_DIR=~/.cache/gerberkit-target` automatically under WSL to avoid colliding with Windows `target/`.

## 2. Capture Harness Invariants (`crates/pcb-ui/src/capture/`)
- Renders at **2× HiDPI** (`2880×1800`, `pixels_per_point = 2.0`).
- Advances `RawInput::time` on every warm-up frame so `egui` modal/window fade-in animations settle at 100% opacity.
- Forces opaque alpha (`255`) during RGBA PNG readback and calls `full_output.textures_delta.clear()` after applying texture deltas.
- Always rebuild via `cargo run -p pcb-ui` (not stale `target\debug\gerberkit.exe` after `cargo test`) before capturing.

## 3. Visual Review Checklist
- Update `crates/pcb-ui/src/capture.rs` if you add a brand-new Import/Editor panel or modal.
- Check Light- and Dark-theme contrast on empty canvas, layer badges, diff status/changes, drills accent, diagnostics, toasts, white color swatches, and secondary dialog/panel text (avoid dim `ui.weak` for readable prose).
- Check for missing Unicode glyphs (`□`), clipped scroll rows, phantom horizontal scrollbars (`ScrollBarVisibility::VisibleWhenNeeded`), stale row selections, wrapped toolbars, raw Markdown backticks in UI copy, and off-center fallback `egui::Window`s.
- To keep vision tokens out of the main coding thread, inspect captured PNGs inside a dedicated `research` subagent (or at the very end of the session) rather than loading many images into an active multi-turn coding conversation.
