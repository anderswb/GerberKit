use pcb_ir::{
    AperFunction, ContourSegment, Layer, LayerRole, MetaTable, ParseWarning, PointNm,
    SymbolInterner, WarningCategory, WarningSeverity,
};

use crate::Units;
use crate::excellon::format::{extract_word, parse_excellon_coord, to_nm};
use crate::excellon::header::{
    ParsedToolCommand, ToolInfo, parse_allegro_excellon_comment, parse_ici_directive,
    parse_tool_command, parse_tool_diameter, parse_unit_line_flags, split_inline_comment,
    starts_with_control_token,
};
use crate::excellon::tooltable::default_undefined_tool_diameter_nm;
use crate::gbrjob::parse_file_function_str;
use crate::gerber::parse_aper_function;

use super::emit::{is_machine_bookkeeping_line, parse_leading_code};
use super::{AxisTransform, ExcellonState, PatternOp};

impl ExcellonState {
    /// Process a single physical line. Returns `true` on `M30` end-of-program.
    pub(super) fn process_line(
        &mut self,
        raw_line: &str,
        line_num: u32,
        interner: &mut SymbolInterner,
        meta: &mut MetaTable,
        layer: &mut Layer,
        warnings: &mut Vec<ParseWarning>,
    ) -> bool {
        let line = raw_line.trim();
        if line.is_empty() {
            return false;
        }

        // Full-line `;` comment: XNC `; #@!`, Allegro `;Tnn Holesize ...`, `;TYPE=...`
        if let Some(after_semi) = line.strip_prefix(';') {
            let trimmed = after_semi.trim_start();
            self.push_comment(trimmed);
            if let Some(xnc) = trimmed.strip_prefix("#@!") {
                let attr = xnc.trim();
                if let Some(val) = attr.strip_prefix("TF.FileFunction,") {
                    if let Some(r) = parse_file_function_str(val) {
                        if let LayerRole::Drill { plated, span, .. } = r {
                            self.file_plated_default = plated;
                            self.file_span = span;
                        }
                        if layer.role == LayerRole::Unknown {
                            layer.role = r;
                        }
                    }
                } else if let Some(val) = attr.strip_prefix("TA.AperFunction,") {
                    self.active_ta_aper_fn = Some(parse_aper_function(val, interner));
                } else if let Some(val) = attr.strip_prefix("TA.DrillTolerance,") {
                    if let Some((p, m)) = val.split_once(',')
                        && let (Ok(pv), Ok(mv)) = (
                            p.trim().replace(',', ".").parse::<f64>(),
                            m.trim().replace(',', ".").parse::<f64>(),
                        )
                    {
                        self.active_ta_tol =
                            Some((to_nm(pv, self.fmt.units), to_nm(mv, self.fmt.units)));
                    }
                } else if attr.starts_with("TD") {
                    self.active_ta_aper_fn = None;
                    self.active_ta_tol = None;
                }
            } else {
                parse_allegro_excellon_comment(
                    trimmed,
                    self.fmt.units,
                    &mut self.tools,
                    &mut self.active_type_plated,
                    &mut self.file_plated_default,
                );
            }
            return false;
        }

        // Strip inline `;` comment before command dispatch (`#56`)
        let (code, inline_comment) = split_inline_comment(line);
        if let Some(c) = inline_comment {
            self.push_comment(c);
        }
        if code.is_empty() {
            return false;
        }

        let upper = code.to_ascii_uppercase();

        // Operator message / canned text M-codes (`#1`, `#88`): NEVER emit hits
        if starts_with_control_token(&upper, "M45")
            || starts_with_control_token(&upper, "M47")
            || starts_with_control_token(&upper, "M97")
            || starts_with_control_token(&upper, "M98")
        {
            if let Ok(mcode) = upper[1..3].parse::<u16>() {
                self.inc_m(mcode);
            }
            let payload = code[3..].trim_start_matches([',', ' ', '\t']);
            self.push_comment(if payload.is_empty() { code } else { payload });
            return false;
        }

        if starts_with_control_token(&upper, "M48") {
            self.inc_m(48);
            self.in_header = true;
            return false;
        }
        if starts_with_control_token(&upper, "%") {
            self.in_header = false;
            return false;
        }
        if starts_with_control_token(&upper, "M95") {
            self.inc_m(95);
            self.in_header = false;
            return false;
        }
        if starts_with_control_token(&upper, "M30") {
            self.inc_m(30);
            self.saw_eof_marker = true;
            self.flush_slot(meta, layer);
            return true;
        }
        if starts_with_control_token(&upper, "M00") {
            self.inc_m(0);
            self.saw_eof_marker = true;
            self.flush_slot(meta, layer);
            // Allegro `TOOL-SELECT NO` manual tool stepping
            if !self.explicit_tool_select {
                let next_tool = match self.current_tool {
                    Some(cur) => self.tools.keys().copied().filter(|&k| k > cur).min(),
                    None => self.tools.keys().copied().min(),
                };
                if next_tool.is_some() {
                    self.used_implicit_tool = true;
                }
                self.current_tool = next_tool;
            }
            return false;
        }

        // `FMAT,1` rejection (`#61`) vs `FMAT,2`
        if upper.starts_with("FMAT") {
            let arg = upper
                .strip_prefix("FMAT")
                .unwrap_or("")
                .trim_start()
                .trim_start_matches(',')
                .trim();
            if arg.starts_with('1') && !arg.starts_with("10") {
                self.warn(
                    warnings,
                    Some(line_num),
                    WarningSeverity::Error,
                    WarningCategory::Syntax,
                    "Excellon Format 1 (FMAT,1) is unsupported".into(),
                );
            }
            self.push_machine_note(code);
            return false;
        }

        // `ICI,ON` / `ICI,OFF` (`#54`)
        if let Some(inc) = parse_ici_directive(&upper) {
            self.incremental = inc;
            self.push_machine_note(code);
            return false;
        }

        // `METRIC` / `INCH` header directives
        if starts_with_control_token(&upper, "METRIC") {
            self.saw_explicit_unit_directive = true;
            if self.format_override.is_none() {
                let prev_units = self.fmt.units;
                self.fmt.units = Units::Millimeters;
                let mut zs = None;
                let mut digs = None;
                parse_unit_line_flags(&upper, &mut zs, &mut digs);
                if let Some(z) = zs {
                    self.fmt.zero_suppression = z;
                }
                if let Some((i, d)) = digs {
                    self.fmt.integer_digits = i;
                    self.fmt.decimal_digits = d;
                    self.saved_metric_digits = (i, d);
                } else if prev_units != Units::Millimeters {
                    (self.fmt.integer_digits, self.fmt.decimal_digits) = self.saved_metric_digits;
                }
            }
            return false;
        }
        if starts_with_control_token(&upper, "INCH") {
            self.saw_explicit_unit_directive = true;
            if self.format_override.is_none() {
                let prev_units = self.fmt.units;
                self.fmt.units = Units::Inches;
                let mut zs = None;
                let mut digs = None;
                parse_unit_line_flags(&upper, &mut zs, &mut digs);
                if let Some(z) = zs {
                    self.fmt.zero_suppression = z;
                }
                if let Some((i, d)) = digs {
                    self.fmt.integer_digits = i;
                    self.fmt.decimal_digits = d;
                    self.saved_inch_digits = (i, d);
                } else if prev_units != Units::Inches {
                    (self.fmt.integer_digits, self.fmt.decimal_digits) = self.saved_inch_digits;
                }
            }
            return false;
        }

        // `M71` (Metric) / `M72` (Inch) in header or body (`#55`)
        if starts_with_control_token(&upper, "M71") {
            self.inc_m(71);
            if self.format_override.is_none() {
                self.handle_unit_switch(Units::Millimeters, line_num, warnings);
            }
            self.saw_explicit_unit_directive = true;
            return false;
        }
        if starts_with_control_token(&upper, "M72") {
            self.inc_m(72);
            if self.format_override.is_none() {
                self.handle_unit_switch(Units::Inches, line_num, warnings);
            }
            self.saw_explicit_unit_directive = true;
            return false;
        }

        // `G90` (Absolute) / `G91` (Incremental)
        if starts_with_control_token(&upper, "G90") {
            self.inc_g(90);
            self.incremental = false;
            return false;
        }
        if starts_with_control_token(&upper, "G91") {
            self.inc_g(91);
            self.incremental = true;
            return false;
        }

        // `G93X<x>Y<y>` Zero Set (`#4`): sets zero_offset, NEVER emits a drill hit
        if let Some(rest) = upper.strip_prefix("G93") {
            self.inc_g(93);
            let x = extract_word(rest, 'X').map_or(0, |s| parse_excellon_coord(s, self.fmt));
            let y = extract_word(rest, 'Y').map_or(0, |s| parse_excellon_coord(s, self.fmt));
            self.zero_offset = PointNm::new(x, y);
            return false;
        }

        // `G05` (Drill mode) — may have coordinates on the same line (e.g. `G05X100Y200`)
        if let Some(rest) = upper.strip_prefix("G05")
            && (rest.is_empty() || rest.as_bytes().first().is_some_and(|b| !b.is_ascii_digit()))
        {
            self.inc_g(5);
            self.flush_slot(meta, layer);
            self.rout_mode = false;
            let rest = rest.trim();
            if !rest.is_empty() {
                self.execute_body_command(rest, code, line_num, meta, layer, warnings);
            }
            return false;
        }

        // `M14` (`#53`) / `M15` (tool down), `M16` / `M17` (tool up)
        if starts_with_control_token(&upper, "M14") {
            self.inc_m(14);
            self.tool_down = true;
            return false;
        }
        if starts_with_control_token(&upper, "M15") {
            self.inc_m(15);
            self.tool_down = true;
            return false;
        }
        if starts_with_control_token(&upper, "M16") || starts_with_control_token(&upper, "M17") {
            if let Ok(mc) = upper[1..3].parse::<u16>() {
                self.inc_m(mc);
            }
            self.tool_down = false;
            self.flush_slot(meta, layer);
            return false;
        }

        // Pattern record & replay (`M25`, `M01`, `M02`, `M08`, `#5`)
        if starts_with_control_token(&upper, "M25") {
            self.inc_m(25);
            self.pattern_recording = true;
            self.pattern_buffer.clear();
            self.pattern_step_offset = PointNm::ZERO;
            return false;
        }
        if starts_with_control_token(&upper, "M01") {
            self.inc_m(1);
            self.pattern_recording = false;
            return false;
        }
        if starts_with_control_token(&upper, "M08") {
            self.inc_m(8);
            self.pattern_recording = false;
            self.pattern_step_offset = PointNm::ZERO;
            self.axis_xform = AxisTransform::default();
            return false;
        }
        if let Some(rest) = upper.strip_prefix("M02")
            && (rest.is_empty() || rest.as_bytes().first().is_some_and(|b| !b.is_ascii_digit()))
        {
            self.inc_m(2);
            self.handle_m02(rest, meta, layer);
            return false;
        }

        // Axis transforms (`M70` swap X↔Y, `M80` mirror X, `M90` mirror Y, `#6`)
        if starts_with_control_token(&upper, "M70") {
            self.inc_m(70);
            self.axis_xform.swap_axes = true;
            return false;
        }
        if starts_with_control_token(&upper, "M80") {
            self.inc_m(80);
            self.axis_xform.mirror_x = true;
            return false;
        }
        if starts_with_control_token(&upper, "M90") {
            self.inc_m(90);
            self.axis_xform.mirror_y = true;
            return false;
        }

        // Swallow-and-note machine G-codes (`#1`): G04, G07, G34..=G48, G81..=G84
        if let Some(gcode) = parse_leading_code(&upper, 'G')
            && (gcode == 4
                || gcode == 7
                || (34..=48).contains(&gcode)
                || (81..=84).contains(&gcode))
        {
            self.inc_g(gcode);
            self.push_machine_note(code);
            return false;
        }

        // Header / machine bookkeeping tokens (`#88`)
        if is_machine_bookkeeping_line(&upper) {
            self.push_machine_note(code);
            return false;
        }

        // Tool definition / selection (`T<num>...`), supporting combined `T01X1234Y5678` (`#7`)
        // and rout-state reset on tool change (`#8`).
        let mut body_cmd = upper.as_str();
        if upper.starts_with('T') && upper.as_bytes().get(1).is_some_and(u8::is_ascii_digit) {
            if let Some(cmd) = parse_tool_command(&upper) {
                self.handle_tool_command(cmd, line_num, meta, layer, warnings);
                if self.in_header || cmd.remaining.is_empty() {
                    return false;
                }
                body_cmd = cmd.remaining;
            } else {
                self.warn(
                    warnings,
                    Some(line_num),
                    WarningSeverity::Warning,
                    WarningCategory::Syntax,
                    format!("Unrecognized tool command '{code}'"),
                );
                return false;
            }
        }

        if self.in_header {
            self.warn(
                warnings,
                Some(line_num),
                WarningSeverity::Info,
                WarningCategory::Syntax,
                format!("Unrecognized Excellon header directive '{code}'"),
            );
            return false;
        }

        self.execute_body_command(body_cmd, code, line_num, meta, layer, warnings);
        false
    }

