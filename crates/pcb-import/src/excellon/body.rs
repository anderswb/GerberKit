//! Excellon / XNC / `.rou` drill & rout body execution (hits, slots, arcs, repeat commands).

use std::collections::HashMap;

use pcb_geom::compute_layer_bbox;
use pcb_ir::{
    AperFunction, BBoxNm, ContourSegment, DrillLayerKind, FeatureKind, FeatureMeta, FormatOrigin,
    Layer, LayerId, LayerRole, LayerSpan, MetaId, MetaTable, ParseWarning, PointNm, Polarity,
    Primitive, PrimitiveKind, SymbolInterner, WarningCategory, WarningSeverity,
};

use crate::allegro::AllegroCompanionData;
use crate::gbrjob::parse_file_function_str;
use crate::gerber::parse_aper_function;
use crate::{DetectionSource, ExcellonFormat, Units};

use super::format::{
    apply_coord_words, detect_excellon_format, extract_word, parse_excellon_coord,
    parse_excellon_dim, to_nm,
};
use super::header::{
    ToolInfo, parse_allegro_excellon_comment, parse_tool_line, parse_unit_line_flags,
    tool_from_allegro,
};

/// Parse an Excellon/XNC/`.rou` file from raw bytes with optional explicit format.
#[allow(clippy::too_many_arguments)]
pub fn parse_excellon(
    bytes: &[u8],
    layer_id: LayerId,
    name: String,
    source_filename: String,
    role: LayerRole,
    format_override: Option<ExcellonFormat>,
    interner: &mut SymbolInterner,
    meta: &mut MetaTable,
    warnings: &mut Vec<ParseWarning>,
) -> Layer {
    parse_excellon_with_companion(
        bytes,
        layer_id,
        name,
        source_filename,
        role,
        format_override,
        None,
        interner,
        meta,
        warnings,
    )
}

/// Parse an Excellon/XNC/`.rou` file with optional companion Allegro `nc_param`/`nc_tools_auto` data.
#[allow(clippy::too_many_arguments)]
pub fn parse_excellon_with_companion(
    bytes: &[u8],
    layer_id: LayerId,
    name: String,
    source_filename: String,
    role: LayerRole,
    format_override: Option<ExcellonFormat>,
    companion: Option<&AllegroCompanionData>,
    interner: &mut SymbolInterner,
    meta: &mut MetaTable,
    warnings: &mut Vec<ParseWarning>,
) -> Layer {
    parse_excellon_with_companion_and_ref(
        bytes,
        layer_id,
        name,
        source_filename,
        role,
        format_override,
        companion,
        None,
        interner,
        meta,
        warnings,
    )
}

