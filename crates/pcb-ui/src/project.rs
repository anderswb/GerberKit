//! Native versioned TOML project persistence (`.gkproj`, §6.1).

use std::fs;
use std::io::Write as _;
use std::path::{Component, Path, PathBuf, Prefix};
use std::sync::atomic::{AtomicU64, Ordering};

use pcb_ir::{
    Board, CoordinateFormat, FilePolarity, LayerDisplay, LayerRole, LayerTransform, MirrorMode,
    PointNm,
};
use pcb_render::{RealisticStyle, RenderMode, SilkscreenColor, SolderMaskColor, SurfaceFinish};
use serde::{Deserialize, Serialize};

use crate::config::{DefaultMaskColor, DefaultSilkscreenColor, DefaultSurfaceFinish, DisplayUnit};

pub const GKPROJ_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ProjectRenderMode {
    #[default]
    #[serde(rename = "cam_xray")]
    CamXRay,
    #[serde(rename = "realistic_2d")]
    Realistic2D,
}

impl From<RenderMode> for ProjectRenderMode {
    fn from(mode: RenderMode) -> Self {
        match mode {
            RenderMode::Realistic2D => Self::Realistic2D,
            RenderMode::CamXRay | RenderMode::Diff => Self::CamXRay,
        }
    }
}

