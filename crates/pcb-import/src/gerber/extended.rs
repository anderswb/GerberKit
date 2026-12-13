//! Gerber extended (`%...%`) command handlers, `%AB`/`%SR` blocks, and X2/X3 attribute builders.

use pcb_geom::{compute_primitives_bbox, regular_polygon_ring};
use pcb_ir::{
    AperFunction, ApertureDef, ApertureId, ApertureShape, ApertureTransform, BlockDef, BlockId,
    Contour, ContourSegment, FeatureKind, FeatureMeta, FormatOrigin, LayerRole, MetaId, MirrorMode,
    MountType, NetRef, PinRef, PointNm, Polarity, Primitive, PrimitiveKind, SymbolId,
    SymbolInterner, WarningCategory, WarningSeverity,
};
use smallvec::SmallVec;

use crate::gbrjob::{parse_file_function_str, parse_file_polarity_str};
use crate::gerber_macro::{MacroTemplate, evaluate_macro_with_warnings};
use crate::{Units, ZeroSuppression};

use super::lexer::{decode_lossy_bytes, extract_axis_float, extract_axis_u32, trim_ascii_bytes};
use super::transforms::{
    ImageJustifyAxis, PendingBBoxKnockout, circle_ring_nm, lower_rect_hole_to_macro,
    obround_ring_nm, rect_ring_nm,
};
use super::{
    ApertureEntry, GerberParser, MAX_INCLUDE_DEPTH, OpenBlockFrame, OpenSrFrame,
    resolve_include_path,
};

impl<'a> GerberParser<'a> {
    pub(super) fn handle_extended_block(&mut self, raw: &[u8]) {
        let trimmed = trim_ascii_bytes(raw);
        if trimmed.is_empty() {
            return;
        }
        // `%AM<name>*...%` is a single multi-statement macro definition
        if trimmed.starts_with(b"AM") {
            self.handle_am(trimmed);
            return;
        }

        // Split multi-command extended blocks on `*` (e.g. `%FSLAX35Y35*MOMM*%`)
        for sub in trimmed.split(|&b| b == b'*') {
            let cmd = trim_ascii_bytes(sub);
            if cmd.is_empty() {
                continue;
            }
            self.handle_single_extended_cmd(cmd);
        }
    }

