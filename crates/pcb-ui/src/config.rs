//! Persistent human-editable `config.toml` settings (`[keybindings]`, `[units]`, `[viewport]`,
//! `[appearance]`, `[layer_colors]`, `[netlist]`, `[sessions]`, `[drc]`).

use std::fs;
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use directories::ProjectDirs;
use pcb_ir::coords::{nm_to_inch, nm_to_mil, nm_to_mm};
use pcb_ir::{
    CopperSide, LayerRole, ParseWarning, PointNm, Side, WarningCategory, WarningSeverity,
};
use pcb_render::{
    DiffPalette, RealisticStyle, RenderMode, SilkscreenColor, SolderMaskColor, SurfaceFinish,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DisplayUnit {
    #[default]
    Mm,
    Mil,
    Inch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeMode {
    #[default]
    Dark,
    Light,
    System,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InputDeviceMode {
    /// Desktop 3-button mouse: scroll wheel zooms at cursor, middle button pans.
    #[default]
    Mouse,
    /// Laptop trackpad: two-finger scroll pans in 2D, pinch or Ctrl+scroll zooms at cursor.
    Trackpad,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PanMode {
    /// Hold Middle Mouse Button to lock & hide cursor and roam the camera continuously.
    #[default]
    CameraRoam,
    /// Hold Middle Mouse Button to grab and drag the canvas with a visible cursor.
    CanvasDrag,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DefaultRenderMode {
    #[default]
    CamXRay,
    Realistic2D,
}

impl DefaultRenderMode {
    #[inline]
    pub const fn to_render_mode(self) -> RenderMode {
        match self {
            Self::CamXRay => RenderMode::CamXRay,
            Self::Realistic2D => RenderMode::Realistic2D,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DefaultMaskColor {
    #[default]
    Auto,
    Green,
    Black,
    MatteBlack,
    Blue,
    Red,
    White,
    Yellow,
    Purple,
}

impl DefaultMaskColor {
    pub const ALL: &[Self] = &[
        Self::Auto,
        Self::Green,
        Self::Black,
        Self::MatteBlack,
        Self::Blue,
        Self::Red,
        Self::White,
        Self::Yellow,
        Self::Purple,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto (.gbrjob)",
            Self::Green => "Green",
            Self::Black => "Black",
            Self::MatteBlack => "Matte Black",
            Self::Blue => "Blue",
            Self::Red => "Red",
            Self::White => "White",
            Self::Yellow => "Yellow",
            Self::Purple => "Purple",
        }
    }

    #[inline]
    pub const fn to_mask_color(self) -> Option<SolderMaskColor> {
        match self {
            Self::Auto => None,
            Self::Green => Some(SolderMaskColor::Green),
            Self::Black => Some(SolderMaskColor::Black),
            Self::MatteBlack => Some(SolderMaskColor::MatteBlack),
            Self::Blue => Some(SolderMaskColor::Blue),
            Self::Red => Some(SolderMaskColor::Red),
            Self::White => Some(SolderMaskColor::White),
            Self::Yellow => Some(SolderMaskColor::Yellow),
            Self::Purple => Some(SolderMaskColor::Purple),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DefaultSurfaceFinish {
    #[default]
    Auto,
    EnigGold,
    HaslSilver,
    BareCopper,
}

impl DefaultSurfaceFinish {
    pub const ALL: &[Self] = &[
        Self::Auto,
        Self::EnigGold,
        Self::HaslSilver,
        Self::BareCopper,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto (.gbrjob)",
            Self::EnigGold => "ENIG (Gold)",
            Self::HaslSilver => "HASL (Silver)",
            Self::BareCopper => "Bare Copper",
        }
    }

    #[inline]
    pub const fn to_surface_finish(self) -> Option<SurfaceFinish> {
        match self {
            Self::Auto => None,
            Self::EnigGold => Some(SurfaceFinish::EnigGold),
            Self::HaslSilver => Some(SurfaceFinish::HaslSilver),
            Self::BareCopper => Some(SurfaceFinish::BareCopper),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DefaultSilkscreenColor {
    #[default]
    Auto,
    White,
    Black,
    Yellow,
}

impl DefaultSilkscreenColor {
    pub const ALL: &[Self] = &[Self::Auto, Self::White, Self::Black, Self::Yellow];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::White => "White",
            Self::Black => "Black",
            Self::Yellow => "Yellow",
        }
    }

    #[inline]
    pub const fn to_silkscreen_color(self) -> SilkscreenColor {
        match self {
            Self::Auto => SilkscreenColor::Auto,
            Self::White => SilkscreenColor::White,
            Self::Black => SilkscreenColor::Black,
            Self::Yellow => SilkscreenColor::Yellow,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DefaultDiffPalette {
    #[default]
    ClassicRedGreen,
    ColorblindBlueOrange,
}

impl DefaultDiffPalette {
    pub const ALL: &[Self] = &[Self::ClassicRedGreen, Self::ColorblindBlueOrange];

    pub const fn label(self) -> &'static str {
        match self {
            Self::ClassicRedGreen => "Classic (Red / Green)",
            Self::ColorblindBlueOrange => "Colorblind (Blue / Orange)",
        }
    }

    #[inline]
    pub const fn to_diff_palette(self) -> DiffPalette {
        match self {
            Self::ClassicRedGreen => DiffPalette::ClassicRedGreen,
            Self::ColorblindBlueOrange => DiffPalette::ColorblindBlueOrange,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct KeybindingsConfig {
    pub fit_view: String,
    pub flip_view: String,
    pub toggle_grid: String,
    pub toggle_realistic: String,
    pub roam_hold: String,
    pub ruler_toggle: String,
    pub ruler_cycle_mode: String,
    pub cycle_overlap_next: String,
    pub cycle_overlap_prev: String,
    pub command_palette: String,
    pub search: String,
    pub cancel: String,
    pub save_session: String,
}

impl Default for KeybindingsConfig {
    fn default() -> Self {
        Self {
            fit_view: "F".into(),
            flip_view: "V".into(),
            toggle_grid: "G".into(),
            toggle_realistic: "R".into(),
            roam_hold: "Space".into(),
            ruler_toggle: "M".into(),
            ruler_cycle_mode: "Shift+M".into(),
            cycle_overlap_next: "Tab".into(),
            cycle_overlap_prev: "Shift+Tab".into(),
            command_palette: "Ctrl+K".into(),
            search: "Ctrl+F".into(),
            cancel: "Escape".into(),
            save_session: "Ctrl+S".into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UnitsConfig {
    pub primary: DisplayUnit,
    pub mm_decimals: u8,
    pub mil_decimals: u8,
    pub inch_decimals: u8,
}

impl Default for UnitsConfig {
    fn default() -> Self {
        Self {
            primary: DisplayUnit::Mm,
            mm_decimals: 3,
            mil_decimals: 2,
            inch_decimals: 4,
        }
    }
}

impl UnitsConfig {
    /// Short unit suffix (`"mm"`, `"mil"`, or `"in"`) for the active display unit.
    #[inline]
    pub const fn suffix(&self) -> &'static str {
        match self.primary {
            DisplayUnit::Mm => "mm",
            DisplayUnit::Mil => "mil",
            DisplayUnit::Inch => "in",
        }
    }

    /// Configured decimal places for the active display unit.
    #[inline]
    pub const fn decimals(&self) -> usize {
        match self.primary {
            DisplayUnit::Mm => self.mm_decimals as usize,
            DisplayUnit::Mil => self.mil_decimals as usize,
            DisplayUnit::Inch => self.inch_decimals as usize,
        }
    }

    /// Convert nanometers to the active display unit.
    #[inline]
    pub fn nm_to_display(&self, nm: i64) -> f64 {
        match self.primary {
            DisplayUnit::Mm => nm_to_mm(nm),
            DisplayUnit::Mil => nm_to_mil(nm),
            DisplayUnit::Inch => nm_to_inch(nm),
        }
    }

    /// Convert a value in the active display unit back to nanometers.
    #[inline]
    pub fn display_to_nm(&self, val: f64) -> i64 {
        match self.primary {
            DisplayUnit::Mm => (val * 1_000_000.0).round() as i64,
            DisplayUnit::Mil => (val * 25_400.0).round() as i64,
            DisplayUnit::Inch => (val * 25_400_000.0).round() as i64,
        }
    }

    /// Format a nanometer scalar in the active unit without the unit suffix.
    pub fn format_val(&self, nm: i64) -> String {
        let d = self.decimals();
        format!("{:.d$}", self.nm_to_display(nm))
    }

    /// Format a nanometer length in the active unit (e.g. `1.250 mm` or `49.21 mil`).
    pub fn format_len(&self, nm: i64) -> String {
        let d = self.decimals();
        format!("{:.d$} {}", self.nm_to_display(nm), self.suffix())
    }

    /// Format a 2D point in the active unit (e.g. `(12.500, 8.000) mm`).
    pub fn format_point(&self, pt: PointNm) -> String {
        let d = self.decimals();
        format!(
            "({:.d$}, {:.d$}) {}",
            self.nm_to_display(pt.x),
            self.nm_to_display(pt.y),
            self.suffix()
        )
    }

    /// Format a status-bar XY readout in the active unit (e.g. `X 12.500 mm  Y 8.000 mm`).
    pub fn format_xy(&self, pt: PointNm) -> String {
        let d = self.decimals();
        let u = self.suffix();
        format!(
            "X {:.d$} {u}  Y {:.d$} {u}",
            self.nm_to_display(pt.x),
            self.nm_to_display(pt.y)
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FitMode {
    #[default]
    VisibleLayers,
    AllLayers,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ViewportConfig {
    pub input_device: InputDeviceMode,
    pub right_drag_pan: bool,
    pub pan_mode: PanMode,
    #[serde(alias = "pan_sensitivity")]
    pub roam_sensitivity: f32,
    pub zoom_sensitivity: f32,
    pub invert_scroll_zoom: bool,
    pub show_grid: bool,
    pub fit_mode: FitMode,
    pub magnetic_snap: bool,
    pub snap_radius_px: f32,
    pub show_fps: bool,
    #[serde(default = "default_true")]
    pub show_refdes_labels: bool,
}

impl Default for ViewportConfig {
    fn default() -> Self {
        Self {
            input_device: InputDeviceMode::Mouse,
            right_drag_pan: true,
            pan_mode: PanMode::CameraRoam,
            roam_sensitivity: 4.0,
            zoom_sensitivity: 1.15,
            invert_scroll_zoom: false,
            show_grid: true,
            fit_mode: FitMode::VisibleLayers,
            magnetic_snap: true,
            snap_radius_px: 12.0,
            show_fps: false,
            show_refdes_labels: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CanvasBgPreset {
    /// Automatically match the active UI theme (navy gradient in Dark, crisp drafting gradient in Light).
    #[default]
    AutoTheme,
    /// Use custom solid or gradient colors configured below.
    Custom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CanvasBackgroundMode {
    Solid,
    #[default]
    VerticalGradient,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LoadLayerPreset {
    /// Show Top Copper, Top Mask, Top Silkscreen, Outline/Cutout, and Drills on import.
    #[default]
    TopSide,
    /// Show all imported layers immediately.
    AllLayers,
}

impl LoadLayerPreset {
    pub const ALL: &[Self] = &[Self::TopSide, Self::AllLayers];

    pub const fn label(self) -> &'static str {
        match self {
            Self::TopSide => "Top Side + Drills (Recommended)",
            Self::AllLayers => "All Layers",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppearanceConfig {
    pub theme: ThemeMode,
    pub default_render_mode: DefaultRenderMode,
    pub default_layer_opacity: f32,
    pub default_load_preset: LoadLayerPreset,
    pub dim_unselected_masks: bool,
    pub canvas_bg_preset: CanvasBgPreset,
    pub canvas_bg_mode: CanvasBackgroundMode,
    pub canvas_bg_solid: [u8; 3],
    pub canvas_bg_top: [u8; 3],
    pub canvas_bg_bottom: [u8; 3],
    pub realistic_mask: DefaultMaskColor,
    pub realistic_finish: DefaultSurfaceFinish,
    pub realistic_silkscreen: DefaultSilkscreenColor,
    pub diff_palette: DefaultDiffPalette,
    pub diff_unchanged_opacity: f32,
}

impl Default for AppearanceConfig {
    fn default() -> Self {
        Self {
            theme: ThemeMode::Dark,
            default_render_mode: DefaultRenderMode::CamXRay,
            default_layer_opacity: 0.60,
            default_load_preset: LoadLayerPreset::TopSide,
            dim_unselected_masks: true,
            canvas_bg_preset: CanvasBgPreset::AutoTheme,
            canvas_bg_mode: CanvasBackgroundMode::VerticalGradient,
            canvas_bg_solid: [14, 17, 22],
            canvas_bg_top: [8, 10, 14],
            canvas_bg_bottom: [16, 28, 48],
            realistic_mask: DefaultMaskColor::Auto,
            realistic_finish: DefaultSurfaceFinish::Auto,
            realistic_silkscreen: DefaultSilkscreenColor::Auto,
            diff_palette: DefaultDiffPalette::ClassicRedGreen,
            diff_unchanged_opacity: 0.25,
        }
    }
}

impl AppearanceConfig {
    /// Build a [`RealisticStyle`] initialized from the configured default PCB materials.
    pub fn to_realistic_style(&self) -> RealisticStyle {
        RealisticStyle {
            mask_color: self.realistic_mask.to_mask_color(),
            surface_finish: self.realistic_finish.to_surface_finish(),
            silkscreen_color: self.realistic_silkscreen.to_silkscreen_color(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LayerColorsConfig {
    pub copper_top: [u8; 3],
    pub copper_bottom: [u8; 3],
    pub copper_inner: [[u8; 3]; 6],
    pub solder_mask_top: [u8; 3],
    pub solder_mask_bottom: [u8; 3],
    pub silkscreen_top: [u8; 3],
    pub silkscreen_bottom: [u8; 3],
    pub paste_top: [u8; 3],
    pub paste_bottom: [u8; 3],
    pub outline: [u8; 3],
    pub cutout: [u8; 3],
    pub keep_out: [u8; 3],
    pub drill_plated: [u8; 3],
    pub drill_non_plated: [u8; 3],
    pub component: [u8; 3],
    pub v_score: [u8; 3],
    pub drawing: [u8; 3],
    pub unknown: [u8; 3],
}

impl Default for LayerColorsConfig {
    fn default() -> Self {
        Self {
            copper_top: [224, 82, 72],
            copper_bottom: [72, 138, 224],
            copper_inner: [
                [214, 162, 54],  // Gold
                [92, 184, 132],  // Emerald
                [178, 108, 214], // Violet
                [214, 122, 64],  // Amber
                [76, 184, 196],  // Cyan
                [196, 108, 148], // Rose
            ],
            solder_mask_top: [140, 88, 188],
            solder_mask_bottom: [88, 168, 138],
            silkscreen_top: [238, 232, 178],
            silkscreen_bottom: [180, 214, 232],
            paste_top: [196, 196, 204],
            paste_bottom: [152, 162, 176],
            outline: [242, 212, 68],
            cutout: [230, 150, 60],
            keep_out: [200, 95, 160],
            drill_plated: [240, 240, 244],
            drill_non_plated: [240, 160, 68],
            component: [116, 206, 228],
            v_score: [242, 132, 196],
            drawing: [142, 152, 166],
            unknown: [170, 170, 170],
        }
    }
}

impl LayerColorsConfig {
    /// Resolve the configured default RGB color for a given [`LayerRole`].
    pub fn color_for_role(&self, role: LayerRole) -> [u8; 3] {
        match role {
            LayerRole::Copper {
                side: CopperSide::Top,
                ..
            } => self.copper_top,
            LayerRole::Copper {
                side: CopperSide::Bottom,
                ..
            } => self.copper_bottom,
            LayerRole::Copper {
                side: CopperSide::Inner,
                index,
                ..
            } => self.copper_inner[(index as usize) % self.copper_inner.len()],
            LayerRole::SolderMask {
                side: Side::Top, ..
            } => self.solder_mask_top,
            LayerRole::SolderMask {
                side: Side::Bottom, ..
            } => self.solder_mask_bottom,
            LayerRole::Silkscreen {
                side: Side::Top, ..
            } => self.silkscreen_top,
            LayerRole::Silkscreen {
                side: Side::Bottom, ..
            } => self.silkscreen_bottom,
            LayerRole::Paste { side: Side::Top } => self.paste_top,
            LayerRole::Paste { side: Side::Bottom } => self.paste_bottom,
            LayerRole::Outline { .. } => self.outline,
            LayerRole::Cutout => self.cutout,
            LayerRole::KeepOut => self.keep_out,
            LayerRole::Drill { plated: true, .. } => self.drill_plated,
            LayerRole::Drill { plated: false, .. } => self.drill_non_plated,
            LayerRole::Component { .. } => self.component,
            LayerRole::VScore { .. } => self.v_score,
            LayerRole::Drawing(_) => self.drawing,
            LayerRole::Unknown => self.unknown,
        }
    }
}

/// Which logical netlist(s) to verify against when a board carries more than one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MultiNetlistPolicy {
    #[default]
    Ask,
    Ipc356,
    GerberX2,
    All,
}

impl MultiNetlistPolicy {
    pub const ALL: [Self; 4] = [Self::Ask, Self::Ipc356, Self::GerberX2, Self::All];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Ask => "Ask every time",
            Self::Ipc356 => "IPC-D-356 only",
            Self::GerberX2 => "Gerber X2 only",
            Self::All => "Verify all",
        }
    }
}

/// `[netlist]` — physical net extraction & verification preferences.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NetlistConfig {
    pub auto_extract_on_load: bool,
    pub touch_tolerance_um: f64,
    pub multi_netlist_policy: MultiNetlistPolicy,
}

impl Default for NetlistConfig {
    fn default() -> Self {
        Self {
            auto_extract_on_load: true,
            touch_tolerance_um: 1.0,
            multi_netlist_policy: MultiNetlistPolicy::Ask,
        }
    }
}

impl NetlistConfig {
    /// Touching tolerance in nanometers (clamped to `0..=50 µm`).
    pub fn touch_tolerance_nm(&self) -> i64 {
        (self.touch_tolerance_um.clamp(0.0, 50.0) * 1_000.0).round() as i64
    }
}

/// `[sessions]` — automatic board session persistence preferences.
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

/// `[drc]` — Design Rule Check preset preferences.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DrcConfig {
    #[serde(default = "default_drc_preset_id")]
    pub default_preset_id: String,
}

fn default_drc_preset_id() -> String {
    "default".to_string()
}

impl Default for DrcConfig {
    fn default() -> Self {
        Self {
            default_preset_id: default_drc_preset_id(),
        }
    }
}

/// Entry in the session-based `Open Recent` list (user `.gkproj` or auto-save session).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecentSession {
    pub label: String,
    pub session_path: PathBuf,
    #[serde(default)]
    pub is_autosave: bool,
    #[serde(default)]
    pub last_opened_unix: u64,
}

pub const MAX_RECENT_SESSIONS: usize = 20;

fn default_true() -> bool {
    true
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn normalize_path_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push(comp.as_os_str());
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Compare two paths for equality (canonicalizing when both exist on disk; case-insensitive on Windows).
pub(crate) fn paths_match(a: &Path, b: &Path) -> bool {
    if let (Ok(ca), Ok(cb)) = (fs::canonicalize(a), fs::canonicalize(b)) {
        return ca == cb;
    }
    let na = normalize_path_lexical(a);
    let nb = normalize_path_lexical(b);
    #[cfg(windows)]
    {
        na.to_string_lossy()
            .eq_ignore_ascii_case(&nb.to_string_lossy())
    }
    #[cfg(not(windows))]
    {
        na == nb
    }
}

/// Return `true` if `path` resides inside `dir` (canonicalizing when available; case-insensitive on Windows).
pub(crate) fn is_path_inside_dir(path: &Path, dir: &Path) -> bool {
    if let (Ok(cp), Ok(cd)) = (fs::canonicalize(path), fs::canonicalize(dir)) {
        return cp.starts_with(&cd);
    }
    let np = normalize_path_lexical(path);
    let nd = normalize_path_lexical(dir);
    #[cfg(windows)]
    {
        let mut p_comps = np.components();
        nd.components().all(|dc| {
            p_comps.next().is_some_and(|pc| {
                pc.as_os_str()
                    .to_string_lossy()
                    .eq_ignore_ascii_case(&dc.as_os_str().to_string_lossy())
            })
        })
    }
    #[cfg(not(windows))]
    {
        np.starts_with(nd)
    }
}

#[derive(Deserialize)]
struct SessionSourceRootRef {
    path: String,
}

#[derive(Deserialize)]
struct SessionHeader {
    #[serde(default)]
    source_roots: Vec<SessionSourceRootRef>,
}

/// Check whether a `.gkproj` session file parses cleanly and still has at least one existing
/// source root (returns `true` if `source_roots` is empty for legacy user `.gkproj` files,
/// and `false` if the file is unreadable or contains invalid TOML).
fn session_has_existing_source(session_path: &Path) -> bool {
    let Ok(text) = fs::read_to_string(session_path) else {
        return false;
    };
    let Ok(header) = toml::from_str::<SessionHeader>(&text) else {
        return false;
    };
    if header.source_roots.is_empty() {
        return true;
    }
    let base_dir = session_path.parent().unwrap_or_else(|| Path::new("."));
    header.source_roots.iter().any(|sr| {
        let rel = base_dir.join(&sr.path);
        rel.exists() || Path::new(&sr.path).exists()
    })
}

fn is_gkproj_file(path: &Path) -> bool {
    path.is_file()
        && path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("gkproj"))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct UserConfig {
    #[serde(default = "default_true")]
    pub show_welcome_on_startup: bool,
    #[serde(default = "default_true")]
    pub show_board_profile: bool,
    pub seen_diff_coach_mark: bool,
    #[serde(default = "default_true")]
    pub theme_prompt_completed: bool,
    pub keybindings: KeybindingsConfig,
    pub units: UnitsConfig,
    pub viewport: ViewportConfig,
    pub appearance: AppearanceConfig,
    pub layer_colors: LayerColorsConfig,
    pub netlist: NetlistConfig,
    pub sessions: SessionsConfig,
    #[serde(default)]
    pub drc: DrcConfig,
    #[serde(default)]
    pub updates: pcb_update::UpdatesConfig,
    pub recent_sessions: Vec<RecentSession>,
}

impl Default for UserConfig {
    fn default() -> Self {
        Self {
            show_welcome_on_startup: true,
            show_board_profile: true,
            seen_diff_coach_mark: false,
            theme_prompt_completed: false,
            keybindings: KeybindingsConfig::default(),
            units: UnitsConfig::default(),
            viewport: ViewportConfig::default(),
            appearance: AppearanceConfig::default(),
            layer_colors: LayerColorsConfig::default(),
            netlist: NetlistConfig::default(),
            sessions: SessionsConfig::default(),
            drc: DrcConfig::default(),
            updates: pcb_update::UpdatesConfig::default(),
            recent_sessions: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedDataDirs {
    pub config_dir: PathBuf,
    pub sessions_dir: PathBuf,
    pub is_portable: bool,
}

fn has_portable_marker(dir: &Path) -> bool {
    dir.join("portable").is_file() || dir.join("portable.txt").is_file()
}

/// Determine the portable marker lookup directory for an executable path.
/// For a macOS `.app` bundle (`<parent>/<App>.app/Contents/MacOS/<bin>`), returns `<parent>`.
/// For standard executables, returns the executable's parent directory.
fn portable_marker_dir_for_exe(exe_path: &Path) -> Option<&Path> {
    let parent = exe_path.parent()?;
    if parent.file_name().and_then(|n| n.to_str()) == Some("MacOS")
        && let Some(contents) = parent.parent()
        && contents.file_name().and_then(|n| n.to_str()) == Some("Contents")
        && let Some(app_bundle) = contents.parent()
        && app_bundle
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("app"))
        && let Some(bundle_parent) = app_bundle.parent()
    {
        return Some(bundle_parent);
    }
    Some(parent)
}

/// Resolve active config and sessions directories with portable-mode precedence:
/// 1. `GERBERKIT_DATA_DIR` environment variable (non-empty) → `<dir>` & `<dir>/sessions`
/// 2. Linux AppImage (`APPIMAGE` env var):
///    - `<APPIMAGE>.config` directory if it exists
///    - `portable` / `portable.txt` marker next to `$APPIMAGE` → `<parent>/data`
/// 3. `portable` / `portable.txt` marker next to the executable (or next to `.app` on macOS) → `<dir>/data`
/// 4. Installed fallback: `directories::ProjectDirs::from("", "", "gerberkit")` (unchanged).
pub fn resolve_data_dirs(
    exe_path: Option<&Path>,
    appimage_env: Option<&str>,
    data_dir_env: Option<&str>,
) -> Option<ResolvedDataDirs> {
    if let Some(dir) = data_dir_env.map(str::trim).filter(|s| !s.is_empty()) {
        let root = PathBuf::from(dir);
        return Some(ResolvedDataDirs {
            sessions_dir: root.join("sessions"),
            config_dir: root,
            is_portable: true,
        });
    }

    if let Some(appimage) = appimage_env.map(str::trim).filter(|s| !s.is_empty()) {
        let mut config_os = std::ffi::OsString::from(appimage);
        config_os.push(".config");
        let appimage_config = PathBuf::from(config_os);
        if appimage_config.is_dir() {
            return Some(ResolvedDataDirs {
                sessions_dir: appimage_config.join("sessions"),
                config_dir: appimage_config,
                is_portable: true,
            });
        }
        if let Some(parent) = Path::new(appimage).parent()
            && has_portable_marker(parent)
        {
            let root = parent.join("data");
            return Some(ResolvedDataDirs {
                sessions_dir: root.join("sessions"),
                config_dir: root,
                is_portable: true,
            });
        }
    } else if let Some(exe) = exe_path
        && let Some(marker_dir) = portable_marker_dir_for_exe(exe)
        && has_portable_marker(marker_dir)
    {
        let root = marker_dir.join("data");
        return Some(ResolvedDataDirs {
            sessions_dir: root.join("sessions"),
            config_dir: root,
            is_portable: true,
        });
    }

    ProjectDirs::from("", "", "gerberkit").map(|dirs| ResolvedDataDirs {
        config_dir: dirs.config_dir().to_path_buf(),
        sessions_dir: dirs.data_dir().join("sessions"),
        is_portable: false,
    })
}

impl UserConfig {
    fn resolved_data_dirs() -> Option<ResolvedDataDirs> {
        let exe = std::env::current_exe().ok();
        let appimage = std::env::var("APPIMAGE").ok();
        let data_dir = std::env::var("GERBERKIT_DATA_DIR").ok();
        resolve_data_dirs(exe.as_deref(), appimage.as_deref(), data_dir.as_deref())
    }

    /// Returns `true` when GerberKit is running in portable mode (via `GERBERKIT_DATA_DIR`,
    /// a `portable` / `portable.txt` marker file, or an AppImage `.config` directory).
    pub fn is_portable_mode() -> bool {
        Self::resolved_data_dirs().is_some_and(|d| d.is_portable)
    }

    /// Active config directory (`%APPDATA%\gerberkit\`, or portable data root).
    pub fn config_dir() -> Option<PathBuf> {
        Self::resolved_data_dirs().map(|d| d.config_dir)
    }

    /// Active config file path (`config.toml` inside [`Self::config_dir`]).
    pub fn config_path() -> Option<PathBuf> {
        Self::config_dir().map(|dir| dir.join("config.toml"))
    }

    /// Active custom DRC presets directory (`drc_presets/` inside [`Self::config_dir`]).
    pub fn drc_presets_dir() -> Option<PathBuf> {
        Self::config_dir().map(|dir| dir.join("drc_presets"))
    }

    /// Active auto-save sessions directory (`sessions/` inside data dir or portable root).
    pub fn sessions_dir() -> Option<PathBuf> {
        Self::resolved_data_dirs().map(|d| d.sessions_dir)
    }

    /// Persist `UserConfig` to `config.toml`, creating parent directories as needed.
    pub fn save(&self) -> std::io::Result<PathBuf> {
        let path = Self::config_path().ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "Could not determine OS config directory",
            )
        })?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let encoded = toml::to_string_pretty(self).map_err(std::io::Error::other)?;
        fs::write(&path, encoded)?;
        Ok(path)
    }

    /// Ensure `config.toml` exists on disk (writing current settings if absent) and return its path.
    pub fn ensure_config_file(&self) -> std::io::Result<PathBuf> {
        let path = Self::config_path().ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "Could not determine OS config directory",
            )
        })?;
        if !path.exists() {
            return self.save();
        }
        Ok(path)
    }

    /// Record a recently opened or auto-saved session, deduplicating by `session_path`,
    /// capping at [`MAX_RECENT_SESSIONS`], and deleting evicted auto-save files inside `sessions_dir`.
    pub fn record_recent_session_in(
        &mut self,
        label: String,
        session_path: PathBuf,
        is_autosave: bool,
        sessions_dir: Option<&Path>,
    ) {
        self.recent_sessions
            .retain(|r| !paths_match(&r.session_path, &session_path));
        self.recent_sessions.insert(
            0,
            RecentSession {
                label,
                session_path,
                is_autosave,
                last_opened_unix: now_unix_secs(),
            },
        );
        if self.recent_sessions.len() > MAX_RECENT_SESSIONS {
            let evicted: Vec<RecentSession> =
                self.recent_sessions.drain(MAX_RECENT_SESSIONS..).collect();
            if let Some(dir) = sessions_dir {
                for entry in evicted {
                    if entry.is_autosave && is_path_inside_dir(&entry.session_path, dir) {
                        let _ = fs::remove_file(&entry.session_path);
                    }
                }
            }
        }
    }

    /// Record a recently opened or auto-saved session and persist `config.toml`.
    pub fn record_recent_session(
        &mut self,
        label: String,
        session_path: PathBuf,
        is_autosave: bool,
    ) {
        self.record_recent_session_in(
            label,
            session_path,
            is_autosave,
            Self::sessions_dir().as_deref(),
        );
        let _ = self.save();
    }

    /// Replace an auto-save entry (if any) with a user `.gkproj` entry in `recent_sessions`.
    pub fn replace_recent_session_in(
        &mut self,
        old_autosave: Option<&Path>,
        label: String,
        session_path: PathBuf,
        is_autosave: bool,
        sessions_dir: Option<&Path>,
    ) {
        if let Some(old_path) = old_autosave {
            self.recent_sessions
                .retain(|r| !paths_match(&r.session_path, old_path));
        }
        self.record_recent_session_in(label, session_path, is_autosave, sessions_dir);
    }

    /// Replace an auto-save entry (if any) with a user `.gkproj` entry and persist `config.toml`.
    pub fn replace_recent_session(
        &mut self,
        old_autosave: Option<&Path>,
        label: String,
        session_path: PathBuf,
        is_autosave: bool,
    ) {
        self.replace_recent_session_in(
            old_autosave,
            label,
            session_path,
            is_autosave,
            Self::sessions_dir().as_deref(),
        );
        let _ = self.save();
    }

    /// Remove stale `recent_sessions` entries (missing `.gkproj` or all-missing `source_roots`)
    /// and delete orphaned `.gkproj` files in `sessions_dir`. Returns `true` if `recent_sessions` changed.
    pub fn prune_recent_sessions_in(&mut self, sessions_dir: Option<&Path>) -> bool {
        let before = self.recent_sessions.len();
        self.recent_sessions.retain(|entry| {
            entry.session_path.is_file() && session_has_existing_source(&entry.session_path)
        });
        let changed = self.recent_sessions.len() != before;

        if let Some(dir) = sessions_dir
            && let Ok(entries) = fs::read_dir(dir)
        {
            for entry in entries.flatten() {
                let path = entry.path();
                if is_gkproj_file(&path)
                    && !self
                        .recent_sessions
                        .iter()
                        .any(|r| paths_match(&r.session_path, &path))
                {
                    let _ = fs::remove_file(&path);
                }
            }
        }
        changed
    }

    /// Run startup pruning against `Self::sessions_dir()`, persisting `config.toml` if entries changed.
    pub fn prune_recent_sessions_on_startup(&mut self) {
        if self.prune_recent_sessions_in(Self::sessions_dir().as_deref()) {
            let _ = self.save();
        }
    }

    /// Count stored auto-save `.gkproj` files in `sessions_dir`.
    pub fn count_autosave_sessions_in(sessions_dir: Option<&Path>) -> usize {
        let Some(dir) = sessions_dir else {
            return 0;
        };
        let Ok(entries) = fs::read_dir(dir) else {
            return 0;
        };
        entries
            .flatten()
            .filter(|e| is_gkproj_file(&e.path()))
            .count()
    }

    /// Count stored auto-save `.gkproj` files in `Self::sessions_dir()`.
    pub fn count_autosave_sessions() -> usize {
        Self::count_autosave_sessions_in(Self::sessions_dir().as_deref())
    }

    /// Delete all auto-save `.gkproj` files in `sessions_dir` and drop auto-save entries from `recent_sessions`.
    pub fn clear_autosave_sessions_in(&mut self, sessions_dir: Option<&Path>) {
        self.recent_sessions.retain(|entry| !entry.is_autosave);
        if let Some(dir) = sessions_dir
            && let Ok(entries) = fs::read_dir(dir)
        {
            for entry in entries.flatten() {
                let path = entry.path();
                if is_gkproj_file(&path) {
                    let _ = fs::remove_file(&path);
                }
            }
        }
    }

    /// Delete all auto-save `.gkproj` files and persist `config.toml`.
    pub fn clear_autosave_sessions(&mut self) {
        self.clear_autosave_sessions_in(Self::sessions_dir().as_deref());
        let _ = self.save();
    }

    /// Clear `recent_sessions` and delete all auto-save `.gkproj` files in `sessions_dir`
    /// (never touching user `.gkproj` files).
    pub fn clear_recent_sessions_in(&mut self, sessions_dir: Option<&Path>) {
        self.recent_sessions.clear();
        if let Some(dir) = sessions_dir
            && let Ok(entries) = fs::read_dir(dir)
        {
            for entry in entries.flatten() {
                let path = entry.path();
                if is_gkproj_file(&path) {
                    let _ = fs::remove_file(&path);
                }
            }
        }
    }

    /// Clear `recent_sessions`, delete all auto-save files, and persist `config.toml`.
    pub fn clear_recent_sessions(&mut self) {
        self.clear_recent_sessions_in(Self::sessions_dir().as_deref());
        let _ = self.save();
    }

    /// Load `config.toml`, falling back cleanly to defaults and returning a non-fatal warning on syntax errors.
    pub fn load() -> (Self, Option<ParseWarning>) {
        let Some(path) = Self::config_path() else {
            return (Self::default(), None);
        };
        if !path.exists() {
            return (Self::default(), None);
        }
        match fs::read_to_string(&path) {
            Ok(text) => match toml::from_str::<Self>(&text) {
                Ok(cfg) => (cfg, None),
                Err(err) => (
                    Self::default(),
                    Some(ParseWarning {
                        file: path.display().to_string(),
                        line: None,
                        severity: WarningSeverity::Warning,
                        category: WarningCategory::Config,
                        message: format!("Failed to parse config.toml (using defaults): {err}"),
                        location_nm: None,
                    }),
                ),
            },
            Err(err) => (
                Self::default(),
                Some(ParseWarning {
                    file: path.display().to_string(),
                    line: None,
                    severity: WarningSeverity::Warning,
                    category: WarningCategory::Config,
                    message: format!("Could not read config.toml (using defaults): {err}"),
                    location_nm: None,
                }),
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_roundtrips_toml() {
        let cfg = UserConfig::default();
        let encoded = toml::to_string_pretty(&cfg).expect("serialize config");
        let decoded: UserConfig = toml::from_str(&encoded).expect("deserialize config");
        assert!(decoded.show_welcome_on_startup);
        assert_eq!(decoded.keybindings.fit_view, "F");
        assert_eq!(decoded.keybindings.roam_hold, "Space");
        assert_eq!(decoded.units.primary, DisplayUnit::Mm);
        assert_eq!(decoded.viewport.input_device, InputDeviceMode::Mouse);
        assert!(decoded.viewport.right_drag_pan);
        assert_eq!(decoded.viewport.pan_mode, PanMode::CameraRoam);
        assert_eq!(decoded.viewport.fit_mode, FitMode::VisibleLayers);
        assert!((decoded.viewport.roam_sensitivity - 4.0).abs() < 1e-6);
        assert_eq!(
            decoded.appearance.default_render_mode,
            DefaultRenderMode::CamXRay
        );
        assert_eq!(
            decoded.appearance.canvas_bg_mode,
            CanvasBackgroundMode::VerticalGradient
        );
        assert_eq!(decoded.appearance.canvas_bg_top, [8, 10, 14]);
        assert_eq!(decoded.appearance.canvas_bg_bottom, [16, 28, 48]);
        assert_eq!(decoded.appearance.canvas_bg_solid, [14, 17, 22]);
        assert!((decoded.appearance.default_layer_opacity - 0.60).abs() < 1e-6);
        assert_eq!(
            decoded.appearance.default_load_preset,
            LoadLayerPreset::TopSide
        );
        assert!(decoded.appearance.dim_unselected_masks);
        assert!(!decoded.viewport.show_fps);
        assert!(!decoded.seen_diff_coach_mark);
        assert!(!decoded.theme_prompt_completed);
        assert_eq!(decoded.layer_colors, LayerColorsConfig::default());
    }

    #[test]
    fn theme_prompt_completed_legacy_upgrade_and_explicit_values() {
        let default_cfg = UserConfig::default();
        assert!(!default_cfg.theme_prompt_completed);
        let encoded = toml::to_string_pretty(&default_cfg).expect("serialize default config");
        let roundtripped: UserConfig =
            toml::from_str(&encoded).expect("parse serialized default config");
        assert!(!roundtripped.theme_prompt_completed);

        let legacy = r#"
show_welcome_on_startup = false
[appearance]
theme = "light"
"#;
        let upgraded: UserConfig = toml::from_str(legacy).expect("parse legacy config");
        assert!(upgraded.theme_prompt_completed);
        assert_eq!(upgraded.appearance.theme, ThemeMode::Light);

        let explicit_false = r#"
theme_prompt_completed = false
[appearance]
theme = "dark"
"#;
        let parsed_false: UserConfig =
            toml::from_str(explicit_false).expect("parse explicit false");
        assert!(!parsed_false.theme_prompt_completed);

        let explicit_true = r#"
theme_prompt_completed = true
"#;
        let parsed_true: UserConfig = toml::from_str(explicit_true).expect("parse explicit true");
        assert!(parsed_true.theme_prompt_completed);
    }

    #[test]
    fn legacy_config_toml_loads_with_new_defaults() {
        let legacy = r#"
[units]
primary = "mil"
mm_decimals = 4

[viewport]
zoom_sensitivity = 1.25
invert_scroll_zoom = true
show_grid = false

[appearance]
theme = "light"
default_layer_opacity = 0.75
"#;
        let decoded: UserConfig = toml::from_str(legacy).expect("deserialize legacy config");
        assert!(decoded.show_welcome_on_startup);
        assert_eq!(decoded.units.primary, DisplayUnit::Mil);
        assert_eq!(decoded.units.mm_decimals, 4);
        assert_eq!(decoded.keybindings.roam_hold, "Space");
        assert_eq!(decoded.viewport.input_device, InputDeviceMode::Mouse);
        assert!(decoded.viewport.right_drag_pan);
        assert_eq!(decoded.viewport.pan_mode, PanMode::CameraRoam);
        assert_eq!(decoded.viewport.fit_mode, FitMode::VisibleLayers);
        assert!((decoded.viewport.roam_sensitivity - 4.0).abs() < 1e-6);
        assert_eq!(decoded.viewport.zoom_sensitivity, 1.25);
        assert!(decoded.viewport.invert_scroll_zoom);
        assert!(!decoded.viewport.show_grid);
        assert_eq!(decoded.appearance.theme, ThemeMode::Light);
        assert_eq!(
            decoded.appearance.default_render_mode,
            DefaultRenderMode::CamXRay
        );
        assert_eq!(
            decoded.appearance.canvas_bg_mode,
            CanvasBackgroundMode::VerticalGradient
        );
        assert_eq!(decoded.appearance.canvas_bg_top, [8, 10, 14]);
        assert_eq!(decoded.appearance.canvas_bg_bottom, [16, 28, 48]);
        assert_eq!(decoded.appearance.canvas_bg_solid, [14, 17, 22]);
        assert!((decoded.appearance.default_layer_opacity - 0.75).abs() < 1e-6);
        assert_eq!(
            decoded.appearance.default_load_preset,
            LoadLayerPreset::TopSide
        );
        assert!(decoded.appearance.dim_unselected_masks);
        assert!(!decoded.viewport.show_fps);
        assert!(!decoded.seen_diff_coach_mark);
        assert_eq!(decoded.layer_colors, LayerColorsConfig::default());
        assert!(decoded.sessions.autosave);
        assert_eq!(decoded.keybindings.save_session, "Ctrl+S");
        assert!(decoded.recent_sessions.is_empty());
    }

    fn make_temp_dir(label: &str) -> PathBuf {
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "gerberkit_cfg_test_{label}_{}_{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn legacy_recent_imports_ignored_and_sessions_defaults() {
        let legacy = r#"
[[recent_imports]]
label = "old-board"
paths = ["C:/old/board.zip"]
"#;
        let decoded: UserConfig = toml::from_str(legacy).expect("ignore legacy recent_imports");
        assert!(decoded.sessions.autosave);
        assert_eq!(decoded.keybindings.save_session, "Ctrl+S");
        assert!(decoded.recent_sessions.is_empty());
    }

    #[test]
    fn recent_cap_eviction_deletes_only_autosave_files() {
        let root = make_temp_dir("evict");
        let sessions = root.join("sessions");
        let user_dir = root.join("user");
        fs::create_dir_all(&sessions).unwrap();
        fs::create_dir_all(&user_dir).unwrap();

        let mut cfg = UserConfig::default();

        // First entry: auto-save (will be evicted at #21)
        let first_auto = sessions.join("auto_00.gkproj");
        fs::write(&first_auto, b"board_name = \"a0\"\n").unwrap();
        cfg.record_recent_session_in("a0".into(), first_auto.clone(), true, Some(&sessions));

        // Second entry: user .gkproj (will be evicted next, must NOT be deleted!)
        let first_user = user_dir.join("user_00.gkproj");
        fs::write(&first_user, b"board_name = \"u0\"\n").unwrap();
        cfg.record_recent_session_in("u0".into(), first_user.clone(), false, Some(&sessions));

        // Fill remaining 18 slots + 2 more to evict both first_auto and first_user
        for i in 0..20 {
            let p = sessions.join(format!("fill_{i:02}.gkproj"));
            fs::write(&p, b"board_name = \"fill\"\n").unwrap();
            cfg.record_recent_session_in(format!("f{i}"), p, true, Some(&sessions));
        }

        assert_eq!(cfg.recent_sessions.len(), MAX_RECENT_SESSIONS);
        assert!(!first_auto.exists(), "evicted auto-save must be deleted");
        assert!(
            first_user.exists(),
            "evicted user .gkproj must NEVER be deleted"
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn startup_prune_removes_stale_entries_and_orphans() {
        let root = make_temp_dir("prune");
        let sessions = root.join("sessions");
        let sources = root.join("sources");
        fs::create_dir_all(&sessions).unwrap();
        fs::create_dir_all(&sources).unwrap();

        let existing_src = sources.join("rev_a.zip");
        fs::write(&existing_src, b"zipdata").unwrap();
        let missing_src = sources.join("deleted.zip");

        let valid_session = sessions.join("valid.gkproj");
        fs::write(
            &valid_session,
            format!(
                "board_name = \"valid\"\n[[source_roots]]\npath = \"{}\"\n",
                existing_src.to_string_lossy().replace('\\', "/")
            ),
        )
        .unwrap();

        let stale_src_session = sessions.join("stale_src.gkproj");
        fs::write(
            &stale_src_session,
            format!(
                "board_name = \"stale\"\n[[source_roots]]\npath = \"{}\"\n",
                missing_src.to_string_lossy().replace('\\', "/")
            ),
        )
        .unwrap();

        let orphan_auto = sessions.join("orphan.gkproj");
        fs::write(&orphan_auto, b"board_name = \"orphan\"\n").unwrap();

        let corrupt_auto = sessions.join("corrupt.gkproj");
        fs::write(&corrupt_auto, b"[[[not valid toml = = =").unwrap();

        let missing_session = sessions.join("does_not_exist.gkproj");

        let mut cfg = UserConfig::default();
        cfg.record_recent_session_in("valid".into(), valid_session.clone(), true, Some(&sessions));
        cfg.record_recent_session_in(
            "stale_src".into(),
            stale_src_session.clone(),
            true,
            Some(&sessions),
        );
        cfg.record_recent_session_in(
            "corrupt".into(),
            corrupt_auto.clone(),
            true,
            Some(&sessions),
        );
        cfg.record_recent_session_in("missing".into(), missing_session, false, Some(&sessions));

        assert!(cfg.prune_recent_sessions_in(Some(&sessions)));
        assert_eq!(cfg.recent_sessions.len(), 1);
        assert_eq!(cfg.recent_sessions[0].session_path, valid_session);
        assert!(valid_session.exists());
        assert!(
            !stale_src_session.exists(),
            "pruned auto-save becomes orphan and is deleted"
        );
        assert!(
            !corrupt_auto.exists(),
            "corrupt auto-save must be pruned and deleted"
        );
        assert!(
            !orphan_auto.exists(),
            "unreferenced auto-save must be deleted"
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn clear_recent_deletes_autosaves_and_keeps_user_projects() {
        let root = make_temp_dir("clear");
        let sessions = root.join("sessions");
        let user_dir = root.join("user");
        fs::create_dir_all(&sessions).unwrap();
        fs::create_dir_all(&user_dir).unwrap();

        let auto_file = sessions.join("a1.gkproj");
        let user_file = user_dir.join("u1.gkproj");
        fs::write(&auto_file, b"board_name = \"a\"\n").unwrap();
        fs::write(&user_file, b"board_name = \"u\"\n").unwrap();

        let mut cfg = UserConfig::default();
        cfg.record_recent_session_in("a1".into(), auto_file.clone(), true, Some(&sessions));
        cfg.record_recent_session_in("u1".into(), user_file.clone(), false, Some(&sessions));
        assert_eq!(UserConfig::count_autosave_sessions_in(Some(&sessions)), 1);

        cfg.clear_recent_sessions_in(Some(&sessions));
        assert!(cfg.recent_sessions.is_empty());
        assert!(!auto_file.exists());
        assert!(user_file.exists(), "user .gkproj must remain untouched");
        assert_eq!(UserConfig::count_autosave_sessions_in(Some(&sessions)), 0);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn drc_config_toml_roundtrip() {
        let mut cfg = UserConfig::default();
        cfg.drc.default_preset_id = "my_4layer_fab".to_string();

        let encoded = toml::to_string_pretty(&cfg).unwrap();
        let decoded: UserConfig = toml::from_str(&encoded).unwrap();
        assert_eq!(decoded.drc, cfg.drc);
        assert_eq!(decoded.drc.default_preset_id, "my_4layer_fab");
    }

    #[test]
    fn missing_drc_section_defaults_to_default_preset_id() {
        let legacy_toml = r#"
show_welcome_on_startup = false
"#;
        let decoded: UserConfig = toml::from_str(legacy_toml).unwrap();
        assert!(!decoded.show_welcome_on_startup);
        assert_eq!(decoded.drc.default_preset_id, "default");
    }

    #[test]
    fn empty_drc_table_defaults_to_default_preset_id() {
        let empty_drc_toml = r#"
[drc]
"#;
        let decoded: UserConfig = toml::from_str(empty_drc_toml).unwrap();
        assert_eq!(decoded.drc.default_preset_id, "default");
    }

    #[test]
    fn resolve_data_dirs_installed_mode_uses_project_dirs() {
        let root = make_temp_dir("installed_mode");
        let exe = root.join("gerberkit.exe");
        fs::write(&exe, b"").unwrap();

        let resolved = resolve_data_dirs(Some(&exe), None, None).expect("project dirs");
        let expected = ProjectDirs::from("", "", "gerberkit").expect("project dirs");
        assert!(!resolved.is_portable);
        assert_eq!(resolved.config_dir, expected.config_dir());
        assert_eq!(resolved.sessions_dir, expected.data_dir().join("sessions"));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn resolve_data_dirs_env_override_takes_precedence() {
        let root = make_temp_dir("env_override");
        let exe = root.join("gerberkit.exe");
        fs::write(&exe, b"").unwrap();
        fs::write(root.join("portable"), b"").unwrap();

        let custom = root.join("custom_data");
        let custom_str = custom.to_string_lossy().into_owned();
        let resolved =
            resolve_data_dirs(Some(&exe), None, Some(&custom_str)).expect("env override");
        assert!(resolved.is_portable);
        assert_eq!(resolved.config_dir, custom);
        assert_eq!(resolved.sessions_dir, custom.join("sessions"));

        // Blank env var falls through to portable marker
        let fallback = resolve_data_dirs(Some(&exe), None, Some("   ")).expect("marker");
        assert!(fallback.is_portable);
        assert_eq!(fallback.config_dir, root.join("data"));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn resolve_data_dirs_portable_marker_next_to_exe() {
        let root = make_temp_dir("portable_marker");
        let exe = root.join("gerberkit");
        fs::write(&exe, b"").unwrap();
        fs::write(root.join("portable.txt"), b"").unwrap();

        let resolved = resolve_data_dirs(Some(&exe), None, None).expect("portable marker");
        assert!(resolved.is_portable);
        assert_eq!(resolved.config_dir, root.join("data"));
        assert_eq!(resolved.sessions_dir, root.join("data").join("sessions"));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn resolve_data_dirs_macos_app_bundle_parent_lookup() {
        let root = make_temp_dir("macos_bundle");
        let macos_dir = root.join("GerberKit.app").join("Contents").join("MacOS");
        fs::create_dir_all(&macos_dir).unwrap();
        let exe = macos_dir.join("gerberkit");
        fs::write(&exe, b"").unwrap();
        fs::write(root.join("portable"), b"").unwrap();

        let resolved = resolve_data_dirs(Some(&exe), None, None).expect("macos portable");
        assert!(resolved.is_portable);
        assert_eq!(resolved.config_dir, root.join("data"));
        assert_eq!(resolved.sessions_dir, root.join("data").join("sessions"));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn resolve_data_dirs_appimage_marker_and_dot_config() {
        let root = make_temp_dir("appimage");
        let appimage_path = root.join("gerberkit-v0.1.0-x86_64-linux.AppImage");
        let appimage_str = appimage_path.to_string_lossy().into_owned();
        let inner_exe = root.join("mount").join("usr").join("bin").join("gerberkit");

        // 1. Marker next to $APPIMAGE
        fs::write(root.join("portable"), b"").unwrap();
        let resolved =
            resolve_data_dirs(Some(&inner_exe), Some(&appimage_str), None).expect("appimage");
        assert!(resolved.is_portable);
        assert_eq!(resolved.config_dir, root.join("data"));
        assert_eq!(resolved.sessions_dir, root.join("data").join("sessions"));

        // 2. <AppImage>.config directory takes precedence over marker next to $APPIMAGE
        let dot_config = root.join("gerberkit-v0.1.0-x86_64-linux.AppImage.config");
        fs::create_dir_all(&dot_config).unwrap();
        let resolved_cfg =
            resolve_data_dirs(Some(&inner_exe), Some(&appimage_str), None).expect("appimage cfg");
        assert!(resolved_cfg.is_portable);
        assert_eq!(resolved_cfg.config_dir, dot_config);
        assert_eq!(resolved_cfg.sessions_dir, dot_config.join("sessions"));

        let _ = fs::remove_dir_all(&root);
    }
}
