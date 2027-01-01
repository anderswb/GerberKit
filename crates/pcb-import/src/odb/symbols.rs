//! ODB++ Appendix A standard symbol parser and lowering to [`pcb_ir::ApertureShape`].
//!
//! All standard symbol parameters are specified in **1/1000 of the active unit**
//! (microns under `UNITS=MM` / trailing `M`, mils under `UNITS=INCH` / trailing `I`),
//! converted via [`OdbUnits::nm_per_symbol`].

use std::f64::consts::{FRAC_PI_2, PI, TAU};

use pcb_geom::{
    DRC_ARC_TOL_NM, OffsetJoin, boolean_diff_polygons, boolean_union_polygons, offset_polygons,
    simplify_ring,
};
use pcb_ir::{ApertureShape, CapStyle, MacroGeometry, PointNm, PolygonNm, SymbolInterner};

use super::matrix::OdbUnits;

/// Angular discretization count for full circles/ellipses in lowered macro polygons.
const CIRCLE_SEGMENTS: usize = 64;
/// Segments per 90° corner arc in rounded rectangles/obrounds/donuts.
const QUARTER_ARC_SEGMENTS: usize = 12;

/// Plating classification embedded in an ODB++ `hole<d>x<p>x<tp>x<tm>` standard symbol.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OdbHolePlating {
    Plated,
    NonPlated,
    Via,
}

/// Parsed metadata for an ODB++ `hole<d>x<p>x<tp>x<tm>` standard symbol.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OdbHoleSymbol {
    pub diameter_nm: i64,
    pub plating: Option<OdbHolePlating>,
    pub tol_pos_nm: Option<i64>,
    pub tol_neg_nm: Option<i64>,
}

/// Result of resolving an ODB++ symbol name against Appendix A standard symbols.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedStandardSymbol {
    pub shape: ApertureShape,
    /// Preferred stroke cap style when this symbol is used on an `L` (line) record.
    pub line_cap: CapStyle,
    /// Preferred stroke width in nm when used on an `L` or `A` record.
    pub stroke_width_nm: i64,
    /// Populated when the symbol is an explicit `hole<d>x<p>x<tp>x<tm>` symbol.
    pub hole_info: Option<OdbHoleSymbol>,
    /// True for `null<ext>` placeholder symbols (non-graphic).
    pub is_null: bool,
}

/// Parse an ODB++ Appendix A standard symbol name into a [`pcb_ir::ApertureShape`].
///
/// Returns `None` if `name` is not a recognized standard symbol (e.g. a user-defined
/// symbol located under `symbols/<name>/features`, handled in Phase 4).
pub fn parse_standard_symbol(
    name: &str,
    units: OdbUnits,
    interner: &mut SymbolInterner,
) -> Option<ResolvedStandardSymbol> {
    let raw = name.trim();
    if raw.is_empty() {
        return None;
    }
    let lower = raw.to_ascii_lowercase();
    let scale = units.nm_per_symbol();

    // 1. Placeholder `null<ext>`
    if let Some(rest) = lower.strip_prefix("null")
        && (rest.is_empty() || rest.bytes().all(|b| b.is_ascii_digit()))
    {
        return Some(ResolvedStandardSymbol {
            shape: ApertureShape::Circle {
                diameter_nm: 0,
                hole_diameter_nm: None,
            },
            line_cap: CapStyle::Round,
            stroke_width_nm: 0,
            hole_info: None,
            is_null: true,
        });
    }

    // 2. Thermals (match longest prefixes before shorter ones)
    if let Some(rest) = lower.strip_prefix("oblong_ths") {
        return parse_oblong_thermal(raw, rest, scale, interner);
    }
    if let Some(rest) = lower.strip_prefix("sr_ths") {
        return parse_square_round_thermal(raw, rest, scale, interner);
    }
    if let Some(rest) = lower.strip_prefix("rc_ths") {
        return parse_rect_thermal(raw, rest, scale, false, interner);
    }
    if let Some(rest) = lower.strip_prefix("rc_tho") {
        return parse_rect_thermal(raw, rest, scale, true, interner);
    }
    if let Some(rest) = lower.strip_prefix("s_ths") {
        return parse_square_thermal(raw, rest, scale, false, interner);
    }
    if let Some(rest) = lower.strip_prefix("s_tho") {
        return parse_square_thermal(raw, rest, scale, true, interner);
    }
    if let Some(rest) = lower.strip_prefix("s_thr") {
        return parse_line_thermal(raw, rest, scale, interner);
    }
    if let Some(rest) = lower.strip_prefix("o_ths") {
        return parse_oval_thermal(raw, rest, scale, interner);
    }
    if let Some(rest) = lower.strip_prefix("thr") {
        return parse_round_thermal(raw, rest, scale, true, interner);
    }
    if let Some(rest) = lower.strip_prefix("ths") {
        return parse_round_thermal(raw, rest, scale, false, interner);
    }

    // 3. Donuts
    if let Some(rest) = lower.strip_prefix("donut_sr") {
        return parse_donut_sr(rest, scale);
    }
    if let Some(rest) = lower.strip_prefix("donut_rc") {
        return parse_donut_rc(raw, rest, scale, interner);
    }
    if let Some(rest) = lower.strip_prefix("donut_r") {
        return parse_donut_r(rest, scale);
    }
    if let Some(rest) = lower.strip_prefix("donut_s") {
        return parse_donut_s(raw, rest, scale, interner);
    }
    if let Some(rest) = lower.strip_prefix("donut_o") {
        return parse_donut_o(raw, rest, scale, interner);
    }

    // 4. Stencil symbols (match longer prefixes first)
    if let Some(rest) = lower.strip_prefix("radhplate") {
        return parse_radhplate(raw, rest, scale, interner);
    }
    if let Some(rest) = lower.strip_prefix("rhplate") {
        return parse_hplate(raw, rest, scale, true, interner);
    }
    if let Some(rest) = lower.strip_prefix("fhplate") {
        return parse_fhplate(raw, rest, scale, interner);
    }
    if let Some(rest) = lower.strip_prefix("hplate") {
        return parse_hplate(raw, rest, scale, false, interner);
    }
    if let Some(rest) = lower.strip_prefix("dshape") {
        return parse_dshape(raw, rest, scale, interner);
    }
    if let Some(rest) = lower.strip_prefix("dogbone") {
        return parse_dogbone(raw, rest, scale, interner);
    }
    if let Some(rest) = lower
        .strip_prefix("dpack")
        .or_else(|| lower.strip_prefix("dpac"))
    {
        return parse_dpack(raw, rest, scale, interner);
    }
    if let Some(rest) = lower.strip_prefix("cross") {
        return parse_cross(raw, rest, scale, interner);
    }

    // 5. Special multi-letter basic symbols
    if let Some(rest) = lower.strip_prefix("rect") {
        return parse_rect(raw, rest, scale, interner);
    }
    if let Some(rest) = lower.strip_prefix("oval_h") {
        return parse_half_oval(raw, rest, scale, interner);
    }
    if let Some(rest) = lower.strip_prefix("oval") {
        return parse_oval(rest, scale);
    }
    if let Some(rest) = lower.strip_prefix("hex_l") {
        return parse_hex(raw, rest, scale, true, interner);
    }
    if let Some(rest) = lower.strip_prefix("hex_s") {
        return parse_hex(raw, rest, scale, false, interner);
    }
    if let Some(rest) = lower.strip_prefix("moire") {
        return parse_moire(raw, rest, scale, interner);
    }
    if let Some(rest) = lower.strip_prefix("hole") {
        return parse_hole(rest, scale);
    }
    if let Some(rest) = lower.strip_prefix("oct") {
        return parse_oct(raw, rest, scale, interner);
    }
    if let Some(rest) = lower.strip_prefix("bfr") {
        return parse_bfr(raw, rest, scale, interner);
    }
    if let Some(rest) = lower.strip_prefix("bfs") {
        return parse_bfs(raw, rest, scale, interner);
    }
    if let Some(rest) = lower.strip_prefix("tri") {
        return parse_tri(raw, rest, scale, interner);
    }
    if let Some(rest) = lower.strip_prefix("di") {
        return parse_diamond(raw, rest, scale, interner);
    }
    if let Some(rest) = lower.strip_prefix("el") {
        return parse_ellipse(raw, rest, scale, interner);
    }

    // 6. Single-letter basic symbols (`r<d>`, `s<s>`)
    if let Some(rest) = lower.strip_prefix('r')
        && let Some(d) = parse_nonneg_f64(rest)
    {
        let diameter_nm = to_nm(d, scale);
        return Some(ResolvedStandardSymbol {
            shape: ApertureShape::Circle {
                diameter_nm,
                hole_diameter_nm: None,
            },
            line_cap: CapStyle::Round,
            stroke_width_nm: diameter_nm,
            hole_info: None,
            is_null: false,
        });
    }
    if let Some(rest) = lower.strip_prefix('s')
        && let Some(s) = parse_nonneg_f64(rest)
    {
        let side_nm = to_nm(s, scale);
        return Some(ResolvedStandardSymbol {
            shape: ApertureShape::Rectangle {
                width_nm: side_nm,
                height_nm: side_nm,
                hole_diameter_nm: None,
            },
            line_cap: CapStyle::Square,
            stroke_width_nm: side_nm,
            hole_info: None,
            is_null: false,
        });
    }

    None
}

