use pcb_ir::{
    AperFunction, ContourSegment, FeatureKind, FeatureMeta, Layer, LayerSpan, MetaId, MetaTable,
    ParseWarning, PointNm, Polarity, Primitive, PrimitiveKind, WarningCategory, WarningSeverity,
};

use crate::excellon::format::{
    apply_coord_words, extract_word, parse_excellon_coord, parse_excellon_dim,
};
use crate::excellon::header::{ToolInfo, starts_with_control_token};

use super::{ExcellonState, PatternOp, RoutInterp};

impl ExcellonState {
    pub(super) fn execute_body_command(
        &mut self,
        upper: &str,
        raw_code: &str,
        line_num: u32,
        meta: &mut MetaTable,
        layer: &mut Layer,
        warnings: &mut Vec<ParseWarning>,
    ) {
        // G85 linear slot: `X#Y#G85X#Y#` or `G85X#Y#`
        if let Some(g85_pos) = upper.find("G85")
            && (g85_pos == 0 || starts_with_coord_axis(upper))
        {
            self.inc_g(85);
            let tnum = self.ensure_active_tool();
            let left = &upper[..g85_pos];
            let right = &upper[g85_pos + 3..];
            let start_raw = apply_coord_words(
                left,
                self.raw_pt,
                self.fmt,
                self.incremental,
                self.total_x_offset(),
                self.total_y_offset(),
            );
            let end_raw = apply_coord_words(
                right,
                start_raw,
                self.fmt,
                self.incremental,
                self.total_x_offset(),
                self.total_y_offset(),
            );
            self.raw_pt = end_raw;
            if let Some(tnum) = tnum {
                let start = self.axis_xform.apply_point(start_raw);
                let end = self.axis_xform.apply_point(end_raw);
                if self.pattern_recording {
                    self.pattern_buffer.push(PatternOp::SlotLine {
                        tool: tnum,
                        start: start_raw,
                        end: end_raw,
                    });
                }
                self.emit_single_slot_raw(
                    tnum,
                    ContourSegment::Line { start, end },
                    true,
                    meta,
                    layer,
                );
            }
            return;
        }

        // G87 routed slot (`#2`): `G87X#Y#` from current_pos to (x, y)
        if let Some(rest) = upper.strip_prefix("G87") {
            self.inc_g(87);
            let tnum = self.ensure_active_tool();
            let start_raw = self.raw_pt;
            let end_raw = apply_coord_words(
                rest,
                start_raw,
                self.fmt,
                self.incremental,
                self.total_x_offset(),
                self.total_y_offset(),
            );
            self.raw_pt = end_raw;
            if let Some(tnum) = tnum {
                let start = self.axis_xform.apply_point(start_raw);
                let end = self.axis_xform.apply_point(end_raw);
                if self.pattern_recording {
                    self.pattern_buffer.push(PatternOp::SlotLine {
                        tool: tnum,
                        start: start_raw,
                        end: end_raw,
                    });
                }
                self.emit_single_slot_raw(
                    tnum,
                    ContourSegment::Line { start, end },
                    true,
                    meta,
                    layer,
                );
            }
            return;
        }

        // G32 (CW) / G33 (CCW) routed circle (`#3`)
        if upper.starts_with("G32") || upper.starts_with("G33") {
            let clockwise = upper.starts_with("G32");
            self.inc_g(if clockwise { 32 } else { 33 });
            let rest = &upper[3..];
            let tnum = self.ensure_active_tool();
            let target_raw = apply_coord_words(
                rest,
                self.raw_pt,
                self.fmt,
                self.incremental,
                self.total_x_offset(),
                self.total_y_offset(),
            );
            let (center_raw, start_raw) = if let Some(a_str) = extract_word(rest, 'A') {
                let r_nm = parse_excellon_dim(a_str, self.fmt).abs();
                let c = target_raw;
                let s = PointNm::new(c.x.saturating_add(r_nm), c.y);
                (c, s)
            } else if extract_word(rest, 'I').is_some() || extract_word(rest, 'J').is_some() {
                let i_nm = extract_word(rest, 'I').map_or(0, |s| parse_excellon_coord(s, self.fmt));
                let j_nm = extract_word(rest, 'J').map_or(0, |s| parse_excellon_coord(s, self.fmt));
                let s = target_raw;
                let c = PointNm::new(s.x.saturating_add(i_nm), s.y.saturating_add(j_nm));
                (c, s)
            } else {
                // Center at (X, Y), start at previous position
                (target_raw, self.raw_pt)
            };
            self.raw_pt = target_raw;

            if let Some(tnum) = tnum {
                let flip = self.axis_xform.is_odd_reflection();
                let eff_cw = if flip { !clockwise } else { clockwise };
                let center = self.axis_xform.apply_point(center_raw);
                let start = self.axis_xform.apply_point(start_raw);
                if self.pattern_recording {
                    self.pattern_buffer.push(PatternOp::SlotArc {
                        tool: tnum,
                        start: start_raw,
                        end: start_raw,
                        center: center_raw,
                        clockwise,
                        full_circle: true,
                    });
                }
                self.emit_single_slot_raw(
                    tnum,
                    ContourSegment::Arc {
                        start,
                        end: start,
                        center,
                        clockwise: eff_cw,
                        full_circle: true,
                    },
                    true,
                    meta,
                    layer,
                );
            }
            return;
        }

        // Routing rapid move `G00X#Y#` (or routed linear segment if `tool_down == true`, `#52`)
        if let Some(rest) = upper.strip_prefix("G00") {
            self.inc_g(0);
            self.rout_mode = true;
            let next_raw = apply_coord_words(
                rest,
                self.raw_pt,
                self.fmt,
                self.incremental,
                self.total_x_offset(),
                self.total_y_offset(),
            );
            if self.tool_down {
                if next_raw != self.raw_pt {
                    self.push_rout_line(self.raw_pt, next_raw);
                }
            } else {
                self.flush_slot(meta, layer);
            }
            self.raw_pt = next_raw;
            return;
        }

        // Linear rout `G01X#Y#` (sets modal `RoutInterp::Linear`, `#51`)
        if let Some(rest) = upper.strip_prefix("G01") {
            self.inc_g(1);
            self.rout_mode = true;
            self.rout_interp = RoutInterp::Linear;
            let next_raw = apply_coord_words(
                rest,
                self.raw_pt,
                self.fmt,
                self.incremental,
                self.total_x_offset(),
                self.total_y_offset(),
            );
            if self.tool_down && next_raw != self.raw_pt {
                self.push_rout_line(self.raw_pt, next_raw);
            }
            self.raw_pt = next_raw;
            return;
        }

        // Circular rout `G02` (CW) / `G03` (CCW) with `A#` radius or `I#J#` (`#51`, `#89`)
        if upper.starts_with("G02") || upper.starts_with("G03") {
            let clockwise = upper.starts_with("G02");
            self.inc_g(if clockwise { 2 } else { 3 });
            self.rout_mode = true;
            self.rout_interp = if clockwise {
                RoutInterp::ArcCw
            } else {
                RoutInterp::ArcCcw
            };
            let rest = &upper[3..];
            self.execute_rout_arc(rest, clockwise, line_num, warnings);
            return;
        }

        // Repeat Hole command `R<count>[X<dx>][Y<dy>]`
        if upper.starts_with('R')
            && upper.as_bytes().get(1).is_some_and(u8::is_ascii_digit)
            && let Some(count_str) = extract_word(upper, 'R')
            && let Ok(raw_count) = count_str.parse::<usize>()
        {
            self.stats.repeat_count += 1;
            const MAX_REPEAT_HITS: usize = 100_000;
            let count = if raw_count > MAX_REPEAT_HITS {
                self.warn(
                    warnings,
                    Some(line_num),
                    WarningSeverity::Warning,
                    WarningCategory::Syntax,
                    format!(
                        "Repeat drill count R{raw_count} exceeds safety limit ({MAX_REPEAT_HITS}); truncating"
                    ),
                );
                MAX_REPEAT_HITS
            } else {
                raw_count
            };
            let dx = extract_word(upper, 'X').map_or(0, |s| parse_excellon_coord(s, self.fmt));
            let dy = extract_word(upper, 'Y').map_or(0, |s| parse_excellon_coord(s, self.fmt));
            if !self.rout_mode
                && let Some(tnum) = self.ensure_active_tool()
            {
                for _ in 0..count {
                    self.raw_pt = PointNm::new(
                        self.raw_pt.x.saturating_add(dx),
                        self.raw_pt.y.saturating_add(dy),
                    );
                    if self.pattern_recording {
                        self.pattern_buffer.push(PatternOp::DrillHit {
                            tool: tnum,
                            center: self.raw_pt,
                        });
                    }
                    let pt = self.axis_xform.apply_point(self.raw_pt);
                    self.emit_drill_hit_raw(tnum, pt, true, meta, layer);
                }
            }
            return;
        }

        // Coordinate-only line: MUST begin with valid `X` or `Y` axis (`#1`)
        if starts_with_coord_axis(upper) {
            if self.rout_mode && self.tool_down {
                match self.rout_interp {
                    RoutInterp::Linear => {
                        let next_raw = apply_coord_words(
                            upper,
                            self.raw_pt,
                            self.fmt,
                            self.incremental,
                            self.total_x_offset(),
                            self.total_y_offset(),
                        );
                        if next_raw != self.raw_pt {
                            self.push_rout_line(self.raw_pt, next_raw);
                        }
                        self.raw_pt = next_raw;
                    }
                    RoutInterp::ArcCw => {
                        self.execute_rout_arc(upper, true, line_num, warnings);
                    }
                    RoutInterp::ArcCcw => {
                        self.execute_rout_arc(upper, false, line_num, warnings);
                    }
                }
            } else if !self.rout_mode {
                let next_raw = apply_coord_words(
                    upper,
                    self.raw_pt,
                    self.fmt,
                    self.incremental,
                    self.total_x_offset(),
                    self.total_y_offset(),
                );
                if let Some(tnum) = self.ensure_active_tool() {
                    if self.pattern_recording {
                        self.pattern_buffer.push(PatternOp::DrillHit {
                            tool: tnum,
                            center: next_raw,
                        });
                    }
                    let pt = self.axis_xform.apply_point(next_raw);
                    self.emit_drill_hit_raw(tnum, pt, true, meta, layer);
                }
                self.raw_pt = next_raw;
            } else {
                // In rout mode with tool up: just update position
                self.raw_pt = apply_coord_words(
                    upper,
                    self.raw_pt,
                    self.fmt,
                    self.incremental,
                    self.total_x_offset(),
                    self.total_y_offset(),
                );
            }
            return;
        }

        // Unknown / unrecognized body line (`#1`): warn and skip — NEVER emit a phantom hit
        self.warn(
            warnings,
            Some(line_num),
            WarningSeverity::Warning,
            WarningCategory::Syntax,
            format!("Unrecognized Excellon command '{raw_code}'; skipping"),
        );
    }

