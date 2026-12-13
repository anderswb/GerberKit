# GerberKit GUI Style Guide

Authoritative UI & UX conventions for `pcb-ui` (`egui 0.37` + `wgpu`). Follow these rules whenever creating or modifying dialogs, panels, toolbars, tables, or themes so the interface stays consistent, legible, and free of visual regressions across Dark and Light modes.

---

## 1. Design Tone & Copy
- **Engineering workbench aesthetic:** Clean, calm, high-density, and predictable. Prefer clear hierarchy and alignment over decorative color or chrome.
- **Plain user-facing terminology:** Never expose internal algorithm or enum names in the UI. Use plain terms with clear explanations (e.g. `Auto-fit` — *"No format header in file — auto-matched coordinate scale against Gerber board size"*, not `Auto-BBox`).
- **No raw Markdown in UI prose:** Never leave raw backticks (`` `METRIC` ``, `` `Mode: Positive` ``) in labels, tooltips, or advisor notes — use plain quotes (`'METRIC'`) or styled `.monospace()` spans.
- **Active display unit only:** Format all coordinates, dimensions, rulers, diff readouts, and clipboard copies through `UnitsConfig` in the active unit only (`mm` or `mil`) — never dual `mm (mil)` strings.

---

## 2. Themes, Contrast & Color Discipline
Every UI change must be verified in **both Dark and Light themes**.

- **Do not use `ui.weak(...)` for readable text:** `egui`'s default `weak_text_color()` is too dim for labels, metadata, and descriptions. Use primary `ui.label(...)`, `ui.visuals().strong_text_color()`, or an explicit high-contrast secondary color:
  - Dark theme: `Color32::from_rgb(195, 200, 210)`
  - Light theme: `Color32::from_rgb(65, 70, 80)`
- **Never hardcode single-theme colors:** Always branch semantic colors on `ui.visuals().dark_mode` (or `canvas_bg_is_dark` for canvas overlays).
- **Keep data tables monochrome:** Dense table columns (`Format`, `Format Source`, `Role Source`, `Type`, etc.) must use clean default text without rainbow color-coding.
- **Reserve accent color for actionable states:** Use theme-aware amber (`rgb(255, 195, 80)` Dark / `rgb(175, 90, 0)` Light) sparingly for genuine attention items (e.g. Advisor `[Check]` tags, overridden format indicators in toolbars).
- **Color swatches:** Keep compact (`interact_size.x = 14.0`) and always stroke with `bg_stroke` so white swatches remain clearly visible in Light theme.

---

## 3. Typography, Icons & Vector Primitives
- **Consistent fonts:** Use one proportional font for prose and Inspector values; reserve `.monospace()` for filenames, coordinates, coordinate formats (`MM 3:5 LZ`), and net/refdes identifiers.
- **No missing Unicode glyphs:** Avoid symbols absent from `egui`'s default font (`◀`, `▶`, `↔`, `●` render as `□`). Use ASCII, Lucide SVGs, or `ui.painter()` vector primitives.
- **Disabled icons stay visible:** Render disabled vector icons/chevrons at ~25–40% opacity (e.g. `text_color().gamma_multiply(0.55)` inside `add_enabled_ui`) rather than hiding them completely, avoiding awkward blank gaps on first/last rows.

---