/// Apply an ODB++ pad resize delta (`-1 <sym_idx> <resize_factor>`, in symbol units → nm)
/// to an existing [`ApertureShape`].
///
/// Positive `resize_nm` enlarges the symbol's overall diameter/width/height by `resize_nm`
/// (i.e. offsets outward by `resize_nm / 2` per side); negative shrinks it.
pub fn resize_aperture_shape(shape: &ApertureShape, resize_nm: i64) -> ApertureShape {
    if resize_nm == 0 {
        return shape.clone();
    }
    match shape {
        ApertureShape::Circle {
            diameter_nm,
            hole_diameter_nm,
        } => ApertureShape::Circle {
            diameter_nm: (diameter_nm + resize_nm).max(0),
            hole_diameter_nm: *hole_diameter_nm,
        },
        ApertureShape::Rectangle {
            width_nm,
            height_nm,
            hole_diameter_nm,
        } => ApertureShape::Rectangle {
            width_nm: (width_nm + resize_nm).max(0),
            height_nm: (height_nm + resize_nm).max(0),
            hole_diameter_nm: *hole_diameter_nm,
        },
        ApertureShape::Obround {
            width_nm,
            height_nm,
            hole_diameter_nm,
        } => ApertureShape::Obround {
            width_nm: (width_nm + resize_nm).max(0),
            height_nm: (height_nm + resize_nm).max(0),
            hole_diameter_nm: *hole_diameter_nm,
        },
        ApertureShape::Polygon {
            outer_diameter_nm,
            vertices,
            rotation_udeg,
            hole_diameter_nm,
        } => ApertureShape::Polygon {
            outer_diameter_nm: (outer_diameter_nm + resize_nm).max(0),
            vertices: *vertices,
            rotation_udeg: *rotation_udeg,
            hole_diameter_nm: *hole_diameter_nm,
        },
        ApertureShape::Macro(mac) => {
            let delta = resize_nm / 2;
            let polygons = if delta != 0 && !mac.polygons.is_empty() {
                offset_polygons(&mac.polygons, delta, OffsetJoin::Round, DRC_ARC_TOL_NM)
                    .unwrap_or_default()
            } else {
                mac.polygons.clone()
            };
            ApertureShape::Macro(MacroGeometry {
                template_name: mac.template_name,
                polygons,
            })
        }
    }
}

// ---------------------------------------------------------------------------
// Individual standard symbol parsers
// ---------------------------------------------------------------------------

fn parse_rect(
    raw: &str,
    rest: &str,
    scale: f64,
    interner: &mut SymbolInterner,
) -> Option<ResolvedStandardSymbol> {
    let parts: Vec<&str> = rest.split('x').collect();
    if parts.len() < 2 {
        return None;
    }
    let w = to_nm(parse_nonneg_f64(parts[0])?, scale);
    let h = to_nm(parse_nonneg_f64(parts[1])?, scale);

    if parts.len() == 2 {
        return Some(ResolvedStandardSymbol {
            shape: ApertureShape::Rectangle {
                width_nm: w,
                height_nm: h,
                hole_diameter_nm: None,
            },
            line_cap: CapStyle::Square,
            stroke_width_nm: w.min(h),
            hole_info: None,
            is_null: false,
        });
    }

    let (is_rounded, rad_nm, corners) = parse_corner_modifier(&parts[2..], scale)?;
    let ring = if is_rounded {
        rounded_rect_ring(w, h, rad_nm, corners)
    } else {
        chamfered_rect_ring(w, h, rad_nm, corners)
    };
    Some(macro_symbol(
        raw,
        ring_to_polygons(ring),
        CapStyle::Square,
        w.min(h),
        interner,
    ))
}

fn parse_oval(rest: &str, scale: f64) -> Option<ResolvedStandardSymbol> {
    let (ws, hs) = rest.split_once('x')?;
    let w = to_nm(parse_nonneg_f64(ws)?, scale);
    let h = to_nm(parse_nonneg_f64(hs)?, scale);
    Some(ResolvedStandardSymbol {
        shape: ApertureShape::Obround {
            width_nm: w,
            height_nm: h,
            hole_diameter_nm: None,
        },
        line_cap: CapStyle::Round,
        stroke_width_nm: w.min(h),
        hole_info: None,
        is_null: false,
    })
}

fn parse_half_oval(
    raw: &str,
    rest: &str,
    scale: f64,
    interner: &mut SymbolInterner,
) -> Option<ResolvedStandardSymbol> {
    let (ws, hs) = rest.split_once('x')?;
    let w = to_nm(parse_nonneg_f64(ws)?, scale);
    let h = to_nm(parse_nonneg_f64(hs)?, scale);
    let hw = w as f64 / 2.0;
    let hh = h as f64 / 2.0;
    let r = hh.min(w as f64).max(0.0);
    let cx = hw - r;

    let mut pts = Vec::with_capacity(QUARTER_ARC_SEGMENTS * 2 + 4);
    pts.push(pt(-hw, -hh));
    pts.push(pt(cx, -hh));
    let arc_steps = QUARTER_ARC_SEGMENTS * 2;
    for i in 1..arc_steps {
        let a = -FRAC_PI_2 + PI * (i as f64 / arc_steps as f64);
        pts.push(pt(cx + r * a.cos(), r * a.sin()));
    }
    pts.push(pt(cx, hh));
    pts.push(pt(-hw, hh));

    Some(macro_symbol(
        raw,
        ring_to_polygons(pts),
        CapStyle::Round,
        w.min(h),
        interner,
    ))
}

fn parse_diamond(
    raw: &str,
    rest: &str,
    scale: f64,
    interner: &mut SymbolInterner,
) -> Option<ResolvedStandardSymbol> {
    let (ws, hs) = rest.split_once('x')?;
    let w = to_nm(parse_nonneg_f64(ws)?, scale);
    let h = to_nm(parse_nonneg_f64(hs)?, scale);
    if w == h {
        return Some(ResolvedStandardSymbol {
            shape: ApertureShape::Polygon {
                outer_diameter_nm: w,
                vertices: 4,
                rotation_udeg: 0,
                hole_diameter_nm: None,
            },
            line_cap: CapStyle::Square,
            stroke_width_nm: w,
            hole_info: None,
            is_null: false,
        });
    }
    let hw = w / 2;
    let hh = h / 2;
    let ring = vec![
        PointNm::new(hw, 0),
        PointNm::new(0, hh),
        PointNm::new(-hw, 0),
        PointNm::new(0, -hh),
    ];
    Some(macro_symbol(
        raw,
        ring_to_polygons(ring),
        CapStyle::Square,
        w.min(h),
        interner,
    ))
}

fn parse_oct(
    raw: &str,
    rest: &str,
    scale: f64,
    interner: &mut SymbolInterner,
) -> Option<ResolvedStandardSymbol> {
    let parts: Vec<&str> = rest.split('x').collect();
    if parts.len() != 3 {
        return None;
    }
    let w = to_nm(parse_nonneg_f64(parts[0])?, scale);
    let h = to_nm(parse_nonneg_f64(parts[1])?, scale);
    let r = to_nm(parse_nonneg_f64(parts[2])?, scale);
    let ring = chamfered_rect_ring(w, h, r, 0b1111);
    Some(macro_symbol(
        raw,
        ring_to_polygons(ring),
        CapStyle::Square,
        w.min(h),
        interner,
    ))
}

fn parse_hex(
    raw: &str,
    rest: &str,
    scale: f64,
    horizontal: bool,
    interner: &mut SymbolInterner,
) -> Option<ResolvedStandardSymbol> {
    let parts: Vec<&str> = rest.split('x').collect();
    if parts.len() != 3 {
        return None;
    }
    let w = to_nm(parse_nonneg_f64(parts[0])?, scale);
    let h = to_nm(parse_nonneg_f64(parts[1])?, scale);
    let r = to_nm(parse_nonneg_f64(parts[2])?, scale);
    let hw = w / 2;
    let hh = h / 2;

    let ring = if horizontal {
        let cr = r.clamp(0, hw);
        vec![
            PointNm::new(hw, 0),
            PointNm::new(hw - cr, hh),
            PointNm::new(-(hw - cr), hh),
            PointNm::new(-hw, 0),
            PointNm::new(-(hw - cr), -hh),
            PointNm::new(hw - cr, -hh),
        ]
    } else {
        let cr = r.clamp(0, hh);
        vec![
            PointNm::new(0, hh),
            PointNm::new(-hw, hh - cr),
            PointNm::new(-hw, -(hh - cr)),
            PointNm::new(0, -hh),
            PointNm::new(hw, -(hh - cr)),
            PointNm::new(hw, hh - cr),
        ]
    };

    Some(macro_symbol(
        raw,
        ring_to_polygons(ring),
        CapStyle::Square,
        w.min(h),
        interner,
    ))
}

