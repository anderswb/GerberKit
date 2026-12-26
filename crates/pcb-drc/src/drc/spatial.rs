//! Exact integer / `i128` 2D spatial distance and closest-point witness helpers.

use pcb_geom::{point_in_polygon, polygon_bbox, segments_intersect};
use pcb_ir::{BBoxNm, PointNm, PolygonNm};
use rstar::{AABB, RTree};

use crate::drc::prep::{IndexedBox, PolyEntry};

/// Convert a [`BBoxNm`] into an `rstar` [`AABB`].
#[inline]
pub(crate) fn bbox_to_aabb(b: BBoxNm) -> AABB<[i64; 2]> {
    AABB::from_corners([b.min.x, b.min.y], [b.max.x, b.max.y])
}

/// Expand `b` symmetrically by `margin` nanometers using saturating arithmetic.
#[inline]
pub(crate) fn bbox_expanded(b: BBoxNm, margin: i64) -> BBoxNm {
    b.expand_by(margin)
}

/// Returns `true` if two axis-aligned bounding boxes overlap (inclusive of shared edges).
#[inline]
pub(crate) fn bboxes_overlap(a: BBoxNm, b: BBoxNm) -> bool {
    !(a.max.x < b.min.x || a.max.y < b.min.y || b.max.x < a.min.x || b.max.y < a.min.y)
}

/// Compute the bounding box of a vertex slice, or `None` if empty.
pub(crate) fn ring_to_bbox(ring: &[PointNm]) -> Option<BBoxNm> {
    let (&first, rest) = ring.split_first()?;
    let mut bbox = BBoxNm::from_point(first);
    for &p in rest {
        bbox = bbox.expand_point(p);
    }
    Some(bbox)
}

/// Exact integer midpoint between `a` and `b` without `i64` overflow.
#[inline]
pub(crate) fn midpoint_nm(a: PointNm, b: PointNm) -> PointNm {
    let x = (i128::from(a.x) + i128::from(b.x)) / 2;
    let y = (i128::from(a.y) + i128::from(b.y)) / 2;
    PointNm::new(x as i64, y as i64)
}

/// Axis-aligned Chebyshev lower bound on the Euclidean distance between two bounding boxes.
#[inline]
pub(crate) fn bbox_axis_distance_nm(a: BBoxNm, b: BBoxNm) -> i64 {
    let dx = if a.max.x < b.min.x {
        i128::from(b.min.x) - i128::from(a.max.x)
    } else if b.max.x < a.min.x {
        i128::from(a.min.x) - i128::from(b.max.x)
    } else {
        0
    };
    let dy = if a.max.y < b.min.y {
        i128::from(b.min.y) - i128::from(a.max.y)
    } else if b.max.y < a.min.y {
        i128::from(a.min.y) - i128::from(b.max.y)
    } else {
        0
    };
    dx.max(dy).min(i128::from(i64::MAX)) as i64
}

/// Exact floored integer square root `floor(sqrt(n))` for `u128`.
#[inline]
pub(crate) fn isqrt_u128(n: u128) -> u128 {
    if n < 2 {
        return n;
    }
    let mut x = (n as f64).sqrt() as u128;
    if x == 0 {
        x = 1;
    }
    // Newton refinement handles precision beyond 53 bits of f64 mantissa.
    loop {
        let next = (x + n / x) >> 1;
        if next >= x {
            break;
        }
        x = next;
    }
    while let Some(sq) = (x + 1).checked_mul(x + 1) {
        if sq <= n {
            x += 1;
        } else {
            break;
        }
    }
    while x.checked_mul(x).is_none_or(|sq| sq > n) {
        x -= 1;
    }
    x
}

/// Exact floored Euclidean distance in nanometers (`i64`) using `i128` squared distance.
///
/// Exact for every integer distance (including axis-aligned and Pythagorean offsets),
/// and satisfies `dist_nm_i64(a, b) < req  <==>  dist_sq(a, b) < req^2` for `req >= 0`.
#[inline]
pub(crate) fn dist_nm_i64(a: PointNm, b: PointNm) -> i64 {
    let d2 = a.dist_sq(b) as u128;
    isqrt_u128(d2).min(i64::MAX as u128) as i64
}

