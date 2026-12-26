# GerberKit — UI Image/Vector Export & Auto-Save Sessions Specification

**Status:** Implemented  
**Parent Document:** [SPEC.md](./SPEC.md)  
**Related:** [ROADMAP_PROPOSAL.md](./ROADMAP_PROPOSAL.md) (§4 B1, B5, §4.1), [SETTINGS_SPEC.md](./SETTINGS_SPEC.md) (§2.6), [PARITY_AND_UX_SPEC.md](./PARITY_AND_UX_SPEC.md) (§1.2, §6.1)

---

## Section Index
| Section | Lines |
|---|---|
| 1. Objective, Scope & Architectural Invariants | L20-L50 |
| 2. Part A — UI Image & Vector Export | L51-L270 |
| 3. Part B — Auto-Save Sessions, Hashing, Guard & Recent | L271-L439 |
| 4. File & Module Layout | L440-L462 |
| 5. Implementation Phases & Verification Strategy | L463-L484 |

---

## 1. Objective, Scope & Architectural Invariants

This specification defines the remaining **Milestone 1.5 / Workflow Features** for GerberKit:

1. **Part A — UI Image & Vector Export (`pcb-render`, `pcb-ui`):**
   - **Raster PNG Export** (`File → Export Image (PNG)…`) powered by `pcb_render::HeadlessRenderer`, with tiled offscreen rendering for arbitrary high-DPI output (up to 16,384 × 16,384 px), transparent background support (straight RGBA), embedded `pHYs` DPI metadata, and full support for **CAM X-Ray**, **Realistic 2D**, and **Revision Diff** modes.
   - **Vector SVG Export** (`File → Export Vector (SVG)…`) directly from `pcb-ir` (`crates/pcb-render/src/svg.rs`), producing 1:1 physical-scale (`mm`) layered SVG 1.1 files with exact Gerber-to-SVG coordinate mapping, `<defs>`/`<use>` aperture instancing, exact polarity (`Dark`/`Clear`/`inverted`/`render_mask_film`) via SVG `<mask>` or optional `pcb_geom::flatten_layer` boolean polygons, and cosmetic hairlines.
2. **Part B — Auto-Save Sessions, Source Hashing, Dirty-Close Guard & Session-Based Recent (`pcb-ui`):**
   - Backwards-compatible `.gkproj` schema extensions (source root tracking for `.zip`/folder round-trips, file size + SHA-256 content hashes, excluded files, display unit, realistic finish, and reserved `[diff]` section).
   - Automatic background session persistence to `%APPDATA%\gerberkit\sessions\` (configurable via `[sessions] autosave = true` in `config.toml` and the Settings dialog), debounced on change and flushed on close/board switch.
   - Dirty-state window title indicator (`•`) and **Unsaved Changes** (`Save` / `Discard` / `Cancel`) confirmation guard when closing or switching away from a modified user-saved `.gkproj`.
   - Session-based **Open Recent** list (max 20 entries, auto-pruned at startup, automatic cleanup of evicted/cleared auto-save files), replacing raw `recent_imports`.

### 1.1 Explicitly Out of Scope (Deferred)

| Deferred Capability | Target |
|---|---|
| Headless CLI (`pcb-cli export png/svg`) & CI report formats (JSON/SARIF/Markdown/CSV) | Implemented (`crates/pcb-cli`) |
| PDF, PostScript, DXF, RS-274X, Excellon, or modified CAM writers | Non-goal / deferred (GerberKit remains a read-only viewer & checker) |
| Revision Diff `.gkproj` persistence (`[diff]` section population & reload) | Implemented (`ProjectDiffConfig` in `crates/pcb-ui/src/project.rs` & `project_ops/`) |
| Pick & Place (PnP) parser overhaul & Gerber X3 component overlay | Implemented ([PNP_SPEC.md](./PNP_SPEC.md)) |

### 1.2 Architectural Invariants

- **Strict Crate Layering:** All PNG and SVG export logic lives in `crates/pcb-render` (zero `egui` dependency), so `pcb-cli` calls the exact same APIs headlessly. `crates/pcb-ui` only owns the export dialog, background worker wiring, and session/config persistence.
- **Off-UI-Thread Execution:** High-DPI tiled PNG rendering, SVG generation, and SHA-256 source hashing MUST execute on background threads (`std::thread::spawn` + `mpsc`), never blocking `eframe::App::update`.
- **Zero Heavy New Dependencies:** SVG generation uses pure Rust (`std::io::Write` / `std::fmt::Write`) with zero external crates. Source file hashing uses a compact, clean-room pure-Rust FIPS 180-4 SHA-256 module (`crates/pcb-ui/src/hash.rs`) verified against NIST test vectors, keeping `Cargo.lock` lean and offline builds fast.
- **No Unsolicited Writes to Working Folders:** GerberKit NEVER writes a `.gkproj` or temporary file into the user's CAM folder unless the user explicitly invokes `Save Project As…` / `Save Project` or `Export…`.

---

## 2. Part A — UI Image & Vector Export (`pcb-render` & `pcb-ui`)

### 2.1 Raster PNG Export (`crates/pcb-render/src/headless.rs`)

#### 2.1.1 Options & Sizing Model

Add to `crates/pcb-render/src/headless.rs` (re-exported from `pcb-render/src/lib.rs`):

```rust
/// World-space region to export.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ExportRegion {
    /// Full board bounding box (preferring `BoardProfile` outer bbox when present,
    /// falling back to union of visible layer bboxes) plus uniform margin in millimeters.
    FullBoard { margin_mm: f64 },
    /// Exact region currently framed by the interactive viewport camera.
    CurrentViewport {
        center_x_nm: f64,
        center_y_nm: f64,
        width_nm: f64,
        height_nm: f64,
    },
}

