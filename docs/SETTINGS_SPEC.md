# Settings Menu & Mouse Control Specification

**Status:** Implemented  
**Parent Document:** [SPEC.md](./SPEC.md)

This document specifies the **Settings Dialog**, **User Customizations (`config.toml`)**, and **Mouse, Trackpad & Keyboard Navigation** (**Camera Roam**, **Canvas Drag**, **Trackpad Mode**, **Right-Drag Pan**, and **Keyboard Pan/Zoom**) for `pcb-ui`.

---

## 1. Goals

1. **First-class in-app Settings UI** so users can configure navigation, units, appearance, default layer colors, and keybindings without hand-editing `config.toml`.
2. **Ergonomic navigation on both 3-button mice and laptop trackpads**:
   - **Input Device Mode** (`Mouse` vs. `Trackpad`, switchable in one click from the status bar, `View` menu, Command Palette, or Settings):
     - **Mouse**: Scroll wheel zooms at cursor; Middle Mouse Button pans (`Camera Roam` or `Canvas Drag`).
     - **Trackpad**: Two-finger scroll (X & Y) pans smoothly in 2D; two-finger pinch or `Ctrl + scroll` zooms at cursor.
   - **Middle-button panning** with a choice between:
     - **Canvas Drag** — traditional 1:1 grab-and-drag panning.
     - **Camera Roam** — hold Middle Mouse Button to lock & hide the cursor and roam the camera infinitely without hitting screen edges, restoring the cursor to its exact press position on release.
   - **No-middle-button fallbacks** available in all modes:
     - **Hold-key Camera Roam** (default `Space`, customizable): hold the key over the canvas and move the cursor/trackpad finger to roam without pressing any mouse button.
     - **Right-Drag Pan** (optional, enabled by default): drag with the Right Mouse Button to pan 1:1 while keeping short right-clicks free for context menus.
     - **Arrow Keys** (`Arrow` = 15% viewport step, `Shift + Arrow` = 40% fast step).
   - **Cursor-centered zoom everywhere**: `+` / `-` keyboard zoom, trackpad pinch, `Ctrl + scroll`, and scroll wheel all zoom around the pointer when hovering over the canvas (falling back to viewport center only when the pointer is outside the canvas).
3. **Backward-compatible `config.toml` persistence**: existing config files continue to load cleanly via `#[serde(default)]`, and changes save immediately.

---

## 2. Settings Menu & Dialog

### 2.1 Entry Points
- **Menu bar**: `Edit → Settings…` (`Ctrl+,`) — replaces `Open config.toml…` as the `Ctrl+,` action.
- **Left activity rail**: Bottom-anchored `⚙` button to open/toggle Settings.
- **Command Palette (`Ctrl+K`)**: `"Open Settings"` action.
- **Raw config access**: Retained via an **"Open `config.toml`"** button in the Settings dialog footer and `Help → Open Config Folder`.

### 2.2 Window Layout & Behavior
- Centered `egui::Window::new("Settings")` (~680 × 480 pt, resizable, non-collapsible).
- **Left navigation rail** (5 categories) + **right scrollable content pane**:
  1. **Navigation & Mouse**
  2. **Units & Display**
  3. **Appearance**
  4. **Layer Colors**
  5. **Keybindings**
- **Buffered Save & Apply / Cancel**: Editing controls modifies an in-memory draft without mutating live settings until the user clicks **Save & Apply**. Clicking **Cancel**, closing the window (`×`), or pressing `Escape` (when not capturing a key) discards all draft changes.
- **Footer bar**:
  - Left: **"Open `config.toml`"** button + config file path tooltip, plus **"Reset Section"** / **"Reset All"**.
  - Right: **"Cancel"** and **"Save & Apply"** buttons.
- **Input isolation**: While the Settings dialog is open (and especially while capturing a keybinding), global canvas shortcuts are suppressed; `Escape` cancels an active keybinding capture first, or cancels and closes the Settings window.

### 2.3 Categories & Controls

