//! Exact `i128` 2D geometric predicates, segment/arc queries, and bounding boxes.

use pcb_ir::{BBoxNm, PointNm, PolygonNm};

/// Exact 2D cross product `(b - a) x (c - a)` promoted to `i128`.
#[inline]
pub fn cross_i128(a: PointNm, b: PointNm, c: PointNm) -> i128 {
    let abx = i128::from(b.x) - i128::from(a.x);
    let aby = i128::from(b.y) - i128::from(a.y);
    let acx = i128::from(c.x) - i128::from(a.x);
    let acy = i128::from(c.y) - i128::from(a.y);
    abx * acy - aby * acx
}

/// Exact twice signed area of a closed polygon ring (`> 0` for CCW, `< 0` for CW).
pub fn ring_signed_area2_i128(ring: &[PointNm]) -> i128 {
    let n = ring.len();
    if n < 3 {
        return 0;
    }
    let mut sum: i128 = 0;
    let mut j = n - 1;
    for i in 0..n {
        let a = ring[j];
        let b = ring[i];
        sum += i128::from(a.x) * i128::from(b.y) - i128::from(b.x) * i128::from(a.y);
        j = i;
    }
    sum
}

/// Closest point on closed line segment `a..=b` to `p`, returning `(closest_point, dist_sq_f64)`.
pub fn closest_point_on_segment(p: PointNm, a: PointNm, b: PointNm) -> (PointNm, f64) {
    let vx = (b.x - a.x) as f64;
    let vy = (b.y - a.y) as f64;
    let wx = (p.x - a.x) as f64;
    let wy = (p.y - a.y) as f64;
    let len_sq = vx * vx + vy * vy;
    if len_sq == 0.0 {
        return (a, wx * wx + wy * wy);
    }
    let t = ((wx * vx + wy * vy) / len_sq).clamp(0.0, 1.0);
    let cx = a.x + (t * vx).round() as i64;
    let cy = a.y + (t * vy).round() as i64;
    let dx = wx - t * vx;
    let dy = wy - t * vy;
    (PointNm::new(cx, cy), dx * dx + dy * dy)
}

/// Exact squared distance from point `p` to closed line segment `a..=b` (in `f64` nm²).
pub fn point_to_segment_dist_sq(p: PointNm, a: PointNm, b: PointNm) -> f64 {
    closest_point_on_segment(p, a, b).1
}

/// Returns `true` if closed segments `a0..=a1` and `b0..=b1` intersect (including endpoints).
pub fn segments_intersect(a0: PointNm, a1: PointNm, b0: PointNm, b1: PointNm) -> bool {
    let d1 = cross_i128(a0, a1, b0);
    let d2 = cross_i128(a0, a1, b1);
    let d3 = cross_i128(b0, b1, a0);
    let d4 = cross_i128(b0, b1, a1);

    if ((d1 > 0 && d2 < 0) || (d1 < 0 && d2 > 0)) && ((d3 > 0 && d4 < 0) || (d3 < 0 && d4 > 0)) {
        return true;
    }
    if d1 == 0 && on_segment_bbox(b0, a0, a1) {
        return true;
    }
    if d2 == 0 && on_segment_bbox(b1, a0, a1) {
        return true;
    }
    if d3 == 0 && on_segment_bbox(a0, b0, b1) {
        return true;
    }
    if d4 == 0 && on_segment_bbox(a1, b0, b1) {
        return true;
    }
    false
}

/// Closest pair of points between two closed line segments `a0..=a1` and `b0..=b1`.
///
/// Returns `(point_on_a, point_on_b, distance_nm, intersecting)`.
pub fn segment_to_segment_closest(
    a0: PointNm,
    a1: PointNm,
    b0: PointNm,
    b1: PointNm,
) -> (PointNm, PointNm, f64, bool) {
    if segments_intersect(a0, a1, b0, b1) {
        // Compute approximate intersection point for visual anchor
        let ax = (a1.x - a0.x) as f64;
        let ay = (a1.y - a0.y) as f64;
        let bx = (b1.x - b0.x) as f64;
        let by = (b1.y - b0.y) as f64;
        let denom = ax * by - ay * bx;
        let pt = if denom.abs() > 1e-9 {
            let cx = (b0.x - a0.x) as f64;
            let cy = (b0.y - a0.y) as f64;
            let t = ((cx * by - cy * bx) / denom).clamp(0.0, 1.0);
            PointNm::new(
                a0.x + (t * ax).round() as i64,
                a0.y + (t * ay).round() as i64,
            )
        } else {
            // Collinear overlap: pick an endpoint that lies on the other segment
            if on_segment_bbox(a0, b0, b1) {
                a0
            } else if on_segment_bbox(a1, b0, b1) {
                a1
            } else if on_segment_bbox(b0, a0, a1) {
                b0
            } else {
                b1
            }
        };
        return (pt, pt, 0.0, true);
    }

    let (p_b0, d0) = closest_point_on_segment(a0, b0, b1);
    let mut best = (a0, p_b0, d0);

    let (p_b1, d1) = closest_point_on_segment(a1, b0, b1);
    if d1 < best.2 {
        best = (a1, p_b1, d1);
    }

    let (p_a0, d2) = closest_point_on_segment(b0, a0, a1);
    if d2 < best.2 {
        best = (p_a0, b0, d2);
    }

    let (p_a1, d3) = closest_point_on_segment(b1, a0, a1);
    if d3 < best.2 {
        best = (p_a1, b1, d3);
    }

    (best.0, best.1, best.2.sqrt(), false)
}

