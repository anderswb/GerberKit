//! Gerber `%AM%` Aperture Macro expression evaluator and polygon resolver.
//!
//! Implements Ucamco §4.5:
//! - Full arithmetic expressions (`+`, `-`, `x`/`X`/`*`, `/`, unary `+-`, parentheses)
//! - Sequential variable bindings (`$1`, `$2`, ...)
//! - Primitives `0`, `1`, `2`/`20`, `21`, `22`, `4`, `5`, `6`, `7`
//! - Expression-evaluated `exposure` (`0` = clear, non-zero = dark)
//! - All primitive rotations around the **macro origin `(0, 0)`**
//! - Internal `exposure == 0` cutouts resolved via `pcb_geom::boolean_diff_polygons`

use std::collections::HashMap;

use pcb_geom::{
    boolean_diff_polygons, boolean_union_polygons, boolean_xor_polygons, simplify_ring,
};
use pcb_ir::coords::{inch_to_nm, mm_to_nm};
use pcb_ir::{MacroGeometry, PointNm, PolygonNm, SymbolId};

use crate::Units;

/// Parsed `%AM<name>*...%` template ready to be instantiated with parameter values `$1..$k`.
#[derive(Debug, Clone)]
pub struct MacroTemplate {
    pub name: String,
    pub statements: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MacroExposure {
    Clear,
    Dark,
    Toggle,
}

fn parse_exposure(v: f64) -> MacroExposure {
    let r = v.round();
    if r == 0.0 {
        MacroExposure::Clear
    } else if r == 2.0 {
        MacroExposure::Toggle
    } else {
        MacroExposure::Dark
    }
}

/// Evaluate a [`MacroTemplate`] with `params` (`$1` = `params[0]`, ...) in `units`,
/// returning self-contained local-space polygons with all internal clear/toggle primitives resolved.
pub fn evaluate_macro(
    template: &MacroTemplate,
    template_sym: SymbolId,
    params: &[f64],
    units: Units,
) -> MacroGeometry {
    let mut warnings = Vec::new();
    evaluate_macro_with_warnings(template, template_sym, params, units, &mut warnings)
}

/// Evaluate a [`MacroTemplate`] and collect human-readable parse diagnostics in `warnings`.
pub fn evaluate_macro_with_warnings(
    template: &MacroTemplate,
    template_sym: SymbolId,
    params: &[f64],
    units: Units,
    warnings: &mut Vec<String>,
) -> MacroGeometry {
    let mut vars: HashMap<usize, f64> = HashMap::new();
    for (i, &v) in params.iter().enumerate() {
        vars.insert(i + 1, v);
    }

    let mut acc: Vec<PolygonNm> = Vec::new();

    for raw_stmt in &template.statements {
        let stmt = raw_stmt.trim();
        if stmt.is_empty() {
            continue;
        }
        // Comment primitive `0 ...`
        if stmt == "0"
            || stmt.starts_with("0 ")
            || stmt.starts_with("0\t")
            || stmt.starts_with("0,")
        {
            continue;
        }

        // Variable definition `$n=<expr>`
        if let Some(rest) = stmt.strip_prefix('$') {
            if let Some((lhs, rhs)) = rest.split_once('=')
                && let Ok(var_idx) = lhs.trim().parse::<usize>()
            {
                let val = eval_expr(rhs, &vars);
                vars.insert(var_idx, val);
            } else {
                warnings.push(format!(
                    "Malformed variable assignment `{stmt}` in macro `{}`",
                    template.name
                ));
            }
            continue;
        }

        // Primitive statement: `<code>,<expr1>,<expr2>,...`
        let fields: Vec<&str> = stmt.split(',').collect();
        let Ok(code) = fields[0].trim().parse::<i32>() else {
            warnings.push(format!(
                "Invalid primitive code `{}` in macro `{}`",
                fields[0].trim(),
                template.name
            ));
            continue;
        };
        let vals: Vec<f64> = fields[1..].iter().map(|f| eval_expr(f, &vars)).collect();
        let get = |idx: usize| vals.get(idx).copied().unwrap_or(0.0);

        match code {
            // 1: Circle (exposure, diameter [, cx, cy, rotation])
            1 if vals.len() >= 2 => {
                let exposure = parse_exposure(get(0));
                let dia = get(1);
                let cx = get(2);
                let cy = get(3);
                let rot_deg = get(4);
                if dia > 0.0 {
                    let ring = circle_ring(cx, cy, dia * 0.5, rot_deg, units);
                    apply_primitive_rings(&mut acc, vec![ring], exposure);
                }
            }
            // 2 or 20: Vector Line (exposure, width, start_x, start_y, end_x, end_y [, rotation])
            2 | 20 if vals.len() >= 6 => {
                let exposure = parse_exposure(get(0));
                let width = get(1);
                let sx = get(2);
                let sy = get(3);
                let ex = get(4);
                let ey = get(5);
                let rot_deg = get(6);
                if width > 0.0
                    && let Some(ring) = vector_line_ring(sx, sy, ex, ey, width, rot_deg, units)
                {
                    apply_primitive_rings(&mut acc, vec![ring], exposure);
                }
            }
            // 21: Center Line (exposure, width, height [, cx, cy, rotation])
            21 if vals.len() >= 3 => {
                let exposure = parse_exposure(get(0));
                let w = get(1);
                let h = get(2);
                let cx = get(3);
                let cy = get(4);
                let rot_deg = get(5);
                if w > 0.0 && h > 0.0 {
                    let ring = rect_ring(
                        cx - w * 0.5,
                        cy - h * 0.5,
                        cx + w * 0.5,
                        cy + h * 0.5,
                        rot_deg,
                        units,
                    );
                    apply_primitive_rings(&mut acc, vec![ring], exposure);
                }
            }
            // 22: Lower Left Line (exposure, width, height [, llx, lly, rotation])
            22 if vals.len() >= 3 => {
                let exposure = parse_exposure(get(0));
                let w = get(1);
                let h = get(2);
                let llx = get(3);
                let lly = get(4);
                let rot_deg = get(5);
                if w > 0.0 && h > 0.0 {
                    let ring = rect_ring(llx, lly, llx + w, lly + h, rot_deg, units);
                    apply_primitive_rings(&mut acc, vec![ring], exposure);
                }
            }
            // 4: Outline (exposure, n_verts, x0, y0, ..., xn, yn [, rotation])
            4 if vals.len() >= 5 => {
                let exposure = parse_exposure(get(0));
                if !vals[1].is_finite() || vals[1] < 0.0 {
                    warnings.push(format!(
                        "Invalid outline vertex count in macro `{}`",
                        template.name
                    ));
                    continue;
                }
                let n = vals[1].round() as usize;
                // Total coordinates = (n + 1) pairs, followed by optional rotation
                let Some(coord_count) = n.checked_add(1).and_then(|v| v.checked_mul(2)) else {
                    continue;
                };
                if 2usize
                    .checked_add(coord_count)
                    .is_some_and(|need| vals.len() >= need)
                {
                    let rot_deg = vals.get(2 + coord_count).copied().unwrap_or(0.0);
                    let mut ring = Vec::with_capacity(n + 1);
                    for i in 0..=n {
                        let x = vals[2 + i * 2];
                        let y = vals[2 + i * 2 + 1];
                        ring.push(rot_to_nm(x, y, rot_deg, units));
                    }
                    if ring.len() > 1 && ring.first() == ring.last() {
                        ring.pop();
                    }
                    if ring.len() >= 3 {
                        apply_primitive_rings(&mut acc, vec![ring], exposure);
                    }
                }
            }
            // 5: Polygon (exposure, n_verts, cx, cy, diameter [, rotation])
            5 if vals.len() >= 5 => {
                let exposure = parse_exposure(get(0));
                let n = (get(1).round() as usize).clamp(3, 128);
                let cx = get(2);
                let cy = get(3);
                let dia = get(4);
                let rot_deg = get(5);
                if dia > 0.0 {
                    let r = dia * 0.5;
                    let mut ring = Vec::with_capacity(n);
                    for i in 0..n {
                        let ang = std::f64::consts::TAU * (i as f64) / (n as f64);
                        let (sin, cos) = ang.sin_cos();
                        // Polygon vertices around (cx, cy), then rotated around macro origin (0, 0)
                        ring.push(rot_to_nm(cx + r * cos, cy + r * sin, rot_deg, units));
                    }
                    apply_primitive_rings(&mut acc, vec![ring], exposure);
                }
            }
            // 6: Moire (cx, cy, outer_dia, ring_thick [, ring_gap, max_rings, cross_thick, cross_len, rotation])
            6 if vals.len() >= 4 => {
                let cx = get(0);
                let cy = get(1);
                let outer_dia = get(2);
                let ring_thick = get(3);
                let ring_gap = get(4);
                let max_rings = (get(5).round().max(0.0) as usize).min(256);
                let cross_thick = get(6);
                let cross_len = get(7);
                let rot_deg = get(8);

                let mut cur_dia = outer_dia;
                for _ in 0..max_rings {
                    if !cur_dia.is_finite() || cur_dia <= 0.0 || ring_thick <= 0.0 {
                        break;
                    }
                    let outer_ring = circle_ring(cx, cy, cur_dia * 0.5, rot_deg, units);
                    let mut ring_polys = simplify_ring(&outer_ring).unwrap_or_default();
                    let inner_dia = cur_dia - 2.0 * ring_thick;
                    if inner_dia > 0.0 {
                        let inner_ring = circle_ring(cx, cy, inner_dia * 0.5, rot_deg, units);
                        if let Ok(inner_polys) = simplify_ring(&inner_ring) {
                            ring_polys = boolean_diff_polygons(&ring_polys, &inner_polys)
                                .unwrap_or(ring_polys);
                        }
                    }
                    acc = boolean_union_polygons(&acc, &ring_polys).unwrap_or(acc);
                    let next_dia = inner_dia - 2.0 * ring_gap;
                    if next_dia >= cur_dia - 1e-9 {
                        break;
                    }
                    cur_dia = next_dia;
                }
                if cross_thick > 0.0 && cross_len > 0.0 {
                    let hbar = rect_ring(
                        cx - cross_len * 0.5,
                        cy - cross_thick * 0.5,
                        cx + cross_len * 0.5,
                        cy + cross_thick * 0.5,
                        rot_deg,
                        units,
                    );
                    let vbar = rect_ring(
                        cx - cross_thick * 0.5,
                        cy - cross_len * 0.5,
                        cx + cross_thick * 0.5,
                        cy + cross_len * 0.5,
                        rot_deg,
                        units,
                    );
                    apply_primitive_rings(&mut acc, vec![hbar, vbar], MacroExposure::Dark);
                }
            }
            // 7: Thermal (cx, cy, outer_dia [, inner_dia, gap_thick, rotation])
            7 if vals.len() >= 3 => {
                let cx = get(0);
                let cy = get(1);
                let outer_dia = get(2);
                let inner_dia = get(3);
                let gap = get(4);
                let rot_deg = get(5);
                if outer_dia > 0.0 {
                    let outer_ring = circle_ring(cx, cy, outer_dia * 0.5, rot_deg, units);
                    let mut thermal = simplify_ring(&outer_ring).unwrap_or_default();
                    if inner_dia > 0.0 {
                        let inner_ring = circle_ring(cx, cy, inner_dia * 0.5, rot_deg, units);
                        if let Ok(inner_p) = simplify_ring(&inner_ring) {
                            thermal = boolean_diff_polygons(&thermal, &inner_p).unwrap_or(thermal);
                        }
                    }
                    if gap > 0.0 {
                        let span = outer_dia + gap;
                        let hgap = rect_ring(
                            cx - span * 0.5,
                            cy - gap * 0.5,
                            cx + span * 0.5,
                            cy + gap * 0.5,
                            rot_deg,
                            units,
                        );
                        let vgap = rect_ring(
                            cx - gap * 0.5,
                            cy - span * 0.5,
                            cx + gap * 0.5,
                            cy + span * 0.5,
                            rot_deg,
                            units,
                        );
                        if let Ok(hp) = simplify_ring(&hgap) {
                            thermal = boolean_diff_polygons(&thermal, &hp).unwrap_or(thermal);
                        }
                        if let Ok(vp) = simplify_ring(&vgap) {
                            thermal = boolean_diff_polygons(&thermal, &vp).unwrap_or(thermal);
                        }
                    }
                    acc = boolean_union_polygons(&acc, &thermal).unwrap_or(acc);
                }
            }
            1 | 2 | 20 | 21 | 22 | 4 | 5 | 6 | 7 => {
                warnings.push(format!(
                    "Insufficient parameters for primitive {code} in macro `{}`",
                    template.name
                ));
            }
            _ => {
                warnings.push(format!(
                    "Unknown macro primitive code {code} in macro `{}`",
                    template.name
                ));
            }
        }
    }

    MacroGeometry {
        template_name: template_sym,
        polygons: acc,
    }
}

fn apply_primitive_rings(
    acc: &mut Vec<PolygonNm>,
    rings: Vec<Vec<PointNm>>,
    exposure: MacroExposure,
) {
    for ring in rings {
        let Ok(polys) = simplify_ring(&ring) else {
            continue;
        };
        if polys.is_empty() {
            continue;
        }
        match exposure {
            MacroExposure::Dark => {
                if let Ok(merged) = boolean_union_polygons(acc, &polys) {
                    *acc = merged;
                }
            }
            MacroExposure::Clear => {
                if let Ok(diffed) = boolean_diff_polygons(acc, &polys) {
                    *acc = diffed;
                }
            }
            MacroExposure::Toggle => {
                if let Ok(xored) = boolean_xor_polygons(acc, &polys) {
                    *acc = xored;
                }
            }
        }
    }
}

fn to_nm(val: f64, units: Units) -> i64 {
    match units {
        Units::Millimeters => mm_to_nm(val),
        Units::Inches => inch_to_nm(val),
    }
}

/// Rotate `(x, y)` around the macro origin `(0, 0)` by `rot_deg` CCW and convert to `PointNm`.
fn rot_to_nm(x: f64, y: f64, rot_deg: f64, units: Units) -> PointNm {
    let (rx, ry) = if rot_deg.abs() > 1e-12 {
        let (sin, cos) = rot_deg.to_radians().sin_cos();
        (x * cos - y * sin, x * sin + y * cos)
    } else {
        (x, y)
    };
    PointNm::new(to_nm(rx, units), to_nm(ry, units))
}

fn circle_ring(cx: f64, cy: f64, r: f64, rot_deg: f64, units: Units) -> Vec<PointNm> {
    let r_nm = (to_nm(r, units).abs() as f64).max(1.0);
    // Chord error <= 250 nm for crisp macro circles
    let tol = 250.0_f64;
    let cos_half = (1.0 - tol / r_nm).clamp(-1.0, 1.0);
    let max_step = (2.0 * cos_half.acos()).max(1e-3);
    let steps = ((std::f64::consts::TAU / max_step).ceil() as usize).clamp(16, 128);

    let mut ring = Vec::with_capacity(steps);
    for i in 0..steps {
        let ang = std::f64::consts::TAU * (i as f64) / (steps as f64);
        let (sin, cos) = ang.sin_cos();
        ring.push(rot_to_nm(cx + r * cos, cy + r * sin, rot_deg, units));
    }
    ring
}

fn rect_ring(x0: f64, y0: f64, x1: f64, y1: f64, rot_deg: f64, units: Units) -> Vec<PointNm> {
    vec![
        rot_to_nm(x0, y0, rot_deg, units),
        rot_to_nm(x1, y0, rot_deg, units),
        rot_to_nm(x1, y1, rot_deg, units),
        rot_to_nm(x0, y1, rot_deg, units),
    ]
}

fn vector_line_ring(
    sx: f64,
    sy: f64,
    ex: f64,
    ey: f64,
    width: f64,
    rot_deg: f64,
    units: Units,
) -> Option<Vec<PointNm>> {
    let dx = ex - sx;
    let dy = ey - sy;
    let len = dx.hypot(dy);
    if len <= 1e-12 {
        return None;
    }
    let hw = width * 0.5;
    let nx = (-dy / len) * hw;
    let ny = (dx / len) * hw;
    Some(vec![
        rot_to_nm(sx - nx, sy - ny, rot_deg, units),
        rot_to_nm(ex - nx, ey - ny, rot_deg, units),
        rot_to_nm(ex + nx, ey + ny, rot_deg, units),
        rot_to_nm(sx + nx, sy + ny, rot_deg, units),
    ])
}

// ============================================================================
// Recursive-descent arithmetic expression evaluator (`+`, `-`, `x`/`X`/`*`, `/`, `(...)`, `$n`)
// ============================================================================

const MAX_EXPR_DEPTH: u8 = 64;

struct ExprParser<'a> {
    bytes: &'a [u8],
    pos: usize,
    depth: u8,
    vars: &'a HashMap<usize, f64>,
}

