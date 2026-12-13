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

    /// Returns `true` when this transform has only translation (no scale, mirror, or rotation).
    #[inline]
    pub fn is_pure_translation(&self) -> bool {
        self.rotation_udeg == 0
            && self.mirror == MirrorMode::None
            && (self.scale_x - 1.0).abs() < 1e-9
            && (self.scale_y - 1.0).abs() < 1e-9
    }

    /// True if this transform flips handedness (reversing arc CW/CCW and polygon winding).
    #[inline]
    pub const fn is_odd_mirror(&self) -> bool {
        self.mirror.is_odd_reflection()
    }

    /// Apply this transform (`Scale -> Mirror -> Rotate -> Translate`) to an integer-nm point.
    pub fn apply_point(&self, p: PointNm) -> PointNm {
        if self.is_identity() {
            return p;
        }
        if self.is_pure_translation() {
            return PointNm::new(
                p.x.saturating_add(self.translate_nm.x),
                p.y.saturating_add(self.translate_nm.y),
            );
        }

        let mut x = (p.x as f64) * self.scale_x;
        let mut y = (p.y as f64) * self.scale_y;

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
            let rad = ((self.rotation_udeg as f64) / 1_000_000.0).to_radians();
            let (sin, cos) = rad.sin_cos();
            let rx = x * cos - y * sin;
            let ry = x * sin + y * cos;
            x = rx;
            y = ry;
        }

        PointNm::new(
            (x.round() as i64).saturating_add(self.translate_nm.x),
            (y.round() as i64).saturating_add(self.translate_nm.y),
        )
    }

    /// Bake this transform directly into a [`crate::Layer`]'s primitives, apertures, and bbox,
    /// and record `layer.transform = *self`.
    ///
    /// Expects `layer` to currently be in its untransformed (identity) geometry state.
    pub fn bake_into_layer(&self, layer: &mut crate::Layer) {
        layer.transform = *self;
        if self.is_identity() {
            return;
        }

        let sx = self.scale_x.clamp(0.001, 1000.0);
        let sy = self.scale_y.clamp(0.001, 1000.0);
        let uniform_scale = (sx * sy).sqrt();
        let is_anisotropic = (sx - sy).abs() > 1e-6;
        let flip_winding = self.is_odd_mirror();

        if is_anisotropic {
            for ap in &mut layer.apertures {
                scale_aperture_anisotropic(&mut ap.shape, sx, sy, uniform_scale);
            }
            let block_aniso = Self {
                scale_x: sx,
                scale_y: sy,
                ..Self::default()
            };
            for block in &mut layer.blocks {
                transform_primitives(
                    &mut block.primitives,
                    &block_aniso,
                    ApertureTransform::default(),
                    true,
                    false,
                    uniform_scale,
                );
            }
        }

        let linear_tf = ApertureTransform {
            scale_ppm: if is_anisotropic {
                SCALE_ONE_PPM
            } else {
                (uniform_scale * (SCALE_ONE_PPM as f64))
                    .round()
                    .clamp(1.0, u32::MAX as f64) as u32
            },
            mirror: self.mirror,
            rotation_udeg: self.rotation_udeg,
        };

        transform_primitives(
            &mut layer.primitives,
            self,
            linear_tf,
            is_anisotropic,
            flip_winding,
            uniform_scale,
        );

        if let Some(bb) = layer.bbox {
            let corners = [
                self.apply_point(bb.min),
                self.apply_point(PointNm::new(bb.max.x, bb.min.y)),
                self.apply_point(bb.max),
                self.apply_point(PointNm::new(bb.min.x, bb.max.y)),
            ];
            let mut new_bb = crate::BBoxNm::from_point(corners[0]);
            for &c in &corners[1..] {
                new_bb = new_bb.expand_point(c);
            }
            layer.bbox = Some(new_bb);
        }
    }
}

