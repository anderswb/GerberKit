//! Milestone 3b morphological & offsetting DRC checks (`DRC050`–`DRC054`).
//!
//! - `DRC050` (`min_trace_width`): minimum copper conductor width (outer/inner split)
//! - `DRC051` (`min_copper_sliver`): minimum surviving copper web/sliver width
//! - `DRC052` (`acid_trap_angle_deg`): acute concave copper junction angles
//! - `DRC053` (`min_mask_bridge`): minimum solder mask dam width between distinct openings
//! - `DRC054` (`min_silk_line_width`): minimum silkscreen stroke and region feature width

mod acid_trap;
mod copper_width;
mod mask_silk;

use pcb_geom::{
    boolean_diff_polygons, morph_open_polygons, point_in_polygon, polygon_bbox,
    predicates::point_on_ring_boundary, ring_signed_area2_i128,
};
use pcb_ir::{BBoxNm, PointNm, PolygonNm};

use crate::drc::{
    DrcContext, DrcError, DrcRuleId, DrcViolation, ProgressTracker, RuleResult, bbox_expanded,
    bboxes_overlap, check_cancelled, dist_nm_i64, midpoint_nm, point_to_segment_exact,
    sort_violations,
};

/// Maximum recursion depth when expanding `%AB%` / `%SR%` blocks.
pub(super) const MAX_BLOCK_DEPTH: usize = 16;

/// Evaluate all enabled Milestone 3b morphological & offsetting rules (`DRC050`–`DRC054`).
pub(crate) fn check_morpho(
    ctx: &DrcContext<'_>,
    progress: &ProgressTracker<'_>,
) -> Result<Vec<RuleResult>, DrcError> {
    let mut results = Vec::new();

    if let Some(rule) = ctx.deck.copper.min_trace_width
        && rule.enabled
    {
        check_cancelled(ctx.cancel)?;
        progress.set_stage("Checking minimum trace width");
        results.push(copper_width::check_min_trace_width(ctx, rule)?);
        progress.complete_check("Checked minimum trace width");
    }

    if let Some(rule) = ctx.deck.copper.min_copper_sliver
        && rule.enabled
    {
        check_cancelled(ctx.cancel)?;
        progress.set_stage("Checking minimum copper sliver");
        results.push(copper_width::check_min_copper_sliver(ctx, rule)?);
        progress.complete_check("Checked minimum copper sliver");
    }

    if let Some(deg) = ctx.deck.copper.acid_trap_angle_deg
        && deg.is_finite()
        && deg > 0.0
        && deg < 180.0
    {
        check_cancelled(ctx.cancel)?;
        progress.set_stage("Checking acid trap angles");
        results.push(acid_trap::check_acid_trap(ctx, deg)?);
        progress.complete_check("Checked acid trap angles");
    }

    if let Some(rule) = ctx.deck.solder_mask.min_mask_bridge
        && rule.enabled
    {
        check_cancelled(ctx.cancel)?;
        progress.set_stage("Checking minimum solder mask bridge");
        results.push(mask_silk::check_min_mask_bridge(ctx, rule)?);
        progress.complete_check("Checked minimum solder mask bridge");
    }

    if let Some(rule) = ctx.deck.silkscreen.min_line_width
        && rule.enabled
    {
        check_cancelled(ctx.cancel)?;
        progress.set_stage("Checking minimum silkscreen line width");
        results.push(mask_silk::check_min_silk_line_width(ctx, rule)?);
        progress.complete_check("Checked minimum silkscreen line width");
    }

    Ok(results)
}

/// Merge per-layer violation buckets deterministically and enforce the per-rule cap.
pub(super) fn finalize_rule_result(
    rule_id: DrcRuleId,
    per_layer: Vec<(Vec<DrcViolation>, bool)>,
    cap: usize,
) -> RuleResult {
    let mut violations = Vec::new();
    let mut capped = false;
    for (bucket, was_capped) in per_layer {
        capped |= was_capped;
        violations.extend(bucket);
    }
    sort_violations(&mut violations);
    if cap > 0 && violations.len() > cap {
        violations.truncate(cap);
        capped = true;
    }
    RuleResult {
        rule_id,
        violations,
        capped,
    }
}