    fn handle_unit_switch(
        &mut self,
        target: Units,
        line_num: u32,
        warnings: &mut Vec<ParseWarning>,
    ) {
        let prev_units = self.fmt.units;
        // Save current digits under previous unit before switching
        match prev_units {
            Units::Millimeters => {
                self.saved_metric_digits = (self.fmt.integer_digits, self.fmt.decimal_digits);
            }
            Units::Inches => {
                self.saved_inch_digits = (self.fmt.integer_digits, self.fmt.decimal_digits);
            }
        }

        // If `M71` appears after tool definitions in a file that lacked a header unit directive,
        // rescale previously inch-assumed tool diameters to millimeters and warn (`#55`).
        if !self.saw_explicit_unit_directive && !self.tools_defined_before_unit.is_empty() {
            let mut rescaled = 0usize;
            for &(tnum, def_units) in &self.tools_defined_before_unit {
                if def_units != target
                    && let Some(ti) = self.tools.get_mut(&tnum)
                {
                    let factor = match (def_units, target) {
                        (Units::Inches, Units::Millimeters) => 1.0 / 25.4,
                        (Units::Millimeters, Units::Inches) => 25.4,
                        _ => 1.0,
                    };
                    ti.diameter_nm = ((ti.diameter_nm as f64) * factor).round() as i64;
                    rescaled += 1;
                }
            }
            self.tools_defined_before_unit.clear();
            if rescaled > 0 {
                self.warn(
                    warnings,
                    Some(line_num),
                    WarningSeverity::Warning,
                    WarningCategory::InferredFormat,
                    format!(
                        "Unit switch to {target:?} appeared after {rescaled} tool definition(s) without a header unit directive; rescaled tool diameters"
                    ),
                );
            }
        }

        self.fmt.units = target;
        let (i, d) = match target {
            Units::Millimeters => self.saved_metric_digits,
            Units::Inches => self.saved_inch_digits,
        };
        self.fmt.integer_digits = i;
        self.fmt.decimal_digits = d;
    }

