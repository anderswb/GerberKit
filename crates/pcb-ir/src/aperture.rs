//! Standard Gerber apertures and resolved `%AM%` aperture macro geometry.

use serde::{Deserialize, Serialize};

use crate::coords::PointNm;
use crate::intern::SymbolId;
use crate::meta::MetaId;

/// Internal sequential aperture index within a [`Layer`](crate::Layer).
///
/// Decoupled from raw Gerber `Dnn` codes so legacy files redefining `Dnn`
/// mid-file never corrupt earlier flashes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ApertureId(pub u32);

/// Resolved integer-nanometer polygon with outer ring and interior holes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolygonNm {
    pub outer: Vec<PointNm>,
    pub holes: Vec<Vec<PointNm>>,
}

/// Self-contained local-space geometry produced by evaluating an `%AM%` macro
/// (with internal `exposure == 0` cutouts already boolean-resolved).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MacroGeometry {
    pub template_name: SymbolId,
    pub polygons: Vec<PolygonNm>,
}

/// Shape definition of an aperture centered on its origin `(0, 0)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ApertureShape {
    Circle {
        diameter_nm: i64,
        hole_diameter_nm: Option<i64>,
    },
    Rectangle {
        width_nm: i64,
        height_nm: i64,
        hole_diameter_nm: Option<i64>,
    },
    Obround {
        width_nm: i64,
        height_nm: i64,
        hole_diameter_nm: Option<i64>,
    },
    Polygon {
        outer_diameter_nm: i64,
        vertices: u16,
        /// Starting vertex rotation in microdegrees CCW.
        rotation_udeg: i32,
        hole_diameter_nm: Option<i64>,
    },
    Macro(MacroGeometry),
}

impl ApertureShape {
    /// Returns `true` if this aperture has zero imaging area (e.g. `%ADD10C,0*%`).
    pub fn is_zero_size(&self) -> bool {
        match self {
            Self::Circle { diameter_nm, .. } => *diameter_nm <= 0,
            Self::Rectangle {
                width_nm,
                height_nm,
                ..
            }
            | Self::Obround {
                width_nm,
                height_nm,
                ..
            } => *width_nm <= 0 || *height_nm <= 0,
            Self::Polygon {
                outer_diameter_nm, ..
            } => *outer_diameter_nm <= 0,
            Self::Macro(m) => m.polygons.is_empty(),
        }
    }
}

/// Aperture definition stored in a layer's aperture table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApertureDef {
    pub id: ApertureId,
    /// Original Gerber `Dnn` number (or Excellon tool number).
    pub d_code: i32,
    pub shape: ApertureShape,
    /// Aperture-level `%TA` metadata inherited by objects created with this aperture.
    pub meta_id: MetaId,
}
