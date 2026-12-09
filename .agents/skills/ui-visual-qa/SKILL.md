---
name: ui-visual-qa
description: >-
  Captures headless 2x HiDPI (2880x1800) Dark and Light theme screenshots of
  GerberKit's egui + wgpu UI across all app states (empty, modals, Import,
  Settings, CAM X-Ray, Realistic 2D, Drills, Nets, Diff Mode, Command Palette)
  and runs a visual UX audit loop. Use when changing pcb-ui layouts, themes,
  or panels, or when the user asks for UI screendumps or visual QA.
---

# GerberKit Headless UI Visual QA

## 1. Capture Dark + Light Theme Gallery
Run the headless capture into a scratch directory (never commit generated PNGs):

```powershell
cmd /c '"C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools\VC\Auxiliary\Build\vcvars64.bat" >nul && cargo run -p pcb-ui --offline -- --capture-ui <out_dir>'
```

Optional overrides: `--board <path>` and `--diff-new <path>` (defaults to `reference/samples/3305546-12 - old` and `... - new` when present). The standalone wrapper script is `scripts/capture_ui_screenshots.ps1`.

## 2. Capture Harness Invariants (`crates/pcb-ui/src/capture.rs`)
- Render at **2× HiDPI** (`2880×1800`, `pixels_per_point = 2.0`).
- Advance `RawInput::time` on every warm-up frame so `egui` modal/window fade-in animations settle at 100% opacity.
- Force opaque alpha (`255`) during RGBA PNG readback and call `full_output.textures_delta.clear()` after applying texture deltas.
- Always rebuild via `cargo run -p pcb-ui` (not stale `target\debug\gerberkit.exe` after `cargo test`) before capturing.

## 3. Visual Review Checklist (Inspect Both `dark/` and `light/`)
- Included Import dialog states: `03_import_empty.png`, `04_import_staged.png`, `04b_import_layer_info.png`, and `04c_import_advisor.png` (update `crates/pcb-ui/src/capture.rs` whenever adding new Import/Editor panels).
- Check Light- and Dark-theme contrast on empty canvas, layer badges, diff status/changes, drills accent, diagnostics, toasts, white color swatches, and secondary dialog/panel text (avoid dim `ui.weak` for readable prose).
- Check for missing Unicode glyphs (`□`), clipped scroll rows, phantom horizontal scrollbars (`ScrollBarVisibility::VisibleWhenNeeded`), stale row selections, wrapped toolbars, raw Markdown backticks in UI copy, and off-center fallback `egui::Window`s.
- For significant UI layout or panel changes, delegate the Dark + Light screenshots to a dedicated UX Reviewer `research` subagent (asking for at least 5 concrete findings), implement the feedback, and re-capture to visually verify before running the 4 offline CI checks.