/// Output raster resolution specification.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PngSizing {
    /// Compute pixel dimensions from physical region size and dots-per-inch (`72..=2400`).
    Dpi(u32),
    /// Explicit output pixel dimensions (width × height), fitting the region centered
    /// with preserved aspect ratio.
    ExactPixels { width: u32, height: u32 },
}

/// Background fill for PNG export.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportBackground {
    /// Opaque sRGB color (e.g., active canvas preset or custom color).
    Solid([u8; 3]),
    /// Transparent alpha (`rgba(0, 0, 0, 0)`).
    Transparent,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PngExportOptions {
    pub region: ExportRegion,
    pub sizing: PngSizing,
    pub background: ExportBackground,
    pub render_mode: RenderMode,
    pub realistic_style: RealisticStyle,
    /// Mirror horizontally (matches `Flip View (V)` / Bottom View).
    pub flipped_x: bool,
}
```

- **Physical-to-Pixel Calculation (`PngSizing::Dpi`):**
  - `width_px = ((region_width_nm / 25_400_000.0) * dpi as f64).round().clamp(1.0, MAX_EXPORT_DIM as f64) as u32`
  - `height_px = ((region_height_nm / 25_400_000.0) * dpi as f64).round().clamp(1.0, MAX_EXPORT_DIM as f64) as u32`
  - `MAX_EXPORT_DIM = 16_384` (hard cap: 16,384 × 16,384 px).
  - UI shows a soft amber warning when `width_px as u64 * height_px as u64 > 64_000_000` (> 64 MP / ~256 MB uncompressed RGBA) so the user is aware before starting a huge render.

#### 2.1.2 Tiled Offscreen Rendering

A 300 × 200 mm board at 600 DPI is 7,087 × 4,724 px (and at 1200 DPI is 14,173 × 9,449 px), which can exceed `device.limits().max_texture_dimension_2d` (commonly 8,192 on older GPUs/WARP) or exhaust VRAM due to `4×` MSAA color + stencil + resolved targets.

Add tiled rendering to `HeadlessRenderer`:

- `const EXPORT_TILE_SIZE: u32 = 2048;` (clamped to `device.limits().max_texture_dimension_2d.min(2048)`).
- If `width <= tile_size && height <= tile_size`, render in a single pass via the existing `render_board_to_rgba_with_mode` / `render_diff_to_rgba` path.
- Otherwise, partition `(width, height)` into tiles `(tx, ty)` of size `(tw, th)` (`tw = tile_size.min(width - tx)`, `th = tile_size.min(height - ty)`):
  - Reuse a single `BoardRenderer` instance (`sync_board` runs **once** before the tile loop, not per tile).
  - For each tile, compute its exact sub-camera sharing the global `nm_per_pixel`:
    ```rust
    let full_cx = width as f64 * 0.5;
    let full_cy = height as f64 * 0.5;
    let tile_cx = tx as f64 + tw as f64 * 0.5;
    let tile_cy = ty as f64 + th as f64 * 0.5;
    let flip = if camera.flipped_x { -1.0 } else { 1.0 };
    let tile_camera = Camera2D {
        center_x_nm: camera.center_x_nm + (tile_cx - full_cx) * camera.nm_per_pixel * flip,
        center_y_nm: camera.center_y_nm - (tile_cy - full_cy) * camera.nm_per_pixel,
        nm_per_pixel: camera.nm_per_pixel,
        flipped_x: camera.flipped_x,
    };
    ```
  - Copy each tile's readback rows directly into the destination `RgbaImage` at `(tx, ty)`.
  - Report progress (`tiles_done / total_tiles`) via an optional callback `FnMut(u32, u32)` for the UI status bar.
- Support both normal boards (`export_board_png`) and Revision Diff (`export_diff_png`).

#### 2.1.3 Transparent Background & Straight-Alpha Readback

- The single-pass `Stencil8` renderer blends with `PREMULTIPLIED_ALPHA_BLENDING`.
- When `ExportBackground::Transparent` is selected:
  - `clear_color = wgpu::Color::TRANSPARENT` (`0.0, 0.0, 0.0, 0.0`).
  - After GPU readback, un-premultiply every pixel with `0 < a < 255`:
    ```rust
    let a_f = a as f32 / 255.0;
    r = ((r as f32 / a_f).round()).clamp(0.0, 255.0) as u8;
    g = ((g as f32 / a_f).round()).clamp(0.0, 255.0) as u8;
    b = ((b as f32 / a_f).round()).clamp(0.0, 255.0) as u8;
    ```
  - This guarantees PNG viewers, slide decks, and documents composite semi-transparent copper layers and anti-aliased MSAA edges without dark halos.
- When `ExportBackground::Solid([r, g, b])` is selected:
  - `clear_color = wgpu::Color { r: r/255, g: g/255, b: b/255, a: 1.0 }`; output pixels have `a = 255`.

#### 2.1.4 Physical DPI Metadata (`pHYs` Chunk)

When saving a PNG with a known physical DPI (either `PngSizing::Dpi(dpi)` or derived from `25_400_000.0 / camera.nm_per_pixel`), write a standard PNG `pHYs` chunk (`pixels_per_meter = (dpi / 0.0254).round() as u32`, unit = `1` meter) after `IHDR` so layout tools, Word/Docs, and print drivers open the image at exact 1:1 physical scale.

---

### 2.2 Vector SVG Export (`crates/pcb-render/src/svg.rs`)

Add a pure-Rust SVG 1.1 exporter in `crates/pcb-render/src/svg.rs` (re-exported from `pcb-render/src/lib.rs`):

```rust
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SvgExportOptions {
    pub region: ExportRegion,
    pub background: ExportBackground,
    /// Mirror horizontally (matches `Flip View (V)`).
    pub flipped_x: bool,
    /// Stroke width in mm for cosmetic 0-width features (`Outline`, `Cutout`, `KeepOut`,
    /// `Component`, `VScore`). Default: `0.1` mm.
    pub hairline_width_mm: f64,
    /// When `false` (default), emit native SVG primitives and use SVG `<mask>` for
    /// mixed `Dark`/`Clear` polarity, `inverted`, and `render_mask_film` layers.
    /// When `true`, boolean-resolve each layer via `pcb_geom::flatten_layer` into flat
    /// `fill-rule="evenodd"` polygons (maximum compatibility with CAD/laser tools that
    /// ignore SVG `<mask>`).
    pub flatten_polarity: bool,
    /// Arc chord tolerance in nanometers when `flatten_polarity == true` (default: `1_000` nm = 1 µm).
    pub arc_tolerance_nm: i64,
    /// Whether to include hidden layers (exported with `display="none"`). Default: `false`.
    pub include_hidden_layers: bool,
}

