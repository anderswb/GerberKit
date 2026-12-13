//! Gerber word command (`G`/`D`/`M`/`X`/`Y`/`I`/`J`) execution and geometry emission.

use pcb_geom::regular_polygon_ring;
use pcb_ir::{
    AperFunction, ApertureShape, ApertureTransform, CapStyle, Contour, ContourSegment, FeatureKind,
    LayerRole, LayerSpan, PointNm, Polarity, Primitive, PrimitiveKind, WarningCategory,
    WarningSeverity,
};

use crate::Units;

use super::lexer::{decode_lossy_bytes, trim_ascii_bytes};
use super::{ApertureEntry, GerberParser, InterpMode};

impl<'a> GerberParser<'a> {
    pub(super) fn handle_word_command(&mut self, raw: &[u8]) {
        let trimmed = trim_ascii_bytes(raw);
        if trimmed.is_empty() {
            return;
        }
        // Comments `G04...`
        if trimmed.starts_with(b"G04") || trimmed.starts_with(b"g04") {
            return;
        }

        let s = decode_lossy_bytes(trimmed);
        let s = s.trim();
        if s.is_empty() {
            return;
        }

        // Tokenize letter+value words (e.g., `G01X100Y200D01`, `G54D10`, `G36`, `M02`)
        let mut x_str: Option<&str> = None;
        let mut y_str: Option<&str> = None;
        let mut i_str: Option<&str> = None;
        let mut j_str: Option<&str> = None;
        let mut d_code: Option<i32> = None;

        let bytes = s.as_bytes();
        let mut idx = 0;
        while idx < bytes.len() {
            let ch = bytes[idx];
            if ch.is_ascii_whitespace() {
                idx += 1;
                continue;
            }
            if !ch.is_ascii_alphabetic() {
                idx += 1;
                continue;
            }
            let letter = ch.to_ascii_uppercase();
            idx += 1;
            let val_start = idx;
            while idx < bytes.len()
                && (bytes[idx].is_ascii_digit() || matches!(bytes[idx], b'+' | b'-' | b'.'))
            {
                idx += 1;
            }
            let val_str = &s[val_start..idx];

            match letter {
                b'G' => {
                    if let Ok(code) = val_str.parse::<u32>() {
                        match code {
                            1 => self.interp = InterpMode::Linear,
                            2 => self.interp = InterpMode::CircularCw,
                            3 => self.interp = InterpMode::CircularCcw,
                            36 => {
                                self.in_region = true;
                                self.region_contours.clear();
                                self.current_contour = Contour::default();
                                self.region_start_pt = None;
                            }
                            37 => self.finish_region(),
                            54 | 55 => {} // legacy aperture-select prefix
                            70 => self.units = Units::Inches,
                            71 => self.units = Units::Millimeters,
                            74 => self.multi_quadrant = false,
                            75 => self.multi_quadrant = true,
                            90 => self.incremental = false,
                            91 => self.incremental = true,
                            _ => {}
                        }
                    }
                }
                b'M' => {
                    if let Ok(code) = val_str.parse::<u32>() {
                        match code {
                            2 => self.saw_m02 = true,
                            0 | 1 => {}
                            _ => {}
                        }
                    }
                }
                b'D' => {
                    if let Ok(code) = val_str.parse::<i32>() {
                        d_code = Some(code);
                    }
                }
                b'X' => x_str = Some(val_str),
                b'Y' => y_str = Some(val_str),
                b'I' => i_str = Some(val_str),
                b'J' => j_str = Some(val_str),
                _ => {}
            }
        }

        // Handle D-code actions (including legacy modal D01/D02/D03 without explicit D-code,
        // per Ucamco §8.2.4, commonly emitted by PADS / Protel / legacy RS-274X writers).
        let has_xy = x_str.is_some() || y_str.is_some();
        let has_ij = i_str.is_some() || j_str.is_some();

        if let Some(d) = d_code
            && d >= 10
        {
            if let Some(&entry) = self.d_code_map.get(&d) {
                self.current_aperture = Some(entry);
            } else {
                self.warn(
                    WarningSeverity::Warning,
                    WarningCategory::Syntax,
                    format!("Selected undefined aperture D{d}"),
                );
            }
            return;
        }

        let effective_d = match d_code {
            Some(d @ 1..=3) => {
                self.last_op_d_code = Some(d);
                Some(d)
            }
            Some(d) => Some(d),
            None if has_xy || has_ij => self.last_op_d_code,
            None => None,
        };

        if let Some(d) = effective_d {
            // Coordinate-less `G01D02*` is a no-op move
            if d == 2 && !has_xy {
                return;
            }

            let prev_pt = self.current_pt;
            let base = prev_pt.unwrap_or(PointNm::ZERO);
            let target = PointNm::new(
                match x_str {
                    Some(xs) => {
                        let v = self.parse_coord(xs, self.x_int, self.x_dec);
                        if self.incremental { base.x + v } else { v }
                    }
                    None => base.x,
                },
                match y_str {
                    Some(ys) => {
                        let v = self.parse_coord(ys, self.y_int, self.y_dec);
                        if self.incremental { base.y + v } else { v }
                    }
                    None => base.y,
                },
            );

            match d {
                1 => {
                    // D01: Interpolate (draw)
                    let start = prev_pt.unwrap_or(target);
                    let i_nm = i_str.map_or(0, |s| self.parse_coord(s, self.x_int, self.x_dec));
                    let j_nm = j_str.map_or(0, |s| self.parse_coord(s, self.y_int, self.y_dec));
                    if self.in_region {
                        self.add_region_segment(start, target, i_nm, j_nm, has_ij);
                    } else {
                        self.emit_stroke(start, target, i_nm, j_nm, has_ij);
                    }
                    self.current_pt = Some(target);
                }
                2 => {
                    // D02: Move
                    if self.in_region {
                        self.close_current_contour();
                        self.region_start_pt = Some(target);
                    }
                    self.current_pt = Some(target);
                }
                3 => {
                    // D03: Flash
                    if !self.in_region {
                        self.emit_flash(target);
                    }
                    self.current_pt = Some(target);
                }
                _ => {}
            }
        }
    }

