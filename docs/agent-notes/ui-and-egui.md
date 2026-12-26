# Agent Notes: Desktop UI, `egui 0.37` & UX Parity (`pcb-ui`)

Read **with [`docs/GUI_STYLE_GUIDE.md`](../GUI_STYLE_GUIDE.md)** (visual hierarchy, typography, spacing, palette, components) before editing `crates/pcb-ui`.

## `egui 0.37` API Notes
- Use `egui::Panel::top/bottom/left/right(...).show(ui, ...)` + `egui::CentralPanel::default().show(ui, ...)` (not deprecated `show_inside`), `egui::MenuBar::new().ui(ui, ...)` (`File | Edit | View | Layers | Tools | Help` above toggleable `top_toolbar`), and `Panel::left/right(...).exact_size(...)` (not `exact_width`).
- `egui::DroppedFile::path()` is a method returning `&Path`.
- Use `egui::Id::unique(...)` / `egui::IdSalt::new(...)` (not deprecated `egui::Id::new(...)`).
- Use `egui::Modal::new(egui::Id::unique(...)).show(ctx, |ui| ...)` for lightweight transient modals (Welcome, About) — blocks background clicks automatically; check `modal.should_close()` only if `Escape`/outside-click dismissal is wanted (omit for button-only Welcome). Reserve `show_viewport_immediate` for large/resizable tool windows (Settings, Import Review, Keyboard Shortcuts).
- Call `full_output.textures_delta.clear()` before dropping `TexturesDelta` in headless `epaint 0.37`. Build left-aligned sidebar nav rows with `allocate_exact_size` + `painter` (not centered `egui::Button`). Avoid Unicode absent from default font (`◀`, `▶`, `↔`, `●`) — use ASCII, Lucide SVGs, or `painter.circle_filled`.

## UI Hot Paths & Layers Panel
- Never average reactive `egui` idle sleeps or `100 ms` MSAA settle gaps into FPS telemetry.
- Cache `DrillsAndAperturesStats` keyed by `(board_gen, layer_revs)`; use R-tree `find_nearest_snap_indexed` (no per-frame linear primitive scans).
- Keep full basenames + extensions in `layer_display_name` (Altium shares one stem); label Gerber `GBR <TYPE>` (`GBR CU L1`, `GBR DRL`, `GBR ROU`) vs. NC `NC PTH`/`NC NPTH`/`NC MIX`/`NC ROU`; compact color swatch (`interact_size.x = 14.0`).

## UX, Units & Theme Parity
- **Import & `.gkproj`:** Route all file/folder/archive/netlist imports through `File → Import...` (`Ctrl+O`, `ImportDialogState`) with smart `Replace` vs. `Append`/`OverwriteMatching` defaults, right-docked resizable side pane (Live Mini-Preview, row-linked Advisor, Layer Info, inline Format card with unambiguous Gerber/Excellon labels), and Fabrication Stackup vs. Companion Files sections. Persist sessions (order, visibility, colors, overrides, baked `LayerTransform`s, origin datum) in TOML `.gkproj` (`src/project.rs`).
- **Active unit only:** Format all coords/dims/rulers/diff readouts/clipboard via `UnitsConfig` in the active unit only (`mm`, `mil`, or `in`) — never dual `mm (mil)`. Toggle unit and origin datum (`Gerber (0,0)` / `Board Lower-Left` / `Custom Datum`) in the bottom status bar.
- **Viewport defaults & scrollbars:** Default post-import view: `LoadLayerPreset::TopSide` at `0.60` opacity (`All`/`Top`/`Bottom` + `Shift+Click` solo+adjacent). Canvas bg defaults to `CanvasBgPreset::AutoTheme` (Dark navy vs. Light drafting gradient `#F4F5F7` → `#E6E9EE`). Set persistent thin scrollbars in `apply_theme` (`style.spacing.scroll`) with `ScrollBarVisibility::VisibleWhenNeeded` and subtle bottom edge fades.
- **Unified selection & live Settings:** Drive Inspector from `ActiveSelection` (`Primitive`, `Multi`, `Net`, `PreflightFinding`, `DrcFinding`). Settings (`settings_dialog.rs`) snapshots `saved_config` on open, applies live, reverts on Cancel.
- **Light & Dark legibility:** Never hardcode dark-only grays (`rgb(175,185,200)`) or dim `ui.weak(...)` for readable text; use `strong_text_color()`, primary `ui.label(...)`, or explicit secondary (`rgb(195,200,210)` Dark / `rgb(65,70,80)` Light), WCAG AA amber (`rgb(255,195,80)` Dark / `rgb(146,64,14)` Light). Branch semantic colors on `ui.visuals().dark_mode` (`canvas_bg_is_dark` for canvas overlays); stroke color swatches with `bg_stroke` so white stays visible in Light theme.
- **Import table & Inspector:** Keep dense data columns (`Format`, `Format Source`) monochrome; reserve amber for actionable warnings (`[Check]`, `Auto-fit*`). Use plain language (`Auto-fit`, not `Auto-BBox`), no raw Markdown backticks in UI prose, `Button::selectable` + `CursorIcon::PointingHand` for clickable rows, and `VisibleWhenNeeded` scrollbars. Use one proportional font in Inspector, plain text statuses (`Mask Open`), and **right-click context menus** for copying (with/without unit, X/Y) — no left-click copy or opaque hover fills.
- **Context-aware enablement:** Disable board-/layer-/netlist-/selection-/diff-specific controls — and mirror the exact guards in `app/shortcuts.rs` — when required data/mode is absent (e.g. guard `Render Mode` / `Realistic` and `1..9` hotkeys in Diff Mode).