    fn handle_am(&mut self, block: &[u8]) {
        let text = decode_lossy_bytes(&block[2..]);
        let mut parts = text.split('*');
        let Some(name_raw) = parts.next() else {
            return;
        };
        let name = name_raw.trim().to_owned();
        if name.is_empty() {
            return;
        }
        let statements: Vec<String> = parts
            .map(|s| s.replace(['\r', '\n'], "").trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect();
        self.macros
            .insert(name.clone(), MacroTemplate { name, statements });
    }

    fn handle_single_extended_cmd(&mut self, cmd: &[u8]) {
        let s = decode_lossy_bytes(cmd);
        let s = s.trim();
        if s.len() < 2 || !s.is_char_boundary(2) {
            if !s.is_empty() {
                self.stats.unknown_codes += 1;
                self.warn(
                    WarningSeverity::Warning,
                    WarningCategory::Syntax,
                    format!("Unrecognized extended command `%{s}*%`"),
                );
            }
            return;
        }
        match &s[..2] {
            "MO" => {
                self.saw_mo = true;
                if !self.format_locked {
                    match &s[2..] {
                        "MM" => {
                            self.units = Units::Millimeters;
                            self.format_origin = FormatOrigin::FileHeader;
                        }
                        "IN" => {
                            self.units = Units::Inches;
                            self.format_origin = FormatOrigin::FileHeader;
                        }
                        other => {
                            self.warn(
                                WarningSeverity::Warning,
                                WarningCategory::Syntax,
                                format!("Unknown unit specifier `%MO{other}*%`"),
                            );
                        }
                    }
                }
            }
            "FS" => {
                self.saw_fs = true;
                if !self.format_locked {
                    self.parse_fs(&s[2..]);
                    self.format_origin = FormatOrigin::FileHeader;
                }
            }
            "IP" => {
                let val = s[2..].trim();
                self.legacy_meta.image_polarity_cmd = Some(format!("IP{val}"));
                self.has_legacy_meta = true;
                match val {
                    "POS" => self.layer.image_polarity = Polarity::Dark,
                    "NEG" => self.layer.image_polarity = Polarity::Clear,
                    other => {
                        self.warn(
                            WarningSeverity::Warning,
                            WarningCategory::Syntax,
                            format!("Unknown image polarity `%IP{other}*%`"),
                        );
                    }
                }
            }
            "LP" => match s[2..].trim() {
                "D" => self.polarity = Polarity::Dark,
                "C" => self.polarity = Polarity::Clear,
                other => {
                    self.warn(
                        WarningSeverity::Warning,
                        WarningCategory::Syntax,
                        format!("Unknown load polarity `%LP{other}*%`"),
                    );
                }
            },
            "LM" => match s[2..].trim() {
                "N" => self.transform.mirror = MirrorMode::None,
                "X" => self.transform.mirror = MirrorMode::X,
                "Y" => self.transform.mirror = MirrorMode::Y,
                "XY" => self.transform.mirror = MirrorMode::XY,
                other => {
                    self.warn(
                        WarningSeverity::Warning,
                        WarningCategory::Syntax,
                        format!("Unknown mirror mode `%LM{other}*%`"),
                    );
                }
            },
            "LR" => {
                if let Ok(deg) = s[2..].trim().parse::<f64>() {
                    self.transform.rotation_udeg =
                        ((deg * 1_000_000.0).round() as i64).rem_euclid(360_000_000) as i32;
                } else {
                    self.warn(
                        WarningSeverity::Warning,
                        WarningCategory::Syntax,
                        format!("Invalid rotation value in `%{s}*%`"),
                    );
                }
            }
            "LS" => {
                if let Ok(sc) = s[2..].trim().parse::<f64>()
                    && sc > 0.0
                {
                    self.transform.scale_ppm =
                        (sc * 1_000_000.0).round().clamp(1.0, u32::MAX as f64) as u32;
                } else {
                    self.warn(
                        WarningSeverity::Warning,
                        WarningCategory::Syntax,
                        format!("Invalid scale factor in `%{s}*%`"),
                    );
                }
            }
            "AD" => self.parse_ad(&s[2..]),
            "AB" => self.handle_ab(&s[2..]),
            "SR" => self.handle_sr(&s[2..]),
            "TF" => self.handle_tf(&s[2..]),
            "TA" => self.handle_ta(&s[2..]),
            "TO" => self.handle_to(&s[2..]),
            "TD" => self.handle_td(&s[2..]),
            // Legacy Chapter 8 image transforms
            "MI" => self.parse_mi(&s[2..]),
            "SF" => self.parse_sf(&s[2..]),
            "OF" => self.parse_of(&s[2..]),
            "IR" => self.parse_ir(&s[2..]),
            "RO" => self.parse_ro(&s[2..]),
            "AS" => self.parse_as(&s[2..]),
            "IO" => self.parse_io(&s[2..]),
            "IJ" => self.parse_ij(&s[2..]),
            "KO" => self.parse_ko(&s[2..]),
            "IF" => self.handle_if(&s[2..]),
            // Legacy metadata (`#85`)
            "IN" => {
                let name = s[2..].trim();
                if !name.is_empty() {
                    self.legacy_meta.image_name = Some(name.to_owned());
                    self.has_legacy_meta = true;
                }
            }
            "PF" => {
                let film = s[2..].trim();
                if !film.is_empty() {
                    self.legacy_meta.plotter_film = Some(film.to_owned());
                    self.has_legacy_meta = true;
                }
            }
            "LN" => {
                let lvl = s[2..].trim();
                if lvl.is_empty() {
                    self.active_level_name = None;
                } else {
                    let sym = self.interner.intern(lvl);
                    self.active_level_name = Some(sym);
                    if !self.legacy_meta.level_names.iter().any(|n| n == lvl) {
                        self.legacy_meta.level_names.push(lvl.to_owned());
                    }
                    self.has_legacy_meta = true;
                }
            }
            "IC" => {}
            _ => {
                self.stats.unknown_codes += 1;
                self.warn(
                    WarningSeverity::Warning,
                    WarningCategory::Syntax,
                    format!("Unknown extended command `%{s}*%`"),
                );
            }
        }
    }

    fn parse_fs(&mut self, rest: &str) {
        let bytes = rest.as_bytes();
        let mut idx = 0;
        let mut saw_zs = false;
        let mut saw_x: Option<(u8, u8)> = None;
        let mut saw_y: Option<(u8, u8)> = None;
        while idx < bytes.len() {
            match bytes[idx] {
                b'L' => {
                    self.zero_suppression = ZeroSuppression::Leading;
                    saw_zs = true;
                }
                b'T' => {
                    self.zero_suppression = ZeroSuppression::Trailing;
                    saw_zs = true;
                }
                b'A' => self.incremental = false,
                b'I' => self.incremental = true,
                b'X' if idx + 2 < bytes.len() => {
                    if let (Some(i), Some(d)) = (
                        (bytes[idx + 1] as char).to_digit(10),
                        (bytes[idx + 2] as char).to_digit(10),
                    ) {
                        saw_x = Some((i as u8, d as u8));
                        self.x_int = i as u8;
                        self.x_dec = d as u8;
                    }
                    idx += 2;
                }
                b'Y' if idx + 2 < bytes.len() => {
                    if let (Some(i), Some(d)) = (
                        (bytes[idx + 1] as char).to_digit(10),
                        (bytes[idx + 2] as char).to_digit(10),
                    ) {
                        saw_y = Some((i as u8, d as u8));
                        self.y_int = i as u8;
                        self.y_dec = d as u8;
                    }
                    idx += 2;
                }
                _ => {}
            }
            idx += 1;
        }
        if !saw_zs {
            // EagleCAD bug: `%FSAX...` omits `L`/`T`
            self.zero_suppression = ZeroSuppression::Leading;
            self.warn(
                WarningSeverity::Warning,
                WarningCategory::Syntax,
                format!("Missing L/T zero suppression in `%FS{rest}*%`; defaulting to Leading"),
            );
        }
        match (saw_x, saw_y) {
            (Some((xi, xd)), None) => {
                self.y_int = xi;
                self.y_dec = xd;
                self.warn(
                    WarningSeverity::Warning,
                    WarningCategory::Syntax,
                    format!("Partial `%FS{rest}*%` omitted Y format; copied X ({xi}:{xd}) to Y"),
                );
            }
            (None, Some((yi, yd))) => {
                self.x_int = yi;
                self.x_dec = yd;
                self.warn(
                    WarningSeverity::Warning,
                    WarningCategory::Syntax,
                    format!("Partial `%FS{rest}*%` omitted X format; copied Y ({yi}:{yd}) to X"),
                );
            }
            _ => {}
        }
        if self.x_int > 6 || self.x_dec > 6 || self.y_int > 6 || self.y_dec > 6 {
            self.warn(
                WarningSeverity::Warning,
                WarningCategory::Syntax,
                format!(
                    "Non-standard `%FS` digit count > 6 (X{}:{} Y{}:{})",
                    self.x_int, self.x_dec, self.y_int, self.y_dec
                ),
            );
        }
    }

    fn parse_ir(&mut self, rest: &str) {
        let trimmed = rest.trim();
        match trimmed.parse::<i32>() {
            Ok(deg @ (0 | 90 | 180 | 270)) => {
                self.legacy_tf.ir_deg = deg;
            }
            _ => {
                self.warn(
                    WarningSeverity::Error,
                    WarningCategory::Syntax,
                    format!(
                        "Invalid %IR image rotation angle `{trimmed}` (must be 0, 90, 180, or 270)"
                    ),
                );
            }
        }
    }

    fn parse_ro(&mut self, rest: &str) {
        let trimmed = rest.trim();
        if let Ok(deg) = trimmed.parse::<f64>()
            && deg.is_finite()
        {
            self.legacy_tf.ro_deg = deg;
        } else {
            self.warn(
                WarningSeverity::Warning,
                WarningCategory::Syntax,
                format!("Invalid %RO rotation angle `{trimmed}`"),
            );
        }
    }

    fn parse_as(&mut self, rest: &str) {
        let upper = rest.trim().to_ascii_uppercase();
        // `#82`: Swap axes whenever `AY` or `BX` appears in either slot (`AYBX` or `BXAY`).
        self.legacy_tf.swap_axes = upper.contains("AY") || upper.contains("BX");
    }

    fn parse_io(&mut self, rest: &str) {
        if let Some(a) = extract_axis_float(rest, 'A') {
            self.image_offset_a_nm = self.dim_to_nm(a);
        }
        if let Some(b) = extract_axis_float(rest, 'B') {
            self.image_offset_b_nm = self.dim_to_nm(b);
        }
    }

    fn parse_ij(&mut self, rest: &str) {
        let s = rest.trim();
        let bytes = s.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            let axis = bytes[i].to_ascii_uppercase();
            if axis == b'A' || axis == b'B' {
                i += 1;
                if i < bytes.len() {
                    let mode = match bytes[i].to_ascii_uppercase() {
                        b'L' => {
                            i += 1;
                            ImageJustifyAxis::LowerLeft
                        }
                        b'C' => {
                            i += 1;
                            ImageJustifyAxis::Center
                        }
                        _ => {
                            let start = i;
                            while i < bytes.len()
                                && (bytes[i].is_ascii_digit()
                                    || matches!(bytes[i], b'+' | b'-' | b'.'))
                            {
                                i += 1;
                            }
                            if let Ok(v) = s[start..i].parse::<f64>() {
                                ImageJustifyAxis::Offset(self.dim_to_nm(v))
                            } else {
                                ImageJustifyAxis::None
                            }
                        }
                    };
                    if axis == b'A' {
                        self.justify_a = mode;
                    } else {
                        self.justify_b = mode;
                    }
                }
            } else {
                i += 1;
            }
        }
    }

