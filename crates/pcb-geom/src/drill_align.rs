//! Pure, deterministic drill-to-copper translation alignment solver.
//!
//! Recovers pure `(dx, dy)` origin offsets between Excellon drill hits and flashed
//! copper pads using quantized translation-vector voting followed by exact median
//! refinement and R-tree inlier verification.

use std::cmp::Reverse;
use std::collections::HashMap;

use pcb_ir::{
    ApertureTransform, Board, CopperSide, Layer, LayerRole, PointNm, Polarity, Primitive,
    PrimitiveKind,
};
use rstar::{AABB, RTree};

/// Default alignment tolerance (`0.10 mm` = `100_000 nm`).
pub const DEFAULT_DRILL_ALIGN_TOL_NM: i64 = 100_000;

/// Minimum number of hits/pads required to attempt automatic drill alignment.
const MIN_POINTS_FOR_ALIGN: usize = 3;
/// Cap on `(sampled_drills * sampled_pads)` pairs during histogram voting so large boards stay fast.
const MAX_VOTE_PAIRS: usize = 500_000;
/// Cap on pads participating in Stage 1 histogram voting (Stage 2 still uses the full R-tree).
const MAX_VOTE_PADS: usize = 10_000;
/// Top individual histogram bins retained before 3x3 neighborhood summation.
const TOP_HIST_BINS: usize = 512;
/// Maximum drill hits used during coarse/tight median refinement before full verification.
const MAX_REFINE_DRILLS: usize = 1_500;
/// Maximum block recursion depth when collecting pad/drill centers from `%AB%`/`%SR%`.
const MAX_BLOCK_DEPTH: usize = 8;

/// Result of automatic drill-to-copper translation alignment.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DrillAlignResult {
    /// Translation `(dx, dy)` in nanometers to add to drill coordinates so they land on copper pads.
    pub delta_nm: PointNm,
    /// Number of unique drill hits matching a copper pad after applying `delta_nm`.
    pub matched_hits: usize,
    /// Total number of unique drill hits evaluated.
    pub total_hits: usize,
    /// Number of unique drill hits already matching a copper pad before applying `delta_nm`.
    pub before_matched_hits: usize,
    /// Fraction of evaluated drill hits matched after alignment (`matched_hits / total_hits`).
    pub confidence: f32,
}

/// Reusable R-tree spatial index over deduplicated copper pad centers.
///
/// Built once per board in Pre-Flight checks and reused across all drill layers.
#[derive(Debug, Clone, Default)]
pub struct CopperPadIndex {
    pads: Vec<PointNm>,
    tree: RTree<[i64; 2]>,
}

impl CopperPadIndex {
    /// Build a spatial index over copper pad centers extracted from `board`.
    pub fn from_board(board: &Board) -> Self {
        let pads = collect_copper_pad_centers(board);
        Self::from_deduped_points(pads)
    }

    /// Build a spatial index from an arbitrary slice of pad center coordinates.
    pub fn from_points(points: &[PointNm]) -> Self {
        let mut pads = points.to_vec();
        dedup_points(&mut pads);
        Self::from_deduped_points(pads)
    }

    fn from_deduped_points(pads: Vec<PointNm>) -> Self {
        let pts: Vec<[i64; 2]> = pads.iter().map(|p| [p.x, p.y]).collect();
        let tree = RTree::bulk_load(pts);
        Self { pads, tree }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.pads.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.pads.is_empty()
    }