/// Exact closest point and floored distance (`i64` nm) from `p` to closed segment `a..=b`.
pub(crate) fn point_to_segment_exact(p: PointNm, a: PointNm, b: PointNm) -> (PointNm, i64) {
    let vx = i128::from(b.x) - i128::from(a.x);
    let vy = i128::from(b.y) - i128::from(a.y);
    let len_sq = vx * vx + vy * vy;
    if len_sq == 0 {
        return (a, dist_nm_i64(p, a));
    }

    let wx = i128::from(p.x) - i128::from(a.x);
    let wy = i128::from(p.y) - i128::from(a.y);
    let dot = wx * vx + wy * vy;
    if dot <= 0 {
        return (a, dist_nm_i64(p, a));
    }
    if dot >= len_sq {
        return (b, dist_nm_i64(p, b));
    }

    // Interior projection: fast exact paths for axis-aligned segments.
    if vx == 0 {
        let pt = PointNm::new(a.x, p.y);
        let d = (i128::from(p.x) - i128::from(a.x))
            .unsigned_abs()
            .min(i64::MAX as u128) as i64;
        return (pt, d);
    }
    if vy == 0 {
        let pt = PointNm::new(p.x, a.y);
        let d = (i128::from(p.y) - i128::from(a.y))
            .unsigned_abs()
            .min(i64::MAX as u128) as i64;
        return (pt, d);
    }

    let t = (dot as f64 / len_sq as f64).clamp(0.0, 1.0);
    let cx = (i128::from(a.x) + (t * vx as f64).round() as i128)
        .clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64;
    let cy = (i128::from(a.y) + (t * vy as f64).round() as i128)
        .clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64;
    let closest = PointNm::new(cx, cy);

    let cross = (vx * wy - vy * wx).unsigned_abs();
    let len_sq_u = len_sq as u128;
    let dist_f = (cross as f64) / (len_sq_u as f64).sqrt();
    let mut k = dist_f.floor().max(0.0) as u128;

    // Refine `k = floor(|cross| / sqrt(len_sq))` with exact u128 arithmetic when in range.
    if let Some(c_sq) = cross.checked_mul(cross) {
        while let Some(next_sq) = (k + 1)
            .checked_mul(k + 1)
            .and_then(|s| s.checked_mul(len_sq_u))
        {
            if next_sq <= c_sq {
                k += 1;
            } else {
                break;
            }
        }
        while k > 0 {
            match k.checked_mul(k).and_then(|s| s.checked_mul(len_sq_u)) {
                Some(cur_sq) if cur_sq > c_sq => k -= 1,
                _ => break,
            }
        }
    }

    (closest, k.min(i64::MAX as u128) as i64)
}

