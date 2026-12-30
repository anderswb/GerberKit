# GerberKit GUI Style Guide

Authoritative UI & UX conventions for `pcb-ui` (`egui 0.37` + `wgpu`). Follow these rules whenever creating or modifying dialogs, panels, toolbars, tables, or themes so the interface stays consistent, legible, and free of visual regressions across Dark and Light modes.

---

## 1. Design Tone & Copy
- **Engineering workbench aesthetic:** Clean, calm, high-density, and predictable. Prefer clear hierarchy and alignment over decorative color or chrome.
- **Plain user-facing terminology:** Never expose internal algorithm or enum names in the UI. Use plain terms with clear explanations (e.g. `Auto-fit` — *"No format header in file — auto-matched coordinate scale against Gerber board size"*, not `Auto-BBox`).
- **No raw Markdown in UI prose:** Never leave raw backticks (`` `METRIC` ``, `` `Mode: Positive` ``) in labels, tooltips, or advisor notes — use plain quotes (`'METRIC'`) or styled `.monospace()` spans.
- **Active display unit & dimension typography:** Format all coordinates, dimensions, rulers, diff readouts, and clipboard copies through `UnitsConfig` in the active unit only (`mm`, `mil`, or `in`) — never dual `mm (mil)` strings. Use the multiplication sign `×` (never lowercase `x`) for `W × H` dimensions.

---

## 2. Themes, Contrast & Color Discipline
Every UI change must be verified in **both Dark and Light themes**.

- **Do not use `ui.weak(...)` for readable text:** `egui`'s default `weak_text_color()` is too dim for labels, metadata, and descriptions. Use primary `ui.label(...)`, `ui.visuals().strong_text_color()`, or explicit shared colors from `widgets.rs`:
  - **Secondary (`secondary_text_color`):** `Color32::from_rgb(195, 200, 210)` Dark / `Color32::from_rgb(65, 70, 80)` Light — readable metadata, secondary prose, and labels.
  - **Tertiary (`tertiary_text_color`):** `Color32::from_rgb(142, 150, 162)` Dark / `Color32::from_rgb(108, 114, 124)` Light — structural chrome (`—`, `·`, `|` dividers, inactive filter segments, muted `500+` cap markers, shortcut hints). Softer than secondary while remaining WCAG-legible.
  - **Disabled & shortcut contrast floors:** Keep disabled labels/icons/shortcuts legible (~3:1, clearly muted without vanishing into dark surfaces) and active menu shortcut hints scannable (≥ 4.5:1). Disabled `danger_outline_button`s must fall back to neutral muted chrome rather than muddy dark red.
- **Never hardcode single-theme colors:** Always branch semantic colors on `ui.visuals().dark_mode` (or `canvas_bg_is_dark` for canvas overlays).
- **Keep data tables monochrome:** Dense table columns (`Format`, `Format Source`, `Role Source`, `Type`, etc.) must use clean default text without rainbow color-coding.
- **Reserve accent color for actionable states:** Use theme-aware amber (`rgb(255, 195, 80)` Dark / `rgb(146, 64, 14)` Light, ≥ 4.5:1 WCAG AA contrast) sparingly for genuine attention items (e.g. Advisor `[Check]` tags, `Auto-fit*` warnings, overridden format indicators in toolbars).
- **Quiet perimeter & status bar:** Do not render persistent full-width warning banners above the canvas when warnings are already surfaced in the activity rail and status bar — reserve top banners for blocking errors (`errors > 0`) styled as a subtle neutral surface with a 3 px left error accent bar. Render status-bar indicators (`Pre-Flight`, `DRC`, `Parse Log`) as flat text + a small painted status dot (`painter.circle_filled`), never solid accent pills.
- **Theme-following canvas default:** Default canvas background uses `CanvasBgPreset::AutoTheme` (navy gradient in Dark theme, light drafting gradient `#F4F5F7` → `#E6E9EE` in Light theme) unless overridden in Settings.
- **Color swatches:** Keep compact (`interact_size.x = 14.0`) and always stroke with `bg_stroke` so white swatches remain clearly visible in Light theme.

---

## 3. Typography, Icons & Vector Primitives
- **3-tier proportional scale (`widgets.rs`):** Avoid ad-hoc micro-sizes (`9.5`, `10.0`, `11.0`, `11.5`, `12.5`). Use the 3-size scale exported from `crates/pcb-ui/src/widgets.rs` (`14.5` / `12.0` / `10.5`):
  - `FONT_SIZE_HERO` (`14.5`) — Inspector hero card titles and tool window headings.
  - `FONT_SIZE_HEADER` / `FONT_SIZE_BODY` (`12.0`) — Panel headers, primary prose, Inspector key-value rows, compact sidebar rows, rule-group headers, filter segments, and status-bar controls.
  - `FONT_SIZE_META` (`10.5`) — Uppercase section eyebrows (`COPPER`, `GEOMETRY`, `TOP SIDE`), secondary row metadata/measurements, counts, inline badges/pills, and activity-rail labels.