/// Parse an Excellon/XNC/`.rou` file with optional companion data and Gerber reference bbox
/// for `AutoBBox` coordinate format scoring.
#[allow(clippy::too_many_arguments)]
pub fn parse_excellon_with_companion_and_ref(
    bytes: &[u8],
    layer_id: LayerId,
    name: String,
    source_filename: String,
    role: LayerRole,
    format_override: Option<ExcellonFormat>,
    companion: Option<&AllegroCompanionData>,
    reference_bbox: Option<BBoxNm>,
    interner: &mut SymbolInterner,
    meta: &mut MetaTable,
    warnings: &mut Vec<ParseWarning>,
) -> Layer {
    let mut layer = Layer::new(layer_id, name, source_filename.clone(), role);
    let (mut fmt, det_src) = match format_override {
        Some(f) => (f, DetectionSource::UserOverride),
        None => detect_excellon_format(bytes, companion, reference_bbox),
    };
    let origin = match det_src {
        DetectionSource::UserOverride => FormatOrigin::UserOverride,
        DetectionSource::AllegroNcParam => FormatOrigin::CompanionParam,
        DetectionSource::XncAttribute => FormatOrigin::FileHeader,
        _ => FormatOrigin::AutoBBox,
    };

    if matches!(
        det_src,
        DetectionSource::AutoBBox | DetectionSource::Filename
    ) {
        warnings.push(ParseWarning {
            file: source_filename.clone(),
            line: None,
            severity: WarningSeverity::Info,
            category: WarningCategory::InferredFormat,
            message: format!(
                "Inferred Excellon format: {:?} {}:{} {:?}",
                fmt.units, fmt.integer_digits, fmt.decimal_digits, fmt.zero_suppression
            ),
            location_nm: None,
        });
    }

    let x_offset_nm = companion
        .and_then(|c| c.nc_param.as_ref())
        .map_or(0, |p| p.x_offset_nm);
    let y_offset_nm = companion
        .and_then(|c| c.nc_param.as_ref())
        .map_or(0, |p| p.y_offset_nm);

    let mut tools: HashMap<u32, ToolInfo> = HashMap::new();
    // Seed supplemental Allegro tools (overridden by in-file tool definitions if present)
    if let Some(comp) = companion {
        let is_rout = matches!(
            role,
            LayerRole::Drill {
                kind: DrillLayerKind::Rout,
                ..
            }
        );
        let src_map = if is_rout && !comp.rout_tools.is_empty() {
            &comp.rout_tools
        } else {
            &comp.drill_tools
        };
        for (&tnum, rec) in src_map {
            tools.insert(tnum, tool_from_allegro(rec));
        }
    }

    let text = String::from_utf8_lossy(bytes);
    let mut in_header = false;
    let mut incremental = companion
        .and_then(|c| c.nc_param.as_ref())
        .is_some_and(|p| p.incremental);
    let mut current_tool: Option<u32> = None;
    let mut explicit_tool_select = false;
    let mut used_implicit_tool = false;
    let mut current_pt = PointNm::ZERO;
    let mut rout_mode = false;
    let mut tool_down = false;
    let mut current_slot_path: Vec<ContourSegment> = Vec::new();
    let mut next_draw_order: u32 = 0;

    // Active XNC `; #@!` attributes
    let mut active_ta_aper_fn: Option<AperFunction> = None;
    let mut active_ta_tol: Option<(i64, i64)> = None;
    let mut file_plated_default = match role {
        LayerRole::Drill { plated, .. } => plated,
        _ => true,
    };
    let mut file_span = match role {
        LayerRole::Drill { span, .. } => span,
        _ => LayerSpan::ThroughHole,
    };

    for (line_idx, raw_line) in text.lines().enumerate() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }

        // Comments: XNC `; #@!`, Allegro `;Tnn Holesize ...`, `;TYPE=...`
        if let Some(after_semi) = line.strip_prefix(';') {
            let trimmed = after_semi.trim_start();
            if let Some(xnc) = trimmed.strip_prefix("#@!") {
                let attr = xnc.trim();
                if let Some(val) = attr.strip_prefix("TF.FileFunction,") {
                    if let Some(r) = parse_file_function_str(val) {
                        if let LayerRole::Drill { plated, span, .. } = r {
                            file_plated_default = plated;
                            file_span = span;
                        }
                        if layer.role == LayerRole::Unknown {
                            layer.role = r;
                        }
                    }
                } else if let Some(val) = attr.strip_prefix("TA.AperFunction,") {
                    active_ta_aper_fn = Some(parse_aper_function(val, interner));
                } else if let Some(val) = attr.strip_prefix("TA.DrillTolerance,") {
                    if let Some((p, m)) = val.split_once(',')
                        && let (Ok(pv), Ok(mv)) = (p.trim().parse::<f64>(), m.trim().parse::<f64>())
                    {
                        active_ta_tol = Some((to_nm(pv, fmt.units), to_nm(mv, fmt.units)));
                    }
                } else if attr.starts_with("TD") {
                    active_ta_aper_fn = None;
                    active_ta_tol = None;
                }
            } else {
                parse_allegro_excellon_comment(
                    trimmed,
                    fmt.units,
                    &mut tools,
                    &mut file_plated_default,
                );
            }
            continue;
        }

        let upper = line.to_ascii_uppercase();

        if upper == "M48" {
            in_header = true;
            continue;
        }
        if upper == "%" || upper == "M95" {
            in_header = false;
            continue;
        }
        if upper == "M30" {
            flush_slot(
                &mut current_slot_path,
                current_tool,
                &tools,
                file_plated_default,
                file_span,
                &mut next_draw_order,
                meta,
                &mut layer,
            );
            break;
        }
        if upper == "M00" {
            flush_slot(
                &mut current_slot_path,
                current_tool,
                &tools,
                file_plated_default,
                file_span,
                &mut next_draw_order,
                meta,
                &mut layer,
            );
            // In Allegro `TOOL-SELECT NO` drill files, `M00` signals a manual tool change
            // advancing sequentially through the header's `; Holesize N.` tool table.
            if !explicit_tool_select {
                let next_tool = match current_tool {
                    Some(cur) => tools.keys().copied().filter(|&k| k > cur).min(),
                    None => tools.keys().copied().min(),
                };
                if next_tool.is_some() {
                    used_implicit_tool = true;
                }
                current_tool = next_tool;
            }
            continue;
        }
        if upper.starts_with("FMAT") {
            continue;
        }
        if upper.starts_with("METRIC") {
            if format_override.is_none() {
                fmt.units = Units::Millimeters;
                let mut zs = None;
                let mut digs = None;
                parse_unit_line_flags(&upper, &mut zs, &mut digs);
                if let Some(z) = zs {
                    fmt.zero_suppression = z;
                }
                if let Some((i, d)) = digs {
                    fmt.integer_digits = i;
                    fmt.decimal_digits = d;
                }
            }
            continue;
        }
        if upper.starts_with("INCH") {
            if format_override.is_none() {
                fmt.units = Units::Inches;
                let mut zs = None;
                let mut digs = None;
                parse_unit_line_flags(&upper, &mut zs, &mut digs);
                if let Some(z) = zs {
                    fmt.zero_suppression = z;
                }
                if let Some((i, d)) = digs {
                    fmt.integer_digits = i;
                    fmt.decimal_digits = d;
                }
            }
            continue;
        }
        if upper == "M71" {
            if format_override.is_none() {
                fmt.units = Units::Millimeters;
            }
            continue;
        }
        if upper == "M72" {
            if format_override.is_none() {
                fmt.units = Units::Inches;
            }
            continue;
        }
        if upper == "G90" {
            incremental = false;
            continue;
        }
        if upper == "G91" {
            incremental = true;
            continue;
        }
        if upper == "G05" {
            rout_mode = false;
            continue;
        }
        if upper == "G40" || upper == "G41" || upper == "G42" {
            continue;
        }
        if upper.starts_with('F') && upper[1..].bytes().all(|b| b.is_ascii_digit() || b == b'.') {
            // Feedrate command
            continue;
        }
        if upper == "M15" {
            tool_down = true;
            continue;
        }
        if upper == "M16" || upper == "M17" {
            tool_down = false;
            flush_slot(
                &mut current_slot_path,
                current_tool,
                &tools,
                file_plated_default,
                file_span,
                &mut next_draw_order,
                meta,
                &mut layer,
            );
            continue;
        }

        // Tool definition or selection: `T01C0.25`, `T1C.8`, `T03C1.`, `T01`, `T0`
        if upper.starts_with('T') {
            if let Some((tnum, dia_opt)) = parse_tool_line(&upper) {
                if let Some(dia) = dia_opt {
                    let dia_nm = to_nm(dia, fmt.units);
                    let entry = tools.entry(tnum).or_insert(ToolInfo {
                        diameter_nm: dia_nm,
                        plated: None,
                        tolerance_nm: None,
                        aper_function: None,
                    });
                    entry.diameter_nm = dia_nm;
                    if let Some(af) = active_ta_aper_fn {
                        entry.aper_function = Some(af);
                        if entry.plated.is_none() {
                            match af {
                                AperFunction::MechanicalDrill => {
                                    entry.plated = Some(false);
                                }
                                AperFunction::ViaDrill | AperFunction::ComponentDrill => {
                                    entry.plated = Some(true);
                                }
                                _ => {}
                            }
                        }
                    }
                    if active_ta_tol.is_some() {
                        entry.tolerance_nm = active_ta_tol;
                    }
                    // If outside header, a tool definition also selects the tool
                    if !in_header {
                        explicit_tool_select = true;
                        current_tool = if tnum == 0 { None } else { Some(tnum) };
                    }
                } else {
                    // Tool selection (`T0` / `T00` unloads tool).
                    // Also handle 4-digit CNC tool+offset codes like `T0301` -> tool `03`
                    // when `301` is undefined but `3` is defined.
                    flush_slot(
                        &mut current_slot_path,
                        current_tool,
                        &tools,
                        file_plated_default,
                        file_span,
                        &mut next_draw_order,
                        meta,
                        &mut layer,
                    );
                    explicit_tool_select = true;
                    let resolved_tnum = if tnum >= 100
                        && !tools.contains_key(&tnum)
                        && tools.contains_key(&(tnum / 100))
                    {
                        tnum / 100
                    } else {
                        tnum
                    };
                    if resolved_tnum != 0 && !tools.contains_key(&resolved_tnum) {
                        // Keep hits visible (and surface PF016) instead of silently dropping
                        // all holes when a legacy drill file omits `C<dia>` (e.g. `T1F095S3`).
                        tools.insert(
                            resolved_tnum,
                            ToolInfo {
                                diameter_nm: 0,
                                plated: None,
                                tolerance_nm: None,
                                aper_function: active_ta_aper_fn,
                            },
                        );
                    }
                    current_tool = if resolved_tnum == 0 {
                        None
                    } else {
                        Some(resolved_tnum)
                    };
                }
            }
            continue;
        }

        if in_header {
            continue;
        }

        // G85 linear slot: `X#Y#G85X#Y#`
        if let Some(g85_pos) = upper.find("G85") {
            if current_tool.is_none() && !explicit_tool_select {
                current_tool = tools.keys().copied().min();
                if current_tool.is_some() {
                    used_implicit_tool = true;
                }
            }
            let left = &upper[..g85_pos];
            let right = &upper[g85_pos + 3..];
            let start =
                apply_coord_words(left, current_pt, fmt, incremental, x_offset_nm, y_offset_nm);
            let end = apply_coord_words(right, start, fmt, incremental, x_offset_nm, y_offset_nm);
            current_pt = end;
            if let Some(tnum) = current_tool
                && let Some(ti) = tools.get(&tnum)
            {
                let meta_id = build_drill_meta(ti, FeatureKind::Slot, meta);
                layer.primitives.push(Primitive {
                    polarity: Polarity::Dark,
                    draw_order: next_draw_order,
                    meta_id,
                    kind: PrimitiveKind::DrillSlot {
                        path: vec![ContourSegment::Line { start, end }],
                        width_nm: ti.diameter_nm,
                        plated: ti.plated.unwrap_or(file_plated_default),
                        span: file_span,
                        tool_number: Some(tnum),
                    },
                });
                next_draw_order += 1;
            }
            continue;
        }

        // Routing rapid move `G00X#Y#`
        if let Some(rest) = upper.strip_prefix("G00") {
            rout_mode = true;
            flush_slot(
                &mut current_slot_path,
                current_tool,
                &tools,
                file_plated_default,
                file_span,
                &mut next_draw_order,
                meta,
                &mut layer,
            );
            current_pt =
                apply_coord_words(rest, current_pt, fmt, incremental, x_offset_nm, y_offset_nm);
            continue;
        }

        // Linear rout `G01X#Y#`
        if let Some(rest) = upper.strip_prefix("G01") {
            let next_pt =
                apply_coord_words(rest, current_pt, fmt, incremental, x_offset_nm, y_offset_nm);
            if tool_down && next_pt != current_pt {
                current_slot_path.push(ContourSegment::Line {
                    start: current_pt,
                    end: next_pt,
                });
            }
            current_pt = next_pt;
            continue;
        }

        // Circular rout `G02` (CW) / `G03` (CCW) with `A#` radius (<= 180 deg) or `I#J#`
        if upper.starts_with("G02") || upper.starts_with("G03") {
            let clockwise = upper.starts_with("G02");
            let rest = &upper[3..];
            let next_pt =
                apply_coord_words(rest, current_pt, fmt, incremental, x_offset_nm, y_offset_nm);
            if tool_down {
                let center = if let Some(a_str) = extract_word(rest, 'A') {
                    let r_nm = parse_excellon_dim(a_str, fmt).abs();
                    arc_center_from_radius(current_pt, next_pt, r_nm, clockwise)
                } else {
                    let i_nm = extract_word(rest, 'I').map_or(0, |s| parse_excellon_coord(s, fmt));
                    let j_nm = extract_word(rest, 'J').map_or(0, |s| parse_excellon_coord(s, fmt));
                    PointNm::new(current_pt.x + i_nm, current_pt.y + j_nm)
                };
                current_slot_path.push(ContourSegment::Arc {
                    start: current_pt,
                    end: next_pt,
                    center,
                    clockwise,
                    full_circle: current_pt == next_pt,
                });
            }
            current_pt = next_pt;
            continue;
        }

        // Excellon Repeat Hole command `R<count>[X<dx>][Y<dy>]`:
        // steps incrementally by (dx, dy) `count` times from `current_pt`.
        if upper.starts_with('R') && upper.as_bytes().get(1).is_some_and(u8::is_ascii_digit) {
            if let Some(count_str) = extract_word(&upper, 'R')
                && let Ok(raw_count) = count_str.parse::<usize>()
            {
                const MAX_REPEAT_HITS: usize = 100_000;
                let count = if raw_count > MAX_REPEAT_HITS {
                    warnings.push(ParseWarning {
                        file: source_filename.clone(),
                        line: Some((line_idx + 1) as u32),
                        severity: WarningSeverity::Warning,
                        category: WarningCategory::Syntax,
                        message: format!(
                            "Repeat drill count R{raw_count} exceeds safety limit ({MAX_REPEAT_HITS}); truncating"
                        ),
                        location_nm: None,
                    });
                    MAX_REPEAT_HITS
                } else {
                    raw_count
                };
                let dx = extract_word(&upper, 'X').map_or(0, |s| parse_excellon_coord(s, fmt));
                let dy = extract_word(&upper, 'Y').map_or(0, |s| parse_excellon_coord(s, fmt));
                if !rout_mode {
                    if current_tool.is_none() && !explicit_tool_select {
                        current_tool = tools.keys().copied().min();
                        if current_tool.is_some() {
                            used_implicit_tool = true;
                        }
                    }
                    if let Some(tnum) = current_tool
                        && let Some(ti) = tools.get(&tnum)
                    {
                        let meta_id = build_drill_meta(ti, FeatureKind::Drill, meta);
                        let is_backdrill = matches!(file_span, LayerSpan::Backdrill { .. })
                            || ti.aper_function == Some(AperFunction::Backdrill);
                        for _ in 0..count {
                            current_pt = PointNm::new(
                                current_pt.x.saturating_add(dx),
                                current_pt.y.saturating_add(dy),
                            );
                            layer.primitives.push(Primitive {
                                polarity: Polarity::Dark,
                                draw_order: next_draw_order,
                                meta_id,
                                kind: PrimitiveKind::DrillHit {
                                    center: current_pt,
                                    finished_diameter_nm: ti.diameter_nm,
                                    plated: ti.plated.unwrap_or(file_plated_default),
                                    span: file_span,
                                    is_backdrill,
                                    tool_number: Some(tnum),
                                },
                            });
                            next_draw_order += 1;
                        }
                    }
                }
            }
            continue;
        }

        // Coordinate hit line `X#Y#` (or modal `X#` / `Y#`)
        if upper.contains('X') || upper.contains('Y') {
            let next_pt = apply_coord_words(
                &upper,
                current_pt,
                fmt,
                incremental,
                x_offset_nm,
                y_offset_nm,
            );
            if rout_mode && tool_down {
                if next_pt != current_pt {
                    current_slot_path.push(ContourSegment::Line {
                        start: current_pt,
                        end: next_pt,
                    });
                }
            } else if !rout_mode {
                if current_tool.is_none() && !explicit_tool_select {
                    current_tool = tools.keys().copied().min();
                    if current_tool.is_some() {
                        used_implicit_tool = true;
                    }
                }
                if let Some(tnum) = current_tool {
                    if let std::collections::hash_map::Entry::Vacant(e) = tools.entry(tnum) {
                        e.insert(ToolInfo {
                            diameter_nm: 500_000, // 0.50 mm fallback when no tool table exists
                            plated: None,
                            tolerance_nm: None,
                            aper_function: None,
                        });
                        warnings.push(ParseWarning {
                            file: source_filename.clone(),
                            line: Some((line_idx + 1) as u32),
                            severity: WarningSeverity::Warning,
                            category: WarningCategory::Syntax,
                            message: format!(
                                "Drill tool T{tnum} has no defined diameter in file or companion report; using 0.50 mm fallback"
                            ),
                            location_nm: None,
                        });
                    }
                    if let Some(ti) = tools.get(&tnum) {
                        let meta_id = build_drill_meta(ti, FeatureKind::Drill, meta);
                        let is_backdrill = matches!(file_span, LayerSpan::Backdrill { .. })
                            || ti.aper_function == Some(AperFunction::Backdrill);
                        layer.primitives.push(Primitive {
                            polarity: Polarity::Dark,
                            draw_order: next_draw_order,
                            meta_id,
                            kind: PrimitiveKind::DrillHit {
                                center: next_pt,
                                finished_diameter_nm: ti.diameter_nm,
                                plated: ti.plated.unwrap_or(file_plated_default),
                                span: file_span,
                                is_backdrill,
                                tool_number: Some(tnum),
                            },
                        });
                        next_draw_order += 1;
                    }
                }
            }
            current_pt = next_pt;
        }
    }

    flush_slot(
        &mut current_slot_path,
        current_tool,
        &tools,
        file_plated_default,
        file_span,
        &mut next_draw_order,
        meta,
        &mut layer,
    );

    if used_implicit_tool && !layer.primitives.is_empty() {
        warnings.push(ParseWarning {
            file: source_filename,
            line: None,
            severity: WarningSeverity::Warning,
            category: WarningCategory::ImplicitDrillTools,
            message: "Drill file relies on comment-only tool definitions and implicit/M00 tool stepping (no explicit Tnn tool calls); re-export with Auto Tool Select (TOOL-SELECT YES) for reliable fab intake.".into(),
            location_nm: None,
        });
    }

    layer.bbox = compute_layer_bbox(&layer);
    layer.source_format = Some((fmt, origin));
    layer
}

#[allow(clippy::too_many_arguments)]
fn flush_slot(
    path: &mut Vec<ContourSegment>,
    current_tool: Option<u32>,
    tools: &HashMap<u32, ToolInfo>,
    default_plated: bool,
    span: LayerSpan,
    next_draw_order: &mut u32,
    meta: &mut MetaTable,
    layer: &mut Layer,
) {
    if path.is_empty() {
        return;
    }
    let segs = std::mem::take(path);
    let (width_nm, plated, meta_id) = match current_tool.and_then(|t| tools.get(&t)) {
        Some(ti) => (
            ti.diameter_nm,
            ti.plated.unwrap_or(default_plated),
            build_drill_meta(ti, FeatureKind::Slot, meta),
        ),
        None => (0, default_plated, MetaId::NONE),
    };
    layer.primitives.push(Primitive {
        polarity: Polarity::Dark,
        draw_order: *next_draw_order,
        meta_id,
        kind: PrimitiveKind::DrillSlot {
            path: segs,
            width_nm,
            plated,
            span,
            tool_number: current_tool,
        },
    });
    *next_draw_order += 1;
}

fn build_drill_meta(ti: &ToolInfo, kind: FeatureKind, meta: &mut MetaTable) -> MetaId {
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
