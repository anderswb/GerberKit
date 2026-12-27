//! Top-level [`Board`] container, `.gbrjob` specs, `BoardProfile`, and parse diagnostics.

use serde::{Deserialize, Serialize};

use crate::coords::{BBoxNm, PointNm};
use crate::geometry::{Contour, ContourSegment};
use crate::intern::SymbolInterner;
use crate::layer::Layer;
use crate::meta::MetaTable;
use crate::netlist::LogicalNetlist;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MaterialStackupEntry {
    pub layer_type: String,
    pub name: Option<String>,
    pub material: Option<String>,
    pub color: Option<String>,
    pub thickness_nm: Option<i64>,
    pub dielectric_constant: Option<f64>,
    pub loss_tangent: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DesignRuleEntry {
    pub layers: String,
    pub pad_to_pad_nm: Option<i64>,
    pub pad_to_track_nm: Option<i64>,
    pub track_to_track_nm: Option<i64>,
    pub track_to_region_nm: Option<i64>,
    pub region_to_region_nm: Option<i64>,
    pub min_line_width_nm: Option<i64>,
    pub min_ring_nm: Option<i64>,
    pub min_clearance_to_profile_nm: Option<i64>,
}

/// Board-level fabrication metadata populated from `.gbrjob` (and/or IPC-D-356A headers).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct BoardSpecs {
    pub project_id: Option<String>,
    pub project_revision: Option<String>,
    pub generation_software: Option<String>,
    pub size_nm: Option<(i64, i64)>,
    pub total_thickness_nm: Option<i64>,
    pub copper_layer_count: Option<u16>,
    pub surface_finish: Option<String>,
    pub solder_mask_color: Option<String>,
    pub material_stackup: Vec<MaterialStackupEntry>,
    pub design_rules: Vec<DesignRuleEntry>,
}

/// How the active [`BoardProfile`] was obtained.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ProfileSource {
    /// Reconstructed automatically from a dedicated `LayerRole::Outline` layer.
    Auto {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        layer_name: Option<String>,
    },
    /// Heuristically inferred from a non-outline layer (e.g. Fab/Drawing/Silkscreen)
    /// because no dedicated outline layer produced a valid closed loop.
    Guessed { layer_name: String },
    /// User picked a closed loop from an existing layer.
    UserPicked {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        layer_name: Option<String>,
    },
    /// User built the profile from manually selected strokes/arcs.
    UserSelected,
    /// User hand-drew a fallback rectangle.
    UserDrawn,
}

impl Default for ProfileSource {
    fn default() -> Self {
        Self::Auto { layer_name: None }
    }
}

/// Reconstructed closed outer board profile and internal milled cutouts.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardProfile {
    pub outer: Contour,
    pub cutouts: Vec<Contour>,
    pub is_closed: bool,
    #[serde(default)]
    pub source: ProfileSource,
}

impl BoardProfile {
    /// Returns `true` when this profile was heuristically guessed from a non-outline layer.
    #[inline]
    pub fn is_guessed(&self) -> bool {
        matches!(self.source, ProfileSource::Guessed { .. })
    }

    /// Returns `true` when this profile was explicitly defined or confirmed by the user.
    #[inline]
    pub fn is_user_override(&self) -> bool {
        matches!(
            self.source,
            ProfileSource::UserPicked { .. }
                | ProfileSource::UserSelected
                | ProfileSource::UserDrawn
        )
    }

    /// Concise human-readable provenance label for UI badges and CLI reports.
    pub fn source_label(&self) -> String {
        match &self.source {
            ProfileSource::Auto {
                layer_name: Some(name),
            } => format!("Auto ({name})"),
            ProfileSource::Auto { layer_name: None } => "Auto".to_string(),
            ProfileSource::Guessed { layer_name } => format!("Guessed ({layer_name})"),
            ProfileSource::UserPicked {
                layer_name: Some(name),
            } => format!("Picked ({name})"),
            ProfileSource::UserPicked { layer_name: None } => "Custom (Picked)".to_string(),
            ProfileSource::UserSelected => "Custom (Selected)".to_string(),
            ProfileSource::UserDrawn => "Custom (Drawn)".to_string(),
        }
    }
}

/// TOML-serializable `[board_profile]` override persisted in `.gkproj` and reused by `pcb-cli`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedBoardProfile {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub override_none: bool,
    #[serde(default)]
    pub source: ProfileSource,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub outer: Vec<ContourSegment>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cutouts: Vec<Vec<ContourSegment>>,
}

impl SavedBoardProfile {
    /// Convert an active `Option<&BoardProfile>` into a serializable `.gkproj` override.
    pub fn from_profile(profile: Option<&BoardProfile>) -> Self {
        match profile {
            Some(p) => Self {
                override_none: false,
                source: p.source.clone(),
                outer: p.outer.segments.clone(),
                cutouts: p.cutouts.iter().map(|c| c.segments.clone()).collect(),
            },
            None => Self {
                override_none: true,
                source: ProfileSource::default(),
                outer: Vec::new(),
                cutouts: Vec::new(),
            },
        }
    }

