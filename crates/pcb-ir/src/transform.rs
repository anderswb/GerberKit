//! Exact Gerber aperture & block transformations (`LS` -> `LM` -> `LR`, Ucamco §4.9).

use serde::{Deserialize, Serialize};

use crate::coords::PointNm;

/// Mirroring mode (`%LM%`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum MirrorMode {
    #[default]
    None,
    /// Mirror left-to-right (negate X).
    X,
    /// Mirror top-to-bottom (negate Y).
    Y,
    /// Mirror both axes (negate X and Y, equivalent to 180° rotation).
    XY,
}

impl MirrorMode {
    /// Returns `true` for odd-parity reflections (`X` or `Y`) which reverse triangle/arc winding.
    #[inline]
    pub const fn is_odd_reflection(self) -> bool {
        matches!(self, Self::X | Self::Y)
    }
}

/// Gerber object transformation applied around `(0, 0)` in exact Ucamco order:
/// **Scale (`LS`) → Mirror (`LM`) → Rotate (`LR`)**, followed by translation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ApertureTransform {
    /// Scale factor in parts-per-million (`1_000_000` = `1.0x`).
    pub scale_ppm: u32,
    /// Mirror mode (`%LM%`).
    pub mirror: MirrorMode,
    /// Counter-clockwise rotation in microdegrees (`90_000_000` = `90.0°`).
    pub rotation_udeg: i32,
}

pub const SCALE_ONE_PPM: u32 = 1_000_000;
const FULL_CIRCLE_UDEG: i64 = 360_000_000;
const HALF_CIRCLE_UDEG: i64 = 180_000_000;

impl Default for ApertureTransform {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl ApertureTransform {
    pub const IDENTITY: Self = Self {
        scale_ppm: SCALE_ONE_PPM,
        mirror: MirrorMode::None,
        rotation_udeg: 0,
    };

    #[inline]
    pub const fn is_identity(self) -> bool {
        self.scale_ppm == SCALE_ONE_PPM
            && matches!(self.mirror, MirrorMode::None)
            && self.rotation_udeg == 0
    }

    #[inline]
    pub fn scale_f64(self) -> f64 {
        (self.scale_ppm as f64) / (SCALE_ONE_PPM as f64)
    }

    #[inline]
    pub fn rotation_radians(self) -> f64 {
        ((self.rotation_udeg as f64) / 1_000_000.0).to_radians()
    }

    /// True if this transform flips handedness (reversing `TraceArc` CW/CCW and triangle winding).
    #[inline]
    pub const fn is_odd_mirror(self) -> bool {
        self.mirror.is_odd_reflection()
    }

    /// Canonicalize `(Mirror::Y, θ)` -> `(Mirror::X, θ + 180°)` and
    /// `(Mirror::XY, θ)` -> `(Mirror::None, θ + 180°)` with angle in `[0, 360°)`.
    #[inline]
    pub fn canonicalize(self) -> Self {
        let (mirror, extra_rot) = match self.mirror {
            MirrorMode::None => (MirrorMode::None, 0),
            MirrorMode::X => (MirrorMode::X, 0),
            MirrorMode::Y => (MirrorMode::X, HALF_CIRCLE_UDEG),
            MirrorMode::XY => (MirrorMode::None, HALF_CIRCLE_UDEG),
        };
        let rot = (i64::from(self.rotation_udeg) + extra_rot).rem_euclid(FULL_CIRCLE_UDEG) as i32;
        Self {
            scale_ppm: self.scale_ppm,
            mirror,
            rotation_udeg: rot,
        }
    }

    /// Compose `self` (outer) after `inner`: computes the linear part of `T_outer ∘ T_inner`.
    ///
    /// Respects non-commutativity of reflection and rotation: `R(a) · M_x = M_x · R(-a)`.
    pub fn compose(self, inner: Self) -> Self {
        let a = self.canonicalize();
        let b = inner.canonicalize();

        let scale_ppm = ((u64::from(a.scale_ppm) * u64::from(b.scale_ppm)
            + (SCALE_ONE_PPM as u64 / 2))
            / u64::from(SCALE_ONE_PPM))
        .min(u64::from(u32::MAX)) as u32;

        // a = R(θa) · M_a, b = R(θb) · M_b where M_* ∈ {I, M_x}
        // R(θa) · M_a · R(θb) · M_b:
        //   if M_a == I:    R(θa + θb) · M_b
        //   if M_a == M_x:  R(θa) · M_x · R(θb) · M_b = R(θa - θb) · (M_x · M_b)
        let (mirror, rot_i64) = match (a.mirror, b.mirror) {
            (MirrorMode::None, mb) => (mb, i64::from(a.rotation_udeg) + i64::from(b.rotation_udeg)),
            (MirrorMode::X, MirrorMode::None) => (
                MirrorMode::X,
                i64::from(a.rotation_udeg) - i64::from(b.rotation_udeg),
            ),
            (MirrorMode::X, MirrorMode::X) => (
                MirrorMode::None,
                i64::from(a.rotation_udeg) - i64::from(b.rotation_udeg),
            ),
            _ => unreachable!("canonicalized mirror is only None or X"),
        };

        Self {
            scale_ppm,
            mirror,
            rotation_udeg: rot_i64.rem_euclid(FULL_CIRCLE_UDEG) as i32,
        }
    }