fn parse_ellipse(
    raw: &str,
    rest: &str,
    scale: f64,
    interner: &mut SymbolInterner,
) -> Option<ResolvedStandardSymbol> {
    let (ws, hs) = rest.split_once('x')?;
    let w = to_nm(parse_nonneg_f64(ws)?, scale);
    let h = to_nm(parse_nonneg_f64(hs)?, scale);
    let rx = w as f64 / 2.0;
    let ry = h as f64 / 2.0;
    let ring: Vec<PointNm> = (0..CIRCLE_SEGMENTS)
        .map(|i| {
            let a = TAU * (i as f64 / CIRCLE_SEGMENTS as f64);
            pt(rx * a.cos(), ry * a.sin())
        })
        .collect();
    Some(macro_symbol(
        raw,
        ring_to_polygons(ring),
        CapStyle::Round,
        w.min(h),
        interner,
    ))
}

fn parse_tri(
    raw: &str,
    rest: &str,
    scale: f64,
    interner: &mut SymbolInterner,
) -> Option<ResolvedStandardSymbol> {
    let (bs, hs) = rest.split_once('x')?;
    let base = to_nm(parse_nonneg_f64(bs)?, scale);
    let h = to_nm(parse_nonneg_f64(hs)?, scale);
    let hb = base / 2;
    let hh = h / 2;
    let ring = vec![
        PointNm::new(-hb, -hh),
        PointNm::new(hb, -hh),
        PointNm::new(0, hh),
    ];
    Some(macro_symbol(
        raw,
        ring_to_polygons(ring),
        CapStyle::Square,
        base.min(h),
        interner,
    ))
}

fn parse_bfr(
    raw: &str,
    rest: &str,
    scale: f64,
    interner: &mut SymbolInterner,
) -> Option<ResolvedStandardSymbol> {
    let d = to_nm(parse_nonneg_f64(rest)?, scale);
    let r = d as f64 / 2.0;
    let mut polys = Vec::new();
    // Top-left quadrant [90°, 180°]
    let mut q1 = Vec::with_capacity(QUARTER_ARC_SEGMENTS + 2);
    q1.push(PointNm::ZERO);
    for i in 0..=QUARTER_ARC_SEGMENTS {
        let a = FRAC_PI_2 + FRAC_PI_2 * (i as f64 / QUARTER_ARC_SEGMENTS as f64);
        q1.push(pt(r * a.cos(), r * a.sin()));
    }
    polys.extend(ring_to_polygons(q1));
    // Bottom-right quadrant [270°, 360°]
    let mut q2 = Vec::with_capacity(QUARTER_ARC_SEGMENTS + 2);
    q2.push(PointNm::ZERO);
    for i in 0..=QUARTER_ARC_SEGMENTS {
        let a = 3.0 * FRAC_PI_2 + FRAC_PI_2 * (i as f64 / QUARTER_ARC_SEGMENTS as f64);
        q2.push(pt(r * a.cos(), r * a.sin()));
    }
    polys.extend(ring_to_polygons(q2));

    Some(macro_symbol(raw, polys, CapStyle::Round, d, interner))
}

fn parse_bfs(
    raw: &str,
    rest: &str,
    scale: f64,
    interner: &mut SymbolInterner,
) -> Option<ResolvedStandardSymbol> {
    let s = to_nm(parse_nonneg_f64(rest)?, scale);
    let hs = s / 2;
    let mut polys = Vec::new();
    polys.extend(ring_to_polygons(rect_ring_bounds(-hs, 0, 0, hs)));
    polys.extend(ring_to_polygons(rect_ring_bounds(0, hs, -hs, 0)));
    Some(macro_symbol(raw, polys, CapStyle::Square, s, interner))
}

fn parse_hole(rest: &str, scale: f64) -> Option<ResolvedStandardSymbol> {
    let parts: Vec<&str> = rest.split('x').collect();
    if parts.is_empty() {
        return None;
    }
    let d = to_nm(parse_nonneg_f64(parts[0])?, scale);
    let plating = parts.get(1).and_then(|s| match *s {
        "p" => Some(OdbHolePlating::Plated),
        "n" => Some(OdbHolePlating::NonPlated),
        "v" => Some(OdbHolePlating::Via),
        _ => None,
    });
    let tol_pos_nm = parts
        .get(2)
        .and_then(|s| parse_nonneg_f64(s))
        .map(|v| to_nm(v, scale));
    let tol_neg_nm = parts
        .get(3)
        .and_then(|s| parse_nonneg_f64(s))
        .map(|v| to_nm(v, scale));
    Some(ResolvedStandardSymbol {
        shape: ApertureShape::Circle {
            diameter_nm: d,
            hole_diameter_nm: None,
        },
        line_cap: CapStyle::Round,
        stroke_width_nm: d,
        hole_info: Some(OdbHoleSymbol {
            diameter_nm: d,
            plating,
            tol_pos_nm,
            tol_neg_nm,
        }),
        is_null: false,
    })
}

fn parse_donut_r(rest: &str, scale: f64) -> Option<ResolvedStandardSymbol> {
    let (ods, ids) = rest.split_once('x')?;
    let od = to_nm(parse_nonneg_f64(ods)?, scale);
    let id = to_nm(parse_nonneg_f64(ids)?, scale);
    Some(ResolvedStandardSymbol {
        shape: ApertureShape::Circle {
            diameter_nm: od,
            hole_diameter_nm: (id > 0 && id < od).then_some(id),
        },
        line_cap: CapStyle::Round,
        stroke_width_nm: od,
        hole_info: None,
        is_null: false,
    })
}

fn parse_donut_sr(rest: &str, scale: f64) -> Option<ResolvedStandardSymbol> {
    let (ods, ids) = rest.split_once('x')?;
    let od = to_nm(parse_nonneg_f64(ods)?, scale);
    let id = to_nm(parse_nonneg_f64(ids)?, scale);
    Some(ResolvedStandardSymbol {
        shape: ApertureShape::Rectangle {
            width_nm: od,
            height_nm: od,
            hole_diameter_nm: (id > 0 && id < od).then_some(id),
        },
        line_cap: CapStyle::Square,
        stroke_width_nm: od,
        hole_info: None,
        is_null: false,
    })
}

fn parse_donut_s(
    raw: &str,
    rest: &str,
    scale: f64,
    interner: &mut SymbolInterner,
) -> Option<ResolvedStandardSymbol> {
    let parts: Vec<&str> = rest.split('x').collect();
    if parts.len() < 2 {
        return None;
    }
    let od = to_nm(parse_nonneg_f64(parts[0])?, scale);
    let id = to_nm(parse_nonneg_f64(parts[1])?, scale);
    let wall = (od - id) / 2;

    let (outer, inner) = if parts.len() > 2 {
        let (is_rounded, rad, corners) = parse_corner_modifier(&parts[2..], scale)?;
        let inner_rad = (rad - wall).max(0);
        if is_rounded {
            (
                rounded_rect_ring(od, od, rad, corners),
                rounded_rect_ring(id, id, inner_rad, corners),
            )
        } else {
            (
                chamfered_rect_ring(od, od, rad, corners),
                chamfered_rect_ring(id, id, inner_rad, corners),
            )
        }
    } else {
        (rect_ring(od, od), rect_ring(id, id))
    };

    let polys = donut_diff(outer, (id > 0 && id < od).then_some(inner));
    Some(macro_symbol(raw, polys, CapStyle::Square, od, interner))
}

fn parse_donut_rc(
    raw: &str,
    rest: &str,
    scale: f64,
    interner: &mut SymbolInterner,
) -> Option<ResolvedStandardSymbol> {
    let parts: Vec<&str> = rest.split('x').collect();
    if parts.len() < 3 {
        return None;
    }
    let ow = to_nm(parse_nonneg_f64(parts[0])?, scale);
    let oh = to_nm(parse_nonneg_f64(parts[1])?, scale);
    let lw = to_nm(parse_nonneg_f64(parts[2])?, scale);
    let iw = ow - 2 * lw;
    let ih = oh - 2 * lw;

    let (outer, inner) = if parts.len() > 3 {
        let (is_rounded, rad, corners) = parse_corner_modifier(&parts[3..], scale)?;
        let inner_rad = (rad - lw).max(0);
        if is_rounded {
            (
                rounded_rect_ring(ow, oh, rad, corners),
                rounded_rect_ring(iw.max(0), ih.max(0), inner_rad, corners),
            )
        } else {
            (
                chamfered_rect_ring(ow, oh, rad, corners),
                chamfered_rect_ring(iw.max(0), ih.max(0), inner_rad, corners),
            )
        }
    } else {
        (rect_ring(ow, oh), rect_ring(iw.max(0), ih.max(0)))
    };

    let polys = donut_diff(outer, (iw > 0 && ih > 0).then_some(inner));
    Some(macro_symbol(
        raw,
        polys,
        CapStyle::Square,
        ow.min(oh),
        interner,
    ))
}