/// Exact closest pair of points and floored distance (`i64` nm) between closed segments
/// `a0..=a1` and `b0..=b1`.
///
/// Returns `(distance_nm, pt_on_a, pt_on_b, intersecting)`.
pub(crate) fn segment_to_segment_exact(
    a0: PointNm,
    a1: PointNm,
    b0: PointNm,
    b1: PointNm,
) -> (i64, PointNm, PointNm, bool) {
    if segments_intersect(a0, a1, b0, b1) {
        let ax = (i128::from(a1.x) - i128::from(a0.x)) as f64;
        let ay = (i128::from(a1.y) - i128::from(a0.y)) as f64;
        let bx = (i128::from(b1.x) - i128::from(b0.x)) as f64;
        let by = (i128::from(b1.y) - i128::from(b0.y)) as f64;
        let denom = ax * by - ay * bx;
        let pt = if denom.abs() > 1e-9 {
            let cx = (i128::from(b0.x) - i128::from(a0.x)) as f64;
            let cy = (i128::from(b0.y) - i128::from(a0.y)) as f64;
            let t = ((cx * by - cy * bx) / denom).clamp(0.0, 1.0);
            PointNm::new(
                (i128::from(a0.x) + (t * ax).round() as i128)
                    .clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64,
                (i128::from(a0.y) + (t * ay).round() as i128)
                    .clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64,
            )
        } else if on_segment_bbox(a0, b0, b1) {
            a0
        } else if on_segment_bbox(a1, b0, b1) {
            a1
        } else if on_segment_bbox(b0, a0, a1) {
            b0
        } else {
            b1
        };
        return (0, pt, pt, true);
    }

    let (pb0, d0) = point_to_segment_exact(a0, b0, b1);
    let mut best = (d0, a0, pb0);

    let (pb1, d1) = point_to_segment_exact(a1, b0, b1);
    if d1 < best.0 {
        best = (d1, a1, pb1);
    }

    let (pa0, d2) = point_to_segment_exact(b0, a0, a1);
    if d2 < best.0 {
        best = (d2, pa0, b0);
    }

    let (pa1, d3) = point_to_segment_exact(b1, a0, a1);
    if d3 < best.0 {
        best = (d3, pa1, b1);
    }

    (best.0, best.1, best.2, false)
}

#[inline]
fn on_segment_bbox(p: PointNm, a: PointNm, b: PointNm) -> bool {
    p.x >= a.x.min(b.x) && p.x <= a.x.max(b.x) && p.y >= a.y.min(b.y) && p.y <= a.y.max(b.y)
}

#[inline]
fn poly_rings(poly: &PolygonNm) -> impl Iterator<Item = &Vec<PointNm>> {
    std::iter::once(&poly.outer).chain(poly.holes.iter())
}

#[inline]
fn closed_ring_edges(ring: &[PointNm]) -> impl Iterator<Item = (PointNm, PointNm)> + '_ {
    let n = ring.len();
    (0..n).map(move |i| (ring[i], ring[(i + 1) % n]))
}

#[inline]
fn seg_bbox(a: PointNm, b: PointNm) -> BBoxNm {
    BBoxNm::from_point(a).expand_point(b)
}

pub(crate) fn compute_hole_bboxes(holes: &[Vec<PointNm>]) -> Vec<BBoxNm> {
    holes
        .iter()
        .map(|h| ring_to_bbox(h).unwrap_or_else(|| BBoxNm::from_point(PointNm::new(0, 0))))
        .collect()
}

#[inline]
fn point_to_bbox_axis_dist(p: PointNm, b: BBoxNm) -> i64 {
    let dx = if p.x < b.min.x {
        b.min.x.saturating_sub(p.x)
    } else if p.x > b.max.x {
        p.x.saturating_sub(b.max.x)
    } else {
        0
    };
    let dy = if p.y < b.min.y {
        b.min.y.saturating_sub(p.y)
    } else if p.y > b.max.y {
        p.y.saturating_sub(b.max.y)
    } else {
        0
    };
    dx.max(dy)
}

#[inline]
fn update_best_from_ring(p: PointNm, ring: &[PointNm], best: &mut Option<(i64, PointNm)>) -> bool {
    if ring.len() < 2 {
        return false;
    }
    for (a, b) in closed_ring_edges(ring) {
        if let Some((bd, _)) = *best {
            let min_x = a.x.min(b.x);
            let max_x = a.x.max(b.x);
            let min_y = a.y.min(b.y);
            let max_y = a.y.max(b.y);
            if p.x < min_x.saturating_sub(bd)
                || p.x > max_x.saturating_add(bd)
                || p.y < min_y.saturating_sub(bd)
                || p.y > max_y.saturating_add(bd)
            {
                continue;
            }
        }
        let (pt, d) = point_to_segment_exact(p, a, b);
        if best.is_none_or(|(bd, _)| d < bd) {
            *best = Some((d, pt));
            if d == 0 {
                return true;
            }
        }
    }
    false
}