    fn handle_tool_command(
        &mut self,
        cmd: ParsedToolCommand<'_>,
        line_num: u32,
        meta: &mut MetaTable,
        layer: &mut Layer,
        warnings: &mut Vec<ParseWarning>,
    ) {
        let tnum = cmd.tool_number;

        // Validate tool numbers in 1..=9998 (0 = spindle unload, `#59`, `#62`)
        if tnum > 9998 {
            self.warn(
                warnings,
                Some(line_num),
                WarningSeverity::Warning,
                WarningCategory::Syntax,
                format!("Out-of-range Excellon tool number T{tnum} (must be 1..=9998); skipping"),
            );
            return;
        }

        if tnum == 0 {
            // `T0` / `T00` (even with `C..` in header) is spindle unload — never insert tool 0 (`#59`)
            if !self.in_header {
                self.reset_rout_state(meta, layer);
                self.explicit_tool_select = true;
                self.current_tool = None;
            }
            return;
        }

        if let Some(raw_dia) = cmd.raw_diameter {
            if let Some((dia_nm, file_val, scaled_mils)) = parse_tool_diameter(raw_dia, self.fmt) {
                if file_val <= 0.0 || file_val >= 10_000.0 {
                    self.warn(
                        warnings,
                        Some(line_num),
                        WarningSeverity::Warning,
                        WarningCategory::Syntax,
                        format!(
                            "Tool T{tnum} has implausible diameter '{raw_dia}' ({file_val} {:?})",
                            self.fmt.units
                        ),
                    );
                }
                if scaled_mils {
                    self.warn(
                        warnings,
                        Some(line_num),
                        WarningSeverity::Warning,
                        WarningCategory::InferredFormat,
                        format!(
                            "Tool T{tnum} diameter '{raw_dia}' in Inches was >= 4.0 in; interpreted as mils ({file_val:.4} in)"
                        ),
                    );
                }

                // Tool redefinition (`#58`): keep first in-file definition; warn if different
                if let Some(existing) = self.tools.get(&tnum)
                    && existing.from_in_file
                {
                    if existing.diameter_nm != dia_nm {
                        self.warn(
                            warnings,
                            Some(line_num),
                            WarningSeverity::Warning,
                            WarningCategory::Syntax,
                            format!(
                                "Tool T{tnum} redefined with different diameter; keeping first definition"
                            ),
                        );
                    }
                } else {
                    let entry = self.tools.entry(tnum).or_insert(ToolInfo {
                        diameter_nm: dia_nm,
                        plated: None,
                        tolerance_nm: None,
                        aper_function: None,
                        from_in_file: true,
                        from_external_table: false,
                        synthesized_default: false,
                    });
                    entry.diameter_nm = dia_nm;
                    entry.from_in_file = true;
                    entry.from_external_table = false;
                    entry.synthesized_default = false;
                    if let Some(af) = self.active_ta_aper_fn {
                        entry.aper_function = Some(af);
                        match af {
                            AperFunction::MechanicalDrill => entry.plated = Some(false),
                            AperFunction::ViaDrill | AperFunction::ComponentDrill => {
                                entry.plated = Some(true);
                            }
                            _ => {
                                if let Some(p) = self.active_type_plated {
                                    entry.plated = Some(p);
                                }
                            }
                        }
                    } else if let Some(p) = self.active_type_plated {
                        entry.plated = Some(p);
                    }
                    if self.active_ta_tol.is_some() {
                        entry.tolerance_nm = self.active_ta_tol;
                    }
                    if !self.saw_explicit_unit_directive {
                        self.tools_defined_before_unit.push((tnum, self.fmt.units));
                    }
                }
            }
            if !self.in_header {
                self.reset_rout_state(meta, layer);
                self.explicit_tool_select = true;
                self.current_tool = Some(tnum);
            }
        } else {
            // Tool selection in body (or bare `Tnn` in header)
            if self.in_header {
                return;
            }
            self.reset_rout_state(meta, layer);
            self.explicit_tool_select = true;
            // Handle 4-digit CNC tool+offset codes like `T0301` -> tool `03`
            // when `301` is undefined but `3` is defined.
            let resolved_tnum = if tnum >= 100
                && !self.tools.contains_key(&tnum)
                && self.tools.contains_key(&(tnum / 100))
            {
                tnum / 100
            } else {
                tnum
            };
            if !self.tools.contains_key(&resolved_tnum) {
                // Undefined tool default formula (`#27`): (16 + 8 * n) mil clamped to [16, 500] mil
                let synth_nm = default_undefined_tool_diameter_nm(resolved_tnum);
                self.tools.insert(
                    resolved_tnum,
                    ToolInfo {
                        diameter_nm: synth_nm,
                        plated: self.active_type_plated,
                        tolerance_nm: None,
                        aper_function: self.active_ta_aper_fn,
                        from_in_file: false,
                        from_external_table: false,
                        synthesized_default: true,
                    },
                );
                self.warn(
                    warnings,
                    Some(line_num),
                    WarningSeverity::Warning,
                    WarningCategory::ImplicitDrillTools,
                    format!(
                        "Drill tool T{resolved_tnum} is undefined; synthesized default diameter {:.3} mm",
                        (synth_nm as f64) / 1_000_000.0
                    ),
                );
            }
            self.current_tool = Some(resolved_tnum);
        }
    }

