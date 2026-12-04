//! Exact `i128` 2D geometric predicates.

use pcb_ir::PointNm;

/// Exact 2D cross product `(b - a) x (c - a)` promoted to `i128`.
#[inline]
pub fn cross_i128(a: PointNm, b: PointNm, c: PointNm) -> i128 {
    let abx = i128::from(b.x) - i128::from(a.x);
    let aby = i128::from(b.y) - i128::from(a.y);
    let acx = i128::from(c.x) - i128::from(a.x);
    let acy = i128::from(c.y) - i128::from(a.y);
    abx * acy - aby * acx
}

/// Exact squared distance from point `p` to closed line segment `a..=b` (in `f64` nm²).
pub fn point_to_segment_dist_sq(p: PointNm, a: PointNm, b: PointNm) -> f64 {
    let vx = (b.x - a.x) as f64;
    let vy = (b.y - a.y) as f64;
    let wx = (p.x - a.x) as f64;
    let wy = (p.y - a.y) as f64;
    let len_sq = vx * vx + vy * vy;
    if len_sq == 0.0 {
        return wx * wx + wy * wy;
    }
    let t = ((wx * vx + wy * vy) / len_sq).clamp(0.0, 1.0);
    let dx = wx - t * vx;
    let dy = wy - t * vy;
    dx * dx + dy * dy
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

#[inline]
fn point_on_segment(p: PointNm, a: PointNm, b: PointNm) -> bool {
    if cross_i128(a, b, p) != 0 {
        return false;
    }
    p.x >= a.x.min(b.x) && p.x <= a.x.max(b.x) && p.y >= a.y.min(b.y) && p.y <= a.y.max(b.y)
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
    }
}