    fn parse_ko(&mut self, rest: &str) {
        let s = rest.trim();
        if s.is_empty() {
            // `%KO*%` disables knockout
            return;
        }
        let pol = match s.as_bytes()[0].to_ascii_uppercase() {
            b'C' => Polarity::Clear,
            b'D' => Polarity::Dark,
            _ => {
                self.warn(
                    WarningSeverity::Warning,
                    WarningCategory::Syntax,
                    format!("Unknown knockout polarity in `%KO{s}*%`"),
                );
                return;
            }
        };
        let tail = &s[1..];
        let x = extract_axis_float(tail, 'X');
        let y = extract_axis_float(tail, 'Y');
        let w = extract_axis_float(tail, 'I');
        let h = extract_axis_float(tail, 'J');
        if let (Some(xv), Some(yv), Some(wv), Some(hv)) = (x, y, w, h) {
            // Fixed-rectangle knockout at point of invocation
            let x0 = self.dim_to_nm(xv);
            let y0 = self.dim_to_nm(yv);
            let x1 = x0.saturating_add(self.dim_to_nm(wv));
            let y1 = y0.saturating_add(self.dim_to_nm(hv));
            let tf = self.active_legacy_tf();
            let pts = [
                tf.apply_point(PointNm::new(x0, y0)),
                tf.apply_point(PointNm::new(x1, y0)),
                tf.apply_point(PointNm::new(x1, y1)),
                tf.apply_point(PointNm::new(x0, y1)),
            ];
            let contour = Contour {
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
            };
            let meta_id = self.build_object_meta(None, Some(FeatureKind::Pour), false);
            self.push_primitive(Primitive {
                polarity: pol,
                draw_order: 0,
                meta_id,
                kind: PrimitiveKind::Region {
                    contours: vec![contour],
                },
            });
        } else {
            // Border-from-bbox knockout (`%KOC*%` or `%KOD,border*%`), resolved in `finish()`
            let border_nm = tail
                .trim_start_matches(',')
                .trim()
                .parse::<f64>()
                .ok()
                .map_or(0, |v| self.dim_to_nm(v).max(0));
            let prim_index = self.layer.primitives.len();
            let meta_id = self.build_object_meta(None, Some(FeatureKind::Pour), false);
            self.push_primitive(Primitive {
                polarity: pol,
                draw_order: 0,
                meta_id,
                kind: PrimitiveKind::Region {
                    contours: Vec::new(),
                },
            });
            if !self.in_local_block() {
                self.pending_bbox_knockouts.push(PendingBBoxKnockout {
                    prim_index,
                    polarity: pol,
                    border_nm,
                });
            }
        }
    }

