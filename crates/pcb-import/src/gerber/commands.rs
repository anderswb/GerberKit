//! Gerber word command (`G`/`D`/`M`/`X`/`Y`/`I`/`J`) execution and geometry emission.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use pcb_geom::regular_polygon_ring;
use pcb_ir::{
    AperFunction, ApertureDef, ApertureId, ApertureShape, ApertureTransform, CapStyle, Contour,
    ContourSegment, FeatureKind, LayerRole, LayerSpan, MetaId, PointNm, Polarity, Primitive,
    PrimitiveKind, WarningCategory, WarningSeverity,
};

use crate::Units;

use super::lexer::{decode_lossy_bytes, trim_ascii_bytes};
use super::transforms::{LegacyImageTransform, bake_anisotropic_aperture};
use super::{ApertureEntry, GerberParser, InterpMode, MAX_RATE_LIMITED_WARNINGS};

impl<'a> GerberParser<'a> {
    pub(super) fn handle_word_command(&mut self, raw: &[u8]) {
        let trimmed = trim_ascii_bytes(raw);
        if trimmed.is_empty() {
            return;
        }

        let s = decode_lossy_bytes(trimmed);
        let s = s.trim();
        if s.is_empty() {
            return;
        }

        // Tokenize letter+value words (e.g., `G01X100Y200D01`, `G54D10`, `X 100 Y 200 D 01`, `M02`)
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
                self.stats.unknown_codes += 1;
                if self.unknown_char_warn_count < MAX_RATE_LIMITED_WARNINGS {
                    self.unknown_char_warn_count += 1;
                    self.warn(
                        WarningSeverity::Warning,
                        WarningCategory::Syntax,
                        format!("Unrecognized character `{}` in word command", ch as char),
                    );
                }
                idx += 1;
                continue;
            }
            let letter = ch.to_ascii_uppercase();
            idx += 1;
            // `#44`: Skip ASCII spaces/tabs between command letter and numeric sign/digits.
            while idx < bytes.len() && matches!(bytes[idx], b' ' | b'\t') {
                idx += 1;
            }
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
                        if let Ok(c16) = u16::try_from(code) {
                            *self.stats.g_codes.entry(c16).or_insert(0) += 1;
                        }
                        match code {
                            1 => self.interp = InterpMode::Linear,
                            2 => self.interp = InterpMode::CircularCw,
                            3 => self.interp = InterpMode::CircularCcw,
                            4 => {} // Handled at block tokenizer level
                            10..=12 => {
                                // `#38`: Legacy 10x/0.1x/0.01x linear interpolation -> Linear
                                self.interp = InterpMode::Linear;
                                self.warn(
                                    WarningSeverity::Warning,
                                    WarningCategory::Syntax,
                                    format!(
                                        "Legacy linear interpolation G{code:02} treated as G01"
                                    ),
                                );
                            }
                            36 => {
                                self.in_region = true;
                                self.region_contours.clear();
                                self.current_contour = Contour::default();
                                self.region_start_pt = None;
                            }
                            37 => {
                                if !self.in_region {
                                    self.warn(
                                        WarningSeverity::Warning,
                                        WarningCategory::Syntax,
                                        "G37* region end without active G36*".into(),
                                    );
                                } else {
                                    self.finish_region();
                                }
                            }
                            54 | 55 => {} // legacy aperture-select prefix
                            70 => self.units = Units::Inches,
                            71 => self.units = Units::Millimeters,
                            74 => self.multi_quadrant = false,
                            75 => self.multi_quadrant = true,
                            90 => self.incremental = false,
                            91 => self.incremental = true,
                            other => {
                                self.stats.unknown_codes += 1;
                                self.warn(
                                    WarningSeverity::Warning,
                                    WarningCategory::Syntax,
                                    format!("Unknown G-code G{other:02}"),
                                );
                            }
                        }
                    } else {
                        self.stats.unknown_codes += 1;
                        self.warn(
                            WarningSeverity::Warning,
                            WarningCategory::Syntax,
                            format!("Malformed G-code `G{val_str}`"),
                        );
                    }
                }
                b'M' => {
                    if let Ok(code) = val_str.parse::<u32>() {
                        if let Ok(c16) = u16::try_from(code) {
                            *self.stats.m_codes.entry(c16).or_insert(0) += 1;
                        }
                        match code {
                            0 | 1 => self.saw_eof = true,
                            2 => {
                                self.saw_eof = true;
                                self.saw_m02 = true;
                            }
                            other => {
                                self.stats.unknown_codes += 1;
                                self.warn(
                                    WarningSeverity::Warning,
                                    WarningCategory::Syntax,
                                    format!("Unknown M-code M{other:02}"),
                                );
                            }
                        }
                    } else {
                        self.stats.unknown_codes += 1;
                        self.warn(
                            WarningSeverity::Warning,
                            WarningCategory::Syntax,
                            format!("Malformed M-code `M{val_str}`"),
                        );
                    }
                }
                b'D' => {
                    if let Ok(code) = val_str.parse::<i32>() {
                        d_code = Some(code);
                    } else {
                        self.stats.unknown_codes += 1;
                        self.warn(
                            WarningSeverity::Warning,
                            WarningCategory::Syntax,
                            format!("Malformed D-code `D{val_str}`"),
                        );
                    }
                }
                b'X' if !val_str.is_empty() => x_str = Some(val_str),
                b'Y' if !val_str.is_empty() => y_str = Some(val_str),
                b'I' if !val_str.is_empty() => i_str = Some(val_str),
                b'J' if !val_str.is_empty() => j_str = Some(val_str),
                other => {
                    self.stats.unknown_codes += 1;
                    if self.unknown_char_warn_count < MAX_RATE_LIMITED_WARNINGS {
                        self.unknown_char_warn_count += 1;
                        self.warn(
                            WarningSeverity::Warning,
                            WarningCategory::Syntax,
                            format!("Unrecognized command letter `{}`", other as char),
                        );
                    }
                }
            }
        }

        // Handle D-code actions (including legacy modal D01/D02/D03 without explicit D-code,
        // per Ucamco §8.2.4, and bare coordinates before first D-code `#36`).
        let has_xy = x_str.is_some() || y_str.is_some();
        let has_ij = i_str.is_some() || j_str.is_some();

        if let Some(d) = d_code {
            if d == 0 {
                self.stats.unknown_codes += 1;
                self.warn(
                    WarningSeverity::Warning,
                    WarningCategory::Syntax,
                    "Invalid D00 code".into(),
                );
                return;
            }
            if d >= 4 {
                self.select_aperture_dcode(d);
                return;
            }
        }

        let effective_d = match d_code {
            Some(d @ 1..=3) => {
                self.last_op_d_code = d;
                Some(d)
            }
            Some(d) => Some(d),
            None if has_xy || has_ij => Some(self.last_op_d_code),
            None => None,
        };

        if let Some(d) = effective_d {
            // Coordinate-less `G01D02*` is a no-op move
            if d == 2 && !has_xy {
                self.stats.d02_count += 1;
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
                    self.stats.d01_count += 1;
                    self.record_aperture_usage(1);
                    let start = prev_pt.unwrap_or(target);
                    if self.interp != InterpMode::Linear
                        && !self.multi_quadrant
                        && has_ij
                        && (i_str.is_some_and(|s| s.starts_with('-'))
                            || j_str.is_some_and(|s| s.starts_with('-')))
                    {
                        self.warn(
                            WarningSeverity::Warning,
                            WarningCategory::Syntax,
                            "Signed I/J offset in single-quadrant (G74) arc mode".into(),
                        );
                    }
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
                    self.stats.d02_count += 1;
                    self.record_aperture_usage(2);
                    if self.in_region {
                        self.close_current_contour();
                        self.region_start_pt = Some(target);
                    }
                    self.current_pt = Some(target);
                }
                3 => {
                    // D03: Flash
                    self.stats.d03_count += 1;
                    self.record_aperture_usage(3);
                    if !self.in_region {
                        self.emit_flash(target);
                    }
                    self.current_pt = Some(target);
                }
                _ => {}
            }
        }
    }

    fn select_aperture_dcode(&mut self, d: i32) {
        if d > 999_999 {
            self.current_aperture = Some(ApertureEntry::Undefined(d));
            self.warn(
                WarningSeverity::Warning,
                WarningCategory::Syntax,
                format!("Out-of-range aperture code D{d} (> 999999)"),
            );
            return;
        }
        if d < 10 && self.warned_legacy_dcodes.insert(d) {
            self.warn(
                WarningSeverity::Warning,
                WarningCategory::Syntax,
                format!("Legacy aperture code D{d} (< 10)"),
            );
        }
        if let Some(&entry) = self.d_code_map.get(&d) {
            self.current_aperture = Some(entry);
        } else if !self.saw_any_aperture_def {
            // `#16`: Tentative RS-274D dummy hairline aperture (zero-diameter circle)
            let id = ApertureId(self.layer.apertures.len() as u32);
            self.layer.apertures.push(ApertureDef {
                id,
                d_code: d,
                shape: ApertureShape::Circle {
                    diameter_nm: 0,
                    hole_diameter_nm: None,
                },
                meta_id: MetaId::NONE,
            });
            let entry = ApertureEntry::TentativeRs274d(id);
            self.d_code_map.insert(d, entry);
            self.current_aperture = Some(entry);
        } else {
            // `#35`: Selecting an undefined D-code clears previous valid aperture
            self.current_aperture = Some(ApertureEntry::Undefined(d));
            if self.warned_undefined_dcodes.insert(d) {
                self.warn(
                    WarningSeverity::Warning,
                    WarningCategory::Syntax,
                    format!("Selected undefined aperture D{d}"),
                );
            }
        }
    }

    fn record_aperture_usage(&mut self, op_d: i32) {
        let ap_id = match self.current_aperture {
            Some(ApertureEntry::Standard(id) | ApertureEntry::TentativeRs274d(id)) => id.0,
            _ => return,
        };
        let entry = self.stats.aperture_usage.entry(ap_id).or_insert((0, 0, 0));
        match op_d {
            3 => entry.0 += 1,
            1 => entry.1 += 1,
            2 => entry.2 += 1,
            _ => {}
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
        let mut contours = std::mem::take(&mut self.region_contours);
        if contours.is_empty() {
            return;
        }
        let ltf = self.active_legacy_tf();
        if !ltf.is_identity() {
            let flip_arc = ltf.is_odd_mirror();
            for c in &mut contours {
                for seg in &mut c.segments {
                    match seg {
                        ContourSegment::Line { start, end } => {
                            *start = ltf.apply_point(*start);
                            *end = ltf.apply_point(*end);
                        }
                        ContourSegment::Arc {
                            start,
                            end,
                            center,
                            clockwise,
                            ..
                        } => {
                            *start = ltf.apply_point(*start);
                            *end = ltf.apply_point(*end);
                            *center = ltf.apply_point(*center);
                            if flip_arc {
                                *clockwise = !*clockwise;
                            }
                        }
                    }
                }
            }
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
        has_ij: bool,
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
                if !has_ij {
                    // `#37`: G02/G03 without I/J -> fallback to linear segment
                    self.warn(
                        WarningSeverity::Warning,
                        WarningCategory::Syntax,
                        "Arc draw (G02/G03) without I/J center offset; falling back to linear segment"
                            .into(),
                    );
                    if start != end {
                        self.current_contour
                            .segments
                            .push(ContourSegment::Line { start, end });
                    }
                    return;
                }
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

    fn get_or_bake_anisotropic_aperture(
        &mut self,
        ap_id: ApertureId,
        ap_tf: ApertureTransform,
        ltf: LegacyImageTransform,
    ) -> ApertureId {
        let mut h = DefaultHasher::new();
        ltf.mirror_a.hash(&mut h);
        ltf.mirror_b.hash(&mut h);
        ltf.scale_a.to_bits().hash(&mut h);
        ltf.scale_b.to_bits().hash(&mut h);
        ltf.ir_deg.hash(&mut h);
        ltf.ro_deg.to_bits().hash(&mut h);
        ltf.swap_axes.hash(&mut h);
        let key = (ap_id, ap_tf, h.finish());
        if let Some(&cached) = self.anisotropic_ap_cache.get(&key) {
            return cached;
        }
        let (d_code, shape_clone, meta_id) = {
            let ap = &self.layer.apertures[ap_id.0 as usize];
            (ap.d_code, ap.shape.clone(), ap.meta_id)
        };
        let sym = self.interner.intern("__sf_anisotropic");
        let baked_shape = bake_anisotropic_aperture(&shape_clone, ap_tf, ltf, sym);
        let new_id = ApertureId(self.layer.apertures.len() as u32);
        self.layer.apertures.push(ApertureDef {
            id: new_id,
            d_code,
            shape: baked_shape,
            meta_id,
        });
        self.anisotropic_ap_cache.insert(key, new_id);
        new_id
    }

    fn emit_flash(&mut self, pos: PointNm) {
        let Some(entry) = self.current_aperture else {
            return;
        };
        let ltf = self.active_legacy_tf();
        let world_pos = ltf.apply_point(pos);
        match entry {
            ApertureEntry::Undefined(d) => {
                if self.undefined_op_warn_count < MAX_RATE_LIMITED_WARNINGS {
                    self.undefined_op_warn_count += 1;
                    self.warn(
                        WarningSeverity::Warning,
                        WarningCategory::Syntax,
                        format!("Skipped D03 flash with undefined aperture D{d}"),
                    );
                }
            }
            ApertureEntry::Standard(ap_id) | ApertureEntry::TentativeRs274d(ap_id) => {
                let is_tentative_rs274d = matches!(entry, ApertureEntry::TentativeRs274d(_));
                if is_tentative_rs274d {
                    self.used_rs274d_dummy = true;
                }
                let (d_code, is_zero, ap_meta_id, circle_diameter_nm) = {
                    let ap = &self.layer.apertures[ap_id.0 as usize];
                    let circle_dia = match ap.shape {
                        ApertureShape::Circle { diameter_nm, .. } => Some(diameter_nm),
                        _ => None,
                    };
                    (ap.d_code, ap.shape.is_zero_size(), ap.meta_id, circle_dia)
                };
                if is_zero
                    && !is_tentative_rs274d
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
                    let dia = ltf.scale_stroke_width(self.transform.scale_dim(diameter_nm));
                    self.push_primitive(Primitive {
                        polarity: self.polarity,
                        draw_order: 0,
                        meta_id,
                        kind: PrimitiveKind::DrillHit {
                            center: world_pos,
                            finished_diameter_nm: dia,
                            plated,
                            span,
                            is_backdrill,
                            tool_number: None,
                        },
                    });
                    return;
                }

                let (final_ap_id, final_transform) = if ltf.is_identity() {
                    (ap_id, self.transform)
                } else if let Some(u_tf) = ltf.uniform_aperture_transform() {
                    (ap_id, u_tf.compose(self.transform))
                } else {
                    let baked = self.get_or_bake_anisotropic_aperture(ap_id, self.transform, ltf);
                    (baked, ApertureTransform::IDENTITY)
                };

                self.push_primitive(Primitive {
                    polarity: self.polarity,
                    draw_order: 0,
                    meta_id,
                    kind: PrimitiveKind::Flash {
                        aperture_id: final_ap_id,
                        position: world_pos,
                        transform: final_transform,
                    },
                });
            }
            ApertureEntry::Block {
                block_id,
                meta_id: ap_meta_id,
            } => {
                let meta_id = self.build_object_meta(Some(ap_meta_id), None, false);
                let final_transform = if ltf.is_identity() {
                    self.transform
                } else if let Some(u_tf) = ltf.uniform_aperture_transform() {
                    u_tf.compose(self.transform)
                } else {
                    self.transform
                };
                self.push_primitive(Primitive {
                    polarity: Polarity::Dark,
                    draw_order: 0,
                    meta_id,
                    kind: PrimitiveKind::BlockInstance {
                        block_id,
                        offset: world_pos,
                        transform: final_transform,
                        invert_polarity: self.polarity == Polarity::Clear,
                    },
                });
            }
        }
    }

    fn emit_stroke(&mut self, start: PointNm, end: PointNm, i_nm: i64, j_nm: i64, has_ij: bool) {
        let (ap_id, is_tentative_rs274d) = match self.current_aperture {
            Some(ApertureEntry::Standard(id)) => (id, false),
            Some(ApertureEntry::TentativeRs274d(id)) => {
                self.used_rs274d_dummy = true;
                (id, true)
            }
            Some(ApertureEntry::Undefined(d)) => {
                if self.undefined_op_warn_count < MAX_RATE_LIMITED_WARNINGS {
                    self.undefined_op_warn_count += 1;
                    self.warn(
                        WarningSeverity::Warning,
                        WarningCategory::Syntax,
                        format!("Skipped D01 draw with undefined aperture D{d}"),
                    );
                }
                return;
            }
            _ => return,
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
            && !is_tentative_rs274d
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

        // `#37`: G02/G03 without I/J falls back to linear interpolation
        let effective_interp = if self.interp != InterpMode::Linear && !has_ij {
            self.warn(
                WarningSeverity::Warning,
                WarningCategory::Syntax,
                "Arc draw (G02/G03) without I/J center offset; falling back to linear segment"
                    .into(),
            );
            InterpMode::Linear
        } else {
            self.interp
        };

        let ltf = self.active_legacy_tf();
        let t_start = ltf.apply_point(start);
        let t_end = ltf.apply_point(end);

        // Gerber drill/rout layer mapping: D01 draws -> DrillSlot
        if let LayerRole::Drill { plated, span, .. } = self.layer.role {
            let base_w = match stroke_shape {
                StrokeShape::Circle(diameter_nm) => self.transform.scale_dim(diameter_nm),
                StrokeShape::Rect { width_nm, .. } | StrokeShape::Obround { width_nm, .. } => {
                    self.transform.scale_dim(width_nm)
                }
                _ => 0,
            };
            let width_nm = ltf.scale_stroke_width(base_w);
            let seg = match effective_interp {
                InterpMode::Linear => Some(ContourSegment::Line {
                    start: t_start,
                    end: t_end,
                }),
                InterpMode::CircularCw | InterpMode::CircularCcw => {
                    let cw = effective_interp == InterpMode::CircularCw;
                    self.resolve_arc_center(start, end, i_nm, j_nm, cw).map(
                        |(center, full_circle)| ContourSegment::Arc {
                            start: t_start,
                            end: t_end,
                            center: ltf.apply_point(center),
                            clockwise: if ltf.is_odd_mirror() { !cw } else { cw },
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

        match effective_interp {
            InterpMode::Linear => match stroke_shape {
                StrokeShape::Circle(diameter_nm) => {
                    let width_nm = ltf.scale_stroke_width(self.transform.scale_dim(diameter_nm));
                    self.push_primitive(Primitive {
                        polarity: self.polarity,
                        draw_order: 0,
                        meta_id,
                        kind: PrimitiveKind::TraceSegment {
                            start: t_start,
                            end: t_end,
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
                        swept_rect_contour(start, end, width_nm, height_nm, self.transform, ltf);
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
                        swept_rect_contour(start, end, width_nm, height_nm, self.transform, ltf);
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
                    let contour = swept_polygon_contour(start, end, &ring, self.transform, ltf);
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
                    self.push_primitive(Primitive {
                        polarity: self.polarity,
                        draw_order: 0,
                        meta_id,
                        kind: PrimitiveKind::TraceSegment {
                            start: t_start,
                            end: t_end,
                            width_nm: 0,
                            cap_style: CapStyle::Round,
                        },
                    });
                }
            },
            InterpMode::CircularCw | InterpMode::CircularCcw => {
                let cw = effective_interp == InterpMode::CircularCw;
                if let Some((center, full_circle)) =
                    self.resolve_arc_center(start, end, i_nm, j_nm, cw)
                {
                    let base_w = match stroke_shape {
                        StrokeShape::Circle(diameter_nm) => self.transform.scale_dim(diameter_nm),
                        StrokeShape::Rect { width_nm, .. }
                        | StrokeShape::Obround { width_nm, .. } => {
                            self.transform.scale_dim(width_nm)
                        }
                        _ => 0,
                    };
                    let width_nm = ltf.scale_stroke_width(base_w);
                    self.push_primitive(Primitive {
                        polarity: self.polarity,
                        draw_order: 0,
                        meta_id,
                        kind: PrimitiveKind::TraceArc {
                            start: t_start,
                            end: t_end,
                            center: ltf.apply_point(center),
                            clockwise: if ltf.is_odd_mirror() { !cw } else { cw },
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
    legacy_tf: LegacyImageTransform,
) -> Contour {
    let hx = width_nm / 2;
    let hy = height_nm / 2;
    let local = [
        PointNm::new(-hx, -hy),
        PointNm::new(hx, -hy),
        PointNm::new(hx, hy),
        PointNm::new(-hx, hy),
    ];
    swept_polygon_contour(start, end, &local, transform, legacy_tf)
}

fn swept_polygon_contour(
    start: PointNm,
    end: PointNm,
    local_ring: &[PointNm],
    transform: ApertureTransform,
    legacy_tf: LegacyImageTransform,
) -> Contour {
    let mut pts = Vec::with_capacity(local_ring.len() * 2);
    for &p in local_ring {
        pts.push(legacy_tf.apply_point(transform.apply_point_with_offset(p, start)));
        if start != end {
            pts.push(legacy_tf.apply_point(transform.apply_point_with_offset(p, end)));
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