impl From<ProjectRenderMode> for RenderMode {
    fn from(mode: ProjectRenderMode) -> Self {
        match mode {
            ProjectRenderMode::CamXRay => Self::CamXRay,
            ProjectRenderMode::Realistic2D => Self::Realistic2D,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectOriginMode {
    #[default]
    GerberZero,
    BoardLowerLeft,
    UserDatum,
}

/// TOML-friendly representation of [`LayerTransform`] using `[x, y]` array for `translate_nm`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ProjectLayerTransform {
    #[serde(default)]
    pub translate_nm: [i64; 2],
    #[serde(default)]
    pub rotation_udeg: i32,
    #[serde(default)]
    pub mirror: MirrorMode,
    #[serde(default = "default_one")]
    pub scale_x: f64,
    #[serde(default = "default_one")]
    pub scale_y: f64,
}

const fn default_one() -> f64 {
    1.0
}

impl From<LayerTransform> for ProjectLayerTransform {
    fn from(tf: LayerTransform) -> Self {
        Self {
            translate_nm: [tf.translate_nm.x, tf.translate_nm.y],
            rotation_udeg: tf.rotation_udeg,
            mirror: tf.mirror,
            scale_x: tf.scale_x,
            scale_y: tf.scale_y,
        }
    }
}

impl From<ProjectLayerTransform> for LayerTransform {
    fn from(tf: ProjectLayerTransform) -> Self {
        Self {
            translate_nm: PointNm::new(tf.translate_nm[0], tf.translate_nm[1]),
            rotation_udeg: tf.rotation_udeg,
            mirror: tf.mirror,
            scale_x: tf.scale_x,
            scale_y: tf.scale_y,
        }
    }
}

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

impl From<RealisticStyle> for ProjectRealisticStyle {
    fn from(style: RealisticStyle) -> Self {
        let mask_color = match style.mask_color {
            None => DefaultMaskColor::Auto,
            Some(SolderMaskColor::Green) => DefaultMaskColor::Green,
            Some(SolderMaskColor::Black) => DefaultMaskColor::Black,
            Some(SolderMaskColor::MatteBlack) => DefaultMaskColor::MatteBlack,
            Some(SolderMaskColor::Blue) => DefaultMaskColor::Blue,
            Some(SolderMaskColor::Red) => DefaultMaskColor::Red,
            Some(SolderMaskColor::White) => DefaultMaskColor::White,
            Some(SolderMaskColor::Yellow) => DefaultMaskColor::Yellow,
            Some(SolderMaskColor::Purple) => DefaultMaskColor::Purple,
        };
        let surface_finish = match style.surface_finish {
            None => DefaultSurfaceFinish::Auto,
            Some(SurfaceFinish::EnigGold) => DefaultSurfaceFinish::EnigGold,
            Some(SurfaceFinish::HaslSilver) => DefaultSurfaceFinish::HaslSilver,
            Some(SurfaceFinish::BareCopper) => DefaultSurfaceFinish::BareCopper,
        };
        let silkscreen_color = match style.silkscreen_color {
            SilkscreenColor::Auto => DefaultSilkscreenColor::Auto,
            SilkscreenColor::White => DefaultSilkscreenColor::White,
            SilkscreenColor::Black => DefaultSilkscreenColor::Black,
            SilkscreenColor::Yellow => DefaultSilkscreenColor::Yellow,
        };
        Self {
            mask_color,
            surface_finish,
            silkscreen_color,
        }
    }
}

impl From<ProjectRealisticStyle> for RealisticStyle {
    fn from(style: ProjectRealisticStyle) -> Self {
        Self {
            mask_color: style.mask_color.to_mask_color(),
            surface_finish: style.surface_finish.to_surface_finish(),
            silkscreen_color: style.silkscreen_color.to_silkscreen_color(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectLayerEntry {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archive_member: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_size: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_sha256: Option<String>,
    pub role: LayerRole,
    #[serde(default = "default_true")]
    pub visible: bool,
    #[serde(default = "default_opacity")]
    pub opacity: f32,
    #[serde(default = "default_color")]
    pub color_rgb: [u8; 3],
    #[serde(default)]
    pub file_polarity: FilePolarity,
    #[serde(default)]
    pub render_mask_film: bool,
    #[serde(default)]
    pub inverted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format_override: Option<CoordinateFormat>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transform: Option<ProjectLayerTransform>,
}

const fn default_true() -> bool {
    true
}

const fn default_opacity() -> f32 {
    0.85
}

const fn default_color() -> [u8; 3] {
    [220, 180, 60]
}

impl ProjectLayerEntry {
    pub fn layer_display(&self) -> LayerDisplay {
        LayerDisplay {
            color_rgb: self.color_rgb,
            opacity: self.opacity,
            visible: self.visible,
            render_mask_film: self.render_mask_film,
            inverted: self.inverted,
        }
    }

    pub fn layer_transform(&self) -> LayerTransform {
        self.transform.map(Into::into).unwrap_or_default()
    }
}

/// Top-level native `.gkproj` TOML project file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GkProject {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    pub board_name: String,
    #[serde(default)]
    pub render_mode: ProjectRenderMode,
    #[serde(default)]
    pub origin_mode: ProjectOriginMode,
    #[serde(default)]
    pub user_datum_nm: [i64; 2],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_tool_table: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub source_roots: Vec<ProjectSourceEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub excluded_files: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_unit: Option<DisplayUnit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub realistic_style: Option<ProjectRealisticStyle>,
    #[serde(default)]
    pub layers: Vec<ProjectLayerEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff: Option<ProjectDiffConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drc: Option<ProjectDrcConfig>,
    #[serde(default = "default_true")]
    pub show_board_profile: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub board_profile: Option<pcb_ir::SavedBoardProfile>,
}

/// Persisted Revision Diff session configuration stored in `[diff]` of `.gkproj`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProjectDiffConfig {
    /// Rev A (Old / baseline) source paths stored relative to the `.gkproj` directory when possible.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rev_a_sources: Vec<String>,
    /// Rev B (New / comparison) source paths stored relative to the `.gkproj` directory when possible.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rev_b_sources: Vec<String>,
    /// Registration offset in nanometers (`x_old = x_new + dx_nm`).
    #[serde(default)]
    pub dx_nm: i64,
    /// Registration offset in nanometers (`y_old = y_new + dy_nm`).
    #[serde(default)]
    pub dy_nm: i64,
    /// Optional manual layer-pair overrides (`rev_b` -> `Option<rev_a>`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub manual_links: Vec<ProjectDiffLayerLink>,
}

impl ProjectDiffConfig {
    /// Returns `true` when at least one Rev B comparison source is recorded.
    #[must_use]
    pub fn is_active(&self) -> bool {
        !self.rev_b_sources.is_empty()
    }
}

/// Manual layer-pair link entry inside [`ProjectDiffConfig`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectDiffLayerLink {
    pub rev_b: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rev_a: Option<usize>,
}

/// Optional per-project DRC preset, custom rule-deck override, and waiver file stored in `.gkproj`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectDrcConfig {
    pub preset_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_deck: Option<pcb_drc::DrcRuleDeck>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waivers_path: Option<String>,
}

const fn default_schema_version() -> u32 {
    GKPROJ_SCHEMA_VERSION
}

/// A project layer entry whose referenced file could not be found on disk.
#[derive(Debug, Clone)]
pub struct MissingProjectFile {
    pub recorded_path: String,
    pub entry: ProjectLayerEntry,
}

/// A project source file whose size or SHA-256 changed on disk since the session was saved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangedProjectFile {
    pub filename: String,
    pub path: PathBuf,
}

impl GkProject {
    /// Build a [`GkProject`] snapshot from an active board, its display overrides,
    /// resolved per-layer source paths, and format overrides.
    #[allow(clippy::too_many_arguments)]
    pub fn from_session(
        project_file_path: &Path,
        board: &Board,
        layer_displays: &[LayerDisplay],
        layer_source_paths: &[Option<PathBuf>],
        layer_format_overrides: &[Option<CoordinateFormat>],
        render_mode: RenderMode,
        origin_mode: ProjectOriginMode,
        user_datum_nm: PointNm,
        external_tool_table: Option<&Path>,
    ) -> Self {
        let base_dir = project_file_path.parent().unwrap_or_else(|| Path::new("."));
        let mut layers = Vec::with_capacity(board.layers.len());

        for (idx, layer) in board.layers.iter().enumerate() {
            let disp = layer_displays.get(idx).copied().unwrap_or(layer.display);
            let stored_path = if let Some(Some(abs)) = layer_source_paths.get(idx) {
                path_to_portable_string(&make_relative_or_abs(base_dir, abs))
            } else {
                layer.source_filename.replace('\\', "/")
            };
            let format_override = layer_format_overrides.get(idx).copied().flatten();
            let transform = if layer.transform.is_identity() {
                None
            } else {
                Some(ProjectLayerTransform::from(layer.transform))
            };
            layers.push(ProjectLayerEntry {
                path: stored_path,
                archive_member: None,
                source_size: None,
                source_sha256: None,
                role: layer.role,
                visible: disp.visible,
                opacity: disp.opacity,
                color_rgb: disp.color_rgb,
                file_polarity: layer.file_polarity,
                render_mask_film: disp.render_mask_film,
                inverted: disp.inverted,
                format_override,
                transform,
            });
        }

        Self {
            schema_version: GKPROJ_SCHEMA_VERSION,
            board_name: board.name.clone(),
            render_mode: ProjectRenderMode::from(render_mode),
            origin_mode,
            user_datum_nm: [user_datum_nm.x, user_datum_nm.y],
            external_tool_table: external_tool_table
                .map(|p| path_to_portable_string(&make_relative_or_abs(base_dir, p))),
            source_roots: Vec::new(),
            excluded_files: Vec::new(),
            display_unit: None,
            realistic_style: None,
            layers,
            diff: None,
            drc: None,
            show_board_profile: true,
            board_profile: None,
        }
    }