/// Exact point-in-polygon test against a `PolyEntry`, pruning holes via `hole_bboxes`.
///
/// Bit-for-bit equivalent to `pcb_geom::point_in_polygon(p, &entry.polygon)`.
pub(crate) fn point_in_poly_entry(p: PointNm, entry: &PolyEntry) -> bool {
    if !entry.bbox.contains_point(p) || !pcb_geom::point_in_ring(p, &entry.polygon.outer) {
        return false;
    }
    for (hole, &hbb) in entry.polygon.holes.iter().zip(&entry.hole_bboxes) {
        if hole.len() < 3 || !hbb.contains_point(p) {
            continue;
        }
        if pcb_geom::point_in_ring(p, hole)
            && !pcb_geom::predicates::point_on_ring_boundary(p, hole)
        {
            return false;
        }
    }
    true
}

/// Exact distance from point `p` to the boundary edges of `entry.polygon`,
/// using `hole_bboxes` and per-edge bbox pruning to skip distant holes/edges in O(1).
pub(crate) fn point_to_poly_entry_boundary_witness(
    p: PointNm,
    entry: &PolyEntry,
) -> Option<(i64, PointNm)> {
    let mut best: Option<(i64, PointNm)> = None;
    let holes = &entry.polygon.holes;
    if holes.is_empty() {
        update_best_from_ring(p, &entry.polygon.outer, &mut best);
        return best;
    }

    // Seed `best` from the hole with the smallest axis distance to `p` so distant
    // plane holes and outer edges are pruned immediately.
    let mut nearest_hole: Option<(usize, i64)> = None;
    for (idx, (hole, &hbb)) in holes.iter().zip(&entry.hole_bboxes).enumerate() {
        if hole.len() < 2 {
            continue;
        }
        let d = point_to_bbox_axis_dist(p, hbb);
        if nearest_hole.is_none_or(|(_, bd)| d < bd) {
            nearest_hole = Some((idx, d));
            if d == 0 {
                break;
            }
        }
    }

    if let Some((nh_idx, _)) = nearest_hole
        && update_best_from_ring(p, &holes[nh_idx], &mut best)
    {
        return best;
    }

    if update_best_from_ring(p, &entry.polygon.outer, &mut best) {
        return best;
    }

    let skip_idx = nearest_hole.map(|(i, _)| i);
    for (idx, (hole, &hbb)) in holes.iter().zip(&entry.hole_bboxes).enumerate() {
        if Some(idx) == skip_idx || hole.len() < 2 {
            continue;
        }
        if let Some((bd, _)) = best
            && point_to_bbox_axis_dist(p, hbb) >= bd
        {
            continue;
        }
        if update_best_from_ring(p, hole, &mut best) {
            return best;
        }
    }
    best
}

/// Exact distance from point `p` to solid polygon `entry.polygon` with `hole_bboxes` pruning.
pub(crate) fn point_to_poly_entry_witness(p: PointNm, entry: &PolyEntry) -> (i64, PointNm, bool) {
    if entry.polygon.outer.len() < 3 {
        return (i64::MAX, p, false);
    }
    if point_in_poly_entry(p, entry) {
        return (0, p, true);
    }
    match point_to_poly_entry_boundary_witness(p, entry) {
        Some((d, pt)) => (d, pt, d == 0),
        None => (i64::MAX, p, false),
    }
}

/// Exact distance from point `p` to the boundary edges of `poly` (ignoring containment).
///
/// Useful for annular-ring measurements where the drill center lies inside a copper pad.
pub(crate) fn point_to_polygon_boundary_witness(
    p: PointNm,
    poly: &PolygonNm,
) -> Option<(i64, PointNm)> {
    let mut best: Option<(i64, PointNm)> = None;
    for ring in poly_rings(poly) {
        if update_best_from_ring(p, ring, &mut best) {
            return best;
        }
    }
    best
}

/// Exact distance from point `p` to solid polygon `poly`.
///
/// Returns `(distance_nm, closest_pt_on_poly, inside_or_touching)`.
pub(crate) fn point_to_polygon_witness(p: PointNm, poly: &PolygonNm) -> (i64, PointNm, bool) {
    if poly.outer.len() < 3 {
        return (i64::MAX, p, false);
    }
    if point_in_polygon(p, poly) {
        return (0, p, true);
    }
    match point_to_polygon_boundary_witness(p, poly) {
        Some((d, pt)) => (d, pt, d == 0),
        None => (i64::MAX, p, false),
    }
}

