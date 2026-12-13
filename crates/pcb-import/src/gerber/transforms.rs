//! Modal legacy RS-274X image transforms (`%MI`, `%SF`, `%OF`, `%AS`, `%IR`, `%RO`, `%IO`,
//! `%IJ`, `%KO`) and rectangular aperture hole lowering (`#84`).

use pcb_geom::{boolean_diff_polygons, regular_polygon_ring, simplify_ring};
use pcb_ir::transform::SCALE_ONE_PPM;
use pcb_ir::{
    ApertureShape, ApertureTransform, Contour, ContourSegment, MacroGeometry, MirrorMode, PointNm,
    Polarity, PolygonNm, Primitive, PrimitiveKind, SymbolId,
};

/// Modal legacy Chapter 8 image transform state (`%MI` -> `%SF` -> `%OF` -> `%IR`/`%RO` -> `%AS`).
#[derive(Debug, Clone, Copy)]
pub(super) struct LegacyImageTransform {
    pub mirror_a: bool,
    pub mirror_b: bool,
    pub scale_a: f64,
    pub scale_b: f64,
    pub offset_a_nm: i64,
    pub offset_b_nm: i64,
    pub ir_deg: i32,
    pub ro_deg: f64,
    pub swap_axes: bool,
}

impl Default for LegacyImageTransform {
    fn default() -> Self {
        Self {
            mirror_a: false,
            mirror_b: false,
            scale_a: 1.0,
            scale_b: 1.0,
            offset_a_nm: 0,
            offset_b_nm: 0,
            ir_deg: 0,
            ro_deg: 0.0,
            swap_axes: false,
        }
    }
}

impl LegacyImageTransform {
    pub fn is_identity(&self) -> bool {
        !self.mirror_a
            && !self.mirror_b
            && (self.scale_a - 1.0).abs() < 1e-12
            && (self.scale_b - 1.0).abs() < 1e-12
            && self.offset_a_nm == 0
            && self.offset_b_nm == 0
            && self.ir_deg.rem_euclid(360) == 0
            && self.ro_deg.abs() < 1e-9
            && !self.swap_axes
    }

    pub fn is_uniform_scale(&self) -> bool {
        (self.scale_a - self.scale_b).abs() < 1e-9
    }

    pub fn is_odd_mirror(&self) -> bool {
        self.mirror_a ^ self.mirror_b ^ self.swap_axes
    }

    /// Apply full modal transform (`MI -> SF -> OF -> IR/RO -> AS`) to a coordinate point.
    pub fn apply_point(&self, p: PointNm) -> PointNm {
        if self.is_identity() {
            return p;
        }
        let mut a = p.x as f64;
        let mut b = p.y as f64;
        if self.mirror_a {
            a = -a;
        }
        if self.mirror_b {
            b = -b;
        }
        a *= self.scale_a;
        b *= self.scale_b;
        a += self.offset_a_nm as f64;
        b += self.offset_b_nm as f64;
        (a, b) = self.apply_rotation(a, b);
        if self.swap_axes {
            std::mem::swap(&mut a, &mut b);
        }
        PointNm::new(a.round() as i64, b.round() as i64)
    }

    /// Apply linear part only (`MI -> SF -> IR/RO -> AS`, no `%OF` translation) to a local vector.
    pub fn apply_linear(&self, p: PointNm) -> PointNm {
        let mut a = p.x as f64;
        let mut b = p.y as f64;
        if self.mirror_a {
            a = -a;
        }
        if self.mirror_b {
            b = -b;
        }
        a *= self.scale_a;
        b *= self.scale_b;
        (a, b) = self.apply_rotation(a, b);
        if self.swap_axes {
            std::mem::swap(&mut a, &mut b);
        }
        PointNm::new(a.round() as i64, b.round() as i64)
    }

    fn apply_rotation(&self, a: f64, b: f64) -> (f64, f64) {
        let (mut ra, mut rb) = match self.ir_deg.rem_euclid(360) {
            90 => (-b, a),
            180 => (-a, -b),
            270 => (b, -a),
            _ => (a, b),
        };
        if self.ro_deg.abs() > 1e-9 {
            let (sin, cos) = self.ro_deg.to_radians().sin_cos();
            let na = ra * cos - rb * sin;
            let nb = ra * sin + rb * cos;
            ra = na;
            rb = nb;
        }
        (ra, rb)
    }

