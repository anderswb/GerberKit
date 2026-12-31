# GerberKit User Reference

Concise reference for `pcb-cli`, `config.toml` and Portable Mode, DRC presets and `pcb-drc-waivers.toml`, and `.gkproj` project files.

---

## 1. Headless CLI (`pcb-cli`)

`pcb-cli` is a standalone, zero-UI binary for scripts and CI/CD pipelines.

### Exit Codes

| Code | Meaning |
| :--- | :--- |
| `0` | Passed (or `diff` / `export` completed without threshold failure) |
| `1` | Unwaived findings met `--fail-on` threshold (`check`), or changes detected with `--fail-on-changes` (`diff`) |
| `2` | CLI argument, missing path, parse, schema, render, or I/O error |

### `pcb-cli check <INPUT>...`

Runs CAM Pre-Flight Audit (`PF001`–`PF024`), physical netlist extraction/verification, and Geometric DRC (`DRC001`–`DRC054`) on one or more directories, `.zip` archives, or CAM/IPC-356 files.

- `--preset <ID>` — Built-in DRC preset ID (conflicts with `--rules`).
- `--rules <PATH>` — Custom `.toml` DRC preset / rule deck file (conflicts with `--preset`).
- `--waivers <PATH>` — Path to a `pcb-drc-waivers.toml` file.
- `--format <json|sarif|markdown>` — Output report format (default: `json`).
- `-o, --output <PATH>` — Write report to file instead of `stdout`.
- `--thumbnails-dir <DIR>` — Render cropped headless PNG thumbnails of top violations into `<DIR>`.
- `--fail-on <error|warning>` — Minimum unwaived severity that exits with code `1` (default: `error`).
- `--no-preflight` — Skip CAM Intake Pre-Flight Audit checks.
- `--no-drc` — Skip Geometric DRC checks.
- `--include-outside-profile` — Check features outside the board profile (excluded by default when a closed profile exists).
- `--profile-from <PATH>` — Override the board profile using the `[board_profile]` section of a `.gkproj` file.

### `pcb-cli diff <OLD> <NEW>`

Computes exact integer-polygon XOR changes and drill diffs between two board revisions.

- `--format <json|sarif|markdown|csv>` — Output report format (default: `json`).
- `-o, --output <PATH>` — Write report to file instead of `stdout`.
- `--thumbnails-dir <DIR>` — Render headless PNG diff overview and cropped change thumbnails into `<DIR>`.
- `--fail-on-changes` — Exit with code `1` if any geometric, layer, polarity, profile, or drill change is detected.
- `--profile-from <PATH>` — Override the board profile from a `.gkproj` file.

### `pcb-cli export <INPUT>...`

Renders a board headlessly to PNG (`wgpu`) or 1:1 physical-scale SVG.

- `--format <png|svg>` — Export format (inferred from `--output` extension when omitted).
- `-o, --output <PATH>` — Output path (required for `png`; defaults to `stdout` for `svg`).
- `--dpi <DPI>` — Raster DPI for `png` export (default: `300`, conflicts with `--width`).
- `--width <PX>` — Output pixel width for `png` export (conflicts with `--dpi`).
- `--side <top|bottom|all>` — Board side(s) to render (default: `all`).
- `--mode <cam|realistic>` — Rendering mode: CAM X-Ray or Realistic 2D (default: `cam`).
- `--bg <dark|light|transparent>` — Background fill (default: `dark`).
- `--profile-from <PATH>` — Override the board profile from a `.gkproj` file.

---

## 2. Configuration (`config.toml`) & Portable Mode

### Data Directory Resolution (Precedence Order)

GerberKit stores `config.toml`, custom DRC presets (`drc_presets/`), and auto-save sessions (`sessions/`) in the first matching location:

1. **`GERBERKIT_DATA_DIR` environment variable** (non-empty) → `<dir>` (sessions in `<dir>/sessions`).
2. **Linux AppImage (`APPIMAGE` env var):**
   - `<APPIMAGE>.config` directory if it exists, or
   - a `portable` or `portable.txt` file next to `$APPIMAGE` → `<parent>/data`.