/// Exact distance from closed segment `a..=b` to solid polygon `poly`.
///
/// Returns `(distance_nm, pt_on_segment, pt_on_poly, overlapping_or_touching)`.
pub(crate) fn segment_to_polygon_witness(
    a: PointNm,
    b: PointNm,
    poly: &PolygonNm,
) -> (i64, PointNm, PointNm, bool) {
    if poly.outer.len() < 3 {
        return (i64::MAX, a, a, false);
    }
    if point_in_polygon(a, poly) {
        return (0, a, a, true);
    }
    if point_in_polygon(b, poly) {
        return (0, b, b, true);
    }
    let ab_box = seg_bbox(a, b);
    let mut best: Option<(i64, PointNm, PointNm)> = None;
    for ring in poly_rings(poly) {
        if ring.len() < 2 {
            continue;
        }
        for (e0, e1) in closed_ring_edges(ring) {
            if let Some((bd, _, _)) = best
                && bbox_axis_distance_nm(ab_box, seg_bbox(e0, e1)) >= bd
            {
                continue;
            }
            let (d, ps, pp, hit) = segment_to_segment_exact(a, b, e0, e1);
            if hit || d == 0 {
                return (0, ps, pp, true);
            }
            if best.is_none_or(|(bd, _, _)| d < bd) {
                best = Some((d, ps, pp));
            }
        }
    }
    match best {
        Some((d, ps, pp)) => (d, ps, pp, d == 0),
        None => (i64::MAX, a, a, false),
    }
}

/// Exact distance from closed segment `a..=b` to the boundary edges of `poly` (ignoring containment).
#[allow(dead_code)]
pub(crate) fn segment_to_polygon_boundary_witness(
    a: PointNm,
    b: PointNm,
    poly: &PolygonNm,
) -> Option<(i64, PointNm, PointNm)> {
    let ab_box = seg_bbox(a, b);
    let mut best: Option<(i64, PointNm, PointNm)> = None;
    for ring in poly_rings(poly) {
        if ring.len() < 2 {
            continue;
        }
        for (e0, e1) in closed_ring_edges(ring) {
            if let Some((bd, _, _)) = best
                && bbox_axis_distance_nm(ab_box, seg_bbox(e0, e1)) >= bd
            {
                continue;
            }
            let (d, ps, pp, hit) = segment_to_segment_exact(a, b, e0, e1);
            if hit || d == 0 {
                return Some((0, ps, pp));
            }
            if best.is_none_or(|(bd, _, _)| d < bd) {
                best = Some((d, ps, pp));
            }
        }
    }
    best
}

/// Exact distance between two solid polygons `a` and `b`.
///
/// Returns `(distance_nm, pt_on_a, pt_on_b, overlapping_or_touching)`.
#[allow(dead_code)]
pub(crate) fn polygon_to_polygon_witness(
    a: &PolygonNm,
    b: &PolygonNm,
) -> (i64, PointNm, PointNm, bool) {
    let (Some(ba), Some(bb)) = (polygon_bbox(a), polygon_bbox(b)) else {
        return (i64::MAX, PointNm::ZERO, PointNm::ZERO, false);
    };
    polygon_to_polygon_witness_within(a, ba, b, bb, i64::MAX).unwrap_or((
        i64::MAX,
        PointNm::ZERO,
        PointNm::ZERO,
        false,
    ))
}