/// Compute `(opened, residuals)` for a single disjoint polygon `poly` at threshold `req_nm`.
///
/// Uses erosion radius `ceil(req_nm / 2)` so even `req_nm - 1` wide features appear in
/// `residuals` while exact boundary (`== req_nm`) features are filtered accurately by
/// [`measure_residual_thickness_in_parent`].
pub(super) fn morpho_residuals(
    poly: &PolygonNm,
    poly_bbox: BBoxNm,
    req_nm: i64,
    arc_tol: i64,
) -> Result<(Vec<PolygonNm>, Vec<PolygonNm>), DrcError> {
    if req_nm <= 0 || poly.outer.len() < 3 {
        return Ok((vec![poly.clone()], Vec::new()));
    }
    if poly_bbox.width() < i128::from(req_nm) || poly_bbox.height() < i128::from(req_nm) {
        return Ok((Vec::new(), vec![poly.clone()]));
    }
    let erode_r = (req_nm.saturating_add(1) / 2).max(1);
    let opened = morph_open_polygons(std::slice::from_ref(poly), erode_r, arc_tol)
        .map_err(|e| DrcError::Geometry(e.to_string()))?;
    if opened.is_empty() {
        return Ok((Vec::new(), vec![poly.clone()]));
    }
    let residuals = boolean_diff_polygons(std::slice::from_ref(poly), &opened)
        .map_err(|e| DrcError::Geometry(e.to_string()))?;
    Ok((opened, residuals))
}

/// Directed boundary edge of a canonically wound polygon (CCW outer / CW hole)
/// whose left unit normal `(nx, ny)` always points strictly INTO the solid interior.
#[derive(Clone, Copy)]
struct DirectedEdge {
    a: PointNm,
    b: PointNm,
    bbox: BBoxNm,
    nx: f64,
    ny: f64,
}

/// Measure the local opposing-wall thickness of `parent` anchored inside a morphological
/// `residual` polygon (`R ⊆ parent`).
///
/// Measuring thickness across `parent` (rather than across `residual` alone) eliminates
/// false positives from sub-micron arc-linearization crescents and non-opposing corner caps
/// while preserving 1-nm accuracy on exact boundary traces, necks, webs, and islands.
pub(super) fn measure_residual_thickness_in_parent(
    residual: &PolygonNm,
    parent: &PolygonNm,
    max_req_nm: i64,
    arc_tol: i64,
    is_whole_island: bool,
) -> Option<(i64, PointNm, PointNm)> {
    let rb = polygon_bbox(residual)?;
    let dust_limit = i128::from(arc_tol.max(10)) * 2;
    if !is_whole_island && rb.width() <= dust_limit && rb.height() <= dust_limit {
        return None;
    }

    let probes = collect_interior_probes(residual, rb, is_whole_island);
    if probes.is_empty() {
        return None;
    }

    let search_window = if is_whole_island {
        None
    } else {
        Some(bbox_expanded(rb, max_req_nm.saturating_mul(2)))
    };
    let parent_edges = collect_canonical_parent_edges(parent, search_window);
    if parent_edges.len() < 2 {
        return None;
    }

    let mut best: Option<(i64, PointNm, PointNm)> = None;

    for probe in probes {
        let Some((e1_idx, pt1, d1)) = nearest_edge(probe, &parent_edges) else {
            continue;
        };
        let e1 = parent_edges[e1_idx];

        // Determine inward ray direction from `pt1` through `probe` into `parent`.
        let (dir_x, dir_y, ref_nx, ref_ny) = {
            let vx = (i128::from(probe.x) - i128::from(pt1.x)) as f64;
            let vy = (i128::from(probe.y) - i128::from(pt1.y)) as f64;
            let vlen = vx.hypot(vy);
            let on_endpoint = pt1 == e1.a || pt1 == e1.b;
            if !on_endpoint || vlen < 1e-6 {
                (e1.nx, e1.ny, e1.nx, e1.ny)
            } else {
                let ux = vx / vlen;
                let uy = vy / vlen;
                if ux * e1.nx + uy * e1.ny > 0.7 {
                    (e1.nx, e1.ny, e1.nx, e1.ny)
                } else {
                    (ux, uy, ux, uy)
                }
            }
        };

        // Cast inward ray from `pt1` in direction `(dir_x, dir_y)` to find the first boundary exit.
        let mut hit: Option<(f64, usize, PointNm)> = None;
        for (j, e2) in parent_edges.iter().enumerate() {
            if j == e1_idx {
                continue;
            }
            if let Some((best_t, _, _)) = hit {
                let bound = (best_t.ceil() as i64).saturating_add(1);
                if e2.bbox.max.x < pt1.x.saturating_sub(bound)
                    || e2.bbox.min.x > pt1.x.saturating_add(bound)
                    || e2.bbox.max.y < pt1.y.saturating_sub(bound)
                    || e2.bbox.min.y > pt1.y.saturating_add(bound)
                {
                    continue;
                }
            }
            let Some((t, hit_pt)) = ray_segment_hit(pt1, dir_x, dir_y, e2.a, e2.b) else {
                continue;
            };
            // Require strictly positive travel past `pt1` (ignore shared-vertex touch at t ≈ 0).
            if t <= 1e-3 {
                continue;
            }
            if hit.is_none_or(|(best_t, _, _)| t < best_t) {
                hit = Some((t, j, hit_pt));
            }
        }

        let Some((t, e2_idx, raw_pt2)) = hit else {
            continue;
        };
        let e2 = parent_edges[e2_idx];

        // Require opposing walls (`dot(n1, n2) < -0.25`): rejects 90° square corners (0.0)
        // and 45° chamfers (+0.707) while accepting parallel walls (-1.0), circles, and slivers.
        let opp_dot = ref_nx * e2.nx + ref_ny * e2.ny;
        if opp_dot >= -0.25 {
            continue;
        }

        // Exact integer refinement on the hit edge.
        let (pt2, width_nm) = if opp_dot < -0.999 {
            let (proj, exact_d) = point_to_segment_exact(pt1, e2.a, e2.b);
            if (exact_d as f64 - t).abs() <= 2.0 {
                (proj, exact_d)
            } else {
                let snapped = point_to_segment_exact(raw_pt2, e2.a, e2.b).0;
                (snapped, dist_nm_i64(pt1, snapped))
            }
        } else {
            let snapped = point_to_segment_exact(raw_pt2, e2.a, e2.b).0;
            let d = dist_nm_i64(pt1, snapped);
            // Guard against degenerate hits shorter than `d1` due to quantization.
            if d < d1 {
                continue;
            }
            (snapped, d)
        };

        if width_nm <= 0 {
            continue;
        }
        if best.is_none_or(|(bd, _, _)| width_nm < bd) {
            best = Some((width_nm, pt1, pt2));
        }
    }

    best
}