    pub(super) fn push_rout_line(&mut self, start_raw: PointNm, end_raw: PointNm) {
        if self.pattern_recording
            && let Some(tnum) = self.current_tool
        {
            self.pattern_buffer.push(PatternOp::SlotLine {
                tool: tnum,
                start: start_raw,
                end: end_raw,
            });
        }
        let start = self.axis_xform.apply_point(start_raw);
        let end = self.axis_xform.apply_point(end_raw);
        self.current_slot_path
            .push(ContourSegment::Line { start, end });
    }

    pub(super) fn execute_rout_arc(
        &mut self,
        rest: &str,
        clockwise: bool,
        line_num: u32,
        warnings: &mut Vec<ParseWarning>,
    ) {
        let next_raw = apply_coord_words(
            rest,
            self.raw_pt,
            self.fmt,
            self.incremental,
            self.total_x_offset(),
            self.total_y_offset(),
        );

        let a_opt = extract_word(rest, 'A').map(|s| parse_excellon_dim(s, self.fmt).abs());
        let i_opt = extract_word(rest, 'I').map(|s| parse_excellon_coord(s, self.fmt));
        let j_opt = extract_word(rest, 'J').map(|s| parse_excellon_coord(s, self.fmt));

        if let Some(a) = a_opt {
            self.last_a = Some(a);
            self.last_i = None;
            self.last_j = None;
        } else if i_opt.is_some() || j_opt.is_some() {
            self.last_i = i_opt.or(Some(0));
            self.last_j = j_opt.or(Some(0));
            self.last_a = None;
        }

        if self.tool_down {
            let start_raw = self.raw_pt;
            let (center_raw, full_circle) = if let Some(r_nm) = a_opt.or(self.last_a) {
                if start_raw == next_raw && r_nm > 0 {
                    // Full 360° circle with explicit `A > 0` (`#89`)
                    self.warn(
                        warnings,
                        Some(line_num),
                        WarningSeverity::Warning,
                        WarningCategory::Syntax,
                        "Full-circle routed arc with radius A has ambiguous center; offsetting center by +A along X".into(),
                    );
                    (
                        PointNm::new(start_raw.x.saturating_add(r_nm), start_raw.y),
                        true,
                    )
                } else {
                    let chord = ((next_raw.x - start_raw.x) as f64)
                        .hypot((next_raw.y - start_raw.y) as f64);
                    if (2.0 * (r_nm as f64)) + 10.0 < chord {
                        self.warn(
                            warnings,
                            Some(line_num),
                            WarningSeverity::Warning,
                            WarningCategory::Syntax,
                            format!(
                                "Arc radius A ({:.4} mm) is less than half the chord length ({:.4} mm); clamping to semicircle",
                                (r_nm as f64) / 1_000_000.0,
                                (chord * 0.5) / 1_000_000.0
                            ),
                        );
                    }
                    (
                        arc_center_from_radius(start_raw, next_raw, r_nm, clockwise),
                        start_raw == next_raw,
                    )
                }
            } else {
                let i_nm = i_opt.or(self.last_i).unwrap_or(0);
                let j_nm = j_opt.or(self.last_j).unwrap_or(0);
                (
                    PointNm::new(
                        start_raw.x.saturating_add(i_nm),
                        start_raw.y.saturating_add(j_nm),
                    ),
                    start_raw == next_raw,
                )
            };

            if self.pattern_recording
                && let Some(tnum) = self.current_tool
            {
                self.pattern_buffer.push(PatternOp::SlotArc {
                    tool: tnum,
                    start: start_raw,
                    end: next_raw,
                    center: center_raw,
                    clockwise,
                    full_circle,
                });
            }

            let flip = self.axis_xform.is_odd_reflection();
            let eff_cw = if flip { !clockwise } else { clockwise };
            self.current_slot_path.push(ContourSegment::Arc {
                start: self.axis_xform.apply_point(start_raw),
                end: self.axis_xform.apply_point(next_raw),
                center: self.axis_xform.apply_point(center_raw),
                clockwise: eff_cw,
                full_circle,
            });
        }
        self.raw_pt = next_raw;
    }