    fn handle_if(&mut self, rest: &str) {
        let include_name = rest.trim();
        if include_name.is_empty() {
            return;
        }
        if self.include_depth >= MAX_INCLUDE_DEPTH {
            self.warn(
                WarningSeverity::Warning,
                WarningCategory::Syntax,
                format!(
                    "Include file depth limit ({MAX_INCLUDE_DEPTH}) exceeded while including `{include_name}`"
                ),
            );
            return;
        }
        let Some(resolved_path) = resolve_include_path(&self.current_file, include_name) else {
            self.warn(
                WarningSeverity::Warning,
                WarningCategory::Syntax,
                format!("Blocked unsafe %IF include path `{include_name}`"),
            );
            return;
        };
        let Some(resolver) = self.include_resolver else {
            self.warn(
                WarningSeverity::Warning,
                WarningCategory::Syntax,
                format!("Include file `{include_name}` could not be resolved (no include context)"),
            );
            return;
        };
        let Some(child_bytes) = resolver(&resolved_path) else {
            self.warn(
                WarningSeverity::Warning,
                WarningCategory::Syntax,
                format!("Include file not found: `{include_name}`"),
            );
            return;
        };
        let prev_file = std::mem::replace(&mut self.current_file, resolved_path);
        let prev_line = std::mem::replace(&mut self.line_num, 1);
        self.include_depth += 1;
        self.parse_bytes(&child_bytes);
        self.include_depth -= 1;
        self.current_file = prev_file;
        self.line_num = prev_line;
    }

    fn parse_mi(&mut self, rest: &str) {
        let b = rest.as_bytes();
        let mut i = 0;
        while i + 1 < b.len() {
            match b[i] {
                b'A' => {
                    self.legacy_tf.mirror_a = b[i + 1] == b'1';
                    i += 2;
                }
                b'B' => {
                    self.legacy_tf.mirror_b = b[i + 1] == b'1';
                    i += 2;
                }
                _ => i += 1,
            }
        }
    }

    fn parse_sf(&mut self, rest: &str) {
        if let Some(a) = extract_axis_float(rest, 'A') {
            self.legacy_tf.scale_a = a;
        }
        if let Some(b) = extract_axis_float(rest, 'B') {
            self.legacy_tf.scale_b = b;
        }
    }

    fn parse_of(&mut self, rest: &str) {
        if let Some(a) = extract_axis_float(rest, 'A') {
            self.legacy_tf.offset_a_nm = self.dim_to_nm(a);
        }
        if let Some(b) = extract_axis_float(rest, 'B') {
            self.legacy_tf.offset_b_nm = self.dim_to_nm(b);
        }
    }