#### 1. Navigation & Mouse (`[viewport]`)
| Control | Field | Default | Range / Options |
| --- | --- | --- | --- |
| Input Device Mode | `input_device` | `mouse` | `Mouse` (scroll zooms) / `Trackpad` (2-finger scroll pans, pinch or `Ctrl+scroll` zooms) |
| Right-Drag Pan | `right_drag_pan` | `true` | Checkbox (Right-Drag pans 1:1; short Right-Click remains free for context menus) |
| Middle-Button Pan Mode | `pan_mode` | `camera_roam` | `Camera Roam` / `Canvas Drag` with short description |
| Roam Sensitivity | `roam_sensitivity` | `4.0` | Slider `0.5×` – `10.0×` (applies to Middle-Button and Hold-Key Camera Roam) |
| Zoom Sensitivity | `zoom_sensitivity` | `1.15` | Slider `1.02` – `2.00` |
| Invert Scroll Zoom | `invert_scroll_zoom` | `false` | Checkbox |
| Show Grid by Default | `show_grid` | `true` | Checkbox |
| Fit View (`F`) | `fit_mode` | `visible_layers` | Radio: `Visible layers` / `All layers` |

#### 2. Units & Display (`[units]`)
| Control | Field | Default | Range / Options |
| --- | --- | --- | --- |
| Primary Unit | `primary` | `mm` | Radio: `Millimeters (mm)` / `Mils (mil)` |
| Millimeter Decimals | `mm_decimals` | `3` | DragValue / stepper `1` – `6` |
| Mil Decimals | `mil_decimals` | `2` | DragValue / stepper `0` – `4` |

#### 3. Appearance (`[appearance]`)
| Control | Field | Default | Range / Options |
| --- | --- | --- | --- |
| Theme | `theme` | `dark` | Radio: `Dark` / `Light` / `System` (applied immediately) |
| Default Render Mode | `default_render_mode` | `cam_xray` | Radio: `CAM X-Ray` / `Realistic 2D PCB` (applied on startup & new board loads) |
| Default Layer Opacity | `default_layer_opacity` | `0.85` | Slider `5%` – `100%` (applied on board import; optional "Apply to Loaded Board" checkbox) |
| Canvas Background | `canvas_bg_mode` | `vertical_gradient` | Radio: `Vertical Gradient` / `Solid` |
| Gradient Top / Bottom Color | `canvas_bg_top`, `canvas_bg_bottom` | `[8, 10, 14]`, `[16, 28, 48]` | RGB color pickers (shown in `Vertical Gradient` mode, with live preview bar) |
| Solid Background Color | `canvas_bg_solid` | `[14, 17, 22]` | RGB color picker (shown in `Solid` mode, with live preview bar) |

#### 4. Layer Colors (`[layer_colors]`)
Editable RGB color swatches (`egui::color_edit_button_srgb`) for each default `LayerRole` category, matching `pcb_import::classify::default_display_for_role`:
- **Copper**: Top Copper (`[224, 82, 72]`), Bottom Copper (`[72, 138, 224]`), Inner Copper 1–6 (`[214, 162, 54]`, `[92, 184, 132]`, `[178, 108, 214]`, `[214, 122, 64]`, `[76, 184, 196]`, `[196, 108, 148]`)
- **Solder Mask**: Top Mask (`[140, 88, 188]`), Bottom Mask (`[88, 168, 138]`)
- **Silkscreen**: Top Silkscreen (`[238, 232, 178]`), Bottom Silkscreen (`[180, 214, 232]`)
- **Paste**: Top Paste (`[196, 196, 204]`), Bottom Paste (`[152, 162, 176]`)
- **Drills & Mechanical**: Plated Drills (`[240, 240, 244]`), Non-Plated Drills (`[240, 160, 68]`), Board Outline (`[242, 212, 68]`), V-Score (`[242, 132, 196]`)
- **Assembly & Other**: Component (`[116, 206, 228]`), Drawing (`[142, 152, 166]`), Unknown (`[170, 170, 170]`)
- **Actions**:
  - New board imports automatically use `UserConfig::layer_colors` for each layer's initial `LayerDisplay::color_rgb`.
  - **"Apply to Loaded Board"** button re-applies the configured role colors to the currently open board's `layer_displays` immediately.

#### 5. Keybindings (`[keybindings]`)
All customizable bindings in `KeybindingsConfig`:
- `fit_view` (`F`), `flip_view` (`V`), `toggle_grid` (`G`), `toggle_realistic` (`R`), `roam_hold` (`Space`), `ruler_toggle` (`M`), `ruler_cycle_mode` (`Shift+M`), `cycle_overlap_next` (`Tab`), `cycle_overlap_prev` (`Shift+Tab`), `command_palette` (`Ctrl+K`), `search` (`Ctrl+F`), `cancel` (`Escape`).
- **Interactive key capture**:
  - Each row shows Action Name + Binding button (e.g. `[ F ]`) + per-row reset `↺` icon when modified.
  - Clicking a binding button enters capture mode (`"Press key… (Esc to cancel)"`).
  - Pressing any non-modifier key records `[Ctrl+][Shift+][Alt+]<Key>` in canonical format (compatible with `shortcut_pressed()`), exits capture mode, and saves.
  - Duplicate bindings across actions show a subtle amber conflict warning badge next to both rows.