/// Cutoff-accelerated exact distance between two solid polygons with precomputed bboxes.
///
/// Returns `Some((dist_nm, pt_on_a, pt_on_b, overlapping_or_touching))` if `dist_nm <= max_dist_nm`,
/// or `None` if the polygons are provably strictly farther apart than `max_dist_nm`.
pub(crate) fn polygon_to_polygon_witness_within(
    a: &PolygonNm,
    ba: BBoxNm,
    b: &PolygonNm,
    bb: BBoxNm,
    max_dist_nm: i64,
) -> Option<(i64, PointNm, PointNm, bool)> {
    if a.outer.len() < 3 || b.outer.len() < 3 {
        return None;
    }
    if bbox_axis_distance_nm(ba, bb) > max_dist_nm {
        return None;
    }

    if bboxes_overlap(ba, bb) {
        let p_a = a.outer[0];
        if bb.contains_point(p_a) && point_in_polygon(p_a, b) {
            return Some((0, p_a, p_a, true));
        }
        let p_b = b.outer[0];
        if ba.contains_point(p_b) && point_in_polygon(p_b, a) {
            return Some((0, p_b, p_b, true));
        }
    }

    let window_a = bbox_expanded(bb, max_dist_nm);
    let window_b = bbox_expanded(ba, max_dist_nm);

    let edges_a: Vec<(PointNm, PointNm, BBoxNm)> = poly_rings(a)
        .filter(|r| r.len() >= 2)
        .flat_map(|r| closed_ring_edges(r))
        .filter_map(|(s, e)| {
            let eb = seg_bbox(s, e);
            bboxes_overlap(eb, window_a).then_some((s, e, eb))
        })
        .collect();
    if edges_a.is_empty() {
        return None;
    }

    let edges_b: Vec<(PointNm, PointNm, BBoxNm)> = poly_rings(b)
        .filter(|r| r.len() >= 2)
        .flat_map(|r| closed_ring_edges(r))
        .filter_map(|(s, e)| {
            let eb = seg_bbox(s, e);
            bboxes_overlap(eb, window_b).then_some((s, e, eb))
        })
        .collect();
    if edges_b.is_empty() {
        return None;
    }

    edge_sets_witness_within(&edges_a, &edges_b, max_dist_nm)
}

/// Exact distance between solid polygon `poly` and a 1D polyline/ring `line`.
///
/// Returns `(distance_nm, pt_on_poly, pt_on_line, overlapping_or_touching)`.
#[allow(dead_code)]
pub(crate) fn polygon_to_polyline_witness(
    poly: &PolygonNm,
    line: &[PointNm],
    closed: bool,
) -> (i64, PointNm, PointNm, bool) {
    let Some(pb) = polygon_bbox(poly) else {
        return (i64::MAX, PointNm::ZERO, PointNm::ZERO, false);
    };
    polygon_to_polyline_witness_within(poly, pb, line, closed, i64::MAX).unwrap_or((
        i64::MAX,
        PointNm::ZERO,
        PointNm::ZERO,
        false,
    ))
}

/// Cutoff-accelerated exact distance between solid polygon `poly` and polyline/ring `line`.
///
/// Returns `Some((dist_nm, pt_on_poly, pt_on_line, overlapping_or_touching))` if `dist_nm <= max_dist_nm`.
pub(crate) fn polygon_to_polyline_witness_within(
    poly: &PolygonNm,
    poly_bbox: BBoxNm,
    line: &[PointNm],
    closed: bool,
    max_dist_nm: i64,
) -> Option<(i64, PointNm, PointNm, bool)> {
    if poly.outer.len() < 3 || line.is_empty() {
        return None;
    }
    if line.len() == 1 {
        let p = line[0];
        let (d, pt_poly, hit) = point_to_polygon_witness(p, poly);
        return (d <= max_dist_nm).then_some((d, pt_poly, p, hit));
    }

    let line_bbox = ring_to_bbox(line)?;
    if bbox_axis_distance_nm(poly_bbox, line_bbox) > max_dist_nm {
        return None;
    }

    if poly_bbox.contains_point(line[0]) && point_in_polygon(line[0], poly) {
        return Some((0, line[0], line[0], true));
    }

    let window_line = bbox_expanded(poly_bbox, max_dist_nm);
    let mut line_edges: Vec<(PointNm, PointNm, BBoxNm)> = Vec::new();
    let seg_count = if closed && line.len() >= 3 {
        line.len()
    } else {
        line.len() - 1
    };
    for i in 0..seg_count {
        let s = line[i];
        let e = line[(i + 1) % line.len()];
        let eb = seg_bbox(s, e);
        if bboxes_overlap(eb, window_line) {
            if poly_bbox.contains_point(s) && point_in_polygon(s, poly) {
                return Some((0, s, s, true));
            }
            line_edges.push((s, e, eb));
        }
    }
    if line_edges.is_empty() {
        return None;
    }

    let window_poly = bbox_expanded(line_bbox, max_dist_nm);
    let poly_edges: Vec<(PointNm, PointNm, BBoxNm)> = poly_rings(poly)
        .filter(|r| r.len() >= 2)
        .flat_map(|r| closed_ring_edges(r))
        .filter_map(|(s, e)| {
            let eb = seg_bbox(s, e);
            bboxes_overlap(eb, window_poly).then_some((s, e, eb))
        })
        .collect();
    if poly_edges.is_empty() {
        return None;
    }

    edge_sets_witness_within(&poly_edges, &line_edges, max_dist_nm)
}