    fn parse_ad(&mut self, rest: &str) {
        let Some(after_d) = rest.strip_prefix('D') else {
            self.warn(
                WarningSeverity::Warning,
                WarningCategory::Syntax,
                format!("Malformed %AD aperture definition `%{rest}*%`"),
            );
            return;
        };
        let digits_len = after_d.bytes().take_while(|b| b.is_ascii_digit()).count();
        if digits_len == 0 {
            self.warn(
                WarningSeverity::Warning,
                WarningCategory::Syntax,
                format!("Missing D-code in %AD definition `%{rest}*%`"),
            );
            return;
        }
        let Ok(d_code) = after_d[..digits_len].parse::<i32>() else {
            return;
        };
        if !(4..=999_999).contains(&d_code) {
            self.warn(
                WarningSeverity::Warning,
                WarningCategory::Syntax,
                format!("Out-of-range aperture D-code D{d_code} in %AD (valid: 4..=999999)"),
            );
            return;
        }
        if d_code < 10 && self.warned_legacy_dcodes.insert(d_code) {
            self.warn(
                WarningSeverity::Warning,
                WarningCategory::Syntax,
                format!("Legacy aperture definition D{d_code} (< 10)"),
            );
        }
        let body = &after_d[digits_len..];
        let (name, params_str) = match body.split_once(',') {
            Some((n, p)) => (n.trim(), p.trim()),
            None => (body.trim(), ""),
        };

        let params: Vec<f64> = if params_str.is_empty() {
            Vec::new()
        } else {
            params_str
                .split(['X', 'x'])
                .filter_map(|p| p.trim().parse::<f64>().ok())
                .collect()
        };

        let shape = match name {
            "C" if !params.is_empty() => {
                let diameter_nm = self.dim_to_nm(params[0]);
                if params.len() >= 3 && params[1] > 0.0 && params[2] > 0.0 {
                    // `#84`: Two-parameter rectangular hole lowered to `ApertureShape::Macro`
                    let hx_nm = self.dim_to_nm(params[1]);
                    let hy_nm = self.dim_to_nm(params[2]);
                    let sym = self.interner.intern("__rect_hole_C");
                    lower_rect_hole_to_macro(&circle_ring_nm(diameter_nm), hx_nm, hy_nm, sym)
                } else {
                    ApertureShape::Circle {
                        diameter_nm,
                        hole_diameter_nm: params
                            .get(1)
                            .copied()
                            .filter(|&v| v > 0.0)
                            .map(|v| self.dim_to_nm(v)),
                    }
                }
            }
            "R" if params.len() >= 2 => {
                let width_nm = self.dim_to_nm(params[0]);
                let height_nm = self.dim_to_nm(params[1]);
                if params.len() >= 4 && params[2] > 0.0 && params[3] > 0.0 {
                    let hx_nm = self.dim_to_nm(params[2]);
                    let hy_nm = self.dim_to_nm(params[3]);
                    let sym = self.interner.intern("__rect_hole_R");
                    lower_rect_hole_to_macro(&rect_ring_nm(width_nm, height_nm), hx_nm, hy_nm, sym)
                } else {
                    ApertureShape::Rectangle {
                        width_nm,
                        height_nm,
                        hole_diameter_nm: params
                            .get(2)
                            .copied()
                            .filter(|&v| v > 0.0)
                            .map(|v| self.dim_to_nm(v)),
                    }
                }
            }
            "O" if params.len() >= 2 => {
                let width_nm = self.dim_to_nm(params[0]);
                let height_nm = self.dim_to_nm(params[1]);
                if params.len() >= 4 && params[2] > 0.0 && params[3] > 0.0 {
                    let hx_nm = self.dim_to_nm(params[2]);
                    let hy_nm = self.dim_to_nm(params[3]);
                    let sym = self.interner.intern("__rect_hole_O");
                    lower_rect_hole_to_macro(
                        &obround_ring_nm(width_nm, height_nm),
                        hx_nm,
                        hy_nm,
                        sym,
                    )
                } else {
                    ApertureShape::Obround {
                        width_nm,
                        height_nm,
                        hole_diameter_nm: params
                            .get(2)
                            .copied()
                            .filter(|&v| v > 0.0)
                            .map(|v| self.dim_to_nm(v)),
                    }
                }
            }
            "P" if params.len() >= 2 => {
                let outer_diameter_nm = self.dim_to_nm(params[0]);
                let vertices = (params[1].round() as u16).clamp(3, 64);
                let rotation_udeg = params
                    .get(2)
                    .copied()
                    .map(|deg| ((deg * 1_000_000.0).round() as i64).rem_euclid(360_000_000) as i32)
                    .unwrap_or(0);
                if params.len() >= 5 && params[3] > 0.0 && params[4] > 0.0 {
                    let hx_nm = self.dim_to_nm(params[3]);
                    let hy_nm = self.dim_to_nm(params[4]);
                    let sym = self.interner.intern("__rect_hole_P");
                    let outer = regular_polygon_ring(outer_diameter_nm, vertices, rotation_udeg);
                    lower_rect_hole_to_macro(&outer, hx_nm, hy_nm, sym)
                } else {
                    ApertureShape::Polygon {
                        outer_diameter_nm,
                        vertices,
                        rotation_udeg,
                        hole_diameter_nm: params
                            .get(3)
                            .copied()
                            .filter(|&v| v > 0.0)
                            .map(|v| self.dim_to_nm(v)),
                    }
                }
            }
            _ => {
                if let Some(tmpl) = self.macros.get(name).cloned() {
                    let sym = self.interner.intern(&tmpl.name);
                    let mut macro_warns = Vec::new();
                    let geom = evaluate_macro_with_warnings(
                        &tmpl,
                        sym,
                        &params,
                        self.units,
                        &mut macro_warns,
                    );
                    for w in macro_warns {
                        self.warn(WarningSeverity::Warning, WarningCategory::Syntax, w);
                    }
                    ApertureShape::Macro(geom)
                } else {
                    self.warn(
                        WarningSeverity::Warning,
                        WarningCategory::Syntax,
                        format!("Undefined aperture macro `{name}` for D{d_code}"),
                    );
                    return;
                }
            }
        };

        self.saw_any_aperture_def = true;
        let meta_id = self.build_aperture_meta();
        let id = ApertureId(self.layer.apertures.len() as u32);
        self.layer.apertures.push(ApertureDef {
            id,
            d_code,
            shape,
            meta_id,
        });
        self.d_code_map.insert(d_code, ApertureEntry::Standard(id));
    }