- **Disciplined `.monospace()` usage & compact format labels:** Use the proportional font across sidebars (Layers, Nets, DRC, Pre-Flight, Drills, Apertures), the Inspector, and the bottom status bar. Reserve `.monospace()` strictly where raw code, hex IDs, or keybindings genuinely require fixed-width glyphs (`Code Report` G/D/M histograms, keyboard shortcuts, raw vertex/macro lists, and technical hex fingerprints inside collapsed `Advanced` disclosures). In dense tables (`Import` `Format` column), use compact proportional format labels (`MM 5:5`) and place the full unambiguous explanation (`MM 3:5 (omit leading 0s)` — never bare `LZ`/`TZ` since Gerber `%FSLA` and Excellon `LZ` have opposite meanings) in hover tooltips and the Format side pane.
- **No missing Unicode glyphs:** Avoid symbols absent from `egui`'s default font (`◀`, `▶`, `↔`, `●` render as `□`). Use ASCII, Lucide SVGs, or `ui.painter()` vector primitives.
- **Disabled icons stay visible:** Render disabled vector icons/chevrons at ~25–40% opacity (e.g. `text_color().gamma_multiply(0.55)` inside `add_enabled_ui`) rather than hiding them completely, avoiding awkward blank gaps on first/last rows.

---

## 4. Buttons, Hover States & Interactive Affordances
- **No size jump on hover or click:** Custom-styled or accented buttons (especially primary CTAs like `Import Board` / `Apply Changes` / `Start Diff`) must set `hovered.expansion = 0.0` and `active.expansion = 0.0` inside a scoped visual override and indicate hover with a subtle fill brightness shift instead of expanding the rect.
- **Clear primary CTA & button hierarchy:** Use `widgets::primary_button` for the single primary commit action in every dialog (`Import Board` / `Apply Changes` / `Save & Apply` / `Apply` / `OK` / `Start Diff`) and the main empty-state CTA (`Import...`), `widgets::danger_outline_button` (bright legible red + subtle red tint when enabled) for destructive actions (`Reset All`, `Discard`, `Delete`), and `widgets::toolbar_toggle_button` (sunken/tinted border) for stateful toolbar toggles (`Grid`, `Realistic`, `Ruler`) so they stay visually distinct from primary CTAs. Separate distinct toolbar groups with `ui.separator()`.
- **Mutually exclusive choices:** Never use borderless `selectable_label`s for mutually exclusive form options (inactive choices look like static text); use `ui.radio_value` or clearly bordered segmented buttons.
- **Dropdown menus:** Keep one vertical text alignment across every menu (consistent `16 px` left gutter via `menu_gutter_button` / `menu_icon_button` / `menu_icon_submenu`; selective Lucide glyphs on primary landmarks & submenu parents only, never on checkbox/radio rows), bound menu widths so shortcuts sit comfortably without cramping or stranding across empty space, use standard shortcut copy (`Esc`, not `Escape`), append `...` to dialog-opening items, and keep symmetric panel toggle names consistent.
- **Compact frameless row toggles:** In dense sidebars (e.g. Layers), use compact borderless toggles (such as `Ref`) positioned to the left of the right-aligned role column (`Top`/`Bot`/`Mask`/`Paste`/`Silk`/`Asm`/`Mech`), reserving solid accent fills strictly for primary CTAs.
- **Uniform button widths in table columns:** Give table toggle buttons a fixed `min_size` (e.g. `Positive` / `Negative` at `vec2(66.0, 20.0)`) so columns do not look jagged.
- **Frameless close buttons:** Use `egui::Button::new("×").frame(false)` inside chips and drawer headers so they align cleanly with adjacent controls.
- **Unmistakable clickable table cells:**
  - Use `egui::Button::selectable(selected, label)` + `.on_hover_cursor(CursorIcon::PointingHand)` for clickable row/filename triggers.
  - Add `.on_hover_cursor(CursorIcon::PointingHand)` to clickable inline values (e.g. `Format` cells that open the override popover).
- **Single, predictable drawer trigger:** Keep one clear click trigger per drawer in a table (e.g. clicking a filename opens `Layer Info`, clicking the same filename again deselects it and closes `Layer Info`; non-trigger columns like `Format Source` remain display + tooltip only).
- **No stale selection state:** Gate row selection highlights strictly on the associated drawer being open, and clear selection when closing the drawer or switching to a sibling drawer.