    pub fn to_toml_string(&self) -> Result<String, String> {
        toml::to_string_pretty(self).map_err(|e| format!("Failed to serialize .gkproj: {e}"))
    }

    pub fn from_toml_str(text: &str) -> Result<Self, String> {
        let proj: Self =
            toml::from_str(text).map_err(|e| format!("Failed to parse .gkproj: {e}"))?;
        if proj.schema_version > GKPROJ_SCHEMA_VERSION {
            return Err(format!(
                "Unsupported .gkproj schema_version {} (max supported: {})",
                proj.schema_version, GKPROJ_SCHEMA_VERSION
            ));
        }
        Ok(proj)
    }

    pub fn save_to_file(&self, path: &Path) -> Result<(), String> {
        let body = self.to_toml_string()?;
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("project.gkproj");
        static TMP_SEQ: AtomicU64 = AtomicU64::new(0);
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp_path = parent.join(format!(".{file_name}.{}.{seq}.tmp", std::process::id()));
        let mut file = fs::File::create(&tmp_path)
            .map_err(|e| format!("Failed to create temp file {}: {e}", tmp_path.display()))?;
        if let Err(e) = file
            .write_all(body.as_bytes())
            .and_then(|()| file.sync_all())
        {
            let _ = fs::remove_file(&tmp_path);
            return Err(format!("Failed to write {}: {e}", tmp_path.display()));
        }
        drop(file);
        if let Err(e) = fs::rename(&tmp_path, path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(format!("Failed to replace {}: {e}", path.display()));
        }
        Ok(())
    }

    pub fn load_from_file(path: &Path) -> Result<Self, String> {
        let text = fs::read_to_string(path)
            .map_err(|e| format!("Failed to read {}: {e}", path.display()))?;
        Self::from_toml_str(&text)
    }