    fn handle_ab(&mut self, rest: &str) {
        let trimmed = rest.trim();
        if trimmed.is_empty() {
            self.close_ab();
        } else if let Some(after_d) = trimmed.strip_prefix('D')
            && let Ok(d_code) = after_d.parse::<i32>()
        {
            self.saw_any_aperture_def = true;
            self.block_stack.push(OpenBlockFrame {
                d_code,
                primitives: Vec::new(),
                next_draw_order: 0,
            });
        }
    }

    pub(super) fn close_ab(&mut self) {
        let Some(frame) = self.block_stack.pop() else {
            return;
        };
        let block_id = BlockId(self.layer.blocks.len() as u32);
        let bbox = compute_primitives_bbox(&frame.primitives, &self.layer);
        self.layer.blocks.push(BlockDef {
            id: block_id,
            d_code: Some(frame.d_code),
            primitives: frame.primitives,
            bbox,
        });
        let meta_id = self.build_aperture_meta();
        self.d_code_map
            .insert(frame.d_code, ApertureEntry::Block { block_id, meta_id });
        // Rev 2024.05: current point becomes undefined after closing `%AB*%`
        self.current_pt = None;
    }

    fn handle_sr(&mut self, rest: &str) {
        // Any new `%SR%` implicitly closes an already-open `%SR%`
        if self.open_sr.is_some() {
            self.close_sr();
        }
        let trimmed = rest.trim();
        if trimmed.is_empty() {
            return;
        }
        let nx = extract_axis_u32(trimmed, 'X').unwrap_or(1).max(1);
        let ny = extract_axis_u32(trimmed, 'Y').unwrap_or(1).max(1);
        let step_x = extract_axis_float(trimmed, 'I').unwrap_or(0.0);
        let step_y = extract_axis_float(trimmed, 'J').unwrap_or(0.0);

        if nx == 1 && ny == 1 && step_x == 0.0 && step_y == 0.0 {
            return;
        }

        self.open_sr = Some(OpenSrFrame {
            nx,
            ny,
            step_x_nm: self.dim_to_nm(step_x),
            step_y_nm: self.dim_to_nm(step_y),
            primitives: Vec::new(),
            next_draw_order: 0,
            legacy_tf: self.legacy_tf,
        });
    }