fn parse_donut_o(
    raw: &str,
    rest: &str,
    scale: f64,
    interner: &mut SymbolInterner,
) -> Option<ResolvedStandardSymbol> {
    let parts: Vec<&str> = rest.split('x').collect();
    if parts.len() != 3 {
        return None;
    }
    let ow = to_nm(parse_nonneg_f64(parts[0])?, scale);
    let oh = to_nm(parse_nonneg_f64(parts[1])?, scale);
    let lw = to_nm(parse_nonneg_f64(parts[2])?, scale);
    let iw = ow - 2 * lw;
    let ih = oh - 2 * lw;

    let outer = obround_ring(ow, oh);
    let inner = (iw > 0 && ih > 0).then(|| obround_ring(iw, ih));
    let polys = donut_diff(outer, inner);
    Some(macro_symbol(
        raw,
        polys,
        CapStyle::Round,
        ow.min(oh),
        interner,
    ))
}

// ---------------------------------------------------------------------------
// Thermal symbols
// ---------------------------------------------------------------------------

fn parse_round_thermal(
    raw: &str,
    rest: &str,
    scale: f64,
    rounded_ends: bool,
    interner: &mut SymbolInterner,
) -> Option<ResolvedStandardSymbol> {
    let parts: Vec<&str> = rest.split('x').collect();
    if parts.len() != 5 {
        return None;
    }
    let od = to_nm(parse_nonneg_f64(parts[0])?, scale);
    let id = to_nm(parse_nonneg_f64(parts[1])?, scale);
    let angle_deg = parse_f64(parts[2])?;
    let num_spokes: u32 = parts[3].parse().ok()?;
    let gap = to_nm(parse_nonneg_f64(parts[4])?, scale);

    let polys = if rounded_ends && num_spokes > 0 && gap > 0 && od > id {
        build_rounded_round_thermal(od, id, angle_deg, num_spokes, gap)
    } else {
        let base = donut_diff(
            circle_ring(od),
            (id > 0 && id < od).then(|| circle_ring(id)),
        );
        subtract_thermal_spokes(base, od, angle_deg, num_spokes, gap)
    };
    Some(macro_symbol(raw, polys, CapStyle::Round, od, interner))
}

fn build_rounded_round_thermal(
    od: i64,
    id: i64,
    angle_deg: f64,
    num_spokes: u32,
    gap: i64,
) -> Vec<PolygonNm> {
    let r_out = od as f64 / 2.0;
    let r_in = id as f64 / 2.0;
    let r_mid = (r_out + r_in) / 2.0;
    let cap_r = ((r_out - r_in) / 2.0).max(0.0);
    if r_mid <= 0.0 || cap_r <= 0.0 {
        return Vec::new();
    }

    let step = TAU / (num_spokes as f64);
    let start_rad = angle_deg.to_radians();
    // Angular half-width consumed by the gap + rounded cap radius on each side.
    let half_gap_ang = ((gap as f64 / 2.0 + cap_r) / r_mid).min(1.0).asin();
    if half_gap_ang * 2.0 >= step {
        return Vec::new();
    }

    let mut polys = Vec::new();
    for k in 0..num_spokes {
        let a0 = start_rad + (k as f64) * step + half_gap_ang;
        let a1 = start_rad + ((k + 1) as f64) * step - half_gap_ang;
        if a1 <= a0 {
            continue;
        }
        let arc_segs = (((a1 - a0) / TAU) * (CIRCLE_SEGMENTS as f64))
            .ceil()
            .max(4.0) as usize;
        let mut pts = Vec::with_capacity(arc_segs * 2 + QUARTER_ARC_SEGMENTS * 2 + 4);

        // Outer arc a0 -> a1
        for i in 0..=arc_segs {
            let a = a0 + (a1 - a0) * (i as f64 / arc_segs as f64);
            pts.push(pt(r_out * a.cos(), r_out * a.sin()));
        }
        // End cap at a1 (semicircle from outer to inner going outward)
        let c1x = r_mid * a1.cos();
        let c1y = r_mid * a1.sin();
        for i in 1..QUARTER_ARC_SEGMENTS {
            let ca = a1 + PI * (i as f64 / QUARTER_ARC_SEGMENTS as f64);
            pts.push(pt(c1x + cap_r * ca.cos(), c1y + cap_r * ca.sin()));
        }
        // Inner arc a1 -> a0
        for i in 0..=arc_segs {
            let a = a1 - (a1 - a0) * (i as f64 / arc_segs as f64);
            pts.push(pt(r_in * a.cos(), r_in * a.sin()));
        }
        // Start cap at a0 (semicircle from inner to outer)
        let c0x = r_mid * a0.cos();
        let c0y = r_mid * a0.sin();
        for i in 1..QUARTER_ARC_SEGMENTS {
            let ca = a0 + PI + PI * (i as f64 / QUARTER_ARC_SEGMENTS as f64);
            pts.push(pt(c0x + cap_r * ca.cos(), c0y + cap_r * ca.sin()));
        }
        polys.extend(ring_to_polygons(pts));
    }
    polys
}

fn parse_square_thermal(
    raw: &str,
    rest: &str,
    scale: f64,
    _open_corners: bool,
    interner: &mut SymbolInterner,
) -> Option<ResolvedStandardSymbol> {
    let parts: Vec<&str> = rest.split('x').collect();
    if parts.len() < 5 {
        return None;
    }
    let os = to_nm(parse_nonneg_f64(parts[0])?, scale);
    let is = to_nm(parse_nonneg_f64(parts[1])?, scale);
    let angle_deg = parse_f64(parts[2])?;
    let num_spokes: u32 = parts[3].parse().ok()?;
    let gap = to_nm(parse_nonneg_f64(parts[4])?, scale);
    let wall = (os - is) / 2;

    let (outer, inner) = if parts.len() > 5 {
        let (is_rounded, rad, corners) = parse_corner_modifier(&parts[5..], scale)?;
        let inner_rad = (rad - wall).max(0);
        if is_rounded {
            (
                rounded_rect_ring(os, os, rad, corners),
                rounded_rect_ring(is, is, inner_rad, corners),
            )
        } else {
            (
                chamfered_rect_ring(os, os, rad, corners),
                chamfered_rect_ring(is, is, inner_rad, corners),
            )
        }
    } else {
        (rect_ring(os, os), rect_ring(is, is))
    };

    let base = donut_diff(outer, (is > 0 && is < os).then_some(inner));
    let polys = subtract_thermal_spokes(base, os * 2, angle_deg, num_spokes, gap);
    Some(macro_symbol(raw, polys, CapStyle::Square, os, interner))
}

fn parse_line_thermal(
    raw: &str,
    rest: &str,
    scale: f64,
    interner: &mut SymbolInterner,
) -> Option<ResolvedStandardSymbol> {
    let parts: Vec<&str> = rest.split('x').collect();
    if parts.len() != 5 {
        return None;
    }
    let os = to_nm(parse_nonneg_f64(parts[0])?, scale);
    let is = to_nm(parse_nonneg_f64(parts[1])?, scale);
    let _angle_deg = parse_f64(parts[2])?;
    let _num_spokes: u32 = parts[3].parse().ok()?;
    let gap = to_nm(parse_nonneg_f64(parts[4])?, scale);

    let lw = ((os - is) / 2).max(1);
    let mid = (os + is) / 4; // half-side of centerline square
    let seg_len = (2 * mid - gap).max(0);
    if seg_len <= 0 {
        return Some(macro_symbol(raw, Vec::new(), CapStyle::Round, os, interner));
    }

    let mut polys = Vec::new();
    // 4 round-capped segments along top, bottom, left, right sides
    polys.extend(ring_to_polygons(obround_ring_at(0, mid, seg_len + lw, lw)));
    polys.extend(ring_to_polygons(obround_ring_at(0, -mid, seg_len + lw, lw)));
    polys.extend(ring_to_polygons(obround_ring_at(mid, 0, lw, seg_len + lw)));
    polys.extend(ring_to_polygons(obround_ring_at(-mid, 0, lw, seg_len + lw)));

    Some(macro_symbol(raw, polys, CapStyle::Round, os, interner))
}

fn parse_square_round_thermal(
    raw: &str,
    rest: &str,
    scale: f64,
    interner: &mut SymbolInterner,
) -> Option<ResolvedStandardSymbol> {
    let parts: Vec<&str> = rest.split('x').collect();
    if parts.len() != 5 {
        return None;
    }
    let os = to_nm(parse_nonneg_f64(parts[0])?, scale);
    let id = to_nm(parse_nonneg_f64(parts[1])?, scale);
    let angle_deg = parse_f64(parts[2])?;
    let num_spokes: u32 = parts[3].parse().ok()?;
    let gap = to_nm(parse_nonneg_f64(parts[4])?, scale);

    let base = donut_diff(
        rect_ring(os, os),
        (id > 0 && id < os).then(|| circle_ring(id)),
    );
    let polys = subtract_thermal_spokes(base, os * 2, angle_deg, num_spokes, gap);
    Some(macro_symbol(raw, polys, CapStyle::Square, os, interner))
}