#### 6. Sessions (`[sessions]`)
**Status:** Implemented (see [EXPORT_AND_SESSIONS_SPEC.md](./EXPORT_AND_SESSIONS_SPEC.md) §3)

| Control | Field | Default | Range / Options |
| --- | --- | --- | --- |
| Auto-save sessions | `autosave` | `true` | Checkbox. When on, each board's session is saved automatically to the per-user app data folder (`%APPDATA%\gerberkit\sessions\`, absolute paths) until the user saves it with Save Project As…. Turning it off stops new writes; existing auto-saves are kept until Clear Auto-Saves or Clear Recent. |

- `save_session` (`Ctrl+S`) is added to `[keybindings]`.
- The `recent_imports` list is replaced by `recent_sessions` (max 20) and is not migrated.

---

## 3. Mouse, Trackpad & Keyboard Navigation Specification

### 3.1 Pan & Zoom Triggers
- **Middle Mouse Button**: Pans using the configured `pan_mode` (`CameraRoam` or `CanvasDrag`).
- **Hold-Key Camera Roam** (`keybindings.roam_hold`, default `Space`): Holding the key while hovering over the canvas enters `CameraRoam` without pressing any mouse button; releasing the key exits and restores the cursor. In Diff Mode, tapping `Space` without moving the pointer still blinks Old ↔ New.
- **Right-Drag Pan** (`viewport.right_drag_pan`, default `true`): Dragging with `PointerButton::Secondary` past `egui`'s drag threshold pans the canvas 1:1 (`CanvasDrag` math), leaving short right-clicks free for context menus.
- **Trackpad Mode** (`viewport.input_device = "trackpad"`):
  - Two-finger scroll (`smooth_scroll_delta.x` / `.y`) pans smoothly in 2D (`CanvasDrag` direction). This also turns laptop center-button virtual scrolling into 2D panning instead of accidental zooming.
  - Two-finger pinch (`i.zoom_delta()`) and `Ctrl + scroll` zoom smoothly around the cursor.
- **Mouse Mode** (`viewport.input_device = "mouse"`, default):
  - Scroll wheel (`smooth_scroll_delta.y`) zooms smoothly around the cursor.
  - Two-finger pinch (`i.zoom_delta()`) and `Ctrl + scroll` also zoom smoothly around the cursor.
- **Keyboard Zoom (`+`/`=` and `-`)**: Zooms centered on the mouse cursor when the pointer is inside the viewport, falling back to viewport center when outside (or when invoked from menus/toolbar).
- **Arrow Keys**: `Left`/`Right`/`Up`/`Down` pan by 15% of the viewport dimension (`Shift + Arrow` pans by 40%), respecting `flipped_x`.
- Left-click / Left-double-click remain exclusively for selection, overlap disambiguation, and measurement ruler placement.
- Update the Keyboard Shortcuts modal (`F1`) to list all active mouse, trackpad, and keyboard navigation bindings.

### 3.2 `PanMode::CanvasDrag` (Canvas Drag)
- **Mental model**: Grab the board surface and pull it under the viewport.
- **Cursor**: Remains visible and unconfined.
- **Math** (using `response.drag_delta()`, always `1.0×`):
  ```rust
  let flip = if self.camera.flipped_x { -1.0 } else { 1.0 };
  self.camera.center_x_nm -= (delta.x * ppp) as f64 * self.camera.nm_per_pixel * flip;
  self.camera.center_y_nm += (delta.y * ppp) as f64 * self.camera.nm_per_pixel;
  ```
  - Mouse Up (`delta.y < 0`) → `center_y_nm` decreases (board moves up on screen).
  - Mouse Right (`delta.x > 0`) → `center_x_nm` decreases (board moves right on screen).

### 3.3 `PanMode::CameraRoam` (Camera Roam)
- **Mental model**: Hold Middle Mouse Button to lock the viewport camera to the mouse; moving the mouse moves the **view** in that direction (moving up pans the view up, moving down pans the view down, left pans left, right pans right).
- **Cursor**: Hidden and locked/confined so it cannot leave the window or stop at monitor edges.