    pub(super) fn close_sr(&mut self) {
        let Some(sr) = self.open_sr.take() else {
            return;
        };
        if sr.primitives.is_empty() {
            return;
        }
        let block_id = BlockId(self.layer.blocks.len() as u32);
        let bbox = compute_primitives_bbox(&sr.primitives, &self.layer);
        self.layer.blocks.push(BlockDef {
            id: block_id,
            d_code: None,
            primitives: sr.primitives,
            bbox,
        });

        // Ucamco §4.11: step strictly first in +Y, then in +X!
        const MAX_SR_INSTANCES: usize = 250_000;
        let total = (sr.nx as usize).saturating_mul(sr.ny as usize);
        if total > MAX_SR_INSTANCES {
            self.warn(
                WarningSeverity::Warning,
                WarningCategory::Syntax,
                format!(
                    "Step-and-repeat block ({}x{} = {total} instances) exceeds safety limit ({MAX_SR_INSTANCES}); truncating",
                    sr.nx, sr.ny
                ),
            );
        }
        let sr_tf = if self.block_stack.is_empty() {
            sr.legacy_tf
        } else {
            super::transforms::LegacyImageTransform::default()
        };
        let inst_transform = sr_tf
            .uniform_aperture_transform()
            .unwrap_or(ApertureTransform::IDENTITY);
        let mut emitted = 0usize;
        'sr_loop: for ix in 0..sr.nx {
            for iy in 0..sr.ny {
                if emitted >= MAX_SR_INSTANCES {
                    break 'sr_loop;
                }
                emitted += 1;
                let raw_offset = PointNm::new(
                    i64::from(ix).saturating_mul(sr.step_x_nm),
                    i64::from(iy).saturating_mul(sr.step_y_nm),
                );
                let offset = sr_tf.apply_point(raw_offset);
                self.push_primitive(Primitive {
                    polarity: Polarity::Dark,
                    draw_order: 0,
                    meta_id: MetaId::NONE,
                    kind: PrimitiveKind::BlockInstance {
                        block_id,
                        offset,
                        transform: inst_transform,
                        invert_polarity: false,
                    },
                });
            }
        }
    }

    fn handle_tf(&mut self, rest: &str) {
        let (key, val) = match rest.split_once(',') {
            Some((k, v)) => (k.trim(), v.trim()),
            None => (rest.trim(), ""),
        };
        match key {
            ".FileFunction" => {
                if self.layer.role == LayerRole::Unknown
                    && let Some(r) = parse_file_function_str(val)
                {
                    self.layer.role = r;
                }
            }
            ".FilePolarity" => {
                if let Some(pol) = parse_file_polarity_str(val) {
                    self.layer.file_polarity = pol;
                }
            }
            ".SameCoordinates" if !val.is_empty() => {
                self.layer.same_coordinates_id = Some(self.interner.intern(val));
            }
            _ => {}
        }
    }

    fn handle_ta(&mut self, rest: &str) {
        let (key, val) = match rest.split_once(',') {
            Some((k, v)) => (k.trim().to_owned(), v.trim().to_owned()),
            None => (rest.trim().to_owned(), String::new()),
        };
        if !key.is_empty() {
            self.attrs.aper.insert(key, val);
        }
    }

    fn handle_to(&mut self, rest: &str) {
        let (key, val) = match rest.split_once(',') {
            Some((k, v)) => (k.trim().to_owned(), v.trim().to_owned()),
            None => (rest.trim().to_owned(), String::new()),
        };
        if !key.is_empty() {
            self.attrs.obj.insert(key, val);
        }
    }

    fn handle_td(&mut self, rest: &str) {
        // `%TD` NEVER deletes `%TF` file attributes!
        let name = rest.trim();
        if name.is_empty() {
            self.attrs.aper.clear();
            self.attrs.obj.clear();
        } else {
            self.attrs.aper.remove(name);
            self.attrs.obj.remove(name);
        }
    }

    fn build_aperture_meta(&mut self) -> MetaId {
        if self.attrs.aper.is_empty() {
            return MetaId::NONE;
        }
        let mut fm = FeatureMeta::default();
        self.apply_ta_attrs(&mut fm);
        self.meta.insert(fm)
    }

    pub(super) fn build_object_meta(
        &mut self,
        base_ap_meta: Option<MetaId>,
        default_kind: Option<FeatureKind>,
        include_ta: bool,
    ) -> MetaId {
        let base_empty = base_ap_meta.is_none_or(MetaId::is_none);
        if base_empty
            && self.attrs.obj.is_empty()
            && self.active_level_name.is_none()
            && (!include_ta || self.attrs.aper.is_empty())
        {
            return MetaId::NONE;
        }
        let mut fm = match base_ap_meta {
            Some(id) if !id.is_none() => self.meta.get(id).clone(),
            _ => FeatureMeta::default(),
        };
        if include_ta {
            self.apply_ta_attrs(&mut fm);
        }
        self.apply_to_attrs(&mut fm);
        if self.active_level_name.is_some() {
            fm.level_name = self.active_level_name;
        }
        if fm.kind.is_none() {
            fm.kind = default_kind;
        }
        self.meta.insert(fm)
    }

    fn apply_ta_attrs(&mut self, fm: &mut FeatureMeta) {
        if let Some(val) = self.attrs.aper.get(".AperFunction") {
            fm.aper_function = Some(parse_aper_function(val, self.interner));
        }
        if let Some(val) = self.attrs.aper.get(".DrillTolerance")
            && let Some((p, m)) = val.split_once(',')
            && let (Ok(pv), Ok(mv)) = (p.trim().parse::<f64>(), m.trim().parse::<f64>())
        {
            fm.drill_tolerance = Some((self.dim_to_nm(pv), self.dim_to_nm(mv)));
        }
        if let Some(val) = self.attrs.aper.get(".FlashText")
            && !val.is_empty()
        {
            fm.flash_text = Some(self.interner.intern(val));
            fm.kind = Some(FeatureKind::Text);
        }
    }

    fn apply_to_attrs(&mut self, fm: &mut FeatureMeta) {
        if let Some(val) = self.attrs.obj.get(".N") {
            let trimmed = val.trim();
            if trimmed.is_empty() {
                fm.nets = NetRef::Unconnected;
            } else if trimmed.eq_ignore_ascii_case("N/C") {
                fm.nets = NetRef::NoConnect;
            } else {
                let mut nets: SmallVec<[SymbolId; 1]> = SmallVec::new();
                for n in trimmed.split(',') {
                    let nt = n.trim();
                    if !nt.is_empty() {
                        nets.push(self.interner.intern(nt));
                    }
                }
                if nets.is_empty() {
                    fm.nets = NetRef::Unconnected;
                } else {
                    fm.nets = NetRef::Nets(nets);
                }
            }
        }
        if let Some(val) = self.attrs.obj.get(".C")
            && !val.trim().is_empty()
        {
            fm.component_ref = Some(self.interner.intern(val.trim()));
        }
        if let Some(val) = self.attrs.obj.get(".P") {
            let parts: Vec<&str> = val.split(',').map(str::trim).collect();
            if let Some(&comp) = parts.first()
                && !comp.is_empty()
            {
                let component = self.interner.intern(comp);
                let pin = parts
                    .get(1)
                    .copied()
                    .filter(|s| !s.is_empty())
                    .map(|s| self.interner.intern(s));
                let function = parts
                    .get(2)
                    .copied()
                    .filter(|s| !s.is_empty())
                    .map(|s| self.interner.intern(s));
                fm.pin_ref = Some(PinRef {
                    component,
                    pin,
                    function,
                });
            }
        }

        // Gerber X3 component attributes
        let has_x3 = self.attrs.obj.contains_key(".CRot")
            || self.attrs.obj.contains_key(".CMnt")
            || self.attrs.obj.contains_key(".CMPN")
            || self.attrs.obj.contains_key(".CVal")
            || self.attrs.obj.contains_key(".CFtp")
            || self.attrs.obj.contains_key(".CHgt");
        if has_x3 {
            let mut cm = fm.component_meta.take().unwrap_or_default();
            if let Some(v) = self.attrs.obj.get(".CRot")
                && let Ok(deg) = v.trim().parse::<f64>()
            {
                cm.rotation_udeg =
                    Some(((deg * 1_000_000.0).round() as i64).rem_euclid(360_000_000) as i32);
            }
            if let Some(v) = self.attrs.obj.get(".CMnt") {
                cm.mount = Some(match v.trim().to_ascii_uppercase().as_str() {
                    "SMD" => MountType::Smd,
                    "TH" => MountType::ThroughHole,
                    "PRESSFIT" => MountType::Pressfit,
                    _ => MountType::Other,
                });
            }
            if let Some(v) = self.attrs.obj.get(".CMPN")
                && !v.trim().is_empty()
            {
                cm.mpn = Some(self.interner.intern(v.trim()));
            }
            if let Some(v) = self.attrs.obj.get(".CVal")
                && !v.trim().is_empty()
            {
                cm.value = Some(self.interner.intern(v.trim()));
            }
            if let Some(v) = self.attrs.obj.get(".CFtp")
                && !v.trim().is_empty()
            {
                cm.footprint = Some(self.interner.intern(v.trim()));
            }
            if let Some(v) = self.attrs.obj.get(".CHgt")
                && let Ok(h) = v.trim().parse::<f64>()
            {
                cm.height_nm = Some(self.dim_to_nm(h));
            }
            fm.component_meta = Some(cm);
            if fm.kind.is_none() {
                fm.kind = Some(FeatureKind::Component);
            }
        }
    }
}