fn parse_rect_thermal(
    raw: &str,
    rest: &str,
    scale: f64,
    _open_corners: bool,
    interner: &mut SymbolInterner,
) -> Option<ResolvedStandardSymbol> {
    let parts: Vec<&str> = rest.split('x').collect();
    if parts.len() < 6 {
        return None;
    }
    let ow = to_nm(parse_nonneg_f64(parts[0])?, scale);
    let oh = to_nm(parse_nonneg_f64(parts[1])?, scale);
    let angle_deg = parse_f64(parts[2])?;
    let num_spokes: u32 = parts[3].parse().ok()?;
    let gap = to_nm(parse_nonneg_f64(parts[4])?, scale);
    let lw = to_nm(parse_nonneg_f64(parts[5])?, scale);
    let iw = ow - 2 * lw;
    let ih = oh - 2 * lw;

    let (outer, inner) = if parts.len() > 6 {
        let (is_rounded, rad, corners) = parse_corner_modifier(&parts[6..], scale)?;
        let inner_rad = (rad - lw).max(0);
        if is_rounded {
            (
                rounded_rect_ring(ow, oh, rad, corners),
                rounded_rect_ring(iw.max(0), ih.max(0), inner_rad, corners),
            )
        } else {
            (
                chamfered_rect_ring(ow, oh, rad, corners),
                chamfered_rect_ring(iw.max(0), ih.max(0), inner_rad, corners),
            )
        }
    } else {
        (rect_ring(ow, oh), rect_ring(iw.max(0), ih.max(0)))
    };

    let base = donut_diff(outer, (iw > 0 && ih > 0).then_some(inner));
    let polys = subtract_thermal_spokes(base, ow.max(oh) * 2, angle_deg, num_spokes, gap);
    Some(macro_symbol(
        raw,
        polys,
        CapStyle::Square,
        ow.min(oh),
        interner,
    ))
}

fn parse_oval_thermal(
    raw: &str,
    rest: &str,
    scale: f64,
    interner: &mut SymbolInterner,
) -> Option<ResolvedStandardSymbol> {
    let parts: Vec<&str> = rest.split('x').collect();
    if parts.len() != 6 {
        return None;
    }
    let ow = to_nm(parse_nonneg_f64(parts[0])?, scale);
    let oh = to_nm(parse_nonneg_f64(parts[1])?, scale);
    let angle_deg = parse_f64(parts[2])?;
    let num_spokes: u32 = parts[3].parse().ok()?;
    let gap = to_nm(parse_nonneg_f64(parts[4])?, scale);
    let lw = to_nm(parse_nonneg_f64(parts[5])?, scale);
    let iw = ow - 2 * lw;
    let ih = oh - 2 * lw;

    let base = donut_diff(
        obround_ring(ow, oh),
        (iw > 0 && ih > 0).then(|| obround_ring(iw, ih)),
    );
    let polys = subtract_thermal_spokes(base, ow.max(oh) * 2, angle_deg, num_spokes, gap);
    Some(macro_symbol(
        raw,
        polys,
        CapStyle::Round,
        ow.min(oh),
        interner,
    ))
}

fn parse_oblong_thermal(
    raw: &str,
    rest: &str,
    scale: f64,
    interner: &mut SymbolInterner,
) -> Option<ResolvedStandardSymbol> {
    let parts: Vec<&str> = rest.split('x').collect();
    if parts.len() < 6 || parts.len() > 7 {
        return None;
    }
    let ow = to_nm(parse_nonneg_f64(parts[0])?, scale);
    let oh = to_nm(parse_nonneg_f64(parts[1])?, scale);
    let angle_deg = parse_f64(parts[2])?;
    let num_spokes: u32 = parts[3].parse().ok()?;
    let gap = to_nm(parse_nonneg_f64(parts[4])?, scale);
    let lw = to_nm(parse_nonneg_f64(parts[5])?, scale);
    if let Some(style) = parts.get(6)
        && *style != "r"
        && *style != "s"
    {
        return None;
    }
    let iw = ow - 2 * lw;
    let ih = oh - 2 * lw;

    let base = donut_diff(
        obround_ring(ow, oh),
        (iw > 0 && ih > 0).then(|| obround_ring(iw, ih)),
    );
    let polys = subtract_thermal_spokes(base, ow.max(oh) * 2, angle_deg, num_spokes, gap);
    Some(macro_symbol(
        raw,
        polys,
        CapStyle::Round,
        ow.min(oh),
        interner,
    ))
}

fn parse_moire(
    raw: &str,
    rest: &str,
    scale: f64,
    interner: &mut SymbolInterner,
) -> Option<ResolvedStandardSymbol> {
    let parts: Vec<&str> = rest.split('x').collect();
    if parts.len() != 6 {
        return None;
    }
    let rw = to_nm(parse_nonneg_f64(parts[0])?, scale);
    let rg = to_nm(parse_nonneg_f64(parts[1])?, scale);
    let nr: u32 = parts[2].parse().ok()?;
    let lw = to_nm(parse_nonneg_f64(parts[3])?, scale);
    let ll = to_nm(parse_nonneg_f64(parts[4])?, scale);
    let la_deg = parse_f64(parts[5])?;

    let mut polys = Vec::new();
    // Concentric rings (from innermost outward). Each ring has thickness `rw` and gap `rg`.
    let pitch = rw + rg;
    for i in 0..nr.min(32) {
        let od = 2 * ((i as i64 + 1) * pitch);
        let id = (od - 2 * rw).max(0);
        if od > 0 {
            polys.extend(donut_diff(
                circle_ring(od),
                (id > 0 && id < od).then(|| circle_ring(id)),
            ));
        }
    }
    // Two orthogonal crosshair bars of width `lw` and length `ll` rotated by `la_deg`
    if lw > 0 && ll > 0 {
        let rad = la_deg.to_radians();
        polys.extend(ring_to_polygons(rotated_rect_ring(ll, lw, rad)));
        polys.extend(ring_to_polygons(rotated_rect_ring(lw, ll, rad)));
    }
    let merged = if polys.len() > 1 {
        boolean_union_polygons(&polys, &[]).unwrap_or(polys)
    } else {
        polys
    };
    Some(macro_symbol(
        raw,
        merged,
        CapStyle::Round,
        ll.max(rw),
        interner,
    ))
}

// ---------------------------------------------------------------------------
// Solder stencil symbols
// ---------------------------------------------------------------------------

fn parse_hplate(
    raw: &str,
    rest: &str,
    scale: f64,
    inverted: bool,
    interner: &mut SymbolInterner,
) -> Option<ResolvedStandardSymbol> {
    let parts: Vec<&str> = rest.split('x').collect();
    if parts.len() < 3 {
        return None;
    }
    let w = to_nm(parse_nonneg_f64(parts[0])?, scale);
    let h = to_nm(parse_nonneg_f64(parts[1])?, scale);
    let c = to_nm(parse_nonneg_f64(parts[2])?, scale).clamp(0, w);
    // Validate optional trailing ra/ro tokens if present
    for tok in &parts[3..] {
        parse_optional_radius_tok(tok)?;
    }

    let hw = w / 2;
    let hh = h / 2;
    let ring = if inverted {
        vec![
            PointNm::new(-hw, -hh),
            PointNm::new(hw, -hh),
            PointNm::new(hw - c, 0),
            PointNm::new(hw, hh),
            PointNm::new(-hw, hh),
        ]
    } else {
        vec![
            PointNm::new(-hw, -hh),
            PointNm::new(hw - c, -hh),
            PointNm::new(hw, 0),
            PointNm::new(hw - c, hh),
            PointNm::new(-hw, hh),
        ]
    };
    Some(macro_symbol(
        raw,
        ring_to_polygons(ring),
        CapStyle::Square,
        w.min(h),
        interner,
    ))
}

fn parse_fhplate(
    raw: &str,
    rest: &str,
    scale: f64,
    interner: &mut SymbolInterner,
) -> Option<ResolvedStandardSymbol> {
    let parts: Vec<&str> = rest.split('x').collect();
    if parts.len() < 4 {
        return None;
    }
    let w = to_nm(parse_nonneg_f64(parts[0])?, scale);
    let h = to_nm(parse_nonneg_f64(parts[1])?, scale);
    let vc = to_nm(parse_nonneg_f64(parts[2])?, scale).clamp(0, h / 2);
    let hc = to_nm(parse_nonneg_f64(parts[3])?, scale).clamp(0, w);
    for tok in &parts[4..] {
        parse_optional_radius_tok(tok)?;
    }

    let hw = w / 2;
    let hh = h / 2;
    let ring = vec![
        PointNm::new(-hw, -hh),
        PointNm::new(hw - hc, -hh),
        PointNm::new(hw, -hh + vc),
        PointNm::new(hw, hh - vc),
        PointNm::new(hw - hc, hh),
        PointNm::new(-hw, hh),
    ];
    Some(macro_symbol(
        raw,
        ring_to_polygons(ring),
        CapStyle::Square,
        w.min(h),
        interner,
    ))
}

