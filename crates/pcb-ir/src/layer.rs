//! PCB stackup layer roles, spans, polarity semantics, and layer storage.

use serde::{Deserialize, Serialize};

use crate::aperture::ApertureDef;
use crate::coords::{BBoxNm, CoordinateFormat, FormatOrigin};
use crate::geometry::{BlockDef, Polarity, Primitive};
use crate::intern::SymbolId;
use crate::stats::{LayerParseStats, LegacyGerberMeta};
use crate::transform::LayerTransform;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct LayerId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Side {
    Top,
    Bottom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CopperSide {
    Top,
    Inner,
    Bottom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CopperKind {
    Signal,
    Plane,
    Mixed,
    Hatched,
}

/// Physical drill/rout layer span across 1-based copper layer indices.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum LayerSpan {
    ThroughHole,
    Blind { from: u16, to: u16 },
    Buried { from: u16, to: u16 },
    Backdrill { from: u16, to: u16 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DrillLayerKind {
    Drill,
    Rout,
    Mixed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DrawingKind {
    DrillMap,
    Fabrication,
    Assembly,
    Mechanical,
    Array,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum LayerRole {
    Copper {
        index: u16,
        side: CopperSide,
        kind: Option<CopperKind>,
    },
    SolderMask {
        side: Side,
        index: u8,
    },
    Silkscreen {
        side: Side,
        index: u8,
    },
    Paste {
        side: Side,
    },
    Component {
        side: Side,
        layer_index: u16,
    },
    Outline {
        edge_plated: bool,
    },
    /// Internal milled cutouts, slots, or routed tabs separated from the outer board profile.
    Cutout,
    /// Mechanical / routing / copper keep-out boundary (non-profile).
    KeepOut,
    VScore {
        side: Option<Side>,
    },
    Drill {
        plated: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        mixed_plating: bool,
        span: LayerSpan,
        kind: DrillLayerKind,
    },
    Drawing(DrawingKind),
    Unknown,
}

impl LayerRole {
    /// Returns `true` if intentional `C,0` strokes/pins should render as cosmetic hairlines.
    #[inline]
    pub const fn uses_cosmetic_zero_width(self) -> bool {
        matches!(
            self,
            Self::Outline { .. }
                | Self::Cutout
                | Self::KeepOut
                | Self::Component { .. }
                | Self::VScore { .. }
        )
    }

    /// Returns `true` if this layer represents physical imaging material (copper/mask/silk/paste).
    #[inline]
    pub const fn is_physical_imaging_layer(self) -> bool {
        matches!(
            self,
            Self::Copper { .. }
                | Self::SolderMask { .. }
                | Self::Silkscreen { .. }
                | Self::Paste { .. }
        )
    }
}

/// Semantic fabrication polarity of drawn dark coverage (`.gbrjob` / `%TF.FilePolarity`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum FilePolarity {
    #[default]
    Positive,
    Negative,
}

/// Visual display configuration for a layer in the UI/renderer.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct LayerDisplay {
    pub color_rgb: [u8; 3],
    pub opacity: f32,
    pub visible: bool,
    /// When `true` on a negative solder mask layer, display resist film (`1 - coverage`) clipped to `BoardProfile`.
    pub render_mask_film: bool,
    /// Arbitrary per-layer visual polarity inversion (renders dark as clear and vice versa
    /// within the board/layer bounds). Orthogonal to `file_polarity`.
    #[serde(default)]
    pub inverted: bool,
}

impl Default for LayerDisplay {
    fn default() -> Self {
        Self {
            color_rgb: [220, 180, 60],
            opacity: 0.85,
            visible: true,
            render_mask_film: false,
            inverted: false,
        }
    }
}

/// Single parsed layer in the board stackup.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Layer {
    pub id: LayerId,
    pub name: String,
    pub source_filename: String,
    pub role: LayerRole,
    /// Legacy Gerber graphics-state polarity (`%IPPOS*%` = `Dark`, `%IPNEG*%` = `Clear`).
    pub image_polarity: Polarity,
    /// Semantic material polarity (`Positive` = presence, `Negative` = absence/clearance).
    pub file_polarity: FilePolarity,
    pub display: LayerDisplay,
    pub apertures: Vec<ApertureDef>,
    pub blocks: Vec<BlockDef>,
    pub primitives: Vec<Primitive>,
    pub bbox: Option<BBoxNm>,
    pub same_coordinates_id: Option<SymbolId>,
    #[serde(default)]
    pub source_format: Option<(CoordinateFormat, FormatOrigin)>,
    #[serde(default)]
    pub transform: LayerTransform,
    #[serde(default)]
    pub parse_stats: Option<LayerParseStats>,
    #[serde(default)]
    pub legacy_meta: Option<LegacyGerberMeta>,
}

impl Layer {
    pub fn new(id: LayerId, name: String, source_filename: String, role: LayerRole) -> Self {
        Self {
            id,
            name,
            source_filename,
            role,
            image_polarity: Polarity::Dark,
            file_polarity: FilePolarity::Positive,
            display: LayerDisplay::default(),
            apertures: Vec::new(),
            blocks: Vec::new(),
            primitives: Vec::new(),
            bbox: None,
            same_coordinates_id: None,
            source_format: None,
            transform: LayerTransform::default(),
            parse_stats: None,
            legacy_meta: None,
        }
    }
}
