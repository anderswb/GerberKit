//! Geometry primitives, lossless contours, and `%AB%`/`%SR%` block definitions.

use serde::{Deserialize, Serialize};

use crate::aperture::ApertureId;
use crate::coords::{BBoxNm, PointNm};
use crate::layer::LayerSpan;
use crate::meta::MetaId;
use crate::transform::ApertureTransform;

/// Painter's-order polarity (`%LPD*%` vs `%LPC*%`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum Polarity {
    #[default]
    Dark,
    Clear,
}

impl Polarity {
    #[inline]
    pub const fn toggled(self) -> Self {
        match self {
            Self::Dark => Self::Clear,
            Self::Clear => Self::Dark,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum CapStyle {
    #[default]
    Round,
    Square,
}

/// Exact segment inside a lossless contour or routed slot path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ContourSegment {
    Line {
        start: PointNm,
        end: PointNm,
    },
    Arc {
        start: PointNm,
        end: PointNm,
        center: PointNm,
        clockwise: bool,
        /// Disambiguates a full 360° circle (`G75`) when `start == end`.
        full_circle: bool,
    },
}

/// Lossless closed contour preserving exact linear and circular arc segments.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Contour {
    pub segments: Vec<ContourSegment>,
}

/// Index into a layer's block definition table (`%AB%` or `%SR%`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct BlockId(pub u32);

/// Reusable sub-stream of graphical primitives defined by `%AB%` or `%SR%`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BlockDef {
    pub id: BlockId,
    /// Optional Gerber `Dnn` code for `%AB%` block apertures (`None` for `%SR%`).
    pub d_code: Option<i32>,
    pub primitives: Vec<Primitive>,
    pub bbox: Option<BBoxNm>,
}

/// Ordered graphical object on a layer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Primitive {
    pub polarity: Polarity,
    pub draw_order: u32,
    pub meta_id: MetaId,
    pub kind: PrimitiveKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PrimitiveKind {
    Flash {
        aperture_id: ApertureId,
        position: PointNm,
        transform: ApertureTransform,
    },
    TraceSegment {
        start: PointNm,
        end: PointNm,
        width_nm: i64,
        cap_style: CapStyle,
    },
    TraceArc {
        start: PointNm,
        end: PointNm,
        center: PointNm,
        clockwise: bool,
        full_circle: bool,
        width_nm: i64,
    },
    /// Lossless `G36/G37` contours (normalized via `pcb-geom` at consumer arc tolerance).
    Region { contours: Vec<Contour> },
    DrillHit {
        center: PointNm,
        finished_diameter_nm: i64,
        plated: bool,
        span: LayerSpan,
        is_backdrill: bool,
        tool_number: Option<u32>,
    },
    DrillSlot {
        path: Vec<ContourSegment>,
        width_nm: i64,
        plated: bool,
        span: LayerSpan,
        tool_number: Option<u32>,
    },
    BlockInstance {
        block_id: BlockId,
        offset: PointNm,
        transform: ApertureTransform,
        /// `true` when an `%AB%` block was flashed under `%LPC*%` (recursively toggles polarity).
        invert_polarity: bool,
    },
}