    /// Resolve a recorded layer path relative to the `.gkproj` directory first,
    /// falling back to the recorded path directly if absolute/existing.
    pub fn resolve_layer_path(project_path: &Path, recorded: &str) -> Option<PathBuf> {
        let base_dir = project_path.parent().unwrap_or_else(|| Path::new("."));
        let rel_candidate = base_dir.join(recorded);
        if rel_candidate.is_file() {
            return Some(rel_candidate);
        }
        let abs_candidate = PathBuf::from(recorded);
        if abs_candidate.is_file() {
            return Some(abs_candidate);
        }
        None
    }
    /// Resolve a recorded source root path (file or directory) relative to the `.gkproj`
    /// directory first, falling back to the recorded path directly.
    pub fn resolve_source_path(project_path: &Path, recorded: &str) -> Option<PathBuf> {
        let base_dir = project_path.parent().unwrap_or_else(|| Path::new("."));
        let rel_candidate = base_dir.join(recorded);
        if rel_candidate.exists() {
            return Some(rel_candidate);
        }
        let abs_candidate = PathBuf::from(recorded);
        if abs_candidate.exists() {
            return Some(abs_candidate);
        }
        None
    }
}

/// Convert `abs` to a portable path string relative to `base_dir` (when `use_relative` is true
/// and both paths share a root/drive prefix). Returns `(stored_string, fell_back_to_abs)`.
pub fn store_path_for_project(base_dir: &Path, abs: &Path, use_relative: bool) -> (String, bool) {
    if !use_relative {
        return (path_to_portable_string(abs), false);
    }
    let (stored, fell_back) = make_relative_or_abs_checked(base_dir, abs);
    (path_to_portable_string(&stored), fell_back)
}

/// Compute a relative path from `base_dir` to `target` when both share a root/prefix,
/// otherwise return `target` unchanged.
pub fn make_relative_or_abs(base_dir: &Path, target: &Path) -> PathBuf {
    make_relative_or_abs_checked(base_dir, target).0
}

fn prefixes_match(a: Prefix<'_>, b: Prefix<'_>) -> bool {
    match (a, b) {
        (Prefix::Disk(da), Prefix::Disk(db))
        | (Prefix::VerbatimDisk(da), Prefix::VerbatimDisk(db))
        | (Prefix::Disk(da), Prefix::VerbatimDisk(db))
        | (Prefix::VerbatimDisk(da), Prefix::Disk(db)) => da.eq_ignore_ascii_case(&db),
        (Prefix::UNC(sa, sha), Prefix::UNC(sb, shb))
        | (Prefix::VerbatimUNC(sa, sha), Prefix::VerbatimUNC(sb, shb))
        | (Prefix::UNC(sa, sha), Prefix::VerbatimUNC(sb, shb))
        | (Prefix::VerbatimUNC(sa, sha), Prefix::UNC(sb, shb)) => {
            sa.eq_ignore_ascii_case(sb) && sha.eq_ignore_ascii_case(shb)
        }
        (Prefix::Verbatim(va), Prefix::Verbatim(vb)) => va == vb,
        (Prefix::DeviceNS(da), Prefix::DeviceNS(db)) => da.eq_ignore_ascii_case(db),
        _ => false,
    }
}

/// Compute a relative path from `base_dir` to `target` when both share a root/prefix,
/// otherwise return `(target, true)` indicating a cross-drive/root absolute fallback.
pub fn make_relative_or_abs_checked(base_dir: &Path, target: &Path) -> (PathBuf, bool) {
    let base_norm = normalize_lexical(base_dir);
    let target_norm = normalize_lexical(target);

    let base_comps: Vec<Component<'_>> = base_norm.components().collect();
    let target_comps: Vec<Component<'_>> = target_norm.components().collect();

    if base_comps.is_empty() || target_comps.is_empty() {
        return (target_norm, true);
    }

    // Must share drive/root prefix and rootedness to construct a clean relative path.
    let mut common = match (&base_comps[0], &target_comps[0]) {
        (Component::Prefix(pa), Component::Prefix(pb)) => {
            if !prefixes_match(pa.kind(), pb.kind()) {
                return (target_norm, true);
            }
            let base_has_root = matches!(base_comps.get(1), Some(Component::RootDir));
            let target_has_root = matches!(target_comps.get(1), Some(Component::RootDir));
            if !base_has_root || !target_has_root {
                return (target_norm, true);
            }
            2
        }
        (Component::RootDir, Component::RootDir) => 1,
        (Component::Prefix(_), _)
        | (_, Component::Prefix(_))
        | (Component::RootDir, _)
        | (_, Component::RootDir) => {
            return (target_norm, true);
        }
        _ => 0,
    };

    while common < base_comps.len()
        && common < target_comps.len()
        && base_comps[common] == target_comps[common]
    {
        common += 1;
    }

    let mut rel = PathBuf::new();
    for _ in common..base_comps.len() {
        rel.push("..");
    }
    for comp in &target_comps[common..] {
        rel.push(comp.as_os_str());
    }
    if rel.as_os_str().is_empty() {
        (PathBuf::from("."), false)
    } else {
        (rel, false)
    }
}

fn normalize_lexical(path: &Path) -> PathBuf {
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

fn path_to_portable_string(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

#[cfg(test)]
mod tests {
    use super::*;
    use pcb_ir::{CoordUnits, CopperKind, CopperSide, Layer, LayerId, ZeroSuppression};

    #[test]
    fn gkproj_toml_roundtrip_and_identity_omission() {
        let mut board = Board::new("demo-rev-b");
        let mut l0 = Layer::new(
            LayerId(0),
            "TOP".into(),
            "art/TOP.art".into(),
            LayerRole::Copper {
                index: 1,
                side: CopperSide::Top,
                kind: Some(CopperKind::Signal),
            },
        );
        l0.file_polarity = FilePolarity::Positive;
        let mut l1 = Layer::new(
            LayerId(1),
            "BOT".into(),
            "art/BOT.art".into(),
            LayerRole::Copper {
                index: 2,
                side: CopperSide::Bottom,
                kind: Some(CopperKind::Signal),
            },
        );
        l1.transform = LayerTransform {
            translate_nm: PointNm::new(1_000_000, -500_000),
            rotation_udeg: 90_000_000,
            mirror: MirrorMode::X,
            scale_x: 1.0,
            scale_y: 1.0,
        };
        board.layers.push(l0);
        board.layers.push(l1);

        let displays = vec![
            LayerDisplay {
                color_rgb: [220, 68, 55],
                opacity: 0.60,
                visible: true,
                render_mask_film: false,
                inverted: false,
            },
            LayerDisplay {
                color_rgb: [72, 138, 224],
                opacity: 0.85,
                visible: false,
                render_mask_film: false,
                inverted: true,
            },
        ];
        let overrides = vec![
            Some(CoordinateFormat {
                units: CoordUnits::Millimeters,
                integer_digits: 3,
                decimal_digits: 5,
                zero_suppression: ZeroSuppression::Leading,
            }),
            None,
        ];
        let paths = vec![
            Some(PathBuf::from("/workspace/proj/art/TOP.art")),
            Some(PathBuf::from("/workspace/proj/art/BOT.art")),
        ];

        let proj = GkProject::from_session(
            Path::new("/workspace/proj/demo.gkproj"),
            &board,
            &displays,
            &paths,
            &overrides,
            RenderMode::CamXRay,
            ProjectOriginMode::GerberZero,
            PointNm::ZERO,
            None,
        );

        assert_eq!(proj.layers[0].path, "art/TOP.art");
        assert!(proj.layers[0].transform.is_none());
        assert!(proj.layers[1].transform.is_some());
        assert!(proj.layers[1].inverted);

        let toml_text = proj.to_toml_string().unwrap();
        assert!(toml_text.contains("schema_version = 1"));
        assert!(toml_text.contains("render_mode = \"cam_xray\""));
        assert!(toml_text.contains("origin_mode = \"gerber_zero\""));

        let decoded = GkProject::from_toml_str(&toml_text).unwrap();
        assert_eq!(decoded, proj);
        assert_eq!(
            decoded.layers[1].layer_transform().translate_nm,
            PointNm::new(1_000_000, -500_000)
        );
    }

    #[test]
    fn relative_path_handles_parent_traversal() {
        let (rel, fell_back) =
            make_relative_or_abs_checked(Path::new("/a/b/c"), Path::new("/a/d/file.gbr"));
        assert!(!fell_back);
        assert_eq!(path_to_portable_string(&rel), "../../d/file.gbr");
    }

    #[test]
    fn legacy_v1_toml_loads_and_future_schema_rejected() {
        let legacy = r#"
schema_version = 1
board_name = "legacy-board"
render_mode = "cam_xray"
origin_mode = "gerber_zero"
user_datum_nm = [0, 0]

[[layers]]
path = "art/TOP.art"
role = { Copper = { index = 1, side = "Top", kind = "Signal" } }
visible = true
opacity = 0.85
color_rgb = [220, 68, 55]
"#;
        let proj = GkProject::from_toml_str(legacy).expect("legacy v1 should parse");
        assert_eq!(proj.schema_version, 1);
        assert_eq!(proj.board_name, "legacy-board");
        assert!(proj.source_roots.is_empty());
        assert!(proj.excluded_files.is_empty());
        assert!(proj.display_unit.is_none());
        assert!(proj.realistic_style.is_none());
        assert!(proj.diff.is_none());
        assert!(proj.layers[0].archive_member.is_none());
        assert!(proj.layers[0].source_size.is_none());
        assert!(proj.layers[0].source_sha256.is_none());

        let future = "schema_version = 99\nboard_name = \"future\"\n";
        let err = GkProject::from_toml_str(future).unwrap_err();
        assert!(err.contains("99"));
    }

    #[test]
    fn extended_v1_fields_roundtrip() {
        let proj = GkProject {
            schema_version: GKPROJ_SCHEMA_VERSION,
            board_name: "ext-board".into(),
            render_mode: ProjectRenderMode::Realistic2D,
            origin_mode: ProjectOriginMode::BoardLowerLeft,
            user_datum_nm: [0, 0],
            external_tool_table: None,
            source_roots: vec![ProjectSourceEntry {
                path: "Rev_B.zip".into(),
                size: Some(12345),
                sha256: Some("0".repeat(64)),
            }],
            excluded_files: vec!["notes.gbr".into()],
            display_unit: Some(DisplayUnit::Mil),
            realistic_style: Some(ProjectRealisticStyle::from(RealisticStyle {
                mask_color: Some(SolderMaskColor::Blue),
                surface_finish: Some(SurfaceFinish::HaslSilver),
                silkscreen_color: SilkscreenColor::Yellow,
            })),
            layers: vec![ProjectLayerEntry {
                path: "Rev_B.zip".into(),
                archive_member: Some("gerbers/TOP.gbr".into()),
                source_size: Some(12345),
                source_sha256: Some("0".repeat(64)),
                role: LayerRole::Copper {
                    index: 1,
                    side: CopperSide::Top,
                    kind: Some(CopperKind::Signal),
                },
                visible: true,
                opacity: 0.9,
                color_rgb: [220, 68, 55],
                file_polarity: FilePolarity::Positive,
                render_mask_film: false,
                inverted: false,
                format_override: None,
                transform: None,
            }],
            diff: Some(ProjectDiffConfig::default()),
            drc: None,
            show_board_profile: true,
            board_profile: None,
        };
        let toml_text = proj.to_toml_string().unwrap();
        let decoded = GkProject::from_toml_str(&toml_text).unwrap();
        assert_eq!(decoded, proj);
        let style: RealisticStyle = decoded.realistic_style.unwrap().into();
        assert_eq!(style.mask_color, Some(SolderMaskColor::Blue));
        assert_eq!(style.surface_finish, Some(SurfaceFinish::HaslSilver));
        assert_eq!(style.silkscreen_color, SilkscreenColor::Yellow);
    }

    #[cfg(windows)]
    #[test]
    fn cross_drive_and_unc_paths_fall_back_to_absolute() {
        let (stored, fell_back) =
            make_relative_or_abs_checked(Path::new(r"C:\proj\board"), Path::new(r"D:\cam\TOP.gbr"));
        assert!(fell_back);
        assert_eq!(path_to_portable_string(&stored), "D:/cam/TOP.gbr");

        let (unc_stored, unc_fell_back) = make_relative_or_abs_checked(
            Path::new(r"C:\proj\board"),
            Path::new(r"\\server\share\cam\TOP.gbr"),
        );
        assert!(unc_fell_back);
        assert_eq!(
            path_to_portable_string(&unc_stored),
            "//server/share/cam/TOP.gbr"
        );

        // UNC server/share case-insensitivity
        let (unc_rel, unc_same_fb) = make_relative_or_abs_checked(
            Path::new(r"\\SERVER\Share\proj\board"),
            Path::new(r"\\server\share\cam\TOP.gbr"),
        );
        assert!(!unc_same_fb);
        assert_eq!(path_to_portable_string(&unc_rel), "../../cam/TOP.gbr");

        // Verbatim disk prefix matches normal disk prefix case-insensitively
        let (verb_rel, verb_fb) = make_relative_or_abs_checked(
            Path::new(r"\\?\c:\proj\board"),
            Path::new(r"C:\cam\TOP.gbr"),
        );
        assert!(!verb_fb);
        assert_eq!(path_to_portable_string(&verb_rel), "../../cam/TOP.gbr");

        // Drive-relative vs rooted paths must fall back to absolute instead of bogus ".."
        let (drv_rel, drv_fb) =
            make_relative_or_abs_checked(Path::new(r"C:\proj\board"), Path::new(r"C:file.gbr"));
        assert!(drv_fb);
        assert_eq!(path_to_portable_string(&drv_rel), "C:file.gbr");

        let (drv_rel_rev, drv_fb_rev) =
            make_relative_or_abs_checked(Path::new(r"C:proj"), Path::new(r"C:\cam\TOP.gbr"));
        assert!(drv_fb_rev);
        assert_eq!(path_to_portable_string(&drv_rel_rev), "C:/cam/TOP.gbr");
    }

    #[test]
    fn gkproj_drc_preset_only_roundtrip() {
        let proj = GkProject {
            schema_version: GKPROJ_SCHEMA_VERSION,
            board_name: "drc-preset".into(),
            render_mode: ProjectRenderMode::CamXRay,
            origin_mode: ProjectOriginMode::GerberZero,
            user_datum_nm: [0, 0],
            external_tool_table: None,
            source_roots: Vec::new(),
            excluded_files: Vec::new(),
            display_unit: None,
            realistic_style: None,
            layers: Vec::new(),
            diff: None,
            drc: Some(ProjectDrcConfig {
                preset_id: "my_4layer_fab".into(),
                custom_deck: None,
                waivers_path: None,
            }),
            show_board_profile: true,
            board_profile: None,
        };
        let toml_text = proj.to_toml_string().unwrap();
        assert!(toml_text.contains("[drc]"));
        assert!(toml_text.contains("preset_id = \"my_4layer_fab\""));
        assert!(!toml_text.contains("custom_deck"));
        let decoded = GkProject::from_toml_str(&toml_text).unwrap();
        assert_eq!(decoded, proj);
    }

    #[test]
    fn gkproj_drc_custom_deck_roundtrip() {
        let deck = pcb_drc::DrcRuleDeck::default();
        let proj = GkProject {
            schema_version: GKPROJ_SCHEMA_VERSION,
            board_name: "drc-custom".into(),
            render_mode: ProjectRenderMode::CamXRay,
            origin_mode: ProjectOriginMode::GerberZero,
            user_datum_nm: [0, 0],
            external_tool_table: None,
            source_roots: Vec::new(),
            excluded_files: Vec::new(),
            display_unit: None,
            realistic_style: None,
            layers: Vec::new(),
            diff: None,
            drc: Some(ProjectDrcConfig {
                preset_id: "default".into(),
                custom_deck: Some(deck),
                waivers_path: Some("pcb-drc-waivers.toml".into()),
            }),
            show_board_profile: true,
            board_profile: None,
        };
        let toml_text = proj.to_toml_string().unwrap();
        assert!(toml_text.contains("waivers_path = \"pcb-drc-waivers.toml\""));
        let decoded = GkProject::from_toml_str(&toml_text).unwrap();
        assert_eq!(decoded, proj);
    }

    #[test]
    fn gkproj_diff_section_toml_roundtrip() {
        let proj = GkProject {
            schema_version: GKPROJ_SCHEMA_VERSION,
            board_name: "rev-a-board".into(),
            render_mode: ProjectRenderMode::CamXRay,
            origin_mode: ProjectOriginMode::GerberZero,
            user_datum_nm: [0, 0],
            external_tool_table: None,
            source_roots: vec![ProjectSourceEntry {
                path: "cam/Rev_A.zip".into(),
                size: Some(4096),
                sha256: None,
            }],
            excluded_files: Vec::new(),
            display_unit: Some(DisplayUnit::Mm),
            realistic_style: None,
            layers: Vec::new(),
            diff: Some(ProjectDiffConfig {
                rev_a_sources: vec!["cam/Rev_A.zip".into()],
                rev_b_sources: vec!["../rev_b/Rev_B.zip".into()],
                dx_nm: 1_250_000,
                dy_nm: -450_000,
                manual_links: vec![
                    ProjectDiffLayerLink {
                        rev_b: 0,
                        rev_a: Some(1),
                    },
                    ProjectDiffLayerLink {
                        rev_b: 2,
                        rev_a: None,
                    },
                ],
            }),
            drc: None,
            show_board_profile: true,
            board_profile: None,
        };

        let toml_text = proj.to_toml_string().expect("serialize diff gkproj");
        assert!(toml_text.contains("[diff]"));
        assert!(toml_text.contains("rev_a_sources = [\"cam/Rev_A.zip\"]"));
        assert!(toml_text.contains("rev_b_sources = [\"../rev_b/Rev_B.zip\"]"));
        assert!(toml_text.contains("dx_nm = 1250000"));
        assert!(toml_text.contains("dy_nm = -450000"));

        let decoded = GkProject::from_toml_str(&toml_text).expect("deserialize diff gkproj");
        assert_eq!(decoded, proj);
        let diff_cfg = decoded.diff.expect("diff section present");
        assert!(diff_cfg.is_active());
        assert_eq!(diff_cfg.dx_nm, 1_250_000);
        assert_eq!(diff_cfg.dy_nm, -450_000);
        assert_eq!(diff_cfg.manual_links.len(), 2);
    }

    #[test]
    fn gkproj_missing_drc_defaults_to_none() {
        let legacy = r#"
schema_version = 1
board_name = "no-drc"
render_mode = "cam_xray"
origin_mode = "gerber_zero"
user_datum_nm = [0, 0]
"#;
        let decoded = GkProject::from_toml_str(legacy).unwrap();
        assert!(decoded.drc.is_none());
        assert!(decoded.show_board_profile);
        assert!(decoded.board_profile.is_none());
    }

    #[test]
    fn gkproj_board_profile_override_and_none_roundtrip() {
        use pcb_ir::{BoardProfile, Contour, ContourSegment, ProfileSource, SavedBoardProfile};

        let outer = Contour {
            segments: vec![
                ContourSegment::Line {
                    start: PointNm::new(0, 0),
                    end: PointNm::new(50_000_000, 0),
                },
                ContourSegment::Line {
                    start: PointNm::new(50_000_000, 0),
                    end: PointNm::new(50_000_000, 40_000_000),
                },
                ContourSegment::Line {
                    start: PointNm::new(50_000_000, 40_000_000),
                    end: PointNm::new(0, 40_000_000),
                },
                ContourSegment::Line {
                    start: PointNm::new(0, 40_000_000),
                    end: PointNm::new(0, 0),
                },
            ],
        };
        let cutout = Contour {
            segments: vec![
                ContourSegment::Line {
                    start: PointNm::new(10_000_000, 10_000_000),
                    end: PointNm::new(20_000_000, 10_000_000),
                },
                ContourSegment::Line {
                    start: PointNm::new(20_000_000, 10_000_000),
                    end: PointNm::new(20_000_000, 20_000_000),
                },
                ContourSegment::Line {
                    start: PointNm::new(20_000_000, 20_000_000),
                    end: PointNm::new(10_000_000, 10_000_000),
                },
            ],
        };
        let profile = BoardProfile {
            outer: outer.clone(),
            cutouts: vec![cutout.clone()],
            is_closed: true,
            source: ProfileSource::UserDrawn,
        };

        let proj_drawn = GkProject {
            schema_version: GKPROJ_SCHEMA_VERSION,
            board_name: "profile-drawn".into(),
            render_mode: ProjectRenderMode::CamXRay,
            origin_mode: ProjectOriginMode::GerberZero,
            user_datum_nm: [0, 0],
            external_tool_table: None,
            source_roots: Vec::new(),
            excluded_files: Vec::new(),
            display_unit: None,
            realistic_style: None,
            layers: Vec::new(),
            diff: None,
            drc: None,
            show_board_profile: false,
            board_profile: Some(SavedBoardProfile::from_profile(Some(&profile))),
        };
        let toml_drawn = proj_drawn.to_toml_string().unwrap();
        assert!(toml_drawn.contains("[board_profile]"));
        assert!(toml_drawn.contains("show_board_profile = false"));
        let decoded_drawn = GkProject::from_toml_str(&toml_drawn).unwrap();
        assert_eq!(decoded_drawn, proj_drawn);
        let restored = decoded_drawn
            .board_profile
            .unwrap()
            .to_board_profile()
            .expect("restored profile");
        assert_eq!(restored.outer, outer);
        assert_eq!(restored.cutouts, vec![cutout]);
        assert_eq!(restored.source, ProfileSource::UserDrawn);

        let proj_none = GkProject {
            show_board_profile: true,
            board_profile: Some(SavedBoardProfile::from_profile(None)),
            ..proj_drawn
        };
        let toml_none = proj_none.to_toml_string().unwrap();
        assert!(toml_none.contains("override_none = true"));
        let decoded_none = GkProject::from_toml_str(&toml_none).unwrap();
        assert_eq!(decoded_none, proj_none);
        assert!(
            decoded_none
                .board_profile
                .unwrap()
                .to_board_profile()
                .is_none()
        );
    }
}