fn point_on_poly_boundary(p: PointNm, poly: &PolygonNm) -> bool {
    if point_on_ring_boundary(p, &poly.outer) {
        return true;
    }
    poly.holes.iter().any(|h| point_on_ring_boundary(p, h))
}

/// Generate well-distributed strictly interior probe points inside `poly`.
fn collect_interior_probes(poly: &PolygonNm, bbox: BBoxNm, allow_boundary: bool) -> Vec<PointNm> {
    let mut probes = Vec::new();
    let mut push_if_inside = |p: PointNm| {
        if !bbox.contains_point(p) {
            return;
        }
        if point_in_polygon(p, poly) && (allow_boundary || !point_on_poly_boundary(p, poly)) {
            probes.push(p);
        }
    };

    push_if_inside(bbox.center());

    let w = bbox.width();
    let h = bbox.height();
    let mut xs = Vec::new();
    let mut ys = Vec::new();

    // Horizontal scanlines at 1/8 .. 7/8 of bbox height.
    if h >= 2 {
        for k in 1..=7_i128 {
            let y = (i128::from(bbox.min.y) + (h * k) / 8) as i64;
            xs.clear();
            scanline_x_crossings(poly, y, &mut xs);
            xs.sort_unstable();
            for &[x0, x1] in xs.as_chunks::<2>().0 {
                let mid_x = (i128::from(x0) + i128::from(x1)) / 2;
                push_if_inside(PointNm::new(mid_x as i64, y));
            }
        }
    }

    // Vertical scanlines at 1/8 .. 7/8 of bbox width.
    if w >= 2 {
        for k in 1..=7_i128 {
            let x = (i128::from(bbox.min.x) + (w * k) / 8) as i64;
            ys.clear();
            scanline_y_crossings(poly, x, &mut ys);
            ys.sort_unstable();
            for &[y0, y1] in ys.as_chunks::<2>().0 {
                let mid_y = (i128::from(y0) + i128::from(y1)) / 2;
                push_if_inside(PointNm::new(x, mid_y as i64));
            }
        }
    }

    // Inward-nudged midpoints of the longest outer edges (catches thin diagonal slivers).
    let n = poly.outer.len();
    if n >= 3 {
        let sign = if ring_signed_area2_i128(&poly.outer) >= 0 {
            1.0_f64
        } else {
            -1.0_f64
        };
        let mut edge_lens: Vec<(u128, usize)> = (0..n)
            .map(|i| {
                let a = poly.outer[i];
                let b = poly.outer[(i + 1) % n];
                (a.dist_sq(b) as u128, i)
            })
            .collect();
        edge_lens.sort_unstable_by_key(|a| std::cmp::Reverse(a.0));
        let min_dim = w.min(h).max(2);
        let step = (min_dim / 4).clamp(1, 20_000) as f64;
        for &(_, idx) in edge_lens.iter().take(8) {
            let a = poly.outer[idx];
            let b = poly.outer[(idx + 1) % n];
            let dx = (i128::from(b.x) - i128::from(a.x)) as f64;
            let dy = (i128::from(b.y) - i128::from(a.y)) as f64;
            let len = dx.hypot(dy);
            if len < 2.0 {
                continue;
            }
            let nx = (-dy / len) * sign;
            let ny = (dx / len) * sign;
            let em = midpoint_nm(a, b);
            for frac in [0.5_f64, 0.15_f64, 1.0_f64] {
                let s = (step * frac).max(1.0);
                let p = PointNm::new(
                    em.x.saturating_add((nx * s).round() as i64),
                    em.y.saturating_add((ny * s).round() as i64),
                );
                push_if_inside(p);
            }
        }
    }

    probes.sort_unstable_by_key(|p| (p.x, p.y));
    probes.dedup();
    probes
}