    /// Convert linear part (`MI -> SF -> IR/RO -> AS`) into an [`ApertureTransform`]
    /// when `scale_a == scale_b`. Returns `None` for anisotropic `%SF`.
    pub fn uniform_aperture_transform(&self) -> Option<ApertureTransform> {
        if !self.is_uniform_scale() {
            return None;
        }
        let scale_ppm = (self.scale_a.abs() * (SCALE_ONE_PPM as f64))
            .round()
            .clamp(1.0, u32::MAX as f64) as u32;
        let mirror = match (self.mirror_a, self.mirror_b) {
            (false, false) => MirrorMode::None,
            (true, false) => MirrorMode::X,
            (false, true) => MirrorMode::Y,
            (true, true) => MirrorMode::XY,
        };
        let t_mi = ApertureTransform {
            scale_ppm,
            mirror,
            rotation_udeg: 0,
        };
        let total_rot_deg = f64::from(self.ir_deg) + self.ro_deg;
        let rot_udeg =
            ((total_rot_deg * 1_000_000.0).round() as i64).rem_euclid(360_000_000) as i32;
        let t_rot = ApertureTransform {
            scale_ppm: SCALE_ONE_PPM,
            mirror: MirrorMode::None,
            rotation_udeg: rot_udeg,
        };
        let mut res = t_rot.compose(t_mi);
        if self.swap_axes {
            // (x, y) -> (y, x) is MirrorMode::X followed by +270 deg CCW rotation.
            let t_as = ApertureTransform {
                scale_ppm: SCALE_ONE_PPM,
                mirror: MirrorMode::X,
                rotation_udeg: 270_000_000,
            };
            res = t_as.compose(res);
        }
        Some(res)
    }

    /// Scale a scalar stroke width under `%SF` (exact when uniform, geometric mean when anisotropic).
    pub fn scale_stroke_width(&self, width_nm: i64) -> i64 {
        let factor = if self.is_uniform_scale() {
            self.scale_a.abs()
        } else {
            (self.scale_a.abs() * self.scale_b.abs()).sqrt()
        };
        ((width_nm as f64) * factor).round() as i64
    }
}

/// `%IJ` Image Justify mode for a single axis (A or B).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum ImageJustifyAxis {
    #[default]
    None,
    LowerLeft,
    Center,
    Offset(i64),
}

/// Deferred bbox-relative `%KO` knockout placeholder to be filled once dark-object bbox is known.
#[derive(Debug, Clone, Copy)]
pub(super) struct PendingBBoxKnockout {
    pub prim_index: usize,
    pub polarity: Polarity,
    pub border_nm: i64,
}

/// Build a closed rectangular [`Contour`] from `(x0, y0)` to `(x1, y1)`.
pub(super) fn rect_contour(x0: i64, y0: i64, x1: i64, y1: i64) -> Contour {
    let pts = [
        PointNm::new(x0, y0),
        PointNm::new(x1, y0),
        PointNm::new(x1, y1),
        PointNm::new(x0, y1),
    ];
    Contour {
        segments: vec![
            ContourSegment::Line {
                start: pts[0],
                end: pts[1],
            },
            ContourSegment::Line {
                start: pts[1],
                end: pts[2],
            },
            ContourSegment::Line {
                start: pts[2],
                end: pts[3],
            },
            ContourSegment::Line {
                start: pts[3],
                end: pts[0],
            },
        ],
    }
}

/// Translate every top-level primitive in `prims` by `(dx, dy)` nanometers (`%IO`, `%IJ`).
pub(super) fn translate_primitives(prims: &mut [Primitive], dx: i64, dy: i64) {
    if dx == 0 && dy == 0 {
        return;
    }
    let shift = |p: &mut PointNm| {
        p.x = p.x.saturating_add(dx);
        p.y = p.y.saturating_add(dy);
    };
    for prim in prims {
        match &mut prim.kind {
            PrimitiveKind::Flash { position, .. } => shift(position),
            PrimitiveKind::TraceSegment { start, end, .. } => {
                shift(start);
                shift(end);
            }
            PrimitiveKind::TraceArc {
                start, end, center, ..
            } => {
                shift(start);
                shift(end);
                shift(center);
            }
            PrimitiveKind::Region { contours } => {
                for c in contours {
                    for seg in &mut c.segments {
                        match seg {
                            ContourSegment::Line { start, end } => {
                                shift(start);
                                shift(end);
                            }
                            ContourSegment::Arc {
                                start, end, center, ..
                            } => {
                                shift(start);
                                shift(end);
                                shift(center);
                            }
                        }
                    }
                }
            }
            PrimitiveKind::DrillHit { center, .. } => shift(center),
            PrimitiveKind::DrillSlot { path, .. } => {
                for seg in path {
                    match seg {
                        ContourSegment::Line { start, end } => {
                            shift(start);
                            shift(end);
                        }
                        ContourSegment::Arc {
                            start, end, center, ..
                        } => {
                            shift(start);
                            shift(end);
                            shift(center);
                        }
                    }
                }
            }
            PrimitiveKind::BlockInstance { offset, .. } => shift(offset),
        }
    }
}

