//! Integer nanometer (`i64`) coordinate primitives and bounding boxes.

use serde::{Deserialize, Serialize};

/// 1 micrometer in nanometers.
pub const UM_NM: i64 = 1_000;
/// 1 millimeter in nanometers.
pub const MM_NM: i64 = 1_000_000;
/// 1 mil (0.001 inch) in nanometers.
pub const MIL_NM: i64 = 25_400;
/// 1 inch in nanometers.
pub const INCH_NM: i64 = 25_400_000;

/// 2D point stored in exact integer nanometers (`1 nm` resolution).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct PointNm {
    pub x: i64,
    pub y: i64,
}

impl PointNm {
    pub const ZERO: Self = Self { x: 0, y: 0 };

    #[inline]
    pub const fn new(x: i64, y: i64) -> Self {
        Self { x, y }
    }

    /// Exact squared Euclidean distance in `i128` (nm²), avoiding `i64` overflow.
    #[inline]
    pub fn dist_sq(self, other: Self) -> i128 {
        let dx = i128::from(self.x) - i128::from(other.x);
        let dy = i128::from(self.y) - i128::from(other.y);
        dx * dx + dy * dy
    }

    /// Rebase this point relative to an `i64` origin before converting to `f32` GPU space.
    #[inline]
    pub fn rebase_to_f32(self, origin: Self) -> [f32; 2] {
        [(self.x - origin.x) as f32, (self.y - origin.y) as f32]
    }
}

/// Axis-aligned bounding box in integer nanometers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct BBoxNm {
    pub min: PointNm,
    pub max: PointNm,
}

impl BBoxNm {
    #[inline]
    pub const fn new(min: PointNm, max: PointNm) -> Self {
        Self { min, max }
    }

    #[inline]
    pub const fn from_point(p: PointNm) -> Self {
        Self { min: p, max: p }
    }

    #[inline]
    pub fn width(self) -> i128 {
        i128::from(self.max.x) - i128::from(self.min.x)
    }

    #[inline]
    pub fn height(self) -> i128 {
        i128::from(self.max.y) - i128::from(self.min.y)
    }

    #[inline]
    pub fn center(self) -> PointNm {
        let cx = (i128::from(self.min.x) + i128::from(self.max.x)) / 2;
        let cy = (i128::from(self.min.y) + i128::from(self.max.y)) / 2;
        PointNm::new(cx as i64, cy as i64)
    }

    #[inline]
    pub fn union(self, other: Self) -> Self {
        Self {
            min: PointNm::new(self.min.x.min(other.min.x), self.min.y.min(other.min.y)),
            max: PointNm::new(self.max.x.max(other.max.x), self.max.y.max(other.max.y)),
        }
    }

    #[inline]
    pub fn expand_point(self, p: PointNm) -> Self {
        Self {
            min: PointNm::new(self.min.x.min(p.x), self.min.y.min(p.y)),
            max: PointNm::new(self.max.x.max(p.x), self.max.y.max(p.y)),
        }
    }

    #[inline]
    pub fn expand_by(self, margin_nm: i64) -> Self {
        Self {
            min: PointNm::new(
                self.min.x.saturating_sub(margin_nm),
                self.min.y.saturating_sub(margin_nm),
            ),
            max: PointNm::new(
                self.max.x.saturating_add(margin_nm),
                self.max.y.saturating_add(margin_nm),
            ),
        }
    }

    #[inline]
    pub fn contains_point(self, p: PointNm) -> bool {
        p.x >= self.min.x && p.x <= self.max.x && p.y >= self.min.y && p.y <= self.max.y
    }
}

/// Physical coordinate units used by Gerber / Excellon / IPC-356 source files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CoordUnits {
    Millimeters,
    Inches,
}

/// Zero-suppression mode for fixed-point Gerber / Excellon coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ZeroSuppression {
    None,
    Leading,
    Trailing,
}

/// Unified coordinate format shared across Gerber (`%MO`/`%FS`) and Excellon/XNC drill files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CoordinateFormat {
    pub units: CoordUnits,
    pub integer_digits: u8,
    pub decimal_digits: u8,
    pub zero_suppression: ZeroSuppression,
}

impl CoordinateFormat {
    /// Concise display label such as `"IN 2:5 LZ"`, `"MM 3:3 TZ"`, or `"IN 2:4 None"`.
    pub fn short_label(&self) -> String {
        let u = match self.units {
            CoordUnits::Millimeters => "MM",
            CoordUnits::Inches => "IN",
        };
        let zs = match self.zero_suppression {
            ZeroSuppression::None => "None",
            ZeroSuppression::Leading => "LZ",
            ZeroSuppression::Trailing => "TZ",
        };
        format!("{u} {}:{} {zs}", self.integer_digits, self.decimal_digits)
    }
}

/// How a layer's [`CoordinateFormat`] was determined during import.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FormatOrigin {
    FileHeader,
    CompanionParam,
    AutoBBox,
    UserOverride,
}

/// Convert millimeters (`f64`) to rounded nanometers (`i64`).
#[inline]
pub fn mm_to_nm(mm: f64) -> i64 {
    (mm * (MM_NM as f64)).round() as i64
}

/// Convert inches (`f64`) to rounded nanometers (`i64`).
#[inline]
pub fn inch_to_nm(inches: f64) -> i64 {
    (inches * (INCH_NM as f64)).round() as i64
}

/// Convert nanometers (`i64`) to millimeters (`f64`).
#[inline]
pub fn nm_to_mm(nm: i64) -> f64 {
    (nm as f64) / (MM_NM as f64)
}

/// Convert nanometers (`i64`) to mils (`f64`).
#[inline]
pub fn nm_to_mil(nm: i64) -> f64 {
    (nm as f64) / (MIL_NM as f64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unit_conversions_are_exact() {
        assert_eq!(mm_to_nm(1.0), 1_000_000);
        assert_eq!(inch_to_nm(0.001), 25_400);
        assert!((nm_to_mil(25_400) - 1.0).abs() < 1e-12);
        assert!((nm_to_mm(1_000_000) - 1.0).abs() < 1e-12);
    }

    #[test]
    fn far_origin_dist_sq_does_not_overflow() {
        let a = PointNm::new(1_000_000_000_000, 0);
        let b = PointNm::new(2_000_000_000_000, 0);
        assert_eq!(
            a.dist_sq(b),
            1_000_000_000_000_i128 * 1_000_000_000_000_i128
        );
    }
}