3. **Portable marker file:** an empty `portable` or `portable.txt` file next to the executable (or next to `GerberKit.app` on macOS) → `<dir>/data`.
4. **Installed default (OS standard directories):**
   - Windows: `%APPDATA%\gerberkit\` (sessions in `%APPDATA%\gerberkit\sessions\`)
   - macOS: `~/Library/Application Support/gerberkit/`
   - Linux: `~/.config/gerberkit/` (sessions in `~/.local/share/gerberkit/sessions/`)

All portable release archives include the empty `portable` marker file out of the box.

### `config.toml` Sections

`config.toml` is human-editable TOML managed via `Edit → Settings…` and organized into:

- Top-level flags: `show_welcome_on_startup`, `show_board_profile`, `seen_diff_coach_mark`, `theme_prompt_completed`
- `[units]` — Active display unit (`mm`, `mil`, `inch`) and coordinate decimal precision
- `[viewport]` — Input device mode (`mouse` / `trackpad`), pan mode (`camera_roam` / `canvas_drag`), zoom/pan behavior, grid, and snapping
- `[appearance]` — Theme (`dark` / `light` / `system`), canvas background (`auto_theme` or explicit preset), default render mode, and Realistic 2D defaults
- `[layer_colors]` — Default CAM layer color palette
- `[netlist]` — Auto-extraction toggle, touching tolerance, and multi-netlist verification preference
- `[sessions]` — Auto-save session settings
- `[drc]` — Default DRC preset and options
- `[keybindings]` — Customizable keyboard shortcuts
- `[[recent_sessions]]` — Recently opened sessions/projects

---

## 3. DRC Presets & Waivers (`pcb-drc-waivers.toml`)

### Built-In DRC Presets

Pass any ID below to `pcb-cli check --preset <ID>` or select it in `Tools → DRC Rules & Presets`:

- `default` — General-purpose baseline
- `fine_pitch_hdi` — High-density / fine-pitch rules
- `ipc_class_2`, `ipc_class_3` — IPC-2221 Class 2 / Class 3 targets
- `jlcpcb_std`, `jlcpcb_advanced` — JLCPCB standard & advanced capabilities
- `pcbway_std` — PCBWay standard capabilities
- `oshpark_2layer`, `oshpark_4layer` — OSH Park 2-layer & 4-layer rules
- `eurocircuits_6c`, `eurocircuits_8d` — Eurocircuits Class 6C & 8D rules

### Custom DRC Presets (`.toml`)

Custom presets are stored in `<config_dir>/drc_presets/*.toml` (or passed directly via `pcb-cli check --rules <PATH>`). Every file uses `schema_version = 1` with `[meta]` (`id`, `name`, `description`, optional `based_on`, `unit = "mm" | "mil"`) and rule sections `[copper]`, `[drills]`, `[solder_mask]`, `[silkscreen]`, `[board]`, and `[options]` (including `check_outside_profile = false`). Values are converted deterministically to `i64` nanometers on load.

### Waivers (`pcb-drc-waivers.toml`)

Version-control approved fabrication exceptions (e.g., net-ties, planar RF structures) in `pcb-drc-waivers.toml`:

```toml
schema_version = 1

[[waivers]]
rule_id = "DRC001"
fingerprint = "a1b2c3d4e5f60718"   # optional exact finding hash
layer = "L1"                        # optional, case-insensitive
net_a = "AGND"                      # optional; net_a / net_b match order-independently
net_b = "DGND"
location_mm = [42.5, 18.2]          # optional spatial anchor (mm)
radius_mm = 0.05                    # optional matching radius around location_mm (mm)
reason = "Approved star-ground net tie"
author = "engineer"                 # optional
expires = "2027-01-01"              # optional ISO-8601 date
ticket = "HW-142"                   # optional issue/ECO reference
```

All populated selector fields (`rule_id`, `fingerprint`, `layer`, `net_a`/`net_b`, `location_mm` + `radius_mm`) are combined with logical **AND**; at least one selector field must be set for an entry to match.

---

## 4. Project Files (`.gkproj`)

GerberKit saves workspace state as versioned TOML `.gkproj` files (`schema_version = 1`):

- **Source References & Integrity:** Stores relative paths (when possible) in `[[source_roots]]` and `[[layers]]` (including `archive_member` for `.zip` entries) along with file sizes and SHA-256 hashes so GerberKit warns if source CAM files changed on disk.
- **Layer State:** Preserves layer order, roles, visibility, opacity, RGB colors, polarity, `render_mask_film`, `inverted`, coordinate format overrides, and baked per-layer transforms (`translate_nm`, `rotation_udeg`, `mirror`, `scale_x`, `scale_y`).
- **Workspace Sections:** Persists display unit, origin datum (`gerber_zero` / `board_lower_left` / `user_datum`), render mode & Realistic 2D finish overrides, `[board_profile]` (reusable in CI via `pcb-cli --profile-from <file.gkproj>`), `[diff]` (Rev A/B sources, alignment offset, manual layer links), and `[drc]` (active preset ID, custom deck overrides, waiver file path).
- **Direct Launch:** Pass a `.gkproj` (or CAM file/folder/`.zip`) as a positional argument to `gerberkit` or double-click a `.gkproj` file on installed desktop packages.
