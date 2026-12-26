//! Acute concave copper junction ("acid trap") DRC check (`DRC052`).
//!
//! Scans flattened positive copper outer (CCW) and hole (CW) contours for concave
//! junctions (`cross < 0`, where etchant pools inside an acute V-pocket of empty space)
//! whose angle is strictly below `deck.copper.acid_trap_angle_deg`.
//!
//! Filters out short arc-linearization chord segments and smooth curved arc chains so
//! circular pads, curved traces, antipads, and rounded fillets never produce false
//! acid-trap findings.

use pcb_geom::{cross_i128, ring_signed_area2_i128};
use pcb_ir::PointNm;
use rayon::prelude::*;

use crate::drc::morpho::finalize_rule_result;
use crate::drc::{
    DrcContext, DrcError, DrcRuleId, DrcViolation, RuleResult, check_cancelled, push_violation,
};
use crate::rules::{DrcCategory, DrcSeverity};

/// Maximum length of a single chord considered part of a linearized circular arc (`200 µm`).
const MAX_ARC_CHORD_NM: f64 = 200_000.0;

/// Maximum per-step turning angle (degrees) for consecutive linearized arc chords.
const MAX_ARC_STEP_DEG: f64 = 25.0;

/// Minimum per-step turning angle (degrees) to treat consecutive chords as a curved arc
/// rather than a nearly-straight collinear edge.
const MIN_ARC_STEP_DEG: f64 = 0.15;

/// Evaluate `DRC052` acute copper acid-trap angles across all copper layers.
pub(super) fn check_acid_trap(
    ctx: &DrcContext<'_>,
    threshold_deg: f64,
) -> Result<RuleResult, DrcError> {
    let cap = ctx.deck.options.max_violations_per_rule;
    let arc_tol = ctx.arc_tol_nm();
    let req_mdeg = (threshold_deg * 1_000.0).round() as i64;
    let min_arm_nm = (arc_tol.saturating_mul(200)).clamp(15_000, 30_000);
    let min_arm_sq = i128::from(min_arm_nm) * i128::from(min_arm_nm);

    let per_layer: Vec<(Vec<DrcViolation>, bool)> = ctx
        .copper_layers
        .par_iter()
        .map(|cu_layer| {
            check_cancelled(ctx.cancel)?;
            if cu_layer.polys.is_empty() {
                return Ok((Vec::new(), false));
            }
            let mut out = Vec::new();
            let mut capped = false;

            'islands: for (i, entry) in cu_layer.polys.iter().enumerate() {
                if i & 31 == 0 {
                    check_cancelled(ctx.cancel)?;
                }

                let rings = std::iter::once((&entry.polygon.outer, true))
                    .chain(entry.polygon.holes.iter().map(|h| (h, false)));

                for (raw_ring, want_ccw) in rings {
                    let ring = canonical_simplified_ring(raw_ring, want_ccw);
                    let n = ring.len();
                    if n < 3 {
                        continue;
                    }

                    for idx in 0..n {
                        let v_prev = ring[(idx + n - 1) % n];
                        let v_cur = ring[idx];
                        let v_next = ring[(idx + 1) % n];

                        // In canonical winding (CCW outer / CW hole), solid copper is to the LEFT
                        // of every directed edge; `cross < 0` marks a concave copper corner
                        // (convex etchant pocket).
                        let cross = cross_i128(v_prev, v_cur, v_next);
                        if cross >= 0 {
                            continue;
                        }

                        // Exact vectors leaving `v_cur` along the two boundary walls of the pocket.
                        let ux = i128::from(v_prev.x) - i128::from(v_cur.x);
                        let uy = i128::from(v_prev.y) - i128::from(v_cur.y);
                        let wx = i128::from(v_next.x) - i128::from(v_cur.x);
                        let wy = i128::from(v_next.y) - i128::from(v_cur.y);

                        let u_sq = ux * ux + uy * uy;
                        let w_sq = wx * wx + wy * wy;

                        // Filter out short arc-linearization chords / micro-steps.
                        if u_sq < min_arm_sq || w_sq < min_arm_sq {
                            continue;
                        }

                        let dot = ux * wx + uy * wy;
                        // Exact integer guard for 90° corners when threshold <= 90°.
                        if threshold_deg <= 90.0 && dot <= 0 {
                            continue;
                        }

                        let det = (ux * wy - uy * wx).unsigned_abs() as f64;
                        let angle_deg = det.atan2(dot as f64).to_degrees();
                        if angle_deg >= threshold_deg - 1e-6 {
                            continue;
                        }

                        // Filter out smooth circular pad / arc / fillet chord chains on either arm.
                        if is_arc_chord_arm(&ring, idx, false) || is_arc_chord_arm(&ring, idx, true)
                        {
                            continue;
                        }

                        let witness = acid_trap_witness(v_cur, ux, uy, wx, wy);
                        let measured_mdeg = (angle_deg * 1_000.0).round() as i64;
                        let affected = entry
                            .source_prim
                            .map_or_else(Vec::new, |p| vec![(cu_layer.layer_idx, p)]);
                        let pushed = push_violation(
                            &mut out,
                            &mut capped,
                            cap,
                            DrcViolation::new(
                                DrcRuleId::Drc052AcidTrap,
                                DrcCategory::Copper,
                                DrcSeverity::Warning,
                                format!("Acid trap ({angle_deg:.1}°) on {}", cu_layer.name),
                                format!(
                                    "Acute concave copper junction angle {angle_deg:.1}° is below minimum {threshold_deg:.1}° on {}",
                                    cu_layer.name
                                ),
                                Some(measured_mdeg),
                                Some(req_mdeg),
                                Some(cu_layer.layer_idx),
                                v_cur,
                                witness,
                                affected,
                            )
                            .with_nets(ctx.net_label(entry.net_id), None),
                        );
                        if !pushed {
                            break 'islands;
                        }
                    }
                }
            }
            Ok((out, capped))
        })
        .collect::<Result<Vec<_>, DrcError>>()?;

    Ok(finalize_rule_result(
        DrcRuleId::Drc052AcidTrap,
        per_layer,
        cap,
    ))
}