fn parse_radhplate(
    raw: &str,
    rest: &str,
    scale: f64,
    interner: &mut SymbolInterner,
) -> Option<ResolvedStandardSymbol> {
    let parts: Vec<&str> = rest.split('x').collect();
    if parts.len() < 3 {
        return None;
    }
    let w = to_nm(parse_nonneg_f64(parts[0])?, scale);
    let h = to_nm(parse_nonneg_f64(parts[1])?, scale);
    let ms = to_nm(parse_nonneg_f64(parts[2])?, scale).clamp(0, w.min(h));
    for tok in &parts[3..] {
        parse_optional_radius_tok(tok)?;
    }

    let hw = w as f64 / 2.0;
    let hh = h as f64 / 2.0;
    let r = (ms as f64 / 2.0).min(hh * 0.99);
    let cx = hw;
    let mut pts = Vec::with_capacity(QUARTER_ARC_SEGMENTS * 2 + 6);
    pts.push(pt(-hw, -hh));
    pts.push(pt(hw, -hh));
    pts.push(pt(hw, -r));
    // Semicircular inward U-notch on right edge from -90° to +90° (going left into -X)
    let steps = QUARTER_ARC_SEGMENTS * 2;
    for i in 1..steps {
        let a = -FRAC_PI_2 - PI * (i as f64 / steps as f64);
        pts.push(pt(cx + r * a.cos(), r * a.sin()));
    }
    pts.push(pt(hw, r));
    pts.push(pt(hw, hh));
    pts.push(pt(-hw, hh));

    Some(macro_symbol(
        raw,
        ring_to_polygons(pts),
        CapStyle::Square,
        w.min(h),
        interner,
    ))
}

fn parse_dshape(
    raw: &str,
    rest: &str,
    scale: f64,
    interner: &mut SymbolInterner,
) -> Option<ResolvedStandardSymbol> {
    let parts: Vec<&str> = rest.split('x').collect();
    if parts.len() < 3 {
        return None;
    }
    let w = to_nm(parse_nonneg_f64(parts[0])?, scale);
    let h = to_nm(parse_nonneg_f64(parts[1])?, scale);
    let r = to_nm(parse_nonneg_f64(parts[2])?, scale).clamp(0, w);
    for tok in &parts[3..] {
        parse_optional_radius_tok(tok)?;
    }

    let hw = w as f64 / 2.0;
    let hh = h as f64 / 2.0;
    let rf = r as f64;
    let mut pts = Vec::with_capacity(QUARTER_ARC_SEGMENTS * 2 + 4);
    pts.push(pt(-hw, -hh));
    pts.push(pt(hw - rf, -hh));
    // Circular/elliptical bulge from (hw - r, -hh) through (hw, 0) to (hw - r, +hh)
    let steps = QUARTER_ARC_SEGMENTS * 2;
    for i in 1..steps {
        let a = -FRAC_PI_2 + PI * (i as f64 / steps as f64);
        pts.push(pt((hw - rf) + rf * a.cos(), hh * a.sin()));
    }
    pts.push(pt(hw - rf, hh));
    pts.push(pt(-hw, hh));

    Some(macro_symbol(
        raw,
        ring_to_polygons(pts),
        CapStyle::Round,
        w.min(h),
        interner,
    ))
}

fn parse_cross(
    raw: &str,
    rest: &str,
    scale: f64,
    interner: &mut SymbolInterner,
) -> Option<ResolvedStandardSymbol> {
    let parts: Vec<&str> = rest.split('x').collect();
    if parts.len() < 7 {
        return None;
    }
    let w = to_nm(parse_nonneg_f64(parts[0])?, scale);
    let h = to_nm(parse_nonneg_f64(parts[1])?, scale);
    let hs = to_nm(parse_nonneg_f64(parts[2])?, scale);
    let vs = to_nm(parse_nonneg_f64(parts[3])?, scale);
    let hc_pct = parse_nonneg_f64(parts[4])?.clamp(0.0, 100.0);
    let vc_pct = parse_nonneg_f64(parts[5])?.clamp(0.0, 100.0);
    let round = match parts[6].chars().next()? {
        'r' => true,
        's' => false,
        _ => return None,
    };

    // Position bars so 50% is centered at 0, 0% is flush with left/bottom, 100% flush with right/top.
    let cx_v = -w / 2 + vs / 2 + (((w - vs).max(0) as f64) * (hc_pct / 100.0)).round() as i64;
    let cy_h = -h / 2 + hs / 2 + (((h - hs).max(0) as f64) * (vc_pct / 100.0)).round() as i64;

    let h_bar = if round {
        obround_ring_at(0, cy_h, w, hs)
    } else {
        rect_ring_at(0, cy_h, w, hs)
    };
    let v_bar = if round {
        obround_ring_at(cx_v, 0, vs, h)
    } else {
        rect_ring_at(cx_v, 0, vs, h)
    };

    let mut polys = Vec::new();
    polys.extend(ring_to_polygons(h_bar));
    polys.extend(ring_to_polygons(v_bar));
    let merged = boolean_union_polygons(&polys, &[]).unwrap_or(polys);
    Some(macro_symbol(
        raw,
        merged,
        if round {
            CapStyle::Round
        } else {
            CapStyle::Square
        },
        hs.min(vs),
        interner,
    ))
}

fn parse_dogbone(
    raw: &str,
    rest: &str,
    scale: f64,
    interner: &mut SymbolInterner,
) -> Option<ResolvedStandardSymbol> {
    let parts: Vec<&str> = rest.split('x').collect();
    if parts.len() < 6 {
        return None;
    }
    let w = to_nm(parse_nonneg_f64(parts[0])?, scale);
    let h = to_nm(parse_nonneg_f64(parts[1])?, scale);
    let hs = to_nm(parse_nonneg_f64(parts[2])?, scale);
    let vs = to_nm(parse_nonneg_f64(parts[3])?, scale);
    let hc_pct = parse_nonneg_f64(parts[4])?.clamp(0.0, 100.0);
    let round = match parts[5].chars().next()? {
        'r' => true,
        's' => false,
        _ => return None,
    };

    let cx_v = -w / 2 + vs / 2 + (((w - vs).max(0) as f64) * (hc_pct / 100.0)).round() as i64;
    let top_y = h / 2 - hs / 2;
    let bot_y = -h / 2 + hs / 2;

    let mut polys = Vec::new();
    if round {
        polys.extend(ring_to_polygons(obround_ring_at(0, top_y, w, hs)));
        polys.extend(ring_to_polygons(obround_ring_at(0, bot_y, w, hs)));
        polys.extend(ring_to_polygons(obround_ring_at(cx_v, 0, vs, h)));
    } else {
        polys.extend(ring_to_polygons(rect_ring_at(0, top_y, w, hs)));
        polys.extend(ring_to_polygons(rect_ring_at(0, bot_y, w, hs)));
        polys.extend(ring_to_polygons(rect_ring_at(cx_v, 0, vs, h)));
    }
    let merged = boolean_union_polygons(&polys, &[]).unwrap_or(polys);
    Some(macro_symbol(
        raw,
        merged,
        if round {
            CapStyle::Round
        } else {
            CapStyle::Square
        },
        hs.min(vs),
        interner,
    ))
}

fn parse_dpack(
    raw: &str,
    rest: &str,
    scale: f64,
    interner: &mut SymbolInterner,
) -> Option<ResolvedStandardSymbol> {
    let parts: Vec<&str> = rest.split('x').collect();
    if parts.len() < 6 {
        return None;
    }
    let w = to_nm(parse_nonneg_f64(parts[0])?, scale);
    let h = to_nm(parse_nonneg_f64(parts[1])?, scale);
    let hg = to_nm(parse_nonneg_f64(parts[2])?, scale);
    let vg = to_nm(parse_nonneg_f64(parts[3])?, scale);
    let hn: usize = parts[4].parse().ok()?;
    let vn: usize = parts[5].parse().ok()?;
    if hn == 0 || vn == 0 || hn > 64 || vn > 64 {
        return None;
    }
    let ra = parts
        .get(6)
        .and_then(|s| parse_optional_radius_tok(s))
        .map(|v| to_nm(v, scale))
        .unwrap_or(0);

    let sub_w = (w - hg * (hn as i64 - 1)) / (hn as i64);
    let sub_h = (h - vg * (vn as i64 - 1)) / (vn as i64);
    if sub_w <= 0 || sub_h <= 0 {
        return Some(macro_symbol(
            raw,
            Vec::new(),
            CapStyle::Square,
            w.min(h),
            interner,
        ));
    }

    let mut polys = Vec::with_capacity(hn * vn);
    for col in 0..hn {
        let cx = -w / 2 + sub_w / 2 + (col as i64) * (sub_w + hg);
        for row in 0..vn {
            let cy = -h / 2 + sub_h / 2 + (row as i64) * (sub_h + vg);
            let ring = if ra > 0 {
                translate_ring(rounded_rect_ring(sub_w, sub_h, ra, 0b1111), cx, cy)
            } else {
                rect_ring_at(cx, cy, sub_w, sub_h)
            };
            polys.extend(ring_to_polygons(ring));
        }
    }

    Some(macro_symbol(
        raw,
        polys,
        CapStyle::Square,
        sub_w.min(sub_h),
        interner,
    ))
}