    fn close_current_contour(&mut self) {
        if self.current_contour.segments.is_empty() {
            return;
        }
        if let Some(start_pt) = self.region_start_pt
            && let Some(last) = self.current_contour.segments.last()
        {
            let last_end = match *last {
                ContourSegment::Line { end, .. } | ContourSegment::Arc { end, .. } => end,
            };
            if last_end != start_pt {
                self.current_contour.segments.push(ContourSegment::Line {
                    start: last_end,
                    end: start_pt,
                });
            }
        }
        let finished = std::mem::take(&mut self.current_contour);
        self.region_contours.push(finished);
    }

    pub(super) fn finish_region(&mut self) {
        if !self.in_region {
            return;
        }
        self.close_current_contour();
        self.in_region = false;
        self.region_start_pt = None;
        let contours = std::mem::take(&mut self.region_contours);
        if contours.is_empty() {
            return;
        }
        // Regions inherit both active `%TA` and `%TO` attributes
        let meta_id = self.build_object_meta(None, Some(FeatureKind::Pour), true);
        self.push_primitive(Primitive {
            polarity: self.polarity,
            draw_order: 0,
            meta_id,
            kind: PrimitiveKind::Region { contours },
        });
    }

    fn add_region_segment(
        &mut self,
        start: PointNm,
        end: PointNm,
        i_nm: i64,
        j_nm: i64,
        _has_ij: bool,
    ) {
        if self.region_start_pt.is_none() {
            self.region_start_pt = Some(start);
        }
        match self.interp {
            InterpMode::Linear => {
                if start != end {
                    self.current_contour
                        .segments
                        .push(ContourSegment::Line { start, end });
                }
            }
            InterpMode::CircularCw | InterpMode::CircularCcw => {
                let cw = self.interp == InterpMode::CircularCw;
                if let Some((center, full_circle)) =
                    self.resolve_arc_center(start, end, i_nm, j_nm, cw)
                {
                    self.current_contour.segments.push(ContourSegment::Arc {
                        start,
                        end,
                        center,
                        clockwise: cw,
                        full_circle,
                    });
                }
            }
        }
    }