fn linearize_arc_points(
    start: PointNm,
    end: PointNm,
    center: PointNm,
    clockwise: bool,
) -> Vec<PointNm> {
    let sx = (start.x - center.x) as f64;
    let sy = (start.y - center.y) as f64;
    let ex = (end.x - center.x) as f64;
    let ey = (end.y - center.y) as f64;
    let r = sx.hypot(sy);
    if r <= 1.0 {
        return vec![start, end];
    }
    let a0 = sy.atan2(sx);
    let a1 = ey.atan2(ex);
    let mut sweep = if start == end {
        if clockwise {
            -std::f64::consts::TAU
        } else {
            std::f64::consts::TAU
        }
    } else if clockwise {
        let mut d = a1 - a0;
        if d >= 0.0 {
            d -= std::f64::consts::TAU;
        }
        d
    } else {
        let mut d = a1 - a0;
        if d <= 0.0 {
            d += std::f64::consts::TAU;
        }
        d
    };
    if sweep.abs() < 1e-9 {
        sweep = if clockwise {
            -std::f64::consts::TAU
        } else {
            std::f64::consts::TAU
        };
    }
    let steps = ((sweep.abs() / (std::f64::consts::TAU / 36.0)).ceil() as usize).max(2);
    let mut pts = Vec::with_capacity(steps + 1);
    pts.push(start);
    for k in 1..steps {
        let a = a0 + sweep * (k as f64 / steps as f64);
        let px = (center.x as f64 + r * a.cos()).round() as i64;
        let py = (center.y as f64 + r * a.sin()).round() as i64;
        pts.push(PointNm::new(px, py));
    }
    pts.push(end);
    pts
}

fn transform_contour_segments(
    segments: &mut Vec<crate::ContourSegment>,
    tf: &LayerTransform,
    is_anisotropic: bool,
    flip_winding: bool,
) {
    if !is_anisotropic {
        for seg in segments.iter_mut() {
            match seg {
                crate::ContourSegment::Line { start, end } => {
                    *start = tf.apply_point(*start);
                    *end = tf.apply_point(*end);
                }
                crate::ContourSegment::Arc {
                    start,
                    end,
                    center,
                    clockwise,
                    ..
                } => {
                    *start = tf.apply_point(*start);
                    *end = tf.apply_point(*end);
                    *center = tf.apply_point(*center);
                    if flip_winding {
                        *clockwise = !*clockwise;
                    }
                }
            }
        }
        return;
    }

    let mut out = Vec::with_capacity(segments.len());
    for seg in segments.drain(..) {
        match seg {
            crate::ContourSegment::Line { start, end } => {
                out.push(crate::ContourSegment::Line {
                    start: tf.apply_point(start),
                    end: tf.apply_point(end),
                });
            }
            crate::ContourSegment::Arc {
                start,
                end,
                center,
                clockwise,
                ..
            } => {
                let pts = linearize_arc_points(start, end, center, clockwise);
                for win in pts.windows(2) {
                    out.push(crate::ContourSegment::Line {
                        start: tf.apply_point(win[0]),
                        end: tf.apply_point(win[1]),
                    });
                }
            }
        }
    }
    *segments = out;
}