---

## 5. Panels, Drawers, Modals & Layout
- **Right-docked Import side pane:** In the Import / Edit Stackup dialog, place contextual views (`Live Mini-Preview`, `Advisor`, `Layer Info`, `Format Card`) in the resizable right-docked side pane (`import_dialog/side_pane.rs`) so the file table keeps full vertical height.
- **Soft drawer framing & borderless Inspector sections:** Frame read-only drawers with a subtle neutral border (`widgets.noninteractive.bg_stroke`) and gently contrasted fill (`extreme_bg_color` in Dark, `rgb(242, 244, 247)` in Light) — avoid bright blue focus rings (`selection.stroke`) around info cards, and omit a redundant `ui.separator()` directly below an open bordered card. Inside the right Inspector panel, avoid nested bordered cards: use a gentle borderless surface tint (`inspector_hero`) for the top Hero header only, separate detail sections with quiet 1 px theme-aware horizontal hairlines and vertical spacing, and tuck internal/technical IDs (e.g. DRC fingerprints) under a collapsed `Advanced` disclosure.
- **Aligned Layers sidebar rows:** Keep every row at `FONT_SIZE_BODY` (including `Board Profile`), omit disclosure chevrons on leaf rows, reveal hover/solo-only crosshairs in a fixed trailing slot (zero layout jitter), align filenames on a single vertical rail with right-aligned muted short role tags, pin the `Solo` / `Exit Solo` banner in the bottom footer below the `ScrollArea` (0 px vertical shift), and render `OVERLAYS & COMPANIONS` once.
- **Consistent dialog forms & key-value grids:** Inside dialogs, align all fields on one 2-column left-label grid (no stray trailing colons, top-aligned labels for multi-line radio groups). Render multi-line key-value info in a 2-column `egui::Grid` (≥ 12 px column spacing) so wrapped descriptions align cleanly under the value column instead of wrapping back under the label.
- **Deduplicate content:**
  - Group identical warning/advisor notes across multiple files into one concise entry listing the affected files.
  - Collapse package-level metadata (`CollapsingHeader`) inside item-focused drawers when that info is already summarized in the header strip.
- **Scrollbars:** Configure persistent thin scrollbars in `apply_theme` (`style.spacing.scroll`) with `ScrollBarVisibility::VisibleWhenNeeded` and a subtle `12 px` bottom alpha-fade gradient on overflowing `ScrollArea`s so overflow is always discoverable without phantom horizontal scrollbars.
- **Modals vs. OS tool windows (`egui 0.37`):**
  - Use `widgets::app_modal` (`egui::Modal::new(egui::Id::unique(...))`) for lightweight transient in-window modals (Welcome, About, Export, confirmations) — always with a theme-aware dimmed backdrop scrim so dialogs separate cleanly from dense PCB traces, and a frameless top-right `×` close button on dismissible modals.
  - Reserve `show_viewport_immediate` for large, resizable tool windows (Import / Stackup Editor, Settings, DRC Rules, Keyboard Shortcuts), and center their fallback `egui::Window` when headless.
- **Left-aligned sidebar navigation:** Build vertical category lists with `allocate_exact_size` + `painter` (avoid centered `egui::Button`).

---

## 6. Inspector, Clipboard & Enablement
- **Inspector ergonomics:** Render status values (e.g. `Mask Open`) as plain text and expose copy actions via **right-click context menus** (with/without unit, X/Y) rather than left-click copy or opaque hover fills over text.
- **Context-aware enablement & calm empty state:** Disable board-, layer-, netlist-, selection-, and diff-specific controls (including `Grid` when no board is open) whenever the required data or mode is absent, and enforce the exact same guards in `crates/pcb-ui/src/app/shortcuts.rs`. When no board is loaded, omit empty `—` coordinate/zoom placeholders from the status bar.

---

## 7. Visual QA Workflow
Whenever changing `pcb-ui` layouts, panels, or themes:
1. If you added a new view or drawer, add a headless capture for it in [capture.rs](../crates/pcb-ui/src/capture.rs).
2. Capture 2× HiDPI Dark and Light screenshots into a scratch folder (never commit generated PNGs) following `.agents/skills/ui-visual-qa/SKILL.md`.
3. Inspect **both** `dark/` and `light/` PNGs for contrast, clipping, alignment, hover/selection states, and phantom scrollbars before running the 4 offline CI checks (`fmt`, `clippy`, `doc`, `test`).