## 4. Buttons, Hover States & Interactive Affordances
- **No size jump on hover or click:** Custom-styled or accented buttons (especially primary CTAs like `Import Board` / `Apply Changes` / `Start Diff`) must set `hovered.expansion = 0.0` and `active.expansion = 0.0` inside a scoped visual override and indicate hover with a subtle fill brightness shift instead of expanding the rect.
- **Clear primary CTA:** Emphasize the primary commit action with `selection.bg_fill`, `selection.stroke`, and bold contrasting text so it stands out from `Cancel` and secondary buttons.
- **Bordered toolbar toggles:** Use `egui::Button::new(...).selected(is_open)` (which preserves button borders when inactive) for toolbar actions rather than borderless `Button::selectable` that blends into passive text. Separate distinct toolbar groups with `ui.separator()`.
- **Uniform button widths in table columns:** Give table toggle buttons a fixed `min_size` (e.g. `Positive` / `Negative` at `vec2(66.0, 20.0)`) so columns do not look jagged.
- **Frameless close buttons:** Use `egui::Button::new("×").frame(false)` inside chips and drawer headers so they align cleanly with adjacent controls.
- **Unmistakable clickable table cells:**
  - Use `egui::Button::selectable(selected, label)` + `.on_hover_cursor(CursorIcon::PointingHand)` for clickable row/filename triggers.
  - Add `.on_hover_cursor(CursorIcon::PointingHand)` to clickable inline values (e.g. `Format` cells that open the override popover).
- **Single, predictable drawer trigger:** Keep one clear click trigger per drawer in a table (e.g. clicking a filename opens `Layer Info`, clicking the same filename again deselects it and closes `Layer Info`; non-trigger columns like `Format Source` remain display + tooltip only).
- **No stale selection state:** Gate row selection highlights strictly on the associated drawer being open, and clear selection when closing the drawer or switching to a sibling drawer.

---

## 5. Panels, Drawers, Modals & Layout
- **Place contextual drawers directly above what they inspect:** Table-scoped drawers (`Layer Info`, `Import Advisor`) sit directly above the table (below source chips, board name, and summary strips) and are mutually exclusive so only one drawer is open at a time.
- **Soft drawer framing:** Frame read-only drawers with a subtle neutral border (`widgets.noninteractive.bg_stroke`) and gently contrasted fill (`extreme_bg_color` in Dark, `rgb(242, 244, 247)` in Light) — avoid bright blue focus rings (`selection.stroke`) around info cards, and omit a redundant `ui.separator()` directly below an open bordered card.
- **Aligned key-value grids:** Render multi-line key-value info in a 2-column `egui::Grid` so wrapped descriptions align cleanly under the value column instead of wrapping back under the label.
- **Deduplicate content:**
  - Group identical warning/advisor notes across multiple files into one concise entry listing the affected files.
  - Collapse package-level metadata (`CollapsingHeader`) inside item-focused drawers when that info is already summarized in the header strip.
- **Scrollbars:** Use `ScrollBarVisibility::VisibleWhenNeeded` on tables and drawers so phantom horizontal scrollbars never obscure the bottom row.
- **Modals vs. OS tool windows (`egui 0.37`):**
  - Use `egui::Modal::new(egui::Id::unique(...))` for lightweight transient in-window modals (Welcome, About).
  - Reserve `show_viewport_immediate` for large, resizable tool windows (Import / Stackup Editor, Settings, Keyboard Shortcuts).
- **Left-aligned sidebar navigation:** Build vertical category lists with `allocate_exact_size` + `painter` (avoid centered `egui::Button`).

---

## 6. Inspector, Clipboard & Enablement
- **Inspector ergonomics:** Render status values (e.g. `Mask Open`) as plain text and expose copy actions via **right-click context menus** (with/without unit, X/Y) rather than left-click copy or opaque hover fills over text.
- **Context-aware enablement:** Disable board-, layer-, netlist-, selection-, and diff-specific controls whenever the required data or mode is absent, and enforce the exact same guards in `crates/pcb-ui/src/app/shortcuts.rs`.

---

## 7. Visual QA Workflow
Whenever changing `pcb-ui` layouts, panels, or themes:
1. If you added a new view or drawer, add a headless capture for it in [capture.rs](file:///c:/Projects/gerber-toolkit/crates/pcb-ui/src/capture.rs).
2. Capture 2× HiDPI Dark and Light screenshots into a scratch folder (never commit generated PNGs) following `.agents/skills/ui-visual-qa/SKILL.md`.
3. Inspect **both** `dark/` and `light/` PNGs for contrast, clipping, alignment, hover/selection states, and phantom scrollbars before running the 4 offline CI checks (`fmt`, `clippy`, `doc`, `test`).