    /// Reconstruct a [`BoardProfile`] from this saved override (`None` if cleared or empty).
    pub fn to_board_profile(&self) -> Option<BoardProfile> {
        if self.override_none || self.outer.is_empty() {
            return None;
        }
        Some(BoardProfile {
            outer: Contour {
                segments: self.outer.clone(),
            },
            cutouts: self
                .cutouts
                .iter()
                .filter(|segs| !segs.is_empty())
                .cloned()
                .map(|segments| Contour { segments })
                .collect(),
            is_closed: true,
            source: self.source.clone(),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum WarningSeverity {
    Info,
    Warning,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum WarningCategory {
    Syntax,
    Truncation,
    ProfileGap,
    ZeroSizeAperture,
    SelfIntersectingCutIn,
    ImplicitDrillTools,
    InferredFormat,
    Classification,
    Config,
}

/// Structured non-fatal diagnostic surfaced in the UI Diagnostics drawer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParseWarning {
    pub file: String,
    pub line: Option<u32>,
    pub severity: WarningSeverity,
    pub category: WarningCategory,
    pub message: String,
    pub location_nm: Option<PointNm>,
}

/// Complete unified PCB board representation shared across all crates.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Board {
    pub name: String,
    pub specs: Option<BoardSpecs>,
    pub profile: Option<BoardProfile>,
    pub netlist: Option<LogicalNetlist>,
    pub layers: Vec<Layer>,
    pub interner: SymbolInterner,
    pub meta: MetaTable,
    pub bbox: Option<BBoxNm>,
    /// Global bounding-box center subtracted in `i64` before GPU `f32` rebasing.
    pub board_origin_nm: PointNm,
    pub warnings: Vec<ParseWarning>,
}

impl Board {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            ..Self::default()
        }
    }

    /// Recompute global board bounding box and [`Self::board_origin_nm`] from layer bounds.
    pub fn recompute_bounds(&mut self) {
        let mut merged: Option<BBoxNm> = None;
        for layer in &self.layers {
            if let Some(lb) = layer.bbox {
                merged = Some(match merged {
                    Some(acc) => acc.union(lb),
                    None => lb,
                });
            }
        }
        self.bbox = merged;
        self.board_origin_nm = merged.map_or(PointNm::ZERO, BBoxNm::center);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coords::MM_NM;

    #[test]
    fn saved_board_profile_toml_roundtrip() {
        let profile = BoardProfile {
            outer: Contour {
                segments: vec![
                    ContourSegment::Line {
                        start: PointNm::new(0, 0),
                        end: PointNm::new(50 * MM_NM, 0),
                    },
                    ContourSegment::Arc {
                        start: PointNm::new(50 * MM_NM, 0),
                        end: PointNm::new(50 * MM_NM, 30 * MM_NM),
                        center: PointNm::new(50 * MM_NM, 15 * MM_NM),
                        clockwise: false,
                        full_circle: false,
                    },
                    ContourSegment::Line {
                        start: PointNm::new(50 * MM_NM, 30 * MM_NM),
                        end: PointNm::new(0, 30 * MM_NM),
                    },
                    ContourSegment::Line {
                        start: PointNm::new(0, 30 * MM_NM),
                        end: PointNm::new(0, 0),
                    },
                ],
            },
            cutouts: vec![Contour {
                segments: vec![
                    ContourSegment::Line {
                        start: PointNm::new(10 * MM_NM, 10 * MM_NM),
                        end: PointNm::new(20 * MM_NM, 10 * MM_NM),
                    },
                    ContourSegment::Line {
                        start: PointNm::new(20 * MM_NM, 10 * MM_NM),
                        end: PointNm::new(20 * MM_NM, 20 * MM_NM),
                    },
                    ContourSegment::Line {
                        start: PointNm::new(20 * MM_NM, 20 * MM_NM),
                        end: PointNm::new(10 * MM_NM, 20 * MM_NM),
                    },
                    ContourSegment::Line {
                        start: PointNm::new(10 * MM_NM, 20 * MM_NM),
                        end: PointNm::new(10 * MM_NM, 10 * MM_NM),
                    },
                ],
            }],
            is_closed: true,
            source: ProfileSource::UserPicked {
                layer_name: Some("fab1.art".into()),
            },
        };

        assert!(profile.is_user_override());
        assert!(!profile.is_guessed());
        assert_eq!(profile.source_label(), "Picked (fab1.art)");

        let saved = SavedBoardProfile::from_profile(Some(&profile));
        let toml_str = toml::to_string(&saved).expect("serialize SavedBoardProfile");
        let parsed: SavedBoardProfile =
            toml::from_str(&toml_str).expect("deserialize SavedBoardProfile");
        assert_eq!(parsed, saved);
        assert_eq!(parsed.to_board_profile(), Some(profile));

        let cleared = SavedBoardProfile::from_profile(None);
        let cleared_toml = toml::to_string(&cleared).expect("serialize cleared SavedBoardProfile");
        let parsed_cleared: SavedBoardProfile =
            toml::from_str(&cleared_toml).expect("deserialize cleared SavedBoardProfile");
        assert!(parsed_cleared.override_none);
        assert_eq!(parsed_cleared.to_board_profile(), None);
    }
}