/// Lower a standard Gerber aperture (`C`, `R`, `O`, `P`) with a two-parameter rectangular hole
/// (`hx_nm > 0`, `hy_nm > 0`) directly into `ApertureShape::Macro(MacroGeometry)` (`#84`).
pub(super) fn lower_rect_hole_to_macro(
    outer_ring: &[PointNm],
    hx_nm: i64,
    hy_nm: i64,
    template_name: SymbolId,
) -> ApertureShape {
    let outer_polys = simplify_ring(outer_ring).unwrap_or_default();
    let half_x = hx_nm / 2;
    let half_y = hy_nm / 2;
    let hole_ring = [
        PointNm::new(-half_x, -half_y),
        PointNm::new(half_x, -half_y),
        PointNm::new(half_x, half_y),
        PointNm::new(-half_x, half_y),
    ];
    let polygons = if let Ok(hole_polys) = simplify_ring(&hole_ring) {
        boolean_diff_polygons(&outer_polys, &hole_polys).unwrap_or(outer_polys)
    } else {
        outer_polys
    };
    ApertureShape::Macro(MacroGeometry {
        template_name,
        polygons,
    })
}

/// Generate a circular polygon ring centered at `(0, 0)` with diameter `diameter_nm`.
pub(super) fn circle_ring_nm(diameter_nm: i64) -> Vec<PointNm> {
    let r = (diameter_nm as f64) * 0.5;
    if r <= 0.0 {
        return Vec::new();
    }
    let tol = 250.0_f64;
    let cos_half = (1.0 - tol / r.max(1.0)).clamp(-1.0, 1.0);
    let max_step = (2.0 * cos_half.acos()).max(1e-3);
    let steps = ((std::f64::consts::TAU / max_step).ceil() as usize).clamp(16, 128);
    let mut ring = Vec::with_capacity(steps);
    for i in 0..steps {
        let ang = std::f64::consts::TAU * (i as f64) / (steps as f64);
        let (sin, cos) = ang.sin_cos();
        ring.push(PointNm::new(
            (r * cos).round() as i64,
            (r * sin).round() as i64,
        ));
    }
    ring
}

/// Generate a rectangular polygon ring centered at `(0, 0)`.
pub(super) fn rect_ring_nm(width_nm: i64, height_nm: i64) -> Vec<PointNm> {
    if width_nm <= 0 || height_nm <= 0 {
        return Vec::new();
    }
    let hx = width_nm / 2;
    let hy = height_nm / 2;
    vec![
        PointNm::new(-hx, -hy),
        PointNm::new(hx, -hy),
        PointNm::new(hx, hy),
        PointNm::new(-hx, hy),
    ]
}