/// Ray-casting point-in-ring test for a closed polygon ring (boundary inclusive).
pub fn point_in_ring(p: PointNm, ring: &[PointNm]) -> bool {
    let n = ring.len();
    if n < 3 {
        return false;
    }
    let mut inside = false;
    let mut j = n - 1;
    for i in 0..n {
        let a = ring[i];
        let b = ring[j];
        if point_on_segment(p, a, b) {
            return true;
        }
        let cond = (a.y > p.y) != (b.y > p.y);
        if cond {
            let num = (i128::from(b.x) - i128::from(a.x)) * (i128::from(p.y) - i128::from(a.y));
            let den = i128::from(b.y) - i128::from(a.y);
            let lhs = i128::from(p.x) - i128::from(a.x);
            let intersects = if den > 0 {
                lhs * den < num
            } else {
                lhs * den > num
            };
            if intersects {
                inside = !inside;
            }
        }
        j = i;
    }
    inside
}

/// Exact point-in-polygon test (inside `outer` and not strictly inside any `hole`).
pub fn point_in_polygon(p: PointNm, poly: &PolygonNm) -> bool {
    if !point_in_ring(p, &poly.outer) {
        return false;
    }
    for hole in &poly.holes {
        if point_in_ring(p, hole) && !point_on_ring_boundary(p, hole) {
            return false;
        }
    }
    true
}

/// Returns `true` if `p` lies on any edge of `ring`.
pub fn point_on_ring_boundary(p: PointNm, ring: &[PointNm]) -> bool {
    let n = ring.len();
    if n < 2 {
        return false;
    }
    let mut j = n - 1;
    for i in 0..n {
        if point_on_segment(p, ring[j], ring[i]) {
            return true;
        }
        j = i;
    }
    false
}

/// Returns `true` if `angle` (radians) lies on the circular arc from `start_ang` to `end_ang`.
pub fn angle_on_arc(
    angle: f64,
    start_ang: f64,
    end_ang: f64,
    clockwise: bool,
    full_circle: bool,
) -> bool {
    if full_circle {
        return true;
    }
    let tau = std::f64::consts::TAU;
    let norm = |a: f64| a.rem_euclid(tau);
    let a = norm(angle);
    let s = norm(start_ang);
    let e = norm(end_ang);
    const EPS: f64 = 1e-9;

    if clockwise {
        let sweep = (s - e).rem_euclid(tau);
        let dist = (s - a).rem_euclid(tau);
        dist <= sweep + EPS || dist >= tau - EPS
    } else {
        let sweep = (e - s).rem_euclid(tau);
        let dist = (a - s).rem_euclid(tau);
        dist <= sweep + EPS || dist >= tau - EPS
    }
}

/// Exact bounding box of a circular arc centerline (checking cardinal extrema `0, π/2, π, -π/2`).
pub fn arc_centerline_bbox(
    start: PointNm,
    end: PointNm,
    center: PointNm,
    clockwise: bool,
    full_circle: bool,
) -> BBoxNm {
    let r = ((start.x - center.x) as f64).hypot((start.y - center.y) as f64);
    let r_i64 = r.ceil() as i64;
    if full_circle {
        return BBoxNm::new(
            PointNm::new(
                center.x.saturating_sub(r_i64),
                center.y.saturating_sub(r_i64),
            ),
            PointNm::new(
                center.x.saturating_add(r_i64),
                center.y.saturating_add(r_i64),
            ),
        );
    }

    let mut bbox = BBoxNm::from_point(start).expand_point(end);
    if start == end || r == 0.0 {
        return bbox;
    }

    let start_ang = ((start.y - center.y) as f64).atan2((start.x - center.x) as f64);
    let end_ang = ((end.y - center.y) as f64).atan2((end.x - center.x) as f64);

    let cardinals = [
        (
            0.0_f64,
            PointNm::new(center.x.saturating_add(r_i64), center.y),
        ),
        (
            std::f64::consts::FRAC_PI_2,
            PointNm::new(center.x, center.y.saturating_add(r_i64)),
        ),
        (
            std::f64::consts::PI,
            PointNm::new(center.x.saturating_sub(r_i64), center.y),
        ),
        (
            -std::f64::consts::FRAC_PI_2,
            PointNm::new(center.x, center.y.saturating_sub(r_i64)),
        ),
    ];

    for (ang, pt) in cardinals {
        if angle_on_arc(ang, start_ang, end_ang, clockwise, false) {
            bbox = bbox.expand_point(pt);
        }
    }
    bbox
}