    /// Apply linear part (`LS` -> `LM` -> `LR`) around `(0, 0)` to a nanometer point.
    pub fn apply_point(self, p: PointNm) -> PointNm {
        if self.is_identity() {
            return p;
        }
        let s = self.scale_f64();
        let mut x = (p.x as f64) * s;
        let mut y = (p.y as f64) * s;

        match self.mirror {
            MirrorMode::None => {}
            MirrorMode::X => x = -x,
            MirrorMode::Y => y = -y,
            MirrorMode::XY => {
                x = -x;
                y = -y;
            }
        }

        if self.rotation_udeg != 0 {
            let (sin, cos) = self.rotation_radians().sin_cos();
            let rx = x * cos - y * sin;
            let ry = x * sin + y * cos;
            x = rx;
            y = ry;
        }

        PointNm::new(x.round() as i64, y.round() as i64)
    }

    /// Apply full affine transform (`LS` -> `LM` -> `LR` + `offset`) to a nanometer point.
    #[inline]
    pub fn apply_point_with_offset(self, p: PointNm, offset: PointNm) -> PointNm {
        let lp = self.apply_point(p);
        PointNm::new(lp.x.saturating_add(offset.x), lp.y.saturating_add(offset.y))
    }

    /// Scale a scalar dimension (diameter/width) by `%LS%`.
    #[inline]
    pub fn scale_dim(self, dim_nm: i64) -> i64 {
        if self.scale_ppm == SCALE_ONE_PPM {
            return dim_nm;
        }
        ((i128::from(dim_nm) * i128::from(self.scale_ppm) + (SCALE_ONE_PPM as i128 / 2))
            / i128::from(SCALE_ONE_PPM)) as i64
    }
}

/// Non-destructive user-applied per-layer geometric transform.
///
/// Applied in order: Scale -> Mirror -> Rotate (around layer origin) -> Translate.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct LayerTransform {
    /// Translation in integer nanometers.
    pub translate_nm: PointNm,
    /// Rotation in microdegrees CCW (UI offers 0/90/180/270 presets + free angle).
    pub rotation_udeg: i32,
    /// Mirror mode (`None`, `X`, `Y`, `XY`).
    pub mirror: MirrorMode,
    /// Independent X scale factor (default `1.0`, range `0.001..=1000.0`).
    pub scale_x: f64,
    /// Independent Y scale factor (default `1.0`, range `0.001..=1000.0`).
    pub scale_y: f64,
}

impl Default for LayerTransform {
    fn default() -> Self {
        Self {
            translate_nm: PointNm::ZERO,
            rotation_udeg: 0,
            mirror: MirrorMode::None,
            scale_x: 1.0,
            scale_y: 1.0,
        }
    }
}

impl LayerTransform {
    /// Returns `true` when this transform is the identity transform.
    #[inline]
    pub fn is_identity(&self) -> bool {
        self.translate_nm == PointNm::ZERO
            && self.rotation_udeg == 0
            && self.mirror == MirrorMode::None
            && (self.scale_x - 1.0).abs() < 1e-9
            && (self.scale_y - 1.0).abs() < 1e-9
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mirror_before_rotate_matches_ucamco() {
        // Point (10, 0) -> Mirror X -> (-10, 0) -> Rotate +90 CCW -> (0, -10)
        let t = ApertureTransform {
            scale_ppm: SCALE_ONE_PPM,
            mirror: MirrorMode::X,
            rotation_udeg: 90_000_000,
        };
        let out = t.apply_point(PointNm::new(10_000, 0));
        assert_eq!(out, PointNm::new(0, -10_000));
    }

    #[test]
    fn compose_matches_sequential_application() {
        let inner = ApertureTransform {
            scale_ppm: 800_000,
            mirror: MirrorMode::Y,
            rotation_udeg: 30_000_000,
        };
        let outer = ApertureTransform {
            scale_ppm: 1_250_000,
            mirror: MirrorMode::X,
            rotation_udeg: 45_000_000,
        };
        let p = PointNm::new(1_234_000, -567_000);
        let seq = outer.apply_point(inner.apply_point(p));
        let comp = outer.compose(inner).apply_point(p);
        assert!((seq.x - comp.x).abs() <= 2);
        assert!((seq.y - comp.y).abs() <= 2);
        assert!(!outer.compose(inner).is_odd_mirror());
    }
}