    /// Return the nearest copper pad center to `point` within Euclidean distance `<= tol_nm`.
    pub fn nearest_pad_within(&self, point: PointNm, tol_nm: i64) -> Option<PointNm> {
        if self.pads.is_empty() || tol_nm < 0 {
            return None;
        }
        let env = AABB::from_corners(
            [
                point.x.saturating_sub(tol_nm),
                point.y.saturating_sub(tol_nm),
            ],
            [
                point.x.saturating_add(tol_nm),
                point.y.saturating_add(tol_nm),
            ],
        );
        let tol_sq = i128::from(tol_nm) * i128::from(tol_nm);
        let mut best: Option<(PointNm, i128)> = None;
        for &[px, py] in self.tree.locate_in_envelope_intersecting(&env) {
            let dx = i128::from(px) - i128::from(point.x);
            let dy = i128::from(py) - i128::from(point.y);
            let d2 = dx * dx + dy * dy;
            if d2 <= tol_sq {
                let pt = PointNm::new(px, py);
                let replace = match best {
                    None => true,
                    Some((bp, bd2)) => d2 < bd2 || (d2 == bd2 && (pt.x, pt.y) < (bp.x, bp.y)),
                };
                if replace {
                    best = Some((pt, d2));
                }
            }
        }
        best.map(|(pt, _)| pt)
    }

    /// Return `true` if any copper pad center lies within Euclidean distance `<= tol_nm` of `point`.
    #[inline]
    pub fn has_pad_within(&self, point: PointNm, tol_nm: i64) -> bool {
        self.nearest_pad_within(point, tol_nm).is_some()
    }

    /// Count how many points in `drill_hits` land within `tol_nm` of a copper pad after adding `delta`.
    pub fn count_matched_hits(&self, drill_hits: &[PointNm], delta: PointNm, tol_nm: i64) -> usize {
        if self.pads.is_empty() || drill_hits.is_empty() || tol_nm < 0 {
            return 0;
        }
        drill_hits
            .iter()
            .filter(|&&d| {
                let shifted =
                    PointNm::new(d.x.saturating_add(delta.x), d.y.saturating_add(delta.y));
                self.has_pad_within(shifted, tol_nm)
            })
            .count()
    }
}

/// Collect deduplicated flashed copper pad centers from `board`.
///
/// Prefers outer copper layers (`Top` and `Bottom`), falling back to all copper layers
/// if outer copper has fewer than 3 unique flashed pads.
pub fn collect_copper_pad_centers(board: &Board) -> Vec<PointNm> {
    let mut pads = Vec::new();
    for layer in &board.layers {
        if matches!(
            layer.role,
            LayerRole::Copper {
                side: CopperSide::Top | CopperSide::Bottom,
                ..
            }
        ) {
            collect_layer_flashes(layer, &mut pads);
        }
    }
    dedup_points(&mut pads);

    if pads.len() >= MIN_POINTS_FOR_ALIGN {
        return pads;
    }

    pads.clear();
    for layer in &board.layers {
        if matches!(layer.role, LayerRole::Copper { .. }) {
            collect_layer_flashes(layer, &mut pads);
        }
    }
    dedup_points(&mut pads);
    pads
}

/// Collect deduplicated `DrillHit` centers from `layers`.
///
/// Excludes `DrillSlot` primitives (whose copper pads are often painted or obround).
/// When `plated_only` is `true`, only hits with `plated == true` are included.
pub fn collect_drill_hit_centers(layers: &[&Layer], plated_only: bool) -> Vec<PointNm> {
    let mut hits = Vec::new();
    for &layer in layers {
        collect_layer_drill_hits(
            layer,
            &layer.primitives,
            ApertureTransform::IDENTITY,
            PointNm::ZERO,
            plated_only,
            0,
            &mut hits,
        );
    }
    dedup_points(&mut hits);
    hits
}

/// Estimate the pure translation `(dx, dy)` aligning the specified drill layer(s) to copper pads.
///
/// Prefers plated `DrillHit` centers across `drill_layer_indices` when at least 3 plated hits
/// exist, falling back to all `DrillHit` centers (e.g. for NPTH-only mounting-hole layers).
pub fn auto_align_drill_to_copper(
    board: &Board,
    drill_layer_indices: &[usize],
) -> Option<DrillAlignResult> {
    let drill_layers: Vec<&Layer> = drill_layer_indices
        .iter()
        .filter_map(|&idx| board.layers.get(idx))
        .filter(|l| matches!(l.role, LayerRole::Drill { .. }))
        .collect();
    if drill_layers.is_empty() {
        return None;
    }

    let mut hits = collect_drill_hit_centers(&drill_layers, true);
    if hits.len() < MIN_POINTS_FOR_ALIGN {
        hits = collect_drill_hit_centers(&drill_layers, false);
    }
    if hits.len() < MIN_POINTS_FOR_ALIGN {
        return None;
    }

    let pad_index = CopperPadIndex::from_board(board);
    auto_align_drill_hits_with_index(&hits, &pad_index, DEFAULT_DRILL_ALIGN_TOL_NM)
}