/// Parse `%TA.AperFunction` string into [`AperFunction`].
pub fn parse_aper_function(val: &str, interner: &mut SymbolInterner) -> AperFunction {
    let head = val.split(',').next().unwrap_or("").trim();
    let second = val.split(',').nth(1).map(str::trim).unwrap_or("");
    match head {
        "SMDPad" => {
            if second.eq_ignore_ascii_case("SMDef") {
                AperFunction::SmdPadSmDef
            } else {
                AperFunction::SmdPadCuDef
            }
        }
        "ViaPad" => AperFunction::ViaPad,
        "ComponentPad" => AperFunction::ComponentPad,
        "ThermalReliefPad" => AperFunction::ThermalReliefPad,
        "HeatsinkPad" => AperFunction::HeatsinkPad,
        "CastellatedPad" => AperFunction::CastellatedPad,
        "FiducialPad" => AperFunction::FiducialPad,
        "Conductor" => AperFunction::Conductor,
        "NonConductor" => AperFunction::NonConductor,
        "EtchedComponent" => AperFunction::EtchedComponent,
        "AntiPad" => AperFunction::AntiPad,
        "Profile" => AperFunction::Profile,
        "ComponentDrill" => AperFunction::ComponentDrill,
        "ViaDrill" => AperFunction::ViaDrill,
        "MechanicalDrill" => AperFunction::MechanicalDrill,
        "Backdrill" => AperFunction::Backdrill,
        "ComponentMain" => AperFunction::ComponentMain,
        "ComponentOutline" => AperFunction::ComponentOutline,
        "ComponentPin" => AperFunction::ComponentPin,
        _ => AperFunction::Other(interner.intern(val)),
    }
}