/// Generate an obround (stadium) polygon ring centered at `(0, 0)`.
pub(super) fn obround_ring_nm(width_nm: i64, height_nm: i64) -> Vec<PointNm> {
    if width_nm <= 0 || height_nm <= 0 {
        return Vec::new();
    }
    if width_nm == height_nm {
        return circle_ring_nm(width_nm);
    }
    let r = (width_nm.min(height_nm) as f64) * 0.5;
    let tol = 250.0_f64;
    let cos_half = (1.0 - tol / r.max(1.0)).clamp(-1.0, 1.0);
    let max_step = (2.0 * cos_half.acos()).max(1e-3);
    let semi_steps = ((std::f64::consts::PI / max_step).ceil() as usize).clamp(8, 64);

    let mut ring = Vec::with_capacity((semi_steps + 1) * 2);
    if width_nm > height_nm {
        // Horizontal obround: right semicircle centered at (+dx, 0), left at (-dx, 0)
        let dx = ((width_nm - height_nm) as f64) * 0.5;
        for i in 0..=semi_steps {
            let ang = -std::f64::consts::FRAC_PI_2
                + std::f64::consts::PI * (i as f64) / (semi_steps as f64);
            let (sin, cos) = ang.sin_cos();
            ring.push(PointNm::new(
                (dx + r * cos).round() as i64,
                (r * sin).round() as i64,
            ));
        }
        for i in 0..=semi_steps {
            let ang = std::f64::consts::FRAC_PI_2
                + std::f64::consts::PI * (i as f64) / (semi_steps as f64);
            let (sin, cos) = ang.sin_cos();
            ring.push(PointNm::new(
                (-dx + r * cos).round() as i64,
                (r * sin).round() as i64,
            ));
        }
    } else {
        // Vertical obround: top semicircle centered at (0, +dy), bottom at (0, -dy)
        let dy = ((height_nm - width_nm) as f64) * 0.5;
        for i in 0..=semi_steps {
            let ang = std::f64::consts::PI * (i as f64) / (semi_steps as f64);
            let (sin, cos) = ang.sin_cos();
            ring.push(PointNm::new(
                (r * cos).round() as i64,
                (dy + r * sin).round() as i64,
            ));
        }
        for i in 0..=semi_steps {
            let ang =
                std::f64::consts::PI + std::f64::consts::PI * (i as f64) / (semi_steps as f64);
            let (sin, cos) = ang.sin_cos();
            ring.push(PointNm::new(
                (r * cos).round() as i64,
                (-dy + r * sin).round() as i64,
            ));
        }
    }
    ring
}

/// Convert any [`ApertureShape`] into local-space polygons and apply `ap_tf` followed by
/// `legacy_tf.apply_linear` — used when `%SF` has non-uniform A/B scale (`scale_a != scale_b`).
pub(super) fn bake_anisotropic_aperture(
    shape: &ApertureShape,
    ap_tf: ApertureTransform,
    legacy_tf: LegacyImageTransform,
    template_name: SymbolId,
) -> ApertureShape {
    let base_polys: Vec<PolygonNm> = match shape {
        ApertureShape::Circle {
            diameter_nm,
            hole_diameter_nm,
        } => ring_with_optional_hole(&circle_ring_nm(*diameter_nm), *hole_diameter_nm),
        ApertureShape::Rectangle {
            width_nm,
            height_nm,
            hole_diameter_nm,
        } => ring_with_optional_hole(&rect_ring_nm(*width_nm, *height_nm), *hole_diameter_nm),
        ApertureShape::Obround {
            width_nm,
            height_nm,
            hole_diameter_nm,
        } => ring_with_optional_hole(&obround_ring_nm(*width_nm, *height_nm), *hole_diameter_nm),
        ApertureShape::Polygon {
            outer_diameter_nm,
            vertices,
            rotation_udeg,
            hole_diameter_nm,
        } => ring_with_optional_hole(
            &regular_polygon_ring(*outer_diameter_nm, *vertices, *rotation_udeg),
            *hole_diameter_nm,
        ),
        ApertureShape::Macro(m) => m.polygons.clone(),
    };

    let flip_winding = ap_tf.is_odd_mirror() ^ legacy_tf.is_odd_mirror();
    let transform_ring = |ring: &[PointNm]| -> Vec<PointNm> {
        let mut out: Vec<PointNm> = ring
            .iter()
            .map(|&p| legacy_tf.apply_linear(ap_tf.apply_point(p)))
            .collect();
        if flip_winding {
            out.reverse();
        }
        out
    };

    let polygons = base_polys
        .iter()
        .map(|poly| PolygonNm {
            outer: transform_ring(&poly.outer),
            holes: poly.holes.iter().map(|h| transform_ring(h)).collect(),
        })
        .collect();

    ApertureShape::Macro(MacroGeometry {
        template_name,
        polygons,
    })
}

fn ring_with_optional_hole(
    outer_ring: &[PointNm],
    hole_diameter_nm: Option<i64>,
) -> Vec<PolygonNm> {
    let outer = simplify_ring(outer_ring).unwrap_or_default();
    if let Some(hd) = hole_diameter_nm
        && hd > 0
        && let Ok(hole) = simplify_ring(&circle_ring_nm(hd))
    {
        return boolean_diff_polygons(&outer, &hole).unwrap_or(outer);
    }
    outer
}