/// Pure point-set drill-to-copper translation solver.
///
/// Returns `None` when inputs are too small, already aligned (within `tol_nm` or high initial
/// match ratio), or no unambiguous high-confidence translation peak exists.
pub fn auto_align_drill_hits_to_pads(
    drill_hits: &[PointNm],
    copper_pads: &[PointNm],
    tol_nm: i64,
) -> Option<DrillAlignResult> {
    if drill_hits.len() < MIN_POINTS_FOR_ALIGN
        || copper_pads.len() < MIN_POINTS_FOR_ALIGN
        || tol_nm <= 0
    {
        return None;
    }
    let pad_index = CopperPadIndex::from_points(copper_pads);
    auto_align_drill_hits_with_index(drill_hits, &pad_index, tol_nm)
}

/// Same as [`auto_align_drill_hits_to_pads`], reusing a prebuilt [`CopperPadIndex`].
pub fn auto_align_drill_hits_with_index(
    drill_hits: &[PointNm],
    pad_index: &CopperPadIndex,
    tol_nm: i64,
) -> Option<DrillAlignResult> {
    if pad_index.len() < MIN_POINTS_FOR_ALIGN || tol_nm <= 0 {
        return None;
    }

    let mut unique_drills = drill_hits.to_vec();
    dedup_points(&mut unique_drills);
    let total_hits = unique_drills.len();
    if total_hits < MIN_POINTS_FOR_ALIGN {
        return None;
    }

    // Stage 0: Check existing alignment before doing any voting.
    let before_matched_hits = pad_index.count_matched_hits(&unique_drills, PointNm::ZERO, tol_nm);
    let before_ratio = (before_matched_hits as f32) / (total_hits as f32);
    if before_ratio >= 0.60 {
        return None;
    }

    // Stage 1: Quantized translation-vector histogram voting.
    let vote_pads = deterministic_subsample(&pad_index.pads, MAX_VOTE_PADS);
    let max_sample_drills = (MAX_VOTE_PAIRS / vote_pads.len().max(1)).clamp(24, 250);
    let sample_drills = deterministic_subsample(&unique_drills, max_sample_drills);

    let bin_nm = tol_nm.saturating_mul(2).max(10_000);
    let est_bins = (sample_drills.len().saturating_mul(vote_pads.len()) / 4).clamp(64, 65_536);
    let mut votes: HashMap<(i64, i64), u32> = HashMap::with_capacity(est_bins);
    for &d in &sample_drills {
        for &p in &vote_pads {
            let dx = p.x.saturating_sub(d.x);
            let dy = p.y.saturating_sub(d.y);
            let bx = dx.div_euclid(bin_nm);
            let by = dy.div_euclid(bin_nm);
            *votes.entry((bx, by)).or_insert(0) += 1;
        }
    }
    if votes.is_empty() {
        return None;
    }

    // Select top individual bins deterministically, then score by 3x3 neighborhood to avoid
    // bin-boundary splitting.
    let mut top_bins: Vec<((i64, i64), u32)> = votes.iter().map(|(&k, &v)| (k, v)).collect();
    if top_bins.len() > TOP_HIST_BINS {
        top_bins.select_nth_unstable_by_key(TOP_HIST_BINS, |&(k, v)| (Reverse(v), k.0, k.1));
        top_bins.truncate(TOP_HIST_BINS);
    }
    let mut scored_bins: Vec<((i64, i64), u32, u32)> = top_bins
        .into_iter()
        .map(|((bx, by), raw)| {
            let mut nb_sum = 0u32;
            for ox in -1..=1 {
                for oy in -1..=1 {
                    if let Some(&c) = votes.get(&(bx + ox, by + oy)) {
                        nb_sum = nb_sum.saturating_add(c);
                    }
                }
            }
            ((bx, by), nb_sum, raw)
        })
        .collect();
    scored_bins.sort_unstable_by_key(|&(k, nb, raw)| (Reverse(nb), Reverse(raw), k.0, k.1));

    // Keep up to 16 non-adjacent coarse seed bins.
    let mut seeds: Vec<(i64, i64)> = Vec::with_capacity(16);
    for ((bx, by), _, _) in scored_bins {
        if seeds
            .iter()
            .any(|&(sx, sy)| (bx - sx).abs() <= 1 && (by - sy).abs() <= 1)
        {
            continue;
        }
        seeds.push((bx, by));
        if seeds.len() >= 16 {
            break;
        }
    }

    // Stage 2: Exact median refinement & full R-tree verification.
    let refine_drills = deterministic_subsample(&unique_drills, MAX_REFINE_DRILLS);
    let coarse_tol = bin_nm.saturating_add(tol_nm);
    let mut refined: Vec<(PointNm, usize)> = Vec::with_capacity(seeds.len());
    let mut dx_buf = Vec::new();
    let mut dy_buf = Vec::new();

    for (bx, by) in seeds {
        let seed_delta = PointNm::new(
            bx.saturating_mul(bin_nm).saturating_add(bin_nm / 2),
            by.saturating_mul(bin_nm).saturating_add(bin_nm / 2),
        );

        // Pass 1: coarse inliers -> median delta
        collect_inlier_deltas(
            &refine_drills,
            pad_index,
            seed_delta,
            coarse_tol,
            &mut dx_buf,
            &mut dy_buf,
        );
        if dx_buf.len() < MIN_POINTS_FOR_ALIGN {
            continue;
        }
        let med1 = PointNm::new(median_i64(&mut dx_buf), median_i64(&mut dy_buf));

        // Pass 2: tight inliers -> exact median delta
        collect_inlier_deltas(
            &refine_drills,
            pad_index,
            med1,
            tol_nm,
            &mut dx_buf,
            &mut dy_buf,
        );
        if dx_buf.len() < MIN_POINTS_FOR_ALIGN
            || dx_buf.len().saturating_mul(4) < refine_drills.len()
        {
            continue;
        }
        let exact_delta = PointNm::new(median_i64(&mut dx_buf), median_i64(&mut dy_buf));

        // Full verification across all unique drill hits.
        let matched = pad_index.count_matched_hits(&unique_drills, exact_delta, tol_nm);
        if matched >= MIN_POINTS_FOR_ALIGN {
            refined.push((exact_delta, matched));
        }
    }

    if refined.is_empty() {
        return None;
    }

    refined.sort_unstable_by_key(|&(d, m)| {
        (
            Reverse(m),
            i128::from(d.x).abs() + i128::from(d.y).abs(),
            d.x,
            d.y,
        )
    });

    let (best_delta, best_matched) = refined[0];
    let distinct_sep = (tol_nm as u64).saturating_mul(2);
    let runner_up_matched = refined[1..]
        .iter()
        .find(|&&(d, _)| {
            d.x.abs_diff(best_delta.x) > distinct_sep || d.y.abs_diff(best_delta.y) > distinct_sep
        })
        .map_or(0, |&(_, m)| m);

    // Stage 3: Guardrails against already-aligned, low-confidence, or ambiguous-grid matches.
    if best_delta.x.unsigned_abs() <= tol_nm as u64 && best_delta.y.unsigned_abs() <= tol_nm as u64
    {
        return None;
    }
    let min_matches = if total_hits <= 4 { 3 } else { 4 };
    if best_matched < min_matches {
        return None;
    }

    let confidence = (best_matched as f32) / (total_hits as f32);
    if confidence < 0.50 {
        return None;
    }
    if best_matched <= before_matched_hits
        || best_matched < before_matched_hits.saturating_add(3)
        || confidence < before_ratio + 0.25
    {
        return None;
    }

    if runner_up_matched > 0 {
        let clear_count_margin = best_matched >= runner_up_matched.saturating_add(2);
        let clear_ratio_margin = (runner_up_matched as f32) <= (best_matched as f32) * 0.85
            || best_matched == total_hits;
        if !(clear_count_margin && clear_ratio_margin) {
            return None;
        }
    }

    Some(DrillAlignResult {
        delta_nm: best_delta,
        matched_hits: best_matched,
        total_hits,
        before_matched_hits,
        confidence,
    })
}