/// Normalize winding (CCW for outer, CW for hole) and collapse duplicate/collinear vertices
/// so subdivided straight copper edges preserve their full geometric arm length.
fn canonical_simplified_ring(raw: &[PointNm], want_ccw: bool) -> Vec<PointNm> {
    if raw.len() < 3 {
        return Vec::new();
    }
    let area2 = ring_signed_area2_i128(raw);
    if area2 == 0 {
        return Vec::new();
    }
    let mut ring: Vec<PointNm> = raw.to_vec();
    if (want_ccw && area2 < 0) || (!want_ccw && area2 > 0) {
        ring.reverse();
    }

    // Remove consecutive duplicates.
    ring.dedup();
    if ring.len() > 1 && ring.first() == ring.last() {
        ring.pop();
    }
    if ring.len() < 3 {
        return Vec::new();
    }

    // Collapse strictly collinear vertices (preserving corners and 180° spikes).
    let mut simplified: Vec<PointNm> = Vec::with_capacity(ring.len());
    let n = ring.len();
    for i in 0..n {
        let prev = ring[(i + n - 1) % n];
        let cur = ring[i];
        let next = ring[(i + 1) % n];
        let cross = cross_i128(prev, cur, next);
        if cross == 0 {
            let ax = i128::from(cur.x) - i128::from(prev.x);
            let ay = i128::from(cur.y) - i128::from(prev.y);
            let bx = i128::from(next.x) - i128::from(cur.x);
            let by = i128::from(next.y) - i128::from(cur.y);
            if ax * bx + ay * by > 0 {
                continue;
            }
        }
        simplified.push(cur);
    }
    simplified
}