pub fn export_board_svg<W: std::io::Write>(
    board: &Board,
    layer_displays: &[LayerDisplay],
    options: &SvgExportOptions,
    writer: W,
) -> std::io::Result<()>;
```

#### 2.2.1 Coordinate System & Physical Scale

- Root `<svg>` attributes:
  ```xml
  <svg xmlns="http://www.w3.org/2000/svg"
       xmlns:xlink="http://www.w3.org/1999/xlink"
       width="{w_mm}mm" height="{h_mm}mm"
       viewBox="0 0 {w_mm} {h_mm}">
  ```
- World-to-SVG coordinate mapping (preserving exact 1:1 millimeter scale):
  - Let `(min_x, min_y, max_x, max_y)` be the export region in nanometers.
  - `x_svg_mm(x_nm) = if flipped_x { (max_x - x_nm) as f64 * 1e-6 } else { (x_nm - min_x) as f64 * 1e-6 }`
  - `y_svg_mm(y_nm) = (max_y - y_nm) as f64 * 1e-6` (flips Gerber `+Y up` to SVG `+Y down`).
- Numbers are formatted to at most 4 decimal places (`0.1 µm` resolution) with trailing zeros and decimal points stripped (`12.5000` → `12.5`, `-0.0000` → `0`) to keep file size small.
- Clip the root scene to the export `viewBox` via `<clipPath id="viewport-clip">`.
- If `ExportBackground::Solid([r, g, b])`, emit `<rect width="{w_mm}" height="{h_mm}" fill="#rrggbb"/>` before the layer groups.

#### 2.2.2 Layer Ordering, Grouping & Primitive Mapping

- Iterate layers in back-to-front visual order (matching `Layers` panel / `cam_pass.rs`), skipping hidden layers unless `include_hidden_layers` is `true` (in which case emit `display="none"`).
- Each layer emits `<g id="layer-{idx}-{slug}" data-name="{escaped_name}" data-role="{role}" opacity="{opacity}">`.
- **Native Primitive Mode (`flatten_polarity == false`):**
  - **Apertures (`<defs>`):** Standard apertures (`Circle`, `Rectangle`, `Obround`, `Polygon`) and `Macro` polygons are emitted once per layer in `<defs>` as reusable shapes (`id="l{idx}-ap{id}"`) centered at `(0, 0)`:
    - `Circle` with hole → `<path fill-rule="evenodd">` (outer circle + inner hole circle).
    - `Rectangle` / `Obround` → `<rect>` (with `rx`/`ry` for obround), or `<path fill-rule="evenodd">` when `hole_diameter_nm.is_some()`.
    - `Polygon` → `<polygon>` (or `<path fill-rule="evenodd">` with hole).
    - `Macro` → `<path fill-rule="evenodd">` combining `outer` and `holes` rings.
  - **`Flash`:** `<use href="#l{idx}-ap{id}" transform="translate(x,y) rotate(-deg) scale(sx,sy)"/>` (accounting for Gerber CCW vs. SVG CW rotation and `flipped_x` parity).
  - **`TraceSegment`:** `<line x1="…" y1="…" x2="…" y2="…" stroke-width="{w}" stroke-linecap="round|square"/>` (zero-width uses `hairline_width_mm` on cosmetic roles; skipped on imaging roles).
  - **`TraceArc`:** Exact SVG `<path d="M sx sy A r r 0 large_arc sweep ex ey" fill="none" stroke-width="{w}" stroke-linecap="round"/>` (splitting `full_circle` into two 180° `A` commands per SVG 1.1 spec; flipping `sweep` when `flipped_x` is true).
  - **`Region`:** Exact `<path fill-rule="evenodd" d="…"/>` emitting `M`, `L`, and `A` commands for every `ContourSegment::Line` and `ContourSegment::Arc` directly from lossless `Contour`s.
  - **`DrillHit`:** `<circle cx="…" cy="…" r="…"/>`.
  - **`DrillSlot`:** `<path d="…" fill="none" stroke-width="{w}" stroke-linecap="round"/>`.
  - **`BlockInstance` (`%AB%` / `%SR%`):** Recursively expanded (or `<g transform="…">`) applying `ApertureTransform` composition and `invert_polarity` toggle.
- **Polarity (`Dark`/`Clear`), `inverted`, and `render_mask_film`:**
  - If a layer has **only `Dark` primitives** and `!inverted && !render_mask_film`: draw directly inside the layer `<g>` with the layer's `color_rgb`.
  - If a layer contains **any `Clear` primitive**, OR `inverted == true`, OR `render_mask_film == true`:
    - Emit `<mask id="mask-layer-{idx}">` inside `<defs>`.
    - If `inverted` or `render_mask_film`: start the mask with a white `BoardProfile` path (outer + cutouts, falling back to layer bbox) so the base film is opaque, then draw `Dark` primitives in `black` and `Clear` primitives in `white` (for `render_mask_film` XOR `inverted`; if both are set they cancel out to normal polarity, matching `cam_pass.rs`).
    - Otherwise (normal polarity with `Clear` cutouts): start with black (implicit), draw `Dark` primitives in `white` and `Clear` primitives in `black` in exact painter's order.
    - Render a single `<rect width="{w_mm}" height="{h_mm}" fill="#rrggbb" mask="url(#mask-layer-{idx})"/>` inside the layer `<g>`.
- **Flattened Polygon Mode (`flatten_polarity == true`):**
  - Call `pcb_geom::flatten_layer(layer, board.profile.as_ref(), disp.inverted ^ disp.render_mask_film, options.arc_tolerance_nm)` (reusing the exact `i_overlay` boolean engine already shared with `pcb-diff` and `pcb-drc`), emitting a single `<path fill-rule="evenodd" fill="#rrggbb" d="…"/>` per layer.

---

### 2.3 Export UI Dialog & Background Worker (`pcb-ui`)

- **Entry Points:**
  - `File → Export Image (PNG)…` (`Ctrl+Shift+E`) — opens Export Dialog on the `PNG` tab.
  - `File → Export Vector (SVG)…` — opens Export Dialog on the `SVG` tab.
  - Both commands registered in the Command Palette (`Ctrl+K`) and disabled when `self.board.is_none()`.
- **Dialog Layout (`crates/pcb-ui/src/panels/export_dialog.rs`):**
  - Compact modal window (`440 px` wide, follows `docs/GUI_STYLE_GUIDE.md` unified backdrop & `primary_button`):
  - **Format Switcher:** `PNG (Raster)` | `SVG (Vector)` segmented toggle at top.
  - **Region:** `Full Board` (with `Margin` input in active `DisplayUnit`, default `2.0 mm`) | `Current Viewport`.
  - **PNG Controls:**
    - Render Mode readout (matches active mode: `CAM X-Ray`, `Realistic 2D`, or `Revision Diff` when in Diff Mode, with quick switch between `CAM X-Ray` / `Realistic 2D` when not in Diff Mode).
    - Resolution mode: `DPI` (presets `150`, `300`, `600`, `1200` + numeric field) or `Pixels` (`Width × Height` with aspect-lock checkbox).
    - Background: `Canvas Theme` | `Transparent` | `White` | `Black` | `Custom` color picker.
    - Live output summary pill: e.g. `2,480 × 1,772 px  ·  105.0 × 75.0 mm  ·  ~17.6 MB RGBA` (amber warning badge if > 64 MP).
  - **SVG Controls:**
    - Note when in Diff Mode: SVG export is disabled with inline explanation ("SVG export is available for single boards; exit Diff Mode or use PNG export for Revision Diff").
    - Background: `Transparent` (default) | `Canvas Theme` | `White` | `Black`.
    - Polarity handling: `Native SVG + Masks (smaller, editable)` | `Flatten Polygons (CAD / laser compatible)`.
    - Hairline width (`0.10 mm` default) + `Include hidden layers` checkbox (default `false`).
  - **Action Row:** `Cancel` | `Export…` (primary button).
- **Execution Flow (`crates/pcb-ui/src/app/export_ops.rs`):**
  1. Clicking `Export…` opens `rfd::FileDialog::save_file()` with default filename `<board_name>.png` or `<board_name>.svg`.
  2. On path selection, close the dialog and spawn a background thread receiving cloned `Arc<Board>` (and `Arc<Board>` for `board_new` if Diff Mode), `layer_displays`, and options.
  3. While running, show a non-blocking status bar progress pill (`Exporting PNG… 3/6 tiles` or `Exporting SVG…`).
  4. On completion, show a toast (`Exported board.png (2480×1772)`) or error toast on failure.

---

## 3. Part B — Auto-Save Sessions, Source Hashing, Dirty-Close Guard & Session-Based Recent

### 3.1 `.gkproj` Schema Extensions (Backwards-Compatible v1)

Keep `GKPROJ_SCHEMA_VERSION = 1` in `crates/pcb-ui/src/project.rs`. All new fields use `#[serde(default, skip_serializing_if = "…")]` so existing v1 `.gkproj` files load seamlessly, unknown keys are ignored by `serde`, and files with `schema_version > 1` continue to be refused with a clear error message.