fn collect_inlier_deltas(
    drills: &[PointNm],
    pad_index: &CopperPadIndex,
    delta: PointNm,
    tol_nm: i64,
    dx_buf: &mut Vec<i64>,
    dy_buf: &mut Vec<i64>,
) {
    dx_buf.clear();
    dy_buf.clear();
    for &d in drills {
        let shifted = PointNm::new(d.x.saturating_add(delta.x), d.y.saturating_add(delta.y));
        if let Some(pad) = pad_index.nearest_pad_within(shifted, tol_nm) {
            dx_buf.push(pad.x.saturating_sub(d.x));
            dy_buf.push(pad.y.saturating_sub(d.y));
        }
    }
}

fn median_i64(values: &mut [i64]) -> i64 {
    let n = values.len();
    debug_assert!(n > 0);
    let mid = n / 2;
    values.select_nth_unstable(mid);
    if n % 2 == 1 {
        values[mid]
    } else {
        let upper = values[mid];
        let lower = *values[..mid].iter().max().unwrap_or(&upper);
        ((i128::from(lower) + i128::from(upper)) / 2) as i64
    }
}

fn dedup_points(pts: &mut Vec<PointNm>) {
    pts.sort_unstable_by_key(|p| (p.x, p.y));
    pts.dedup();
}

