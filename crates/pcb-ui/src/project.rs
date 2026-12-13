//! Native versioned TOML project persistence (`.gkproj`, §6.1).

use std::fs;
use std::path::{Component, Path, PathBuf};

use pcb_ir::{
    Board, CoordinateFormat, FilePolarity, LayerDisplay, LayerRole, LayerTransform, MirrorMode,
    PointNm,
};
use pcb_render::RenderMode;
use serde::{Deserialize, Serialize};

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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectLayerEntry {
    pub path: String,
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
    #[serde(default)]
    pub layers: Vec<ProjectLayerEntry>,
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
            layers,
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
        fs::write(path, body).map_err(|e| format!("Failed to write {}: {e}", path.display()))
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
}

/// Compute a relative path from `base_dir` to `target` when both share a root/prefix,
/// otherwise return `target` unchanged.
pub fn make_relative_or_abs(base_dir: &Path, target: &Path) -> PathBuf {
    let base_norm = normalize_lexical(base_dir);
    let target_norm = normalize_lexical(target);

    let base_comps: Vec<Component<'_>> = base_norm.components().collect();
    let target_comps: Vec<Component<'_>> = target_norm.components().collect();

    if base_comps.is_empty() || target_comps.is_empty() {
        return target_norm;
    }

    // Must share drive/root prefix to construct a clean relative path.
    if base_comps[0] != target_comps[0] {
        return target_norm;
    }

    let mut common = 0usize;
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
        PathBuf::from(".")
    } else {
        rel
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
        let rel = make_relative_or_abs(Path::new("/a/b/c"), Path::new("/a/d/file.gbr"));
        assert_eq!(path_to_portable_string(&rel), "../../d/file.gbr");
    }
}