fn scanline_x_crossings(poly: &PolygonNm, y: i64, out: &mut Vec<i64>) {
    for ring in std::iter::once(&poly.outer).chain(poly.holes.iter()) {
        let n = ring.len();
        if n < 3 {
            continue;
        }
        for i in 0..n {
            let a = ring[i];
            let b = ring[(i + 1) % n];
            if (a.y <= y && b.y > y) || (b.y <= y && a.y > y) {
                let num = (i128::from(b.x) - i128::from(a.x)) * (i128::from(y) - i128::from(a.y));
                let den = i128::from(b.y) - i128::from(a.y);
                let x = i128::from(a.x) + num / den;
                out.push(x.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64);
            }
        }
    }
}

fn scanline_y_crossings(poly: &PolygonNm, x: i64, out: &mut Vec<i64>) {
    for ring in std::iter::once(&poly.outer).chain(poly.holes.iter()) {
        let n = ring.len();
        if n < 3 {
            continue;
        }
        for i in 0..n {
            let a = ring[i];
            let b = ring[(i + 1) % n];
            if (a.x <= x && b.x > x) || (b.x <= x && a.x > x) {
                let num = (i128::from(b.y) - i128::from(a.y)) * (i128::from(x) - i128::from(a.x));
                let den = i128::from(b.x) - i128::from(a.x);
                let y = i128::from(a.y) + num / den;
                out.push(y.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64);
            }
        }
    }
}

fn collect_canonical_parent_edges(parent: &PolygonNm, window: Option<BBoxNm>) -> Vec<DirectedEdge> {
    let mut edges = Vec::new();
    push_ring_edges(&parent.outer, true, window, &mut edges);
    for hole in &parent.holes {
        push_ring_edges(hole, false, window, &mut edges);
    }
    edges
}

fn push_ring_edges(
    ring: &[PointNm],
    want_ccw: bool,
    window: Option<BBoxNm>,
    out: &mut Vec<DirectedEdge>,
) {
    let n = ring.len();
    if n < 3 {
        return;
    }
    let area2 = ring_signed_area2_i128(ring);
    if area2 == 0 {
        return;
    }
    let flip = (want_ccw && area2 < 0) || (!want_ccw && area2 > 0);
    for i in 0..n {
        let (a, b) = if flip {
            (ring[(i + 1) % n], ring[i])
        } else {
            (ring[i], ring[(i + 1) % n])
        };
        let eb = BBoxNm::from_point(a).expand_point(b);
        if let Some(win) = window
            && !bboxes_overlap(eb, win)
        {
            continue;
        }
        let dx = (i128::from(b.x) - i128::from(a.x)) as f64;
        let dy = (i128::from(b.y) - i128::from(a.y)) as f64;
        let len = dx.hypot(dy);
        if len < 1e-6 {
            continue;
        }
        out.push(DirectedEdge {
            a,
            b,
            bbox: eb,
            nx: -dy / len,
            ny: dx / len,
        });
    }
}

fn nearest_edge(p: PointNm, edges: &[DirectedEdge]) -> Option<(usize, PointNm, i64)> {
    let mut best: Option<(usize, PointNm, i64)> = None;
    for (idx, e) in edges.iter().enumerate() {
        if let Some((_, _, bd)) = best
            && (p.x < e.bbox.min.x.saturating_sub(bd)
                || p.x > e.bbox.max.x.saturating_add(bd)
                || p.y < e.bbox.min.y.saturating_sub(bd)
                || p.y > e.bbox.max.y.saturating_add(bd))
        {
            continue;
        }
        let (pt, d) = point_to_segment_exact(p, e.a, e.b);
        if best.is_none_or(|(_, _, bd)| d < bd) {
            best = Some((idx, pt, d));
            if d == 0 {
                break;
            }
        }
    }
    best
}