fn deterministic_subsample(sorted_pts: &[PointNm], max_count: usize) -> Vec<PointNm> {
    if sorted_pts.len() <= max_count || max_count == 0 {
        return sorted_pts.to_vec();
    }
    let n = sorted_pts.len();
    (0..max_count)
        .map(|i| sorted_pts[(i * n) / max_count])
        .collect()
}

fn collect_layer_flashes(layer: &Layer, out: &mut Vec<PointNm>) {
    collect_primitives_flashes(
        layer,
        &layer.primitives,
        ApertureTransform::IDENTITY,
        PointNm::ZERO,
        false,
        0,
        out,
    );
}

fn collect_primitives_flashes(
    layer: &Layer,
    primitives: &[Primitive],
    parent_tf: ApertureTransform,
    parent_offset: PointNm,
    invert_polarity: bool,
    depth: usize,
    out: &mut Vec<PointNm>,
) {
    if depth >= MAX_BLOCK_DEPTH {
        return;
    }
    for prim in primitives {
        let eff_pol = if invert_polarity {
            prim.polarity.toggled()
        } else {
            prim.polarity
        };
        match prim.kind {
            PrimitiveKind::Flash { position, .. } => {
                if eff_pol == Polarity::Dark {
                    let tp = parent_tf.apply_point(position);
                    out.push(PointNm::new(
                        tp.x.saturating_add(parent_offset.x),
                        tp.y.saturating_add(parent_offset.y),
                    ));
                }
            }
            PrimitiveKind::BlockInstance {
                block_id,
                offset,
                transform,
                invert_polarity: blk_inv,
            } => {
                let Some(block) = layer
                    .blocks
                    .get(block_id.0 as usize)
                    .filter(|b| b.id == block_id)
                    .or_else(|| layer.blocks.iter().find(|b| b.id == block_id))
                else {
                    continue;
                };
                let child_tf = parent_tf.compose(transform);
                let shifted_off = parent_tf.apply_point(offset);
                let child_off = PointNm::new(
                    shifted_off.x.saturating_add(parent_offset.x),
                    shifted_off.y.saturating_add(parent_offset.y),
                );
                let child_inv = invert_polarity ^ blk_inv;
                collect_primitives_flashes(
                    layer,
                    &block.primitives,
                    child_tf,
                    child_off,
                    child_inv,
                    depth + 1,
                    out,
                );
            }
            _ => {}
        }
    }
}