/// Core exact edge-set vs edge-set minimum distance with automatic R-tree acceleration
/// for large polygons (e.g. copper pours).
fn edge_sets_witness_within(
    edges_a: &[(PointNm, PointNm, BBoxNm)],
    edges_b: &[(PointNm, PointNm, BBoxNm)],
    max_dist_nm: i64,
) -> Option<(i64, PointNm, PointNm, bool)> {
    const RTREE_EDGE_THRESHOLD: usize = 64;

    let mut best: Option<(i64, PointNm, PointNm)> = None;
    let mut cutoff = max_dist_nm;

    if edges_a.len() > RTREE_EDGE_THRESHOLD && edges_b.len() > RTREE_EDGE_THRESHOLD {
        if cutoff == i64::MAX {
            let seed_d = dist_nm_i64(edges_a[0].0, edges_b[0].0);
            best = Some((seed_d, edges_a[0].0, edges_b[0].0));
            cutoff = seed_d;
        }
        let swap = edges_a.len() > edges_b.len();
        let (outer_edges, indexed_edges) = if swap {
            (edges_b, edges_a)
        } else {
            (edges_a, edges_b)
        };
        let tree: RTree<IndexedBox> = RTree::bulk_load(
            indexed_edges
                .iter()
                .enumerate()
                .map(|(i, &(_, _, eb))| IndexedBox::new(eb, i))
                .collect(),
        );
        for &(o0, o1, ob) in outer_edges {
            let query = bbox_to_aabb(bbox_expanded(ob, cutoff));
            for entry in tree.locate_in_envelope_intersecting(&query) {
                let (i0, i1, ib) = indexed_edges[entry.idx];
                if bbox_axis_distance_nm(ob, ib) > cutoff {
                    continue;
                }
                let (d, po, pi, hit) = segment_to_segment_exact(o0, o1, i0, i1);
                let (pa, pb) = if swap { (pi, po) } else { (po, pi) };
                if hit || d == 0 {
                    return Some((0, pa, pb, true));
                }
                if d <= cutoff && best.is_none_or(|(bd, _, _)| d < bd) {
                    best = Some((d, pa, pb));
                    cutoff = d;
                }
            }
        }
    } else {
        for &(a0, a1, ab) in edges_a {
            for &(b0, b1, bb) in edges_b {
                if bbox_axis_distance_nm(ab, bb) > cutoff {
                    continue;
                }
                let (d, pa, pb, hit) = segment_to_segment_exact(a0, a1, b0, b1);
                if hit || d == 0 {
                    return Some((0, pa, pb, true));
                }
                if d <= cutoff && best.is_none_or(|(bd, _, _)| d < bd) {
                    best = Some((d, pa, pb));
                    cutoff = d;
                }
            }
        }
    }

    best.and_then(|(d, pa, pb)| (d <= max_dist_nm).then_some((d, pa, pb, d == 0)))
}