fn transform_primitives(
    primitives: &mut Vec<crate::Primitive>,
    tf: &LayerTransform,
    linear_tf: ApertureTransform,
    is_anisotropic: bool,
    flip_winding: bool,
    uniform_scale: f64,
) {
    let scale_dim = |d: i64| -> i64 {
        if (uniform_scale - 1.0).abs() < 1e-9 {
            d
        } else {
            ((d as f64) * uniform_scale).round().max(0.0) as i64
        }
    };

    let mut extra_segments: Vec<crate::Primitive> = Vec::new();

    for prim in primitives.iter_mut() {
        match &mut prim.kind {
            crate::PrimitiveKind::Flash {
                position,
                transform,
                ..
            } => {
                *position = tf.apply_point(*position);
                if !linear_tf.is_identity() {
                    *transform = linear_tf.compose(*transform);
                }
            }
            crate::PrimitiveKind::TraceSegment {
                start,
                end,
                width_nm,
                ..
            } => {
                *start = tf.apply_point(*start);
                *end = tf.apply_point(*end);
                *width_nm = scale_dim(*width_nm);
            }
            crate::PrimitiveKind::TraceArc {
                start,
                end,
                center,
                clockwise,
                width_nm,
                full_circle,
            } => {
                if is_anisotropic {
                    let pts = linearize_arc_points(
                        *start,
                        if *full_circle { *start } else { *end },
                        *center,
                        *clockwise,
                    );
                    let w = scale_dim(*width_nm);
                    let mut iter = pts.windows(2);
                    if let Some(first) = iter.next() {
                        prim.kind = crate::PrimitiveKind::TraceSegment {
                            start: tf.apply_point(first[0]),
                            end: tf.apply_point(first[1]),
                            width_nm: w,
                            cap_style: crate::CapStyle::Round,
                        };
                        for win in iter {
                            extra_segments.push(crate::Primitive {
                                polarity: prim.polarity,
                                draw_order: prim.draw_order,
                                kind: crate::PrimitiveKind::TraceSegment {
                                    start: tf.apply_point(win[0]),
                                    end: tf.apply_point(win[1]),
                                    width_nm: w,
                                    cap_style: crate::CapStyle::Round,
                                },
                                meta_id: prim.meta_id,
                            });
                        }
                    }
                } else {
                    *start = tf.apply_point(*start);
                    *end = tf.apply_point(*end);
                    *center = tf.apply_point(*center);
                    if flip_winding {
                        *clockwise = !*clockwise;
                    }
                    *width_nm = scale_dim(*width_nm);
                }
            }
            crate::PrimitiveKind::Region { contours } => {
                for contour in contours {
                    transform_contour_segments(
                        &mut contour.segments,
                        tf,
                        is_anisotropic,
                        flip_winding,
                    );
                }
            }
            crate::PrimitiveKind::DrillHit {
                center,
                finished_diameter_nm,
                ..
            } => {
                *center = tf.apply_point(*center);
                *finished_diameter_nm = scale_dim(*finished_diameter_nm);
            }
            crate::PrimitiveKind::DrillSlot { path, width_nm, .. } => {
                transform_contour_segments(path, tf, is_anisotropic, flip_winding);
                *width_nm = scale_dim(*width_nm);
            }
            crate::PrimitiveKind::BlockInstance {
                offset, transform, ..
            } => {
                *offset = tf.apply_point(*offset);
                if !linear_tf.is_identity() {
                    *transform = linear_tf.compose(*transform);
                }
            }
        }
    }

    if !extra_segments.is_empty() {
        primitives.extend(extra_segments);
    }
}