```rust
/// Recorded top-level import source (archive, directory, or standalone file) with integrity hash.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectSourceEntry {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
}

/// Optional Realistic 2D appearance overrides stored in a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ProjectRealisticStyle {
    #[serde(default)]
    pub mask_color: DefaultMaskColor,
    #[serde(default)]
    pub surface_finish: DefaultSurfaceFinish,
    #[serde(default)]
    pub silkscreen_color: DefaultSilkscreenColor,
}
```

Additive fields on `GkProject`:
- `source_roots: Vec<ProjectSourceEntry>` — original top-level import paths (e.g. `Rev_B_gerbers.zip` or loose file paths) with byte size and lowercase hex SHA-256.
- `excluded_files: Vec<String>` — source filenames explicitly excluded during import or unloaded via single-layer unload.
- `display_unit: Option<DisplayUnit>` — active display unit (`mm` / `mil` / `in`) at save time.
- `realistic_style: Option<ProjectRealisticStyle>` — custom Realistic 2D finish/mask/silk colors if changed from defaults.
- Persist `[diff]` (`#[serde(default, skip_serializing_if = "Option::is_none")] pub diff: Option<ProjectDiffConfig>`) storing `rev_a_sources`, `rev_b_sources`, `(dx_nm, dy_nm)` alignment, and `manual_links`.