    pub(super) fn emit_drill_hit_raw(
        &mut self,
        tnum: u32,
        center: PointNm,
        _from_primary: bool,
        meta: &mut MetaTable,
        layer: &mut Layer,
    ) {
        let Some(ti) = self.tools.get(&tnum) else {
            return;
        };
        let meta_id = build_drill_meta(ti, FeatureKind::Drill, meta);
        let is_backdrill = matches!(self.file_span, LayerSpan::Backdrill { .. })
            || ti.aper_function == Some(AperFunction::Backdrill);
        layer.primitives.push(Primitive {
            polarity: Polarity::Dark,
            draw_order: self.next_draw_order,
            meta_id,
            kind: PrimitiveKind::DrillHit {
                center,
                finished_diameter_nm: ti.diameter_nm,
                plated: ti.plated.unwrap_or(self.file_plated_default),
                span: self.file_span,
                is_backdrill,
                tool_number: Some(tnum),
            },
        });
        self.next_draw_order += 1;
        let entry = self.stats.tool_usage.entry(tnum).or_default();
        entry.hit_count += 1;
    }

    pub(super) fn emit_single_slot_raw(
        &mut self,
        tnum: u32,
        seg: ContourSegment,
        _from_primary: bool,
        meta: &mut MetaTable,
        layer: &mut Layer,
    ) {
        let Some(ti) = self.tools.get(&tnum) else {
            return;
        };
        let len_nm = segment_length_nm(&seg);
        let meta_id = build_drill_meta(ti, FeatureKind::Slot, meta);
        layer.primitives.push(Primitive {
            polarity: Polarity::Dark,
            draw_order: self.next_draw_order,
            meta_id,
            kind: PrimitiveKind::DrillSlot {
                path: vec![seg],
                width_nm: ti.diameter_nm,
                plated: ti.plated.unwrap_or(self.file_plated_default),
                span: self.file_span,
                tool_number: Some(tnum),
            },
        });
        self.next_draw_order += 1;
        let entry = self.stats.tool_usage.entry(tnum).or_default();
        entry.slot_count += 1;
        entry.total_slot_length_nm = entry.total_slot_length_nm.saturating_add(len_nm);
    }

