//! Top-level [`Board`] container, `.gbrjob` specs, `BoardProfile`, and parse diagnostics.

use serde::{Deserialize, Serialize};

use crate::coords::{BBoxNm, PointNm};
use crate::geometry::Contour;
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

/// Reconstructed closed outer board profile and internal milled cutouts.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardProfile {
    pub outer: Contour,
    pub cutouts: Vec<Contour>,
    pub is_closed: bool,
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