/// Returns `true` if the arm leaving vertex `idx` (in direction `forward`) is part of a
/// smooth linearized circular arc/pad/fillet chord chain rather than a straight copper wall.
fn is_arc_chord_arm(ring: &[PointNm], idx: usize, forward: bool) -> bool {
    let n = ring.len();
    if n < 6 {
        return false;
    }

    let step = |k: usize| -> PointNm {
        if forward {
            ring[(idx + k) % n]
        } else {
            ring[(idx + n - (k % n)) % n]
        }
    };

    let p0 = step(0);
    let p1 = step(1);
    let p2 = step(2);
    let p3 = step(3);

    let len0 = seg_len_f64(p0, p1);
    let len1 = seg_len_f64(p1, p2);
    let len2 = seg_len_f64(p2, p3);

    if len0 <= 0.0 || len1 <= 0.0 || len2 <= 0.0 {
        return false;
    }

    // A linearized arc chord is bounded in length; long straight traces fail this immediately.
    if len0 > MAX_ARC_CHORD_NM || len1 > MAX_ARC_CHORD_NM || len2 > MAX_ARC_CHORD_NM {
        return false;
    }

    // If `p0->p1` is much longer than `p1->p2`, then `p0->p1` is a straight trace entering a
    // round cap/fillet at `p1`, NOT a clipped chord of the arc itself.
    if len0 > len1 * 1.5 {
        return false;
    }

    // Regular arc chords `s1` and `s2` have consistent lengths.
    if len1 > len2 * 3.0 || len2 > len1 * 3.0 {
        return false;
    }

    // Both consecutive turns at `p1` and `p2` must curve smoothly in the SAME direction.
    let c1 = cross_i128(p0, p1, p2);
    let c2 = cross_i128(p1, p2, p3);
    if c1 == 0 || c2 == 0 || (c1 > 0) != (c2 > 0) {
        return false;
    }

    let turn1 = exterior_turn_deg(p0, p1, p2);
    let turn2 = exterior_turn_deg(p1, p2, p3);

    (MIN_ARC_STEP_DEG..=MAX_ARC_STEP_DEG).contains(&turn1)
        && (MIN_ARC_STEP_DEG..=MAX_ARC_STEP_DEG).contains(&turn2)
}

#[inline]
fn seg_len_f64(a: PointNm, b: PointNm) -> f64 {
    let dx = (i128::from(b.x) - i128::from(a.x)) as f64;
    let dy = (i128::from(b.y) - i128::from(a.y)) as f64;
    dx.hypot(dy)
}

/// Exterior turning angle in degrees `[0, 180]` between directed segments `a->b` and `b->c`.
#[inline]
fn exterior_turn_deg(a: PointNm, b: PointNm, c: PointNm) -> f64 {
    let ax = i128::from(b.x) - i128::from(a.x);
    let ay = i128::from(b.y) - i128::from(a.y);
    let bx = i128::from(c.x) - i128::from(b.x);
    let by = i128::from(c.y) - i128::from(b.y);
    let dot = (ax * bx + ay * by) as f64;
    let det = (ax * by - ay * bx).unsigned_abs() as f64;
    det.atan2(dot).to_degrees()
}

/// Build a crisp witness chord spanning across the mouth of an acute V-pocket near `apex`.
fn acid_trap_witness(
    apex: PointNm,
    ux: i128,
    uy: i128,
    wx: i128,
    wy: i128,
) -> Option<(PointNm, PointNm)> {
    let ulen = (ux as f64).hypot(uy as f64);
    let wlen = (wx as f64).hypot(wy as f64);
    if ulen < 1.0 || wlen < 1.0 {
        return None;
    }
    let arm_d = (ulen.min(wlen) * 0.5).clamp(1_000.0, 50_000.0);
    let pa = PointNm::new(
        apex.x
            .saturating_add(((ux as f64 / ulen) * arm_d).round() as i64),
        apex.y
            .saturating_add(((uy as f64 / ulen) * arm_d).round() as i64),
    );
    let pb = PointNm::new(
        apex.x
            .saturating_add(((wx as f64 / wlen) * arm_d).round() as i64),
        apex.y
            .saturating_add(((wy as f64 / wlen) * arm_d).round() as i64),
    );
    Some((pa, pb))
}