Additive fields on `ProjectLayerEntry`:
- `archive_member: Option<String>` — when the layer originated inside a `.zip` archive, stores the member path inside the archive (while `path` stores the archive path). On load, `project_ops.rs` re-extracts the archive once and matches layers by `archive_member`!
- `source_size: Option<u64>` — byte size of the standalone file (or archive) when saved.
- `source_sha256: Option<String>` — lowercase hex SHA-256 digest when saved.

### 3.2 Zero-Dependency SHA-256 Source Hashing (`crates/pcb-ui/src/hash.rs`)

- Implement a minimal, clean-room FIPS 180-4 SHA-256 streaming hasher (~80 lines of pure Rust, zero `unsafe`, zero external crates):
  ```rust
  pub struct Sha256 { /* 8×u32 state, 64-byte block buffer, u64 bit count */ }
  impl Sha256 {
      pub fn new() -> Self;
      pub fn update(&mut self, data: &[u8]);
      pub fn finalize_hex(self) -> String; // 64-char lowercase hex
  }
  /// Stream-hash a file in 64 KiB chunks, returning `(byte_size, sha256_hex)`.
  pub fn hash_file(path: &Path) -> std::io::Result<(u64, String)>;
  /// Hash canonicalized, sorted source root paths into a 16-char hex session key.
  pub fn session_key_for_sources(paths: &[PathBuf]) -> String;
  ```
- Hashing runs exclusively on background import/load/save worker threads (never on the UI thread).
- Unit tests verify `""`, `"abc"`, `"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"`, and 1 MiB streaming input against official NIST FIPS 180-4 vectors.

### 3.3 Auto-Save vs. User Project Lifecycle (`crates/pcb-ui/src/session.rs`)