pub fn eval_expr(expr: &str, vars: &HashMap<usize, f64>) -> f64 {
    let mut p = ExprParser {
        bytes: expr.as_bytes(),
        pos: 0,
        depth: 0,
        vars,
    };
    p.parse_add_sub()
}

impl<'a> ExprParser<'a> {
    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.skip_ws();
        self.bytes.get(self.pos).copied()
    }

    fn parse_add_sub(&mut self) -> f64 {
        let mut lhs = self.parse_mul_div();
        loop {
            match self.peek() {
                Some(b'+') => {
                    self.pos += 1;
                    lhs += self.parse_mul_div();
                }
                Some(b'-') => {
                    self.pos += 1;
                    lhs -= self.parse_mul_div();
                }
                _ => break,
            }
        }
        lhs
    }

    fn parse_mul_div(&mut self) -> f64 {
        let mut lhs = self.parse_unary();
        loop {
            match self.peek() {
                Some(b'x' | b'X' | b'*') => {
                    self.pos += 1;
                    lhs *= self.parse_unary();
                }
                Some(b'/') => {
                    self.pos += 1;
                    let rhs = self.parse_unary();
                    if rhs.abs() > 1e-18 {
                        lhs /= rhs;
                    } else {
                        lhs = 0.0;
                    }
                }
                _ => break,
            }
        }
        lhs
    }

    fn parse_unary(&mut self) -> f64 {
        if self.depth >= MAX_EXPR_DEPTH {
            return 0.0;
        }
        match self.peek() {
            Some(b'+') => {
                self.pos += 1;
                self.depth += 1;
                let v = self.parse_unary();
                self.depth -= 1;
                v
            }
            Some(b'-') => {
                self.pos += 1;
                self.depth += 1;
                let v = -self.parse_unary();
                self.depth -= 1;
                v
            }
            _ => self.parse_primary(),
        }
    }

    fn parse_primary(&mut self) -> f64 {
        if self.depth >= MAX_EXPR_DEPTH {
            return 0.0;
        }
        match self.peek() {
            Some(b'(') => {
                self.pos += 1;
                self.depth += 1;
                let v = self.parse_add_sub();
                self.depth -= 1;
                if self.peek() == Some(b')') {
                    self.pos += 1;
                }
                v
            }
            Some(b'$') => {
                self.pos += 1;
                let start = self.pos;
                while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
                    self.pos += 1;
                }
                let idx = std::str::from_utf8(&self.bytes[start..self.pos])
                    .ok()
                    .and_then(|s| s.parse::<usize>().ok())
                    .unwrap_or(0);
                self.vars.get(&idx).copied().unwrap_or(0.0)
            }
            Some(b'0'..=b'9' | b'.') => {
                let start = self.pos;
                while self.pos < self.bytes.len()
                    && (self.bytes[self.pos].is_ascii_digit() || self.bytes[self.pos] == b'.')
                {
                    self.pos += 1;
                }
                // Scientific notation (`1e-3`, `2.5E+2`), only when `e`/`E` is followed by
                // optional `+`/`-` and at least one ASCII digit (guards against `0X` multiply).
                if self.pos < self.bytes.len() && matches!(self.bytes[self.pos], b'e' | b'E') {
                    let mut exp_pos = self.pos + 1;
                    if exp_pos < self.bytes.len() && matches!(self.bytes[exp_pos], b'+' | b'-') {
                        exp_pos += 1;
                    }
                    if exp_pos < self.bytes.len() && self.bytes[exp_pos].is_ascii_digit() {
                        self.pos = exp_pos;
                        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
                            self.pos += 1;
                        }
                    }
                }
                std::str::from_utf8(&self.bytes[start..self.pos])
                    .ok()
                    .and_then(|s| s.parse::<f64>().ok())
                    .unwrap_or(0.0)
            }
            _ => 0.0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pcb_geom::point_in_polygon;
    use pcb_ir::{MM_NM, SymbolInterner};

    #[test]
    fn expr_evaluator_handles_precedence_and_vars() {
        let mut vars = HashMap::new();
        vars.insert(1, 2.0);
        vars.insert(6, 1.0);
        assert!((eval_expr("1-$6", &vars) - 0.0).abs() < 1e-12);
        assert!((eval_expr("($1+3)x2-4/2", &vars) - 8.0).abs() < 1e-12);
        assert!((eval_expr("-.25+.5", &vars) - 0.25).abs() < 1e-12);
    }

    #[test]
    fn macro_clear_exposure_expression_cuts_hole() {
        let mut interner = SymbolInterner::new();
        let sym = interner.intern("CUTOUT");
        let tmpl = MacroTemplate {
            name: "CUTOUT".into(),
            statements: vec!["21,1,$1,$1,0,0,0".into(), "1,1-$2,$1/2,0,0,0".into()],
        };
        // $1 = 4mm, $2 = 1 -> exposure = 1 - 1 = 0 (clear circle of dia 2mm in center)
        let geom = evaluate_macro(&tmpl, sym, &[4.0, 1.0], Units::Millimeters);
        assert_eq!(geom.polygons.len(), 1);
        assert_eq!(geom.polygons[0].holes.len(), 1);
        assert!(!point_in_polygon(PointNm::ZERO, &geom.polygons[0]));
        assert!(point_in_polygon(
            PointNm::new(1_500_000, 0),
            &geom.polygons[0]
        ));
    }

    #[test]
    fn macro_rotation_pivots_around_origin_not_primitive_center() {
        let mut interner = SymbolInterner::new();
        let sym = interner.intern("OFFROT");
        // Circle at (5, 0) rotated 90 deg CCW around (0, 0) -> lands at (0, 5)
        let tmpl = MacroTemplate {
            name: "OFFROT".into(),
            statements: vec!["1,1,2,5,0,90".into()],
        };
        let geom = evaluate_macro(&tmpl, sym, &[], Units::Millimeters);
        assert_eq!(geom.polygons.len(), 1);
        assert!(point_in_polygon(
            PointNm::new(0, 5 * MM_NM),
            &geom.polygons[0]
        ));
        assert!(!point_in_polygon(
            PointNm::new(5 * MM_NM, 0),
            &geom.polygons[0]
        ));
    }

    #[test]
    fn untrusted_macro_outline_and_deep_expr_do_not_panic() {
        let mut interner = SymbolInterner::new();
        let sym = interner.intern("MALFORMED");
        // Huge vertex count on Outline primitive 4 and negative ring_gap on Moire primitive 6
        let tmpl = MacroTemplate {
            name: "MALFORMED".into(),
            statements: vec![
                "4,1,1e20,0,0,1,0,0,0,0".into(),
                "6,0,0,10,1,-5,99999,0.5,5,0".into(),
            ],
        };
        let _ = evaluate_macro(&tmpl, sym, &[], Units::Millimeters);

        let deep = format!("{}1{}", "(".repeat(256), ")".repeat(256));
        assert_eq!(eval_expr(&deep, &HashMap::new()), 0.0);
    }
}