/// Closest point on a circular arc centerline to `p`, returning `(closest_point, dist_f64)`.
pub fn point_to_arc_closest(
    p: PointNm,
    start: PointNm,
    end: PointNm,
    center: PointNm,
    clockwise: bool,
    full_circle: bool,
) -> (PointNm, f64) {
    let r = ((start.x - center.x) as f64).hypot((start.y - center.y) as f64);
    if r == 0.0 || (!full_circle && start == end) {
        let d = (p.dist_sq(start) as f64).sqrt();
        return (start, d);
    }

    let dx = (p.x - center.x) as f64;
    let dy = (p.y - center.y) as f64;
    let dist_c = dx.hypot(dy);
    let start_ang = ((start.y - center.y) as f64).atan2((start.x - center.x) as f64);
    let end_ang = ((end.y - center.y) as f64).atan2((end.x - center.x) as f64);

    if dist_c > 0.0 {
        let ang = dy.atan2(dx);
        if angle_on_arc(ang, start_ang, end_ang, clockwise, full_circle) {
            let (sin, cos) = ang.sin_cos();
            let q = PointNm::new(
                center.x + (r * cos).round() as i64,
                center.y + (r * sin).round() as i64,
            );
            return (q, (dist_c - r).abs());
        }
    } else if full_circle {
        return (start, r);
    }

    let ds = (p.dist_sq(start) as f64).sqrt();
    let de = (p.dist_sq(end) as f64).sqrt();
    if ds <= de { (start, ds) } else { (end, de) }
}

#[inline]
fn on_segment_bbox(p: PointNm, a: PointNm, b: PointNm) -> bool {
    p.x >= a.x.min(b.x) && p.x <= a.x.max(b.x) && p.y >= a.y.min(b.y) && p.y <= a.y.max(b.y)
}

#[inline]
pub fn point_on_segment(p: PointNm, a: PointNm, b: PointNm) -> bool {
    if cross_i128(a, b, p) != 0 {
        return false;
    }
    on_segment_bbox(p, a, b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn point_in_square_ring() {
        let sq = [
            PointNm::new(0, 0),
            PointNm::new(100, 0),
            PointNm::new(100, 100),
            PointNm::new(0, 100),
        ];
        assert!(point_in_ring(PointNm::new(50, 50), &sq));
        assert!(point_in_ring(PointNm::new(0, 50), &sq));
        assert!(!point_in_ring(PointNm::new(150, 50), &sq));
        assert!(ring_signed_area2_i128(&sq) > 0);
    }

    #[test]
    fn arc_bbox_includes_cardinal_extrema() {
        // Semicircle from (100, 0) CCW to (-100, 0) around (0, 0): top is (0, 100)
        let bb = arc_centerline_bbox(
            PointNm::new(100, 0),
            PointNm::new(-100, 0),
            PointNm::ZERO,
            false,
            false,
        );
        assert_eq!(bb.min, PointNm::new(-100, 0));
        assert_eq!(bb.max, PointNm::new(100, 100));
    }

    #[test]
    fn segment_closest_handles_intersection_and_disjoint() {
        let (pa, pb, d, hit) = segment_to_segment_closest(
            PointNm::new(0, 0),
            PointNm::new(100, 100),
            PointNm::new(0, 100),
            PointNm::new(100, 0),
        );
        assert!(hit);
        assert_eq!(d, 0.0);
        assert_eq!(pa, PointNm::new(50, 50));
        assert_eq!(pb, PointNm::new(50, 50));

        let (pa2, pb2, d2, hit2) = segment_to_segment_closest(
            PointNm::new(0, 0),
            PointNm::new(100, 0),
            PointNm::new(50, 40),
            PointNm::new(50, 80),
        );
        assert!(!hit2);
        assert!((d2 - 40.0).abs() < 1e-6);
        assert_eq!(pa2, PointNm::new(50, 0));
        assert_eq!(pb2, PointNm::new(50, 40));
    }
}