    fn resolve_arc_center(
        &self,
        start: PointNm,
        end: PointNm,
        i_nm: i64,
        j_nm: i64,
        clockwise: bool,
    ) -> Option<(PointNm, bool)> {
        if self.multi_quadrant {
            let center = PointNm::new(start.x + i_nm, start.y + j_nm);
            let full_circle = start == end;
            Some((center, full_circle))
        } else {
            // Single-quadrant (G74): start == end is a 0-degree arc (skip)
            if start == end {
                return None;
            }
            let ai = i_nm.abs();
            let aj = j_nm.abs();
            let candidates = [
                PointNm::new(start.x + ai, start.y + aj),
                PointNm::new(start.x + ai, start.y - aj),
                PointNm::new(start.x - ai, start.y + aj),
                PointNm::new(start.x - ai, start.y - aj),
            ];
            let mut best: Option<(PointNm, f64)> = None;
            for c in candidates {
                let rs = ((start.x - c.x) as f64).hypot((start.y - c.y) as f64);
                let re = ((end.x - c.x) as f64).hypot((end.y - c.y) as f64);
                let err = (rs - re).abs();
                let sa = ((start.y - c.y) as f64).atan2((start.x - c.x) as f64);
                let ea = ((end.y - c.y) as f64).atan2((end.x - c.x) as f64);
                let sweep = if clockwise {
                    (sa - ea).rem_euclid(std::f64::consts::TAU)
                } else {
                    (ea - sa).rem_euclid(std::f64::consts::TAU)
                };
                if sweep <= std::f64::consts::FRAC_PI_2 + 1e-3
                    && best.is_none_or(|(_, be)| err < be)
                {
                    best = Some((c, err));
                }
            }
            let center = best
                .map(|(c, _)| c)
                .unwrap_or(PointNm::new(start.x + i_nm, start.y + j_nm));
            Some((center, false))
        }
    }

    fn emit_flash(&mut self, pos: PointNm) {
        let Some(entry) = self.current_aperture else {
            return;
        };
        match entry {
            ApertureEntry::Standard(ap_id) => {
                let (d_code, is_zero, ap_meta_id, circle_diameter_nm) = {
                    let ap = &self.layer.apertures[ap_id.0 as usize];
                    let circle_dia = match ap.shape {
                        ApertureShape::Circle { diameter_nm, .. } => Some(diameter_nm),
                        _ => None,
                    };
                    (ap.d_code, ap.shape.is_zero_size(), ap.meta_id, circle_dia)
                };
                if is_zero
                    && self.layer.role.is_physical_imaging_layer()
                    && self.warned_zero_apertures.insert(ap_id)
                {
                    self.warn(
                        WarningSeverity::Warning,
                        WarningCategory::ZeroSizeAperture,
                        format!("Zero-size aperture D{d_code} flashed on physical layer"),
                    );
                }
                let meta_id =
                    self.build_object_meta(Some(ap_meta_id), Some(FeatureKind::Pad), false);

                // Gerber drill layer mapping: circular D03 flashes -> DrillHit
                if let LayerRole::Drill { plated, span, .. } = self.layer.role
                    && let Some(diameter_nm) = circle_diameter_nm
                {
                    let is_backdrill = matches!(span, LayerSpan::Backdrill { .. })
                        || self.meta.get(meta_id).aper_function == Some(AperFunction::Backdrill);
                    let dia = self.transform.scale_dim(diameter_nm);
                    self.push_primitive(Primitive {
                        polarity: self.polarity,
                        draw_order: 0,
                        meta_id,
                        kind: PrimitiveKind::DrillHit {
                            center: pos,
                            finished_diameter_nm: dia,
                            plated,
                            span,
                            is_backdrill,
                            tool_number: None,
                        },
                    });
                    return;
                }

                self.push_primitive(Primitive {
                    polarity: self.polarity,
                    draw_order: 0,
                    meta_id,
                    kind: PrimitiveKind::Flash {
                        aperture_id: ap_id,
                        position: pos,
                        transform: self.transform,
                    },
                });
            }
            ApertureEntry::Block {
                block_id,
                meta_id: ap_meta_id,
            } => {
                let meta_id = self.build_object_meta(Some(ap_meta_id), None, false);
                self.push_primitive(Primitive {
                    polarity: Polarity::Dark,
                    draw_order: 0,
                    meta_id,
                    kind: PrimitiveKind::BlockInstance {
                        block_id,
                        offset: pos,
                        transform: self.transform,
                        invert_polarity: self.polarity == Polarity::Clear,
                    },
                });
            }
        }
    }