// ---------------------------------------------------------------------------
// Parsing & geometry helpers
// ---------------------------------------------------------------------------

fn parse_nonneg_f64(s: &str) -> Option<f64> {
    if s.is_empty() {
        return None;
    }
    let v: f64 = s.parse().ok()?;
    (v.is_finite() && v >= 0.0).then_some(v)
}

fn parse_f64(s: &str) -> Option<f64> {
    if s.is_empty() {
        return None;
    }
    let v: f64 = s.parse().ok()?;
    v.is_finite().then_some(v)
}

fn parse_optional_radius_tok(tok: &str) -> Option<f64> {
    let trimmed = tok
        .strip_prefix("ra")
        .or_else(|| tok.strip_prefix("ro"))
        .or_else(|| tok.strip_prefix("rs"))
        .unwrap_or(tok);
    parse_nonneg_f64(trimmed)
}

/// Parse trailing `xr<rad>[x<corners>]` or `xc<rad>[x<corners>]` slices.
/// Returns `(is_rounded, radius_nm, corner_bitmask)` where bit 0=corner 1 (TR), 1=TL, 2=BL, 3=BR.
fn parse_corner_modifier(parts: &[&str], scale: f64) -> Option<(bool, i64, u8)> {
    if parts.is_empty() || parts.len() > 2 {
        return None;
    }
    let (is_rounded, rad_str) = if let Some(r) = parts[0].strip_prefix('r') {
        (true, r)
    } else {
        (false, parts[0].strip_prefix('c')?)
    };
    let rad_nm = to_nm(parse_nonneg_f64(rad_str)?, scale);
    let mask = if let Some(c_str) = parts.get(1) {
        if c_str.is_empty() {
            0b1111
        } else {
            let mut m = 0u8;
            for ch in c_str.chars() {
                match ch {
                    '1' => m |= 1 << 0,
                    '2' => m |= 1 << 1,
                    '3' => m |= 1 << 2,
                    '4' => m |= 1 << 3,
                    _ => return None,
                }
            }
            m
        }
    } else {
        0b1111
    };
    Some((is_rounded, rad_nm, mask))
}

#[inline]
fn to_nm(val: f64, scale: f64) -> i64 {
    (val * scale).round() as i64
}

#[inline]
fn pt(x: f64, y: f64) -> PointNm {
    PointNm::new(x.round() as i64, y.round() as i64)
}

fn macro_symbol(
    raw_name: &str,
    polygons: Vec<PolygonNm>,
    line_cap: CapStyle,
    stroke_width_nm: i64,
    interner: &mut SymbolInterner,
) -> ResolvedStandardSymbol {
    let template_name = interner.intern(raw_name);
    ResolvedStandardSymbol {
        shape: ApertureShape::Macro(MacroGeometry {
            template_name,
            polygons,
        }),
        line_cap,
        stroke_width_nm,
        hole_info: None,
        is_null: false,
    }
}

fn ring_to_polygons(ring: Vec<PointNm>) -> Vec<PolygonNm> {
    if ring.len() < 3 {
        return Vec::new();
    }
    simplify_ring(&ring).unwrap_or_default()
}

fn donut_diff(outer: Vec<PointNm>, inner: Option<Vec<PointNm>>) -> Vec<PolygonNm> {
    let outer_polys = ring_to_polygons(outer);
    let Some(inner_ring) = inner else {
        return outer_polys;
    };
    let inner_polys = ring_to_polygons(inner_ring);
    if outer_polys.is_empty() || inner_polys.is_empty() {
        return outer_polys;
    }
    boolean_diff_polygons(&outer_polys, &inner_polys).unwrap_or(outer_polys)
}

fn subtract_thermal_spokes(
    base: Vec<PolygonNm>,
    extent_nm: i64,
    angle_deg: f64,
    num_spokes: u32,
    gap_nm: i64,
) -> Vec<PolygonNm> {
    if base.is_empty() || num_spokes == 0 || gap_nm <= 0 || extent_nm <= 0 {
        return base;
    }
    let mut clips = Vec::with_capacity(num_spokes as usize);
    let step_deg = 360.0 / (num_spokes as f64);
    let bar_len = extent_nm + gap_nm * 2;
    for k in 0..num_spokes {
        let ang = (angle_deg + (k as f64) * step_deg).to_radians();
        // Ray bar extending from (0, 0) outward along `ang` of width `gap_nm`.
        let bar = rotated_ray_bar(bar_len, gap_nm, ang);
        clips.extend(ring_to_polygons(bar));
    }
    if clips.is_empty() {
        return base;
    }
    boolean_diff_polygons(&base, &clips).unwrap_or(base)
}

fn rotated_ray_bar(len: i64, width: i64, angle_rad: f64) -> Vec<PointNm> {
    let hw = width as f64 / 2.0;
    let l = len as f64;
    let (s, c) = angle_rad.sin_cos();
    // Local box: x in [0, l], y in [-hw, hw]
    let corners = [(0.0, -hw), (l, -hw), (l, hw), (0.0, hw)];
    corners
        .into_iter()
        .map(|(x, y)| pt(x * c - y * s, x * s + y * c))
        .collect()
}

fn rotated_rect_ring(w: i64, h: i64, angle_rad: f64) -> Vec<PointNm> {
    let hw = w as f64 / 2.0;
    let hh = h as f64 / 2.0;
    let (s, c) = angle_rad.sin_cos();
    let corners = [(-hw, -hh), (hw, -hh), (hw, hh), (-hw, hh)];
    corners
        .into_iter()
        .map(|(x, y)| pt(x * c - y * s, x * s + y * c))
        .collect()
}

fn rect_ring(w: i64, h: i64) -> Vec<PointNm> {
    rect_ring_at(0, 0, w, h)
}

fn rect_ring_at(cx: i64, cy: i64, w: i64, h: i64) -> Vec<PointNm> {
    let hw = w / 2;
    let hh = h / 2;
    rect_ring_bounds(cx - hw, cx + hw, cy - hh, cy + hh)
}

fn rect_ring_bounds(x0: i64, x1: i64, y0: i64, y1: i64) -> Vec<PointNm> {
    if x1 <= x0 || y1 <= y0 {
        return Vec::new();
    }
    vec![
        PointNm::new(x0, y0),
        PointNm::new(x1, y0),
        PointNm::new(x1, y1),
        PointNm::new(x0, y1),
    ]
}

fn translate_ring(ring: Vec<PointNm>, dx: i64, dy: i64) -> Vec<PointNm> {
    ring.into_iter()
        .map(|p| PointNm::new(p.x + dx, p.y + dy))
        .collect()
}

fn circle_ring(d: i64) -> Vec<PointNm> {
    if d <= 0 {
        return Vec::new();
    }
    let r = d as f64 / 2.0;
    (0..CIRCLE_SEGMENTS)
        .map(|i| {
            let a = TAU * (i as f64 / CIRCLE_SEGMENTS as f64);
            pt(r * a.cos(), r * a.sin())
        })
        .collect()
}

fn obround_ring(w: i64, h: i64) -> Vec<PointNm> {
    let r = (w.min(h) / 2).max(0);
    rounded_rect_ring(w, h, r, 0b1111)
}

fn obround_ring_at(cx: i64, cy: i64, w: i64, h: i64) -> Vec<PointNm> {
    translate_ring(obround_ring(w, h), cx, cy)
}