    pub(super) fn flush_slot(&mut self, meta: &mut MetaTable, layer: &mut Layer) {
        if self.current_slot_path.is_empty() {
            return;
        }
        let segs = std::mem::take(&mut self.current_slot_path);
        let total_len: i64 = segs
            .iter()
            .map(segment_length_nm)
            .fold(0i64, i64::saturating_add);
        let (width_nm, plated, meta_id) = match self.current_tool.and_then(|t| self.tools.get(&t)) {
            Some(ti) => (
                ti.diameter_nm,
                ti.plated.unwrap_or(self.file_plated_default),
                build_drill_meta(ti, FeatureKind::Slot, meta),
            ),
            None => (0, self.file_plated_default, MetaId::NONE),
        };
        if let Some(tnum) = self.current_tool {
            let entry = self.stats.tool_usage.entry(tnum).or_default();
            entry.route_count += 1;
            entry.total_slot_length_nm = entry.total_slot_length_nm.saturating_add(total_len);
        }
        layer.primitives.push(Primitive {
            polarity: Polarity::Dark,
            draw_order: self.next_draw_order,
            meta_id,
            kind: PrimitiveKind::DrillSlot {
                path: segs,
                width_nm,
                plated,
                span: self.file_span,
                tool_number: self.current_tool,
            },
        });
        self.next_draw_order += 1;
    }
}