/// Ray-segment intersection for ray `origin + t * (dx, dy)` (`t > 0`) vs segment `a..=b`.
fn ray_segment_hit(
    origin: PointNm,
    dx: f64,
    dy: f64,
    a: PointNm,
    b: PointNm,
) -> Option<(f64, PointNm)> {
    let sx = (i128::from(b.x) - i128::from(a.x)) as f64;
    let sy = (i128::from(b.y) - i128::from(a.y)) as f64;
    let denom = dx * sy - dy * sx;
    if denom.abs() < 1e-9 {
        return None;
    }
    let rx = (i128::from(a.x) - i128::from(origin.x)) as f64;
    let ry = (i128::from(a.y) - i128::from(origin.y)) as f64;
    let t = (rx * sy - ry * sx) / denom;
    let u = (rx * dy - ry * dx) / denom;
    if t > 0.0 && (-1e-7..=1.0 + 1e-7).contains(&u) {
        let hx = (i128::from(origin.x) + (t * dx).round() as i128)
            .clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64;
        let hy = (i128::from(origin.y) + (t * dy).round() as i128)
            .clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64;
        Some((t, PointNm::new(hx, hy)))
    } else {
        None
    }
}

/// Perpendicular width witness segment centered at the midpoint of a `TraceSegment`.
pub(super) fn stroke_width_witness(
    start: PointNm,
    end: PointNm,
    width_nm: i64,
) -> (PointNm, Option<(PointNm, PointNm)>) {
    let mid = midpoint_nm(start, end);
    if width_nm <= 0 {
        return (mid, None);
    }
    let dx = (i128::from(end.x) - i128::from(start.x)) as f64;
    let dy = (i128::from(end.y) - i128::from(start.y)) as f64;
    let len = dx.hypot(dy);
    let (nx, ny) = if len > 1.0 {
        (-dy / len, dx / len)
    } else {
        (1.0, 0.0)
    };
    let half = (width_nm as f64) * 0.5;
    let p0 = PointNm::new(
        mid.x.saturating_sub((nx * half).round() as i64),
        mid.y.saturating_sub((ny * half).round() as i64),
    );
    let p1 = PointNm::new(
        mid.x.saturating_add((nx * half).round() as i64),
        mid.y.saturating_add((ny * half).round() as i64),
    );
    (mid, Some((p0, p1)))
}

/// Radial width witness segment at the angular midpoint of a `TraceArc`.
pub(super) fn arc_width_witness(
    start: PointNm,
    end: PointNm,
    center: PointNm,
    clockwise: bool,
    full_circle: bool,
    width_nm: i64,
) -> (PointNm, Option<(PointNm, PointNm)>) {
    let r = ((i128::from(start.x) - i128::from(center.x)) as f64)
        .hypot((i128::from(start.y) - i128::from(center.y)) as f64);
    if r < 1.0 {
        return stroke_width_witness(start, end, width_nm);
    }
    let start_ang = ((i128::from(start.y) - i128::from(center.y)) as f64)
        .atan2((i128::from(start.x) - i128::from(center.x)) as f64);
    let end_ang = ((i128::from(end.y) - i128::from(center.y)) as f64)
        .atan2((i128::from(end.x) - i128::from(center.x)) as f64);

    let sweep = if full_circle {
        if clockwise {
            -std::f64::consts::TAU
        } else {
            std::f64::consts::TAU
        }
    } else if start == end {
        0.0
    } else {
        let mut delta = end_ang - start_ang;
        if clockwise {
            if delta >= 0.0 {
                delta -= std::f64::consts::TAU;
            }
        } else if delta <= 0.0 {
            delta += std::f64::consts::TAU;
        }
        delta
    };

    let mid_ang = start_ang + sweep * 0.5;
    let (sin, cos) = mid_ang.sin_cos();
    let mid = PointNm::new(
        center.x.saturating_add((r * cos).round() as i64),
        center.y.saturating_add((r * sin).round() as i64),
    );
    if width_nm <= 0 {
        return (mid, None);
    }
    let half = (width_nm as f64) * 0.5;
    let p0 = PointNm::new(
        mid.x.saturating_sub((cos * half).round() as i64),
        mid.y.saturating_sub((sin * half).round() as i64),
    );
    let p1 = PointNm::new(
        mid.x.saturating_add((cos * half).round() as i64),
        mid.y.saturating_add((sin * half).round() as i64),
    );
    (mid, Some((p0, p1)))
}