#### Lifecycle & State Machine
Add a small `RoamPanState` struct to `GerberToolkitApp`:
```rust
struct RoamPanState {
    active: bool,
    /// Pointer position (in egui logical points) where MMB was pressed,
    /// used to restore the cursor on release.
    anchor_pos: Option<Pos2>,
    /// True if `CursorGrab::Locked` failed or is unsupported and we fell back
    /// to `CursorGrab::Confined`.
    confined_fallback: bool,
}
```

1. **Enter Roam** (MMB pressed while pointer is inside the viewport `rect` and no modal/popup is blocking):
   - `roam.active = true;`
   - `roam.anchor_pos = pointer_pos;`
   - Send viewport commands:
     - `ctx.send_viewport_cmd(egui::ViewportCommand::CursorVisible(false));`
     - `ctx.send_viewport_cmd(egui::ViewportCommand::CursorGrab(egui::CursorGrab::Locked));`
     - *(Note: On Windows with `winit` 0.30, `CursorGrab::Locked` is unsupported in some Win32 configurations and `egui-winit` may log a warning without grabbing. Verify empirically on Windows; if `Locked` does not confine, use `CursorGrab::Confined` + re-centering to viewport center on each frame while reading raw `Event::MouseMoved` deltas.)*
2. **Active Roam** (every frame while `roam.active` and MMB is still down):
   - Sum raw hardware mouse deltas from `egui::Event::MouseMoved(delta)` in `ctx.input(|i| ...)`.
     - `Event::MouseMoved` comes from `winit::DeviceEvent::MouseMotion`, which reports unclipped physical mouse motion even when the cursor is at a screen boundary or confined.
     - Note on units: `DeviceEvent::MouseMotion` reports raw device units (roughly physical pixels at 1× OS pointer speed, independent of `ppp`), so do **not** multiply raw deltas by `ppp` (unlike `drag_delta()` which is in logical points). Scale by `camera.nm_per_pixel * pan_sensitivity`.
   - Apply **camera-direction** translation:
     ```rust
     let flip = if self.camera.flipped_x { -1.0 } else { 1.0 };
     let scale = self.camera.nm_per_pixel * (self.config.viewport.pan_sensitivity as f64);
     // Moving mouse RIGHT (raw.x > 0) moves view RIGHT (+center_x, flipped when bottom view)
     self.camera.center_x_nm += raw.x as f64 * scale * flip;
     // Moving mouse UP (raw.y < 0 in screen coords) moves view UP (+center_y in world coords)
     self.camera.center_y_nm -= raw.y as f64 * scale;
     ```
   - While roaming:
     - Skip hover world-coordinate updates and P2P magnetic snap queries (keeps roam smooth and avoids cursor-world readout jumping).
     - Keep `1×` interactive rendering active via existing `camera != prev_camera` motion tracking, upgrading to `4×` MSAA 100 ms after motion stops.
3. **Exit Roam** (when **any** of the following occurs):
   - Middle Mouse Button is released (`!ctx.input(|i| i.pointer.button_down(PointerButton::Middle))`), OR
   - Window loses focus (`!ctx.input(|i| i.focused)`), OR
   - `Escape` is pressed, OR
   - Any modal opens (Settings, Import Dialog, Command Palette).
   - **Cleanup sequence (mandatory safety invariant)**:
     1. `ctx.send_viewport_cmd(egui::ViewportCommand::CursorGrab(egui::CursorGrab::None));`
     2. If `let Some(anchor) = roam.anchor_pos.take()` (and window is still focused):
        `ctx.send_viewport_cmd(egui::ViewportCommand::CursorPosition(anchor));`
     3. `ctx.send_viewport_cmd(egui::ViewportCommand::CursorVisible(true));`
     4. `roam.active = false;`
   - Also release cursor grab in `eframe::App::on_exit` / `Drop` as a last-resort guard.

---

## 4. `config.toml` Schema & Storage Location

**Storage & Portable Mode:** By default, `config.toml` and `sessions/` live in the OS standard app config/data directory (`directories::ProjectDirs`). When `GERBERKIT_DATA_DIR` is set, or a `portable` / `portable.txt` marker file exists next to the executable (or macOS `.app` bundle / Linux `$APPIMAGE`), GerberKit runs in **Portable Mode** and stores `config.toml`, `drc_presets/`, `crash.log`, and `sessions/` inside that self-contained `<dir>/data/` root (see [DISTRIBUTION_SPEC.md](./DISTRIBUTION_SPEC.md)).