/// Returns `true` if `upper` begins with a valid `X` or `Y` coordinate word (followed by a digit, `+`, `-`, `.`, or `,`).
pub(super) fn starts_with_coord_axis(upper: &str) -> bool {
    let bytes = upper.as_bytes();
    bytes.len() >= 2
        && matches!(bytes[0], b'X' | b'Y')
        && (bytes[1].is_ascii_digit() || matches!(bytes[1], b'+' | b'-' | b'.' | b','))
}

/// Parse a leading 1- or 2-digit G/M code (e.g. `G04`, `G40`, `G82`) when followed by non-digit.
pub(super) fn parse_leading_code(upper: &str, prefix: char) -> Option<u16> {
    let rest = upper.strip_prefix(prefix)?;
    let digits_len = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits_len == 0 || digits_len > 3 {
        return None;
    }
    rest[..digits_len].parse::<u16>().ok()
}

/// Returns `true` for header/machine bookkeeping lines (`DETECT`, `ATC`, `VER`, `TCST`,
/// `AFS`, `BLKD`, `SBK`, `SG`, and standalone `S<num>`/`F<num>`/`Z<num>`/`H<num>`/`C<num>`).
pub(super) fn is_machine_bookkeeping_line(upper: &str) -> bool {
    for kw in [
        "DETECT", "ATC", "VER", "TCST", "AFS", "BLKD", "SBK", "SG", "INCH", "METRIC",
    ] {
        if starts_with_control_token(upper, kw) {
            return true;
        }
    }
    // Standalone spindle/feed/retract/hit-limit/diameter register lines (`S500`, `F100`, `Z-10`, `H1000`, `C0.5`)
    if let Some(&first) = upper.as_bytes().first()
        && matches!(first, b'S' | b'F' | b'Z' | b'H' | b'C')
        && upper.len() >= 2
        && upper[1..]
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'.' | b',' | b'+' | b'-'))
    {
        return true;
    }
    false
}