| Aspect | Auto-Save Session | User Project File (`.gkproj`) |
|---|---|---|
| Created by | `[sessions] autosave = true` (default **on**) | `File → Save Project As…` (`Ctrl+Shift+S`) or `Save Project` (`Ctrl+S`) |
| Storage location | `UserConfig::sessions_dir()` (`%APPDATA%\gerberkit\sessions\` on Windows, `~/.local/share/gerberkit/sessions/` on Linux, `~/Library/Application Support/gerberkit/sessions/` on macOS) | User-chosen path |
| Path format | Absolute paths | Relative to `.gkproj` directory; falls back to absolute with a warning toast if on a different drive/root |
| Identity | Deterministic `<session_key_16>.gkproj` from canonicalized sorted `source_roots` | The user `.gkproj` file path |
| Dirty-close prompt | **No** (silently flushes on close/switch) | **Yes** (Save / Discard / Cancel modal when `project_dirty == true`) |

#### Auto-Save Trigger Rules
1. **On Import Completion:** If `config.sessions.autosave` is `true` and `self.project_path.is_none()`, compute/reuse source hashes and write `<sessions_dir>/<key>.gkproj`, then record it in `config.recent_sessions`.
2. **Debounced on Mutation (`2.0 s`):** Calling `mark_project_dirty()` records `autosave_dirty_since = Some(Instant::now())`. When `2.0 s` have elapsed (and `project_path.is_none()` and `config.sessions.autosave == true`), write the updated auto-save file asynchronously and clear `autosave_dirty_since`.
3. **Flush on Close / Board Switch:** Before closing the window, closing the board, or switching to another board/project, if `autosave_dirty_since.is_some()`, flush the auto-save synchronously (TOML write is < 1 ms).
4. **Handoff to User Project:** When the user invokes `Save Project As…` and saves to `user_path`:
   - `self.project_path = Some(user_path)` and `self.project_dirty = false`.
   - Auto-save stops for this board (`self.autosave_path` is deleted from disk if it existed).
   - The board's entry in `config.recent_sessions` is updated/replaced to point to `user_path` (`is_autosave = false`).
5. **Cross-Drive Relative Path Warning:** When saving a user `.gkproj`, if any layer or source root cannot be made relative to the `.gkproj` directory (different Windows drive letter or UNC share), store its absolute path and display a non-blocking warning toast: `"Saved project (1 source on another drive stored as absolute path)"`.

### 3.4 Dirty-State Indicator & Unsaved Changes Guard

- **Window Title:**
  - When `self.project_path.is_some()` and `self.project_dirty`: `GerberKit — <filename.gkproj> •`.
  - When `self.project_path.is_none()` (auto-saved or unsaved import): `GerberKit — <board_name>` (no dirty dot, since auto-save handles persistence transparently).
- **Guard Scope (`needs_save_prompt()`):** Returns `self.board.is_some() && self.project_path.is_some() && self.project_dirty`.
- **Guarded Actions (`PendingBoardAction`):**
  ```rust
  pub(super) enum PendingBoardAction {
      CloseApp,
      NewProject,
      CloseBoard,
      OpenProjectDialog,
      OpenProject(PathBuf),
      OpenRecent(PathBuf),
      ImportFresh(Vec<PathBuf>),
  }
  ```
- **OS Window Close Interception:**
  - In `eframe::App::update`, check `ctx.input(|i| i.viewport().close_requested())`:
    - If `self.needs_save_prompt()` and `!self.allow_close_confirmed`:
      - Send `ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose)`.
      - Set `self.pending_unsaved_action = Some(PendingBoardAction::CloseApp)`.
    - Else if `self.autosave_dirty_since.is_some()`:
      - Flush pending auto-save immediately before allowing close.
- **Unsaved Changes Modal:**
  - Centered modal with unified backdrop:
    - Title: `Unsaved Changes`
    - Body: `Save changes to "<filename.gkproj>" before continuing?`
    - Buttons: **Cancel** | **Discard** (`danger_outline_button`) | **Save** (`primary_button`).
  - Clicking **Save** writes `project_path`, clears `project_dirty`, and executes `PendingBoardAction`.
  - Clicking **Discard** clears `project_dirty` and executes `PendingBoardAction`.
  - Clicking **Cancel** (or `Esc`) dismisses the modal without executing the action.

### 3.5 Session-Based Recent List & Settings (`SETTINGS_SPEC.md` §2.6)

#### `crates/pcb-ui/src/config.rs`
- Add `SessionsConfig`:
  ```rust
  #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
  #[serde(default)]
  pub struct SessionsConfig {
      /// Automatically save board sessions to the per-user app data directory.
      pub autosave: bool,
  }
  impl Default for SessionsConfig {
      fn default() -> Self {
          Self { autosave: true }
      }
  }
  ```
- Add `save_session: String` (default `"Ctrl+S"`) to `KeybindingsConfig`.
- Replace `recent_imports: Vec<RecentImport>` (`MAX_RECENT_IMPORTS = 8`) with `recent_sessions: Vec<RecentSession>` (`MAX_RECENT_SESSIONS = 20`):
  ```rust
  #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
  pub struct RecentSession {
      pub label: String,
      pub session_path: PathBuf,
      #[serde(default)]
      pub is_autosave: bool,
      #[serde(default)]
      pub last_opened_unix: u64,
  }
  ```
  - Existing `recent_imports` keys in older `config.toml` files are ignored on load (not migrated), matching `ROADMAP_PROPOSAL.md` §4.1 and `SETTINGS_SPEC.md` §2.6.
  - A board imported with `autosave = false` and never saved via `Save Project As…` does **not** appear in `Open Recent`.
- Add `UserConfig::sessions_dir() -> Option<PathBuf>` using `ProjectDirs::from("", "", "gerberkit").map(|d| d.data_dir().join("sessions"))`.
- **Eviction & Cleanup:**
  - `record_recent_session(...)`: deduplicates by `session_path`, moves to index 0, truncates to `20`. For any evicted entry with `is_autosave == true`, deletes its `.gkproj` file from `sessions_dir()`.
  - `prune_recent_sessions_on_startup()`: runs once at app init; removes any entry whose `session_path` does not exist OR whose `source_roots` (read lightly from the `.gkproj` header) are all missing on disk. Deletes any orphaned auto-save `.gkproj` files in `sessions_dir()` not referenced by `recent_sessions`.
  - `clear_recent_sessions()`: clears `recent_sessions`, deletes all auto-save `.gkproj` files in `sessions_dir()` (never touching user `.gkproj` files), and persists `config.toml`.
- **Settings Dialog (`crates/pcb-ui/src/settings_dialog.rs`):**
  - Add `Sessions` tab (matching `SETTINGS_SPEC.md` §2.6):
    - Checkbox: `Auto-save board sessions` (`config.sessions.autosave`, default on) with explanatory subtitle ("Saves layer visibility, colors, transforms, and format overrides to your app data folder automatically until you use Save Project As…").
    - Readout of current auto-save folder path + count of stored auto-save sessions + `Clear Auto-Saves` button.
  - Add `Save Project` (`save_session`, default `Ctrl+S`) row to the `Shortcuts` tab.

### 3.6 Changed & Missing Source Detection on Reopen

When loading any `.gkproj` (user project or auto-save) in `crates/pcb-ui/src/app/project_ops.rs`:
1. On the background worker thread, resolve each `source_root` and standalone layer path.
2. For each existing source file that has a recorded `size` or `sha256`:
   - Check file metadata size first; if `sha256` is recorded, compute `hash_file(&path)`.
   - If either `size` or `sha256` differs from the recorded value, record a `ChangedProjectFile { filename, path }` entry.
3. **Never abort or drop overrides on changed sources:** Load all available files and apply every matching layer override (role, display, transform, format override).
4. Emit a `WarningSeverity::Warning` diagnostic on the board for each changed source file (`"Source file '<name>' changed on disk since this session was saved; saved overrides were applied"`) and show a single concise toast summarizing the count (`"1 source file changed since session was saved — overrides applied"`).
5. For missing files, continue loading all remaining files and populate `missing_project_files` (existing banner behavior).

---

## 4. File & Module Layout

| Crate | File | Status | Responsibility |
|---|---|---|---|
| `pcb-render` | `src/headless.rs` | Modify | `ExportRegion`, `PngSizing`, `ExportBackground`, `PngExportOptions`, tiled offscreen rendering (`EXPORT_TILE_SIZE = 2048`), straight-alpha un-premultiply, PNG `pHYs` DPI writer |
| `pcb-render` | `src/svg.rs` | **New** | `SvgExportOptions`, `export_board_svg`, physical `mm` `viewBox`, `<defs>`/`<use>` apertures, exact `Line`/`Arc`/`Region`/`Drill` paths, `<mask>` polarity & `flatten_layer` mode |
| `pcb-render` | `src/lib.rs` | Modify | Re-export PNG/SVG export types and functions |
| `pcb-ui` | `src/hash.rs` | **New** | Pure-Rust FIPS 180-4 SHA-256, `hash_file`, `session_key_for_sources` |
| `pcb-ui` | `src/project.rs` | Modify | Additive `.gkproj` v1 fields (`source_roots`, `archive_member`, `source_size`, `source_sha256`, `excluded_files`, `display_unit`, `realistic_style`, reserved `diff`) |
| `pcb-ui` | `src/session.rs` | **New** | Auto-save manager (debounce state, flush, handoff to user `.gkproj`, startup pruning, eviction cleanup) |
| `pcb-ui` | `src/config.rs` | Modify | `SessionsConfig`, `RecentSession` (max 20), `sessions_dir()`, `KeybindingsConfig::save_session` |
| `pcb-ui` | `src/settings_dialog.rs` | Modify | `Sessions` tab + `Save Project` shortcut row |
| `pcb-ui` | `src/panels/export_dialog.rs` | **New** | PNG / SVG Export modal UI (presets, DPI/pixel sizing, live readout, Diff mode guard) |
| `pcb-ui` | `src/app/export_ops.rs` | **New** | Background PNG/SVG export worker, status bar progress, completion/error toasts |
| `pcb-ui` | `src/app/project_ops.rs` | Modify | Archive `.zip` round-trip reload, SHA-256 changed-source detection, cross-drive warning, auto-save handoff |
| `pcb-ui` | `src/app/menu.rs` | Modify | `Export Image (PNG)…`, `Export Vector (SVG)…`, session-based `Open Recent` menu |
| `pcb-ui` | `src/app/mod.rs` *(note: `[SPLIT-ON-TOUCH]`)* | Modify | Wire `export_dialog`, `pending_export`, `session_manager`, `PendingBoardAction`, window close interception, title `•` |
| `pcb-ui` | `src/app/layout.rs` *(note: `[SPLIT-ON-TOUCH]`)* | Modify | Render Export dialog, Unsaved Changes modal, and export progress pill |

> **Note:** `crates/pcb-ui/src/app/mod.rs` and `crates/pcb-ui/src/app/layout.rs` are `[SPLIT-ON-TOUCH]` files (`> 50 KB`); keep all new logic in the dedicated modules (`export_dialog.rs`, `app/export_ops.rs`, `session.rs`, `hash.rs`) and ask before touching them whether to extract existing subsystems.

---

## 5. Implementation Phases & Verification Strategy

### 5.1 Phased Implementation Order

1. **Phase 1 — Tiled PNG Export (`pcb-render`):** Add `PngExportOptions`, tiled rendering (`<= 2048 px` tiles), straight-alpha un-premultiply for transparent background, and PNG `pHYs` DPI chunk writer.
2. **Phase 2 — Vector SVG Export (`pcb-render`):** Implement `crates/pcb-render/src/svg.rs` with native SVG primitives, `<mask>` polarity/invert/mask-film handling, and `flatten_polarity` (`pcb_geom::flatten_layer`) mode.
3. **Phase 3 — Export UI & Worker (`pcb-ui`):** Build `export_dialog.rs`, `app/export_ops.rs`, `File → Export…` menu items, Command Palette entries, and status-bar progress pill.
4. **Phase 4 — SHA-256 & `.gkproj` Extensions (`pcb-ui`):** Implement `hash.rs`, extend `project.rs` (source roots, hashes, archive members, display unit, realistic style), and add changed-source warnings + archive round-trip in `project_ops.rs`.
5. **Phase 5 — Auto-Save Sessions, Session-Based Recent & Dirty-Close Guard (`pcb-ui`):** Add `SessionsConfig`, `RecentSession` (max 20), `session.rs`, Settings `Sessions` tab, debounced auto-save + handoff, startup pruning, and `PendingBoardAction` Unsaved Changes modal.

### 5.2 Verification & Test Plan

- **`pcb-render` Unit & GPU Tests:**
  - **Tiled vs. Single-Shot Parity:** Render a synthetic multi-layer board at `600 × 400` in a single pass and with a forced `tile_size = 256` (3×2 tiles); assert pixel-for-pixel equality (0 differing pixels).
  - **Transparent PNG Alpha:** Export a semi-transparent copper layer on `ExportBackground::Transparent`; assert background pixels have `a == 0` and covered pixels have un-premultiplied RGB matching layer color.
  - **PNG `pHYs` Chunk:** Decode exported PNG bytes and verify the `pHYs` chunk encodes `round(dpi / 0.0254)` pixels/meter with unit `1`.
  - **SVG Geometry & Polarity:** Export synthetic boards covering `Circle` (with hole), `Rectangle`, `Obround`, `Polygon`, `Macro`, `TraceSegment`, `TraceArc` (CW, CCW, full-circle), `Region` (line + arc), `DrillHit`, `DrillSlot`, `BlockInstance`, `%LPC*%` Clear polarity, `inverted`, `render_mask_film`, and `flipped_x`. Verify valid XML structure, exact `mm` `viewBox`, `<mask>` emission in native mode, and `<path fill-rule="evenodd">` in `flatten_polarity == true` mode.
- **`pcb-ui` Unit Tests:**
  - **SHA-256 NIST Vectors:** Verify `hash.rs` against official FIPS 180-4 empty, short, multi-block, and 1 MiB streaming vectors.
  - **`.gkproj` Backwards Compatibility & Round-Trip:** Parse legacy v1 `.gkproj` TOML (without new fields); round-trip `.zip` archive sessions with `source_roots` + `archive_member` + `source_sha256`; verify `schema_version = 99` is rejected.
  - **Changed Source Detection:** Modify a temp source file after saving `.gkproj`; verify load succeeds, overrides still apply, and a `ChangedProjectFile` warning is emitted.
  - **Auto-Save Eviction & Pruning:** Verify `record_recent_session` caps at 20 and deletes the 21st evicted auto-save file (never deleting user `.gkproj` files); verify `prune_recent_sessions_on_startup` removes missing entries and deletes orphaned auto-save files; verify `clear_recent_sessions` cleans `sessions_dir()`.