    fn handle_m02(&mut self, rest: &str, meta: &mut MetaTable, layer: &mut Layer) {
        let has_x = extract_word(rest, 'X').is_some();
        let has_y = extract_word(rest, 'Y').is_some();
        let has_m70 = rest.contains("M70");
        let has_m80 = rest.contains("M80");
        let has_m90 = rest.contains("M90");

        if !has_x && !has_y && !has_m70 && !has_m80 && !has_m90 {
            // Bare `M02`: end pattern block and reset step offset & axis transforms
            self.pattern_recording = false;
            self.pattern_step_offset = PointNm::ZERO;
            self.axis_xform = AxisTransform::default();
            return;
        }

        let dx = extract_word(rest, 'X').map_or(0, |s| parse_excellon_coord(s, self.fmt));
        let dy = extract_word(rest, 'Y').map_or(0, |s| parse_excellon_coord(s, self.fmt));
        self.pattern_step_offset = PointNm::new(
            self.pattern_step_offset.x.saturating_add(dx),
            self.pattern_step_offset.y.saturating_add(dy),
        );

        let mut step_xform = self.axis_xform;
        if has_m70 {
            step_xform.swap_axes = true;
        }
        if has_m80 {
            step_xform.mirror_x = true;
        }
        if has_m90 {
            step_xform.mirror_y = true;
        }

        let ops = self.pattern_buffer.clone();
        let step_off = self.pattern_step_offset;
        let flip = step_xform.is_odd_reflection();
        let xform_pt = |p: PointNm| -> PointNm {
            let tp = step_xform.apply_point(p);
            PointNm::new(
                tp.x.saturating_add(step_off.x),
                tp.y.saturating_add(step_off.y),
            )
        };

        for op in ops {
            match op {
                PatternOp::DrillHit { tool, center } => {
                    self.emit_drill_hit_raw(tool, xform_pt(center), false, meta, layer);
                }
                PatternOp::SlotLine { tool, start, end } => {
                    self.emit_single_slot_raw(
                        tool,
                        ContourSegment::Line {
                            start: xform_pt(start),
                            end: xform_pt(end),
                        },
                        false,
                        meta,
                        layer,
                    );
                }
                PatternOp::SlotArc {
                    tool,
                    start,
                    end,
                    center,
                    clockwise,
                    full_circle,
                } => {
                    self.emit_single_slot_raw(
                        tool,
                        ContourSegment::Arc {
                            start: xform_pt(start),
                            end: xform_pt(end),
                            center: xform_pt(center),
                            clockwise: if flip { !clockwise } else { clockwise },
                            full_circle,
                        },
                        false,
                        meta,
                        layer,
                    );
                }
            }
        }
    }
}