pub(super) fn segment_length_nm(seg: &ContourSegment) -> i64 {
    match *seg {
        ContourSegment::Line { start, end } => {
            let dx = (end.x - start.x) as f64;
            let dy = (end.y - start.y) as f64;
            dx.hypot(dy).round() as i64
        }
        ContourSegment::Arc {
            start,
            end,
            center,
            clockwise,
            full_circle,
        } => {
            let r = ((start.x - center.x) as f64).hypot((start.y - center.y) as f64);
            if full_circle {
                return (2.0 * std::f64::consts::PI * r).round() as i64;
            }
            let a0 = ((start.y - center.y) as f64).atan2((start.x - center.x) as f64);
            let a1 = ((end.y - center.y) as f64).atan2((end.x - center.x) as f64);
            let mut sweep = if clockwise { a0 - a1 } else { a1 - a0 };
            if sweep <= 0.0 {
                sweep += 2.0 * std::f64::consts::PI;
            }
            (r * sweep).round() as i64
        }
    }
}

pub(super) fn build_drill_meta(ti: &ToolInfo, kind: FeatureKind, meta: &mut MetaTable) -> MetaId {
    let fm = FeatureMeta {
        kind: Some(kind),
        aper_function: ti.aper_function,
        drill_tolerance: ti.tolerance_nm,
        ..FeatureMeta::default()
    };
    meta.insert(fm)
}

/// Compute arc center from `start`, `end`, and unsigned radius `r_nm` spanning `<= 180 deg` (XNC §3.13-3.14).
fn arc_center_from_radius(start: PointNm, end: PointNm, r_nm: i64, clockwise: bool) -> PointNm {
    let mx = ((start.x + end.x) as f64) * 0.5;
    let my = ((start.y + end.y) as f64) * 0.5;
    let dx = (end.x - start.x) as f64;
    let dy = (end.y - start.y) as f64;
    let d = dx.hypot(dy);
    if d <= 1e-6 {
        return start;
    }
    let r = (r_nm as f64).max(d * 0.5);
    let h = (r * r - (d * 0.5) * (d * 0.5)).max(0.0).sqrt();
    // Unit left normal of (start -> end): (-dy/d, dx/d)
    // For CCW <= 180 deg, center is to the LEFT of chord; for CW <= 180 deg, to the RIGHT.
    let sign = if clockwise { -1.0 } else { 1.0 };
    let cx = mx + sign * (-dy / d) * h;
    let cy = my + sign * (dx / d) * h;
    PointNm::new(cx.round() as i64, cy.round() as i64)
}