fn collect_layer_drill_hits(
    layer: &Layer,
    primitives: &[Primitive],
    parent_tf: ApertureTransform,
    parent_offset: PointNm,
    plated_only: bool,
    depth: usize,
    out: &mut Vec<PointNm>,
) {
    if depth >= MAX_BLOCK_DEPTH {
        return;
    }
    for prim in primitives {
        match prim.kind {
            PrimitiveKind::DrillHit { center, plated, .. } => {
                if !plated_only || plated {
                    let tp = parent_tf.apply_point(center);
                    out.push(PointNm::new(
                        tp.x.saturating_add(parent_offset.x),
                        tp.y.saturating_add(parent_offset.y),
                    ));
                }
            }
            PrimitiveKind::BlockInstance {
                block_id,
                offset,
                transform,
                ..
            } => {
                let Some(block) = layer
                    .blocks
                    .get(block_id.0 as usize)
                    .filter(|b| b.id == block_id)
                    .or_else(|| layer.blocks.iter().find(|b| b.id == block_id))
                else {
                    continue;
                };
                let child_tf = parent_tf.compose(transform);
                let shifted_off = parent_tf.apply_point(offset);
                let child_off = PointNm::new(
                    shifted_off.x.saturating_add(parent_offset.x),
                    shifted_off.y.saturating_add(parent_offset.y),
                );
                collect_layer_drill_hits(
                    layer,
                    &block.primitives,
                    child_tf,
                    child_off,
                    plated_only,
                    depth + 1,
                    out,
                );
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pcb_ir::MM_NM;

    fn pt_mm(x: f64, y: f64) -> PointNm {
        PointNm::new(
            (x * MM_NM as f64).round() as i64,
            (y * MM_NM as f64).round() as i64,
        )
    }

    fn irregular_board_pads() -> Vec<PointNm> {
        vec![
            pt_mm(5.0, 5.0),
            pt_mm(12.7, 5.0),
            pt_mm(25.4, 8.2),
            pt_mm(31.1, 17.5),
            pt_mm(42.0, 11.3),
            pt_mm(18.5, 29.0),
            pt_mm(7.2, 34.8),
            pt_mm(37.6, 33.1),
            pt_mm(48.3, 24.4),
            pt_mm(22.0, 19.8),
            // Extra SMD pads that have no drills
            pt_mm(10.0, 15.0),
            pt_mm(11.27, 15.0),
            pt_mm(12.54, 15.0),
            pt_mm(30.0, 28.0),
            pt_mm(31.27, 28.0),
        ]
    }

    #[test]
    fn recovers_large_disjoint_offset_exact() {
        let pads = irregular_board_pads();
        // Shift drills by -464.185 mm, -372.4656 mm (like 964A: +18.275", +14.664")
        let true_delta = PointNm::new(464_185_000, 372_465_600);
        let drills: Vec<PointNm> = pads[..10]
            .iter()
            .map(|p| PointNm::new(p.x - true_delta.x, p.y - true_delta.y))
            .collect();

        let res = auto_align_drill_hits_to_pads(&drills, &pads, DEFAULT_DRILL_ALIGN_TOL_NM)
            .expect("should recover large offset");
        assert_eq!(res.delta_nm, true_delta);
        assert_eq!(res.matched_hits, 10);
        assert_eq!(res.total_hits, 10);
        assert_eq!(res.before_matched_hits, 0);
        assert!((res.confidence - 1.0).abs() < 1e-6);
    }

    #[test]
    fn recovers_small_partial_overlap_offset_with_noise() {
        let pads = irregular_board_pads();
        // Partial-overlap shift (+25.53 mm, +35.61 mm, like DC512B) + 20 um jitter + 2 unpadded holes
        let true_delta = pt_mm(25.53, 35.61);
        let mut drills: Vec<PointNm> = pads[..10]
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let jitter_x = if i % 2 == 0 { 15_000 } else { -15_000 };
                let jitter_y = if i % 3 == 0 { 10_000 } else { -10_000 };
                PointNm::new(p.x - true_delta.x + jitter_x, p.y - true_delta.y + jitter_y)
            })
            .collect();
        // Two mounting holes with no corresponding copper pads
        drills.push(pt_mm(-20.0, -30.0));
        drills.push(pt_mm(-5.0, -10.0));

        let res = auto_align_drill_hits_to_pads(&drills, &pads, DEFAULT_DRILL_ALIGN_TOL_NM)
            .expect("should recover partial-overlap offset");
        assert!(
            (res.delta_nm.x - true_delta.x).abs() <= 20_000,
            "dx err: {}",
            res.delta_nm.x - true_delta.x
        );
        assert!(
            (res.delta_nm.y - true_delta.y).abs() <= 20_000,
            "dy err: {}",
            res.delta_nm.y - true_delta.y
        );
        assert_eq!(res.matched_hits, 10);
        assert_eq!(res.total_hits, 12);
        assert_eq!(res.before_matched_hits, 0);
    }

    #[test]
    fn already_aligned_returns_none() {
        let pads = irregular_board_pads();
        let drills: Vec<PointNm> = pads[..10]
            .iter()
            .map(|p| PointNm::new(p.x + 12_000, p.y - 8_000))
            .collect();
        assert!(
            auto_align_drill_hits_to_pads(&drills, &pads, DEFAULT_DRILL_ALIGN_TOL_NM).is_none()
        );
    }

    #[test]
    fn ambiguous_uniform_grid_returns_none() {
        // 4x4 grid of pads, 3x3 grid of drills: 4 equally valid translations all match 9/9 hits.
        let pitch = 2_540_000; // 2.54 mm (100 mil)
        let mut pads = Vec::new();
        for ix in 0..4 {
            for iy in 0..4 {
                pads.push(PointNm::new(ix * pitch, iy * pitch));
            }
        }
        let mut drills = Vec::new();
        for ix in 0..3 {
            for iy in 0..3 {
                drills.push(PointNm::new(
                    ix * pitch + 50 * MM_NM,
                    iy * pitch + 50 * MM_NM,
                ));
            }
        }
        assert!(
            auto_align_drill_hits_to_pads(&drills, &pads, DEFAULT_DRILL_ALIGN_TOL_NM).is_none()
        );
    }

    #[test]
    fn unrelated_random_points_return_none() {
        let pads = vec![
            pt_mm(1.0, 2.0),
            pt_mm(7.3, 4.1),
            pt_mm(15.8, 9.4),
            pt_mm(22.1, 18.7),
            pt_mm(34.5, 6.2),
            pt_mm(41.9, 27.3),
        ];
        let drills = vec![
            pt_mm(100.0, 100.0),
            pt_mm(103.2, 111.5),
            pt_mm(119.4, 104.8),
            pt_mm(128.7, 123.1),
            pt_mm(142.0, 117.6),
            pt_mm(151.3, 139.2),
        ];
        assert!(
            auto_align_drill_hits_to_pads(&drills, &pads, DEFAULT_DRILL_ALIGN_TOL_NM).is_none()
        );
    }

    #[test]
    fn imperial_and_metric_tolerances_handled() {
        // 100 mil pitch, 0.05 mm (50 um) rounding jitter, recovered with 0.10 mm tol
        let pads = irregular_board_pads();
        let true_delta = PointNm::new(25_400_000, -12_700_000); // +1.000", -0.500"
        let drills: Vec<PointNm> = pads[..10]
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let off = if i % 2 == 0 { 40_000 } else { -40_000 };
                PointNm::new(p.x - true_delta.x + off, p.y - true_delta.y - off)
            })
            .collect();
        let res = auto_align_drill_hits_to_pads(&drills, &pads, DEFAULT_DRILL_ALIGN_TOL_NM)
            .expect("should recover within 0.10 mm tol");
        assert!((res.delta_nm.x - true_delta.x).abs() <= 45_000);
        assert!((res.delta_nm.y - true_delta.y).abs() <= 45_000);
        assert_eq!(res.matched_hits, 10);
    }
}