    fn emit_stroke(&mut self, start: PointNm, end: PointNm, i_nm: i64, j_nm: i64, _has_ij: bool) {
        let Some(ApertureEntry::Standard(ap_id)) = self.current_aperture else {
            return;
        };
        #[derive(Clone, Copy)]
        enum StrokeShape {
            Circle(i64),
            Rect {
                width_nm: i64,
                height_nm: i64,
            },
            Obround {
                width_nm: i64,
                height_nm: i64,
            },
            Polygon {
                outer_diameter_nm: i64,
                vertices: u16,
                rotation_udeg: i32,
            },
            Macro,
        }
        let (d_code, is_zero, ap_meta_id, stroke_shape) = {
            let ap = &self.layer.apertures[ap_id.0 as usize];
            let shape = match ap.shape {
                ApertureShape::Circle { diameter_nm, .. } => StrokeShape::Circle(diameter_nm),
                ApertureShape::Rectangle {
                    width_nm,
                    height_nm,
                    ..
                } => StrokeShape::Rect {
                    width_nm,
                    height_nm,
                },
                ApertureShape::Obround {
                    width_nm,
                    height_nm,
                    ..
                } => StrokeShape::Obround {
                    width_nm,
                    height_nm,
                },
                ApertureShape::Polygon {
                    outer_diameter_nm,
                    vertices,
                    rotation_udeg,
                    ..
                } => StrokeShape::Polygon {
                    outer_diameter_nm,
                    vertices,
                    rotation_udeg,
                },
                ApertureShape::Macro(_) => StrokeShape::Macro,
            };
            (ap.d_code, ap.shape.is_zero_size(), ap.meta_id, shape)
        };
        if is_zero
            && self.layer.role.is_physical_imaging_layer()
            && self.warned_zero_apertures.insert(ap_id)
        {
            self.warn(
                WarningSeverity::Warning,
                WarningCategory::ZeroSizeAperture,
                format!("Zero-size aperture D{d_code} stroked on physical layer"),
            );
        }

        let default_kind = if matches!(self.layer.role, LayerRole::Outline { .. }) {
            FeatureKind::Outline
        } else {
            FeatureKind::Trace
        };
        let meta_id = self.build_object_meta(Some(ap_meta_id), Some(default_kind), false);

        // Gerber drill/rout layer mapping: D01 draws -> DrillSlot
        if let LayerRole::Drill { plated, span, .. } = self.layer.role {
            let width_nm = match stroke_shape {
                StrokeShape::Circle(diameter_nm) => self.transform.scale_dim(diameter_nm),
                StrokeShape::Rect { width_nm, .. } | StrokeShape::Obround { width_nm, .. } => {
                    self.transform.scale_dim(width_nm)
                }
                _ => 0,
            };
            let seg = match self.interp {
                InterpMode::Linear => Some(ContourSegment::Line { start, end }),
                InterpMode::CircularCw | InterpMode::CircularCcw => {
                    let cw = self.interp == InterpMode::CircularCw;
                    self.resolve_arc_center(start, end, i_nm, j_nm, cw).map(
                        |(center, full_circle)| ContourSegment::Arc {
                            start,
                            end,
                            center,
                            clockwise: cw,
                            full_circle,
                        },
                    )
                }
            };
            if let Some(seg) = seg {
                self.push_primitive(Primitive {
                    polarity: self.polarity,
                    draw_order: 0,
                    meta_id,
                    kind: PrimitiveKind::DrillSlot {
                        path: vec![seg],
                        width_nm,
                        plated,
                        span,
                        tool_number: None,
                    },
                });
            }
            return;
        }

        match self.interp {
            InterpMode::Linear => match stroke_shape {
                StrokeShape::Circle(diameter_nm) => {
                    let width_nm = self.transform.scale_dim(diameter_nm);
                    self.push_primitive(Primitive {
                        polarity: self.polarity,
                        draw_order: 0,
                        meta_id,
                        kind: PrimitiveKind::TraceSegment {
                            start,
                            end,
                            width_nm,
                            cap_style: CapStyle::Round,
                        },
                    });
                }
                StrokeShape::Rect {
                    width_nm,
                    height_nm,
                } => {
                    let contour =
                        swept_rect_contour(start, end, width_nm, height_nm, self.transform);
                    self.push_primitive(Primitive {
                        polarity: self.polarity,
                        draw_order: 0,
                        meta_id,
                        kind: PrimitiveKind::Region {
                            contours: vec![contour],
                        },
                    });
                }
                StrokeShape::Obround {
                    width_nm,
                    height_nm,
                } => {
                    let contour =
                        swept_rect_contour(start, end, width_nm, height_nm, self.transform);
                    self.push_primitive(Primitive {
                        polarity: self.polarity,
                        draw_order: 0,
                        meta_id,
                        kind: PrimitiveKind::Region {
                            contours: vec![contour],
                        },
                    });
                }
                StrokeShape::Polygon {
                    outer_diameter_nm,
                    vertices,
                    rotation_udeg,
                } => {
                    let ring = regular_polygon_ring(outer_diameter_nm, vertices, rotation_udeg);
                    let contour = swept_polygon_contour(start, end, &ring, self.transform);
                    self.push_primitive(Primitive {
                        polarity: self.polarity,
                        draw_order: 0,
                        meta_id,
                        kind: PrimitiveKind::Region {
                            contours: vec![contour],
                        },
                    });
                }
                StrokeShape::Macro => {
                    // Fallback: stroke as circular trace with bbox extent
                    self.push_primitive(Primitive {
                        polarity: self.polarity,
                        draw_order: 0,
                        meta_id,
                        kind: PrimitiveKind::TraceSegment {
                            start,
                            end,
                            width_nm: 0,
                            cap_style: CapStyle::Round,
                        },
                    });
                }
            },
            InterpMode::CircularCw | InterpMode::CircularCcw => {
                let cw = self.interp == InterpMode::CircularCw;
                if let Some((center, full_circle)) =
                    self.resolve_arc_center(start, end, i_nm, j_nm, cw)
                {
                    let width_nm = match stroke_shape {
                        StrokeShape::Circle(diameter_nm) => self.transform.scale_dim(diameter_nm),
                        StrokeShape::Rect { width_nm, .. }
                        | StrokeShape::Obround { width_nm, .. } => {
                            self.transform.scale_dim(width_nm)
                        }
                        _ => 0,
                    };
                    self.push_primitive(Primitive {
                        polarity: self.polarity,
                        draw_order: 0,
                        meta_id,
                        kind: PrimitiveKind::TraceArc {
                            start,
                            end,
                            center,
                            clockwise: cw,
                            full_circle,
                            width_nm,
                        },
                    });
                }
            }
        }
    }
}

