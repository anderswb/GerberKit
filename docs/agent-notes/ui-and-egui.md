# Agent Notes: Desktop UI, `egui 0.37` & UX Parity (`pcb-ui`)

Read this note **and [`docs/GUI_STYLE_GUIDE.md`](../GUI_STYLE_GUIDE.md)** whenever implementing or modifying anything in `crates/pcb-ui`. `GUI_STYLE_GUIDE.md` defines the authoritative visual hierarchy, typography, spacing, color palette, and component conventions for GerberKit.

## `egui 0.37` API Notes
- Use `egui::Panel::top/bottom/left/right(...).show(ui, ...)` and `egui::CentralPanel::default().show(ui, ...)` (not deprecated `show_inside`).
- Use `egui::MenuBar::new().ui(ui, ...)` for the classic top menu bar (`File | Edit | View | Layers | Tools | Help`, above the toggleable `top_toolbar` row).
- `egui::DroppedFile::path()` is a method returning `&Path` (not a field).
- Use `egui::Id::unique(...)` (globally unique) or `egui::IdSalt::new(...)` (locally unique) instead of deprecated `egui::Id::new(...)`.
- Use `egui::Modal::new(egui::Id::unique(...)).show(ctx, |ui| ...)` for lightweight transient in-window modals (Welcome, About) instead of `show_viewport_immediate` with manual backdrops and system-wide `always_on_top`; reserve `show_viewport_immediate` for large/resizable tool windows (Settings, Import Review, Keyboard Shortcuts). `egui::Modal` blocks background clicks automatically and does not close itself—check `modal.should_close()` only when `Escape`/outside-click dismissal is desired, or omit it for button-only dismissal (e.g. Welcome).
- Use `Panel::left/right(...).exact_size(...)` (not `exact_width`), call `full_output.textures_delta.clear()` before dropping `TexturesDelta` in headless `epaint 0.37`, build left-aligned sidebar nav rows with `allocate_exact_size` + `painter` (avoid centered `egui::Button` for vertical category lists), and avoid Unicode symbols absent from `egui`'s default font (`◀`, `▶`, `↔`, `●` — use ASCII, Lucide SVGs, or `painter.circle_filled`).

## UI Hot Paths & Layers Panel
- Never average reactive `egui` idle sleeps or `100 ms` MSAA settle timer gaps into FPS telemetry.
- Cache `DrillsAndAperturesStats` keyed by `(board_gen, layer_revs)` and use R-tree-backed `find_nearest_snap_indexed` instead of per-frame linear primitive scans.
- Keep full basenames with file extensions in `layer_display_name` (Altium packages share one stem across all layers), label Gerber layers `GBR <TYPE>` (`GBR CU L1`, `GBR DRL`, `GBR ROU`, etc.) vs. NC drill/rout `NC PTH`/`NC NPTH`/`NC MIX`/`NC ROU`, and keep the layer color swatch compact (`interact_size.x = 14.0`).

## UX, Units & Theme Parity
- **Single import entry:** Route all file, folder, archive, and netlist imports through the unified multi-source `File → Import...` (`Ctrl+O`) dialog (`ImportDialogState`), with smart `Replace` vs. `Append`/`OverwriteMatching` defaults.
- **Active display unit only:** Format all coordinates, dimensions, rulers, diff readouts, and clipboard copies through `UnitsConfig` in the active unit only (`mm` or `mil`)—never dual `mm (mil)` strings; users toggle units from the bottom status bar.
- **Light & Dark theme legibility:** Never hardcode dark-only pastel/light-gray colors (`Color32::from_rgb(175, 185, 200)` etc.) or rely on dim `ui.weak(...)` for readable dialog/panel text; use `ui.visuals().strong_text_color()`, primary `ui.label(...)`, or an explicit high-contrast secondary color (`rgb(195, 200, 210)` Dark / `rgb(65, 70, 80)` Light), branch semantic colors on `ui.visuals().dark_mode` (or `canvas_bg_is_dark` for canvas overlays), and stroke color swatches with `bg_stroke` so white swatches remain visible in Light theme.
- **Import dialog & table clarity:** Keep dense data columns (`Format`, `Format Source`) clean monochrome without rainbow tinting; reserve theme-aware amber accents for actionable warnings (e.g. Advisor `[Check]` tags). Use plain user-facing terminology (`Auto-fit` with plain-English explanation instead of `Auto-BBox`), never leak raw Markdown backticks into UI prose, use `Button::selectable` + `CursorIcon::PointingHand` for clickable table items, gate row selection strictly on the associated drawer (`Layer Info`) being open, and use `ScrollBarVisibility::VisibleWhenNeeded` to avoid phantom scrollbars.
- **Inspector ergonomics:** Use one consistent proportional font throughout the Inspector, render status values (e.g. `Mask Open`) as plain text, and provide value copying via **right-click context menus** (with/without unit, X/Y) rather than left-click copy or opaque hover fills painted over text.
- **Context-aware enablement:** Disable board-, layer-, netlist-, selection-, and diff-specific buttons/menu items—and enforce the exact same guards in `app/shortcuts.rs`—whenever the required data or mode is absent (e.g., guard `Render Mode` / `Realistic` and single-board `1..9` hotkeys while in Diff Mode).