```toml
show_welcome_on_startup = true
show_board_profile = true     # Show Board Profile overlay in viewport by default

[viewport]
input_device = "mouse"        # "mouse" | "trackpad"
right_drag_pan = true
pan_mode = "camera_roam"      # "camera_roam" | "canvas_drag"
roam_sensitivity = 4.0        # 0.5 ..= 10.0 (Camera Roam sensitivity)
zoom_sensitivity = 1.15       # 1.02 ..= 2.0
invert_scroll_zoom = false
show_grid = true

[units]
primary = "mm"                # "mm" | "mil"
mm_decimals = 3               # 1 ..= 6
mil_decimals = 2              # 0 ..= 4

[appearance]
theme = "dark"                # "dark" | "light" | "system"
default_render_mode = "cam_xray" # "cam_xray" | "realistic_2d"
default_layer_opacity = 0.85  # 0.05 ..= 1.0

[layer_colors]
copper_top = [224, 82, 72]
copper_bottom = [72, 138, 224]
copper_inner = [
    [214, 162, 54],
    [92, 184, 132],
    [178, 108, 214],
    [214, 122, 64],
    [76, 184, 196],
    [196, 108, 148],
]
solder_mask_top = [140, 88, 188]
solder_mask_bottom = [88, 168, 138]
silkscreen_top = [238, 232, 178]
silkscreen_bottom = [180, 214, 232]
paste_top = [196, 196, 204]
paste_bottom = [152, 162, 176]
outline = [242, 212, 68]
drill_plated = [240, 240, 244]
drill_non_plated = [240, 160, 68]
component = [116, 206, 228]
v_score = [242, 132, 196]
drawing = [142, 152, 166]
unknown = [170, 170, 170]

[keybindings]
fit_view = "F"
flip_view = "V"
toggle_grid = "G"
toggle_realistic = "R"
roam_hold = "Space"
ruler_toggle = "M"
ruler_cycle_mode = "Shift+M"
cycle_overlap_next = "Tab"
cycle_overlap_prev = "Shift+Tab"
command_palette = "Ctrl+K"
search = "Ctrl+F"
cancel = "Escape"
save_session = "Ctrl+S"

[sessions]
autosave = true
```

---

## 5. Implementation Outline

1. **`crates/pcb-ui/src/config.rs`**
   - Add `PanMode` (`CanvasDrag`, `CameraRoam`), `DefaultRenderMode` (`CamXRay`, `Realistic2D`), and `LayerColorsConfig` with `color_for_role(&self, role: LayerRole) -> [u8; 3]`.
   - Extend `ViewportConfig` (`pan_mode`, `pan_sensitivity`), `AppearanceConfig` (`default_render_mode`), and `UserConfig` (`layer_colors`).
   - Add unit tests verifying TOML round-trip and backward compatibility when loading legacy `config.toml` files missing the new fields.
2. **`crates/pcb-ui/src/settings_dialog.rs`** *(new module)*
   - `SettingsDialogState` (open flag, selected category tab, active keybinding capture target).
   - `show_settings_dialog(...)` returning a `SettingsAction` enum (`ApplyTheme`, `ApplyLayerColorsToBoard`, `ApplyOpacityToBoard`, `OpenConfigFile`, `SaveConfig`).
   - Key-capture helper converting `egui::Event::Key` + modifiers to canonical shortcut strings and detecting conflicts.
3. **`crates/pcb-ui/src/app.rs`**
   - Wire `Edit → Settings…` (`Ctrl+,`), activity rail `⚙` button, and Command Palette entry.
   - Apply `config.appearance.default_render_mode` on startup and `config.layer_colors` on board import.
   - Replace existing pan block with MMB-only panning supporting `PanMode::CanvasDrag` and `PanMode::CameraRoam` (`RoamPanState` + cursor hide/grab/raw-delta/restore + focus-loss safety).
   - Update `show_shortcuts_modal` to reflect MMB-only panning and `Ctrl+,` → Settings.
4. **Verification**
   - `cargo test --workspace --offline` (config serialization, legacy TOML compatibility, keybinding formatting/parsing).
   - Manual Windows desktop test of `CameraRoam`: verify cursor hides on MMB down, pans infinitely across multi-monitor/screen edges, moves view up when mouse moves up (and respects `Flip (V)` on X), restores cursor to exact press position on MMB release, and cleanly releases cursor on `Alt+Tab` / focus loss.