/// CCW ring for a rectangle `w × h` with selectively rounded corners (`1`=TR, `2`=TL, `3`=BL, `4`=BR).
fn rounded_rect_ring(w: i64, h: i64, rad: i64, corners: u8) -> Vec<PointNm> {
    if w <= 0 || h <= 0 {
        return Vec::new();
    }
    let hw = w as f64 / 2.0;
    let hh = h as f64 / 2.0;
    let r = (rad as f64).clamp(0.0, hw.min(hh));
    let mut pts = Vec::with_capacity(QUARTER_ARC_SEGMENTS * 4 + 8);

    // Corner 1: Top-Right (+hw, +hh), arc 0 -> 90°
    if (corners & (1 << 0)) != 0 && r > 0.0 {
        let (cx, cy) = (hw - r, hh - r);
        for i in 0..=QUARTER_ARC_SEGMENTS {
            let a = FRAC_PI_2 * (i as f64 / QUARTER_ARC_SEGMENTS as f64);
            pts.push(pt(cx + r * a.cos(), cy + r * a.sin()));
        }
    } else {
        pts.push(pt(hw, hh));
    }
    // Corner 2: Top-Left (-hw, +hh), arc 90° -> 180°
    if (corners & (1 << 1)) != 0 && r > 0.0 {
        let (cx, cy) = (-hw + r, hh - r);
        for i in 0..=QUARTER_ARC_SEGMENTS {
            let a = FRAC_PI_2 + FRAC_PI_2 * (i as f64 / QUARTER_ARC_SEGMENTS as f64);
            pts.push(pt(cx + r * a.cos(), cy + r * a.sin()));
        }
    } else {
        pts.push(pt(-hw, hh));
    }
    // Corner 3: Bottom-Left (-hw, -hh), arc 180° -> 270°
    if (corners & (1 << 2)) != 0 && r > 0.0 {
        let (cx, cy) = (-hw + r, -hh + r);
        for i in 0..=QUARTER_ARC_SEGMENTS {
            let a = PI + FRAC_PI_2 * (i as f64 / QUARTER_ARC_SEGMENTS as f64);
            pts.push(pt(cx + r * a.cos(), cy + r * a.sin()));
        }
    } else {
        pts.push(pt(-hw, -hh));
    }
    // Corner 4: Bottom-Right (+hw, -hh), arc 270° -> 360°
    if (corners & (1 << 3)) != 0 && r > 0.0 {
        let (cx, cy) = (hw - r, -hh + r);
        for i in 0..=QUARTER_ARC_SEGMENTS {
            let a = 3.0 * FRAC_PI_2 + FRAC_PI_2 * (i as f64 / QUARTER_ARC_SEGMENTS as f64);
            pts.push(pt(cx + r * a.cos(), cy + r * a.sin()));
        }
    } else {
        pts.push(pt(hw, -hh));
    }

    pts
}

/// CCW ring for a rectangle `w × h` with selectively chamfered corners (`1`=TR, `2`=TL, `3`=BL, `4`=BR).
fn chamfered_rect_ring(w: i64, h: i64, rad: i64, corners: u8) -> Vec<PointNm> {
    if w <= 0 || h <= 0 {
        return Vec::new();
    }
    let hw = w / 2;
    let hh = h / 2;
    let c = rad.clamp(0, hw.min(hh));
    let mut pts = Vec::with_capacity(8);

    // Corner 1: TR (+hw, +hh)
    if (corners & (1 << 0)) != 0 && c > 0 {
        pts.push(PointNm::new(hw, hh - c));
        pts.push(PointNm::new(hw - c, hh));
    } else {
        pts.push(PointNm::new(hw, hh));
    }
    // Corner 2: TL (-hw, +hh)
    if (corners & (1 << 1)) != 0 && c > 0 {
        pts.push(PointNm::new(-hw + c, hh));
        pts.push(PointNm::new(-hw, hh - c));
    } else {
        pts.push(PointNm::new(-hw, hh));
    }
    // Corner 3: BL (-hw, -hh)
    if (corners & (1 << 2)) != 0 && c > 0 {
        pts.push(PointNm::new(-hw, -hh + c));
        pts.push(PointNm::new(-hw + c, -hh));
    } else {
        pts.push(PointNm::new(-hw, -hh));
    }
    // Corner 4: BR (+hw, -hh)
    if (corners & (1 << 3)) != 0 && c > 0 {
        pts.push(PointNm::new(hw - c, -hh));
        pts.push(PointNm::new(hw, -hh + c));
    } else {
        pts.push(PointNm::new(hw, -hh));
    }

    pts
}

#[cfg(test)]
mod tests {
    use super::*;
    use pcb_ir::SymbolInterner;

    #[test]
    fn unit_scaling_mm_vs_inch() {
        let mut interner = SymbolInterner::new();
        // MM: 1 symbol unit = 1 µm = 1_000 nm
        let mm = parse_standard_symbol("r500", OdbUnits::Mm, &mut interner).unwrap();
        assert_eq!(
            mm.shape,
            ApertureShape::Circle {
                diameter_nm: 500_000,
                hole_diameter_nm: None
            }
        );
        assert_eq!(mm.line_cap, CapStyle::Round);

        // INCH: 1 symbol unit = 1 mil = 25_400 nm
        let inch = parse_standard_symbol("r10", OdbUnits::Inch, &mut interner).unwrap();
        assert_eq!(
            inch.shape,
            ApertureShape::Circle {
                diameter_nm: 254_000,
                hole_diameter_nm: None
            }
        );
    }

    #[test]
    fn lowers_basic_and_parametric_standard_symbols() {
        let mut interner = SymbolInterner::new();

        // Square & Rect & Oval
        let sq = parse_standard_symbol("s40", OdbUnits::Mm, &mut interner).unwrap();
        assert_eq!(
            sq.shape,
            ApertureShape::Rectangle {
                width_nm: 40_000,
                height_nm: 40_000,
                hole_diameter_nm: None
            }
        );
        assert_eq!(sq.line_cap, CapStyle::Square);

        let rect = parse_standard_symbol("rect60x30", OdbUnits::Mm, &mut interner).unwrap();
        assert_eq!(
            rect.shape,
            ApertureShape::Rectangle {
                width_nm: 60_000,
                height_nm: 30_000,
                hole_diameter_nm: None
            }
        );

        let oval = parse_standard_symbol("oval60x30", OdbUnits::Mm, &mut interner).unwrap();
        assert_eq!(
            oval.shape,
            ApertureShape::Obround {
                width_nm: 60_000,
                height_nm: 30_000,
                hole_diameter_nm: None
            }
        );

        // Rounded / chamfered rectangles (selective corners)
        let rrect = parse_standard_symbol("rect60x30xr5x13", OdbUnits::Mm, &mut interner).unwrap();
        assert!(matches!(rrect.shape, ApertureShape::Macro(ref m) if !m.polygons.is_empty()));
        let crect = parse_standard_symbol("rect60x30xc3x24", OdbUnits::Mm, &mut interner).unwrap();
        assert!(matches!(crect.shape, ApertureShape::Macro(ref m) if m.polygons.len() == 1));

        // Donuts
        let dr = parse_standard_symbol("donut_r60x30", OdbUnits::Mm, &mut interner).unwrap();
        assert_eq!(
            dr.shape,
            ApertureShape::Circle {
                diameter_nm: 60_000,
                hole_diameter_nm: Some(30_000)
            }
        );
        let dsr = parse_standard_symbol("donut_sr60x30", OdbUnits::Mm, &mut interner).unwrap();
        assert_eq!(
            dsr.shape,
            ApertureShape::Rectangle {
                width_nm: 60_000,
                height_nm: 60_000,
                hole_diameter_nm: Some(30_000)
            }
        );

        // All remaining macro families produce non-empty polygons
        let cases = [
            "oval_h60x30",
            "di60x30",
            "di40x40",
            "oct60x60x15",
            "hex_l60x40x15",
            "hex_s40x60x15",
            "el60x30",
            "tri30x60",
            "bfr60",
            "bfs60",
            "donut_s60x30",
            "donut_s60x30xr5",
            "donut_rc80x60x10",
            "donut_rc80x60x10xr5x12",
            "donut_o80x50x10",
            "thr60x40x45x4x10",
            "ths60x40x45x4x10",
            "s_ths60x40x45x4x10",
            "s_ths60x40x90x4x6xr5",
            "s_tho60x40x45x4x10",
            "s_thr60x40x45x4x10",
            "sr_ths60x40x45x4x10",
            "rc_ths80x60x45x4x10x10",
            "rc_tho80x60x45x4x10x10",
            "o_ths80x50x90x4x10x10",
            "oblong_ths120x80x45x4x10x15xr",
            "moire5x10x3x4x100x0",
            "hplate200x150x50xra10",
            "rhplate200x150x50",
            "fhplate200x150x40x50",
            "radhplate200x150x60",
            "dshape200x300x80",
            "cross300x300x100x100x50x50xr",
            "dogbone500x500x100x150x50xs",
            "dpac100x100x15x15x3x3",
            "dpack100x100x15x15x3x3xra5",
        ];
        for sym in cases {
            let resolved = parse_standard_symbol(sym, OdbUnits::Mm, &mut interner)
                .unwrap_or_else(|| panic!("expected standard symbol '{sym}' to parse"));
            assert!(
                !resolved.shape.is_zero_size(),
                "standard symbol '{sym}' lowered to zero-size shape"
            );
        }

        // Hole symbol carries plating metadata
        let hole = parse_standard_symbol("hole50xpx4x5", OdbUnits::Inch, &mut interner).unwrap();
        let hi = hole.hole_info.unwrap();
        assert_eq!(hi.diameter_nm, 50 * 25_400);
        assert_eq!(hi.plating, Some(OdbHolePlating::Plated));
        assert_eq!(hi.tol_pos_nm, Some(4 * 25_400));
        assert_eq!(hi.tol_neg_nm, Some(5 * 25_400));

        // Unknown / user-defined symbol returns None
        assert!(parse_standard_symbol("punch_target", OdbUnits::Mm, &mut interner).is_none());
        assert!(parse_standard_symbol("custom_fiducial_1", OdbUnits::Mm, &mut interner).is_none());
    }
}