fn scale_aperture_anisotropic(
    shape: &mut crate::ApertureShape,
    sx: f64,
    sy: f64,
    uniform_scale: f64,
) {
    let scale_opt = |opt: &mut Option<i64>, s: f64| {
        if let Some(h) = opt {
            *h = ((*h as f64) * s).round().max(0.0) as i64;
        }
    };
    match shape {
        crate::ApertureShape::Circle {
            diameter_nm,
            hole_diameter_nm,
        } => {
            *diameter_nm = ((*diameter_nm as f64) * uniform_scale).round().max(0.0) as i64;
            scale_opt(hole_diameter_nm, uniform_scale);
        }
        crate::ApertureShape::Rectangle {
            width_nm,
            height_nm,
            hole_diameter_nm,
        }
        | crate::ApertureShape::Obround {
            width_nm,
            height_nm,
            hole_diameter_nm,
        } => {
            *width_nm = ((*width_nm as f64) * sx).round().max(0.0) as i64;
            *height_nm = ((*height_nm as f64) * sy).round().max(0.0) as i64;
            scale_opt(hole_diameter_nm, uniform_scale);
        }
        crate::ApertureShape::Polygon {
            outer_diameter_nm,
            hole_diameter_nm,
            ..
        } => {
            *outer_diameter_nm = ((*outer_diameter_nm as f64) * uniform_scale)
                .round()
                .max(0.0) as i64;
            scale_opt(hole_diameter_nm, uniform_scale);
        }
        crate::ApertureShape::Macro(m) => {
            for poly in &mut m.polygons {
                for pt in &mut poly.outer {
                    pt.x = ((pt.x as f64) * sx).round() as i64;
                    pt.y = ((pt.y as f64) * sy).round() as i64;
                }
                for hole in &mut poly.holes {
                    for pt in hole {
                        pt.x = ((pt.x as f64) * sx).round() as i64;
                        pt.y = ((pt.y as f64) * sy).round() as i64;
                    }
                }
            }
        }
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

    #[test]
    fn layer_transform_bake_handles_translate_mirror_rotate_scale() {
        use crate::{
            ApertureDef, ApertureId, ApertureShape, BBoxNm, CapStyle, Layer, LayerId, LayerRole,
            MetaId, Polarity, Primitive, PrimitiveKind,
        };

        let mut layer = Layer::new(
            LayerId(0),
            "top".into(),
            "top.gbr".into(),
            LayerRole::Unknown,
        );
        layer.apertures.push(ApertureDef {
            id: ApertureId(0),
            d_code: 10,
            shape: ApertureShape::Rectangle {
                width_nm: 1_000_000,
                height_nm: 500_000,
                hole_diameter_nm: None,
            },
            meta_id: MetaId::NONE,
        });
        layer.primitives.push(Primitive {
            polarity: Polarity::Dark,
            draw_order: 0,
            meta_id: MetaId::NONE,
            kind: PrimitiveKind::Flash {
                aperture_id: ApertureId(0),
                position: PointNm::new(10_000_000, 0),
                transform: ApertureTransform::IDENTITY,
            },
        });
        layer.primitives.push(Primitive {
            polarity: Polarity::Dark,
            draw_order: 1,
            meta_id: MetaId::NONE,
            kind: PrimitiveKind::TraceArc {
                start: PointNm::new(1_000_000, 0),
                end: PointNm::new(0, 1_000_000),
                center: PointNm::ZERO,
                clockwise: false,
                full_circle: false,
                width_nm: 200_000,
            },
        });
        layer.primitives.push(Primitive {
            polarity: Polarity::Dark,
            draw_order: 2,
            meta_id: MetaId::NONE,
            kind: PrimitiveKind::TraceSegment {
                start: PointNm::ZERO,
                end: PointNm::new(5_000_000, 0),
                width_nm: 250_000,
                cap_style: CapStyle::Round,
            },
        });
        layer.bbox = Some(BBoxNm::new(
            PointNm::ZERO,
            PointNm::new(10_000_000, 1_000_000),
        ));

        // Scale 2x -> Mirror X -> Rotate +90 CCW -> Translate (5mm, -3mm)
        // (10mm, 0) -> (20mm, 0) -> (-20mm, 0) -> (0, -20mm) -> (5mm, -23mm)
        let tf = LayerTransform {
            translate_nm: PointNm::new(5_000_000, -3_000_000),
            rotation_udeg: 90_000_000,
            mirror: MirrorMode::X,
            scale_x: 2.0,
            scale_y: 2.0,
        };
        tf.bake_into_layer(&mut layer);

        assert_eq!(layer.transform, tf);
        match &layer.primitives[0].kind {
            PrimitiveKind::Flash {
                position,
                transform,
                ..
            } => {
                assert_eq!(*position, PointNm::new(5_000_000, -23_000_000));
                assert_eq!(transform.scale_ppm, 2_000_000);
                assert_eq!(transform.mirror, MirrorMode::X);
                assert_eq!(transform.rotation_udeg, 90_000_000);
            }
            _ => panic!("expected flash"),
        }
        match &layer.primitives[1].kind {
            PrimitiveKind::TraceArc {
                clockwise,
                width_nm,
                ..
            } => {
                // Odd mirror flips arc winding from CCW to CW.
                assert!(*clockwise);
                assert_eq!(*width_nm, 400_000);
            }
            _ => panic!("expected arc"),
        }
        match &layer.primitives[2].kind {
            PrimitiveKind::TraceSegment {
                start,
                end,
                width_nm,
                ..
            } => {
                assert_eq!(*start, PointNm::new(5_000_000, -3_000_000));
                assert_eq!(*end, PointNm::new(5_000_000, -13_000_000));
                assert_eq!(*width_nm, 500_000);
            }
            _ => panic!("expected trace"),
        }
    }
}