/// Compute exact convex-hull swept Minkowski region of a rotated/scaled rectangle stroked from `start` to `end`.
fn swept_rect_contour(
    start: PointNm,
    end: PointNm,
    width_nm: i64,
    height_nm: i64,
    transform: ApertureTransform,
) -> Contour {
    let hx = width_nm / 2;
    let hy = height_nm / 2;
    let local = [
        PointNm::new(-hx, -hy),
        PointNm::new(hx, -hy),
        PointNm::new(hx, hy),
        PointNm::new(-hx, hy),
    ];
    swept_polygon_contour(start, end, &local, transform)
}

fn swept_polygon_contour(
    start: PointNm,
    end: PointNm,
    local_ring: &[PointNm],
    transform: ApertureTransform,
) -> Contour {
    let mut pts = Vec::with_capacity(local_ring.len() * 2);
    for &p in local_ring {
        pts.push(transform.apply_point_with_offset(p, start));
        if start != end {
            pts.push(transform.apply_point_with_offset(p, end));
        }
    }
    let hull = convex_hull(&pts);
    let mut segments = Vec::with_capacity(hull.len());
    for i in 0..hull.len() {
        segments.push(ContourSegment::Line {
            start: hull[i],
            end: hull[(i + 1) % hull.len()],
        });
    }
    Contour { segments }
}

/// Andrew's monotone chain convex hull in exact `i128` arithmetic.
fn convex_hull(points: &[PointNm]) -> Vec<PointNm> {
    let mut pts = points.to_vec();
    pts.sort_by_key(|p| (p.x, p.y));
    pts.dedup();
    if pts.len() <= 2 {
        return pts;
    }
    let mut lower: Vec<PointNm> = Vec::new();
    for &p in &pts {
        while lower.len() >= 2
            && pcb_geom::cross_i128(lower[lower.len() - 2], lower[lower.len() - 1], p) <= 0
        {
            lower.pop();
        }
        lower.push(p);
    }
    let mut upper: Vec<PointNm> = Vec::new();
    for &p in pts.iter().rev() {
        while upper.len() >= 2
            && pcb_geom::cross_i128(upper[upper.len() - 2], upper[upper.len() - 1], p) <= 0
        {
            upper.pop();
        }
        upper.push(p);
    }
    lower.pop();
    upper.pop();
    lower.extend(upper);
    lower
}
