//! Solder mask expansion (`DRC020`, `DRC021`) and exposed non-pad copper (`DRC022`) checks.

use std::collections::HashSet;

use pcb_geom::{flatten_primitive, point_in_polygon, point_in_ring, polygon_bbox};
use pcb_ir::{
    ApertureTransform, BBoxNm, Layer, LayerRole, PhysicalNetId, PointNm, Polarity, PolygonNm,
    Primitive, PrimitiveKind, Side,
};
use rayon::prelude::*;
use rstar::RTree;

use crate::drc::mask::{CopperPad, MAX_BLOCK_DEPTH, MaskOpening, PreparedMaskSide};
use crate::drc::{
    DrcContext, DrcError, DrcRuleId, DrcViolation, IndexedBox, RuleResult, bbox_expanded,
    bbox_to_aabb, bboxes_overlap, check_cancelled, compute_hole_bboxes, isqrt_u128, midpoint_nm,
    point_to_polygon_boundary_witness, point_to_segment_exact, polygon_to_polygon_witness_within,
    push_violation, segment_to_polygon_witness, segment_to_segment_exact, sort_violations,
};
use crate::rules::DrcCategory;

/// Chord-sagitta linearization tolerance (`0.5 µm`) for curved/tessellated pads and openings.
const MASK_CHORD_TOL_NM: i64 = 500;

/// Integer-grid rotation quantization tolerance (`10 nm`) for non-axis-aligned straight-sided pads.
const MASK_ROTATED_QUANT_TOL_NM: i64 = 10;

/// Minimum ring vertex count before building a CSR Y-strip point-in-ring accelerator.
const Y_STRIP_MIN_VERTS: usize = 64;

/// Minimum total edge count before building an opening-local edge R-tree.
const OPEN_EDGE_TREE_MIN_EDGES: usize = 256;

/// Minimum candidate pad count per opening before building a local pad R-tree in `DRC021`.
const CAND_PAD_RTREE_MIN: usize = 16;

/// Non-pad copper trace/arc polygon used when a mask opening contains no pads at all.
struct TracePoly {
    polygon: PolygonNm,
    bbox: BBoxNm,
    prim_idx: usize,
}

type FlatEdge = (PointNm, PointNm, BBoxNm);

struct OpeningEdgeIndex {
    edges: Vec<FlatEdge>,
    tree: RTree<IndexedBox>,
}

/// CSR Y-strip index over a closed polygon ring.
///
/// Partitioning edges by Y-interval visits only Y-spanning segments and is bit-for-bit
/// identical to [`pcb_geom::point_in_ring`].
struct YStripRing {
    min_y: i64,
    height_denom: i128,
    num_strips: usize,
    offsets: Vec<usize>,
    edges: Vec<(PointNm, PointNm)>,
}

impl YStripRing {
    fn build(ring: &[PointNm], bbox: BBoxNm) -> Self {
        let n = ring.len();
        let num_strips = (n / 8).clamp(16, 256);
        let min_y = bbox.min.y;
        let height_denom = (i128::from(bbox.max.y) - i128::from(min_y) + 1).max(1);

        let strip_of = |y: i64| -> usize {
            let rel = i128::from(y) - i128::from(min_y);
            if rel <= 0 {
                0
            } else {
                ((rel * (num_strips as i128)) / height_denom).min((num_strips - 1) as i128) as usize
            }
        };

        let mut counts = vec![0usize; num_strips];
        let mut b = ring[n - 1];
        for &a in ring {
            let s0 = strip_of(a.y.min(b.y));
            let s1 = strip_of(a.y.max(b.y));
            for c in &mut counts[s0..=s1] {
                *c += 1;
            }
            b = a;
        }

        let mut offsets = Vec::with_capacity(num_strips + 1);
        let mut acc = 0usize;
        offsets.push(0);
        for &c in &counts {
            acc += c;
            offsets.push(acc);
        }

        let mut cursor = offsets[..num_strips].to_vec();
        let mut edges = vec![(PointNm::ZERO, PointNm::ZERO); acc];
        b = ring[n - 1];
        for &a in ring {
            let s0 = strip_of(a.y.min(b.y));
            let s1 = strip_of(a.y.max(b.y));
            for cur in &mut cursor[s0..=s1] {
                edges[*cur] = (a, b);
                *cur += 1;
            }
            b = a;
        }

        Self {
            min_y,
            height_denom,
            num_strips,
            offsets,
            edges,
        }
    }

    #[inline]
    fn strip_idx(&self, y: i64) -> usize {
        let rel = i128::from(y) - i128::from(self.min_y);
        if rel <= 0 {
            0
        } else {
            ((rel * (self.num_strips as i128)) / self.height_denom)
                .min((self.num_strips - 1) as i128) as usize
        }
    }

    #[inline]
    fn contains(&self, p: PointNm, bbox: BBoxNm) -> bool {
        if !bbox.contains_point(p) {
            return false;
        }
        let s = self.strip_idx(p.y);
        let start = self.offsets[s];
        let end = self.offsets[s + 1];
        let mut inside = false;
        for &(a, b) in &self.edges[start..end] {
            if pcb_geom::predicates::point_on_segment(p, a, b) {
                return true;
            }
            if (a.y > p.y) != (b.y > p.y) {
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
        }
        inside
    }
}

/// Precomputed spatial metadata for a [`MaskOpening`].
struct PreparedOpening<'a> {
    raw: &'a MaskOpening,
    outer_strips: Option<YStripRing>,
    hole_bboxes: Vec<BBoxNm>,
    holes_union_bbox: Option<BBoxNm>,
    hole_strips: Vec<Option<YStripRing>>,
    edge_index: Option<OpeningEdgeIndex>,
}

impl<'a> PreparedOpening<'a> {
    fn new(raw: &'a MaskOpening, use_strips: bool, use_edge_index: bool) -> Self {
        let outer = &raw.polygon.outer;
        let outer_strips = (use_strips && outer.len() >= Y_STRIP_MIN_VERTS)
            .then(|| YStripRing::build(outer, raw.bbox));

        let hole_bboxes = if raw.polygon.holes.is_empty() {
            Vec::new()
        } else {
            compute_hole_bboxes(&raw.polygon.holes)
        };
        let holes_union_bbox = hole_bboxes.iter().copied().reduce(BBoxNm::union);
        let hole_strips = if use_strips && !raw.polygon.holes.is_empty() {
            raw.polygon
                .holes
                .iter()
                .zip(&hole_bboxes)
                .map(|(h, &hbb)| (h.len() >= Y_STRIP_MIN_VERTS).then(|| YStripRing::build(h, hbb)))
                .collect()
        } else {
            Vec::new()
        };

        let total_edges = if use_edge_index {
            let outer_e = if outer.len() >= 2 { outer.len() } else { 0 };
            let hole_e: usize = raw
                .polygon
                .holes
                .iter()
                .map(|h| if h.len() >= 2 { h.len() } else { 0 })
                .sum();
            outer_e + hole_e
        } else {
            0
        };

        let edge_index = if use_edge_index && total_edges >= OPEN_EDGE_TREE_MIN_EDGES {
            let mut edges = Vec::with_capacity(total_edges);
            for ring in std::iter::once(&raw.polygon.outer).chain(raw.polygon.holes.iter()) {
                let m = ring.len();
                if m < 2 {
                    continue;
                }
                for (j, &o0) in ring.iter().enumerate() {
                    let o1 = if j + 1 < m { ring[j + 1] } else { ring[0] };
                    edges.push((o0, o1, seg_bbox(o0, o1)));
                }
            }
            let tree = RTree::bulk_load(
                edges
                    .iter()
                    .enumerate()
                    .map(|(k, &(_, _, eb))| IndexedBox::new(eb, k))
                    .collect(),
            );
            Some(OpeningEdgeIndex { edges, tree })
        } else {
            None
        };

        Self {
            raw,
            outer_strips,
            hole_bboxes,
            holes_union_bbox,
            hole_strips,
            edge_index,
        }
    }

    /// Exact point-in-polygon check bit-for-bit equivalent to [`pcb_geom::point_in_polygon`].
    #[inline]
    fn contains_point(&self, p: PointNm) -> bool {
        if !self.raw.bbox.contains_point(p) {
            return false;
        }
        let in_outer = match &self.outer_strips {
            Some(strips) => strips.contains(p, self.raw.bbox),
            None => point_in_ring(p, &self.raw.polygon.outer),
        };
        if !in_outer {
            return false;
        }
        if let Some(hub) = self.holes_union_bbox
            && hub.contains_point(p)
        {
            for (idx, (hole, &hbb)) in self
                .raw
                .polygon
                .holes
                .iter()
                .zip(&self.hole_bboxes)
                .enumerate()
            {
                if hole.len() < 3 || !hbb.contains_point(p) {
                    continue;
                }
                let in_hole = match self.hole_strips.get(idx).and_then(Option::as_ref) {
                    Some(strips) => strips.contains(p, hbb),
                    None => point_in_ring(p, hole),
                };
                if in_hole && !pcb_geom::predicates::point_on_ring_boundary(p, hole) {
                    return false;
                }
            }
        }
        true
    }
}

/// Precomputed spatial metadata for a [`CopperPad`].
struct PreparedPad {
    samples: [PointNm; 8],
    sample_count: usize,
    outer_strips: Option<YStripRing>,
    hole_bboxes: Vec<BBoxNm>,
    holes_union_bbox: Option<BBoxNm>,
}

impl PreparedPad {
    fn new(pad: &CopperPad) -> Self {
        let outer = &pad.polygon.outer;
        let n = outer.len();
        let mut samples = [PointNm::ZERO; 8];
        let sample_count = if n == 0 {
            0
        } else if n <= 8 {
            for (dst, &pt) in samples.iter_mut().zip(outer.iter()) {
                *dst = pt;
            }
            n
        } else {
            for (k, dst) in samples.iter_mut().enumerate() {
                *dst = outer[(k * n) / 8];
            }
            8
        };
        let outer_strips =
            (n >= OPEN_EDGE_TREE_MIN_EDGES).then(|| YStripRing::build(outer, pad.bbox));
        let hole_bboxes = if pad.polygon.holes.is_empty() {
            Vec::new()
        } else {
            compute_hole_bboxes(&pad.polygon.holes)
        };
        let holes_union_bbox = hole_bboxes.iter().copied().reduce(BBoxNm::union);
        Self {
            samples,
            sample_count,
            outer_strips,
            hole_bboxes,
            holes_union_bbox,
        }
    }

    #[inline]
    fn sample_slice(&self) -> &[PointNm] {
        &self.samples[..self.sample_count]
    }

    /// Exact point-in-polygon check bit-for-bit equivalent to [`pcb_geom::point_in_polygon`].
    #[inline]
    fn contains_point(&self, p: PointNm, pad: &CopperPad) -> bool {
        if !pad.bbox.contains_point(p) {
            return false;
        }
        let in_outer = match &self.outer_strips {
            Some(strips) => strips.contains(p, pad.bbox),
            None => point_in_ring(p, &pad.polygon.outer),
        };
        if !in_outer {
            return false;
        }
        if let Some(hub) = self.holes_union_bbox
            && hub.contains_point(p)
        {
            for (hole, &hbb) in pad.polygon.holes.iter().zip(&self.hole_bboxes) {
                if hole.len() < 3 || !hbb.contains_point(p) {
                    continue;
                }
                if point_in_ring(p, hole) && !pcb_geom::predicates::point_on_ring_boundary(p, hole)
                {
                    return false;
                }
            }
        }
        true
    }
}

#[inline]
fn seg_bbox(a: PointNm, b: PointNm) -> BBoxNm {
    BBoxNm::new(
        PointNm::new(a.x.min(b.x), a.y.min(b.y)),
        PointNm::new(a.x.max(b.x), a.y.max(b.y)),
    )
}

#[inline]
fn axis_gap_u128(min_a: i64, max_a: i64, min_b: i64, max_b: i64) -> u128 {
    if max_a < min_b {
        (i128::from(min_b) - i128::from(max_a)) as u128
    } else if max_b < min_a {
        (i128::from(min_a) - i128::from(max_b)) as u128
    } else {
        0
    }
}

/// Returns `true` when the floored Euclidean distance (`i64` nm) between any point in `a`
/// and any point in `b` is provably `>= limit_nm`.
#[inline]
fn bbox_dist_sq_ge(a: BBoxNm, b: BBoxNm, limit_nm: i64) -> bool {
    if limit_nm <= 0 {
        return true;
    }
    let lim = limit_nm as u128;
    let dx = axis_gap_u128(a.min.x, a.max.x, b.min.x, b.max.x);
    if dx >= lim {
        return true;
    }
    let dy = axis_gap_u128(a.min.y, a.max.y, b.min.y, b.max.y);
    if dy >= lim {
        return true;
    }
    dx * dx + dy * dy >= lim * lim
}

/// Exact `dist_nm_i64(a, b) <= max_nm` test via `dx^2 + dy^2 < (max_nm + 1)^2` (`u128` math).
#[inline]
fn point_dist_le(a: PointNm, b: PointNm, max_nm: i64) -> bool {
    if max_nm < 0 {
        return false;
    }
    if max_nm == i64::MAX {
        return true;
    }
    let lim1 = (max_nm as u128) + 1;
    let dx = (i128::from(a.x) - i128::from(b.x)).unsigned_abs();
    if dx >= lim1 {
        return false;
    }
    let dy = (i128::from(a.y) - i128::from(b.y)).unsigned_abs();
    if dy >= lim1 {
        return false;
    }
    dx * dx + dy * dy < lim1 * lim1
}

/// Exact squared distance between two points in `u128` (overflow-proof across all `i64` inputs).
#[inline]
fn point_dist_sq_u128(a: PointNm, b: PointNm) -> u128 {
    let dx = (i128::from(a.x) - i128::from(b.x)).unsigned_abs();
    let dy = (i128::from(a.y) - i128::from(b.y)).unsigned_abs();
    dx.saturating_mul(dx).saturating_add(dy.saturating_mul(dy))
}

/// Exact zero-distance / overlap test between `open.polygon` and `pad.polygon`, equivalent to
/// `polygon_to_polygon_witness_within(&open.polygon, open.bbox, &pad.polygon, pad.bbox, 0).is_some()`.
fn polygons_overlap_or_touch(
    open_prep: &PreparedOpening<'_>,
    pad: &CopperPad,
    pad_meta: &PreparedPad,
) -> bool {
    let open = open_prep.raw;
    if open.polygon.outer.len() < 3 || pad.polygon.outer.len() < 3 {
        return false;
    }
    if !bboxes_overlap(open.bbox, pad.bbox) {
        return false;
    }
    if open_prep.contains_point(pad.polygon.outer[0]) {
        return true;
    }
    if pad_meta.contains_point(open.polygon.outer[0], pad) {
        return true;
    }

    if let Some(ref idx) = open_prep.edge_index {
        let query = bbox_to_aabb(pad.bbox);
        let open_hits: Vec<FlatEdge> = idx
            .tree
            .locate_in_envelope_intersecting(&query)
            .map(|h| idx.edges[h.idx])
            .collect();
        if open_hits.is_empty() {
            return false;
        }
        let mut active_open_bb = open_hits[0].2;
        for &(_, _, eb) in &open_hits[1..] {
            active_open_bb = active_open_bb.union(eb);
        }
        return poly_rings_touch_edges(
            &pad.polygon,
            &pad_meta.hole_bboxes,
            active_open_bb,
            &open_hits,
        );
    }

    let mut pad_edges: Vec<FlatEdge> = Vec::new();
    collect_overlapping_poly_edges(
        &pad.polygon,
        &pad_meta.hole_bboxes,
        open.bbox,
        &mut pad_edges,
    );
    if pad_edges.is_empty() {
        return false;
    }
    let mut active_pad_bb = pad_edges[0].2;
    for &(_, _, eb) in &pad_edges[1..] {
        active_pad_bb = active_pad_bb.union(eb);
    }
    poly_rings_touch_edges(
        &open.polygon,
        &open_prep.hole_bboxes,
        active_pad_bb,
        &pad_edges,
    )
}

fn collect_overlapping_poly_edges(
    poly: &PolygonNm,
    hole_bboxes: &[BBoxNm],
    window: BBoxNm,
    out: &mut Vec<FlatEdge>,
) {
    collect_overlapping_ring_edges(&poly.outer, window, out);
    for (hole, &hbb) in poly.holes.iter().zip(hole_bboxes) {
        if bboxes_overlap(hbb, window) {
            collect_overlapping_ring_edges(hole, window, out);
        }
    }
}

fn collect_overlapping_ring_edges(ring: &[PointNm], window: BBoxNm, out: &mut Vec<FlatEdge>) {
    let n = ring.len();
    if n < 2 {
        return;
    }
    for (i, &s) in ring.iter().enumerate() {
        let e = if i + 1 < n { ring[i + 1] } else { ring[0] };
        let eb = seg_bbox(s, e);
        if bboxes_overlap(eb, window) {
            out.push((s, e, eb));
        }
    }
}

fn poly_rings_touch_edges(
    poly: &PolygonNm,
    hole_bboxes: &[BBoxNm],
    window: BBoxNm,
    other_edges: &[FlatEdge],
) -> bool {
    if ring_touches_edges(&poly.outer, window, other_edges) {
        return true;
    }
    for (hole, &hbb) in poly.holes.iter().zip(hole_bboxes) {
        if bboxes_overlap(hbb, window) && ring_touches_edges(hole, window, other_edges) {
            return true;
        }
    }
    false
}

fn ring_touches_edges(ring: &[PointNm], window: BBoxNm, other_edges: &[FlatEdge]) -> bool {
    let n = ring.len();
    if n < 2 {
        return false;
    }
    for (i, &a0) in ring.iter().enumerate() {
        let a1 = if i + 1 < n { ring[i + 1] } else { ring[0] };
        let ab = seg_bbox(a0, a1);
        if !bboxes_overlap(ab, window) {
            continue;
        }
        for &(b0, b1, bb) in other_edges {
            if !bboxes_overlap(ab, bb) {
                continue;
            }
            let (d, _, _, hit) = segment_to_segment_exact(a0, a1, b0, b1);
            if hit || d == 0 {
                return true;
            }
        }
    }
    false
}

// ---------------------------------------------------------------------------
// DRC020: Minimum solder mask expansion
// ---------------------------------------------------------------------------

enum MinExpansionEval {
    /// `!encroached && exact_min_expansion >= req_nm`.
    MeetsRequirement,
    /// Exact witness when `encroached` or `expansion_nm < req_nm`.
    Exact {
        expansion_nm: i64,
        pt_pad: PointNm,
        pt_open: PointNm,
        encroached: bool,
    },
}

pub(super) fn check_min_mask_expansion(
    ctx: &DrcContext<'_>,
    sides: &[PreparedMaskSide<'_>],
) -> Result<RuleResult, DrcError> {
    let rule = ctx.deck.solder_mask.min_mask_expansion;
    let req_nm = rule.value_nm;
    let ignore_tented_vias = ctx.deck.solder_mask.ignore_tented_vias;
    let cap = ctx.deck.options.max_violations_per_rule;

    if req_nm <= 0 || sides.is_empty() {
        return Ok(RuleResult {
            rule_id: DrcRuleId::Drc020MinMaskExpansion,
            violations: Vec::new(),
            capped: false,
        });
    }

    let mut violations = Vec::new();
    let mut capped = false;

    'sides: for side_data in sides {
        check_cancelled(ctx.cancel)?;
        let side_label = match side_data.side {
            Side::Top => "Top",
            Side::Bottom => "Bottom",
        };
        let fallback_mask_layer_idx =
            side_data.openings.first().map(|o| o.layer_idx).or_else(|| {
                ctx.board.layers.iter().position(|l| {
                    matches!(l.role, LayerRole::SolderMask { side, .. } if side == side_data.side)
                })
            });

        let prepared_openings: Vec<PreparedOpening<'_>> = side_data
            .openings
            .par_iter()
            .enumerate()
            .map(|(i, o)| {
                if i & 63 == 0 {
                    check_cancelled(ctx.cancel)?;
                }
                Ok(PreparedOpening::new(o, true, true))
            })
            .collect::<Result<Vec<_>, DrcError>>()?;

        let pad_metas: Vec<PreparedPad> = side_data.pads.par_iter().map(PreparedPad::new).collect();

        let side_violations: Vec<Option<DrcViolation>> = side_data
            .pads
            .par_iter()
            .enumerate()
            .map_init(
                || {
                    (
                        Vec::<usize>::new(),
                        Vec::<FlatEdge>::new(),
                        Vec::<usize>::new(),
                    )
                },
                |(candidates, window_edges, hit_indices),
                 (i, pad)|
                 -> Result<Option<DrcViolation>, DrcError> {
                    if i & 63 == 0 {
                        check_cancelled(ctx.cancel)?;
                    }
                    if pad.is_sm_def {
                        return Ok(None);
                    }

                    let query = bbox_to_aabb(pad.bbox);
                    candidates.clear();
                    for hit in side_data
                        .opening_tree
                        .locate_in_envelope_intersecting(&query)
                    {
                        candidates.push(hit.idx);
                    }
                    candidates.sort_unstable();

                    let pad_meta = &pad_metas[i];
                    let mut best_eval: Option<(&MaskOpening, i64, PointNm, PointNm, bool)> = None;
                    for &idx in candidates.iter() {
                        let open_prep = &prepared_openings[idx];
                        let open = open_prep.raw;
                        let covers_or_overlaps = open_prep.contains_point(pad.center)
                            || polygons_overlap_or_touch(open_prep, pad, pad_meta);
                        if !covers_or_overlaps {
                            continue;
                        }
                        match eval_pad_in_opening(pad, open_prep, req_nm, window_edges, hit_indices)
                        {
                            MinExpansionEval::MeetsRequirement => {
                                return Ok(None);
                            }
                            MinExpansionEval::Exact {
                                expansion_nm: exp_nm,
                                pt_pad,
                                pt_open,
                                encroached,
                            } => {
                                let is_better = match best_eval {
                                    None => true,
                                    Some((_, best_exp, _, _, best_enc)) => {
                                        (best_enc && !encroached)
                                            || (best_enc == encroached && exp_nm > best_exp)
                                    }
                                };
                                if is_better {
                                    best_eval = Some((open, exp_nm, pt_pad, pt_open, encroached));
                                }
                                if !encroached && exp_nm >= req_nm {
                                    return Ok(None);
                                }
                            }
                        }
                    }

                    let Some((open, expansion_nm, pt_pad, pt_open, encroached)) = best_eval else {
                        if pad.is_via_pad && ignore_tented_vias {
                            return Ok(None);
                        }
                        return Ok(Some(
                            DrcViolation::new(
                                DrcRuleId::Drc020MinMaskExpansion,
                                DrcCategory::SolderMask,
                                rule.severity,
                                format!("Missing solder mask opening ({side_label})"),
                                format!(
                                    "No solder mask opening covers copper pad on {}",
                                    side_data.cu_layer.name
                                ),
                                Some(0),
                                Some(req_nm),
                                fallback_mask_layer_idx.or(Some(pad.layer_idx)),
                                pad.center,
                                None,
                                vec![(pad.layer_idx, pad.prim_idx)],
                            )
                            .with_nets(ctx.net_label(pad.net_id), None),
                        ));
                    };

                    let chord_tol_nm = if !encroached && expansion_nm > 0 {
                        if pad.is_curved || open.polygon.outer.len() > 8 {
                            MASK_CHORD_TOL_NM.min(req_nm / 4)
                        } else if !is_axis_aligned_ring(&pad.polygon.outer)
                            || !is_axis_aligned_ring(&open.polygon.outer)
                        {
                            MASK_ROTATED_QUANT_TOL_NM.min(req_nm / 4)
                        } else {
                            0
                        }
                    } else {
                        0
                    };
                    if expansion_nm.saturating_add(chord_tol_nm) < req_nm {
                        let detail = if encroached {
                            format!(
                                "Solder mask encroaches onto copper pad on {} ({})",
                                side_data.cu_layer.name, open.layer_name
                            )
                        } else {
                            format!(
                                "Solder mask expansion around copper pad is below minimum on {}",
                                open.layer_name
                            )
                        };
                        return Ok(Some(
                            DrcViolation::new(
                                DrcRuleId::Drc020MinMaskExpansion,
                                DrcCategory::SolderMask,
                                rule.severity,
                                format!("Minimum mask expansion on {}", open.layer_name),
                                detail,
                                Some(expansion_nm),
                                Some(req_nm),
                                Some(open.layer_idx),
                                midpoint_nm(pt_pad, pt_open),
                                Some((pt_pad, pt_open)),
                                vec![(pad.layer_idx, pad.prim_idx)],
                            )
                            .with_nets(ctx.net_label(pad.net_id), None),
                        ));
                    }

                    Ok(None)
                },
            )
            .collect::<Result<Vec<_>, DrcError>>()?;

        for v in side_violations.into_iter().flatten() {
            if !push_violation(&mut violations, &mut capped, cap, v) {
                break 'sides;
            }
        }
    }

    sort_violations(&mut violations);
    if cap > 0 && violations.len() > cap {
        violations.truncate(cap);
        capped = true;
    }

    Ok(RuleResult {
        rule_id: DrcRuleId::Drc020MinMaskExpansion,
        violations,
        capped,
    })
}

#[inline]
fn is_axis_aligned_ring(ring: &[PointNm]) -> bool {
    let n = ring.len();
    if n < 2 {
        return true;
    }
    for (i, &a) in ring.iter().enumerate() {
        let b = if i + 1 < n { ring[i + 1] } else { ring[0] };
        if a.x != b.x && a.y != b.y {
            return false;
        }
    }
    true
}

#[inline]
fn strip_coord_16(val: i64, min_v: i64, denom: i128) -> usize {
    let rel = i128::from(val) - i128::from(min_v);
    if rel <= 0 {
        0
    } else {
        ((rel * 16) / denom).min(15) as usize
    }
}

/// Evaluate `pad` inside `open_prep` with `req_nm` (`>= 1`) early sufficiency cutoff.
///
/// Whenever `encroached` or `expansion_nm < req_nm`, returns [`MinExpansionEval::Exact`]
/// with bit-for-bit identical witness points and distance to full pair scanning.
fn eval_pad_in_opening(
    pad: &CopperPad,
    open_prep: &PreparedOpening<'_>,
    req_nm: i64,
    window_edges: &mut Vec<FlatEdge>,
    hit_indices: &mut Vec<usize>,
) -> MinExpansionEval {
    let pad_outer = &pad.polygon.outer;
    let open = open_prep.raw;
    if pad_outer.is_empty() {
        return MinExpansionEval::Exact {
            expansion_nm: 0,
            pt_pad: PointNm::ZERO,
            pt_open: PointNm::ZERO,
            encroached: true,
        };
    }

    let v0 = pad_outer[0];
    if !open_prep.contains_point(v0) {
        let pt_open = point_to_polygon_boundary_witness(v0, &open.polygon).map_or(v0, |(_, pt)| pt);
        return MinExpansionEval::Exact {
            expansion_nm: 0,
            pt_pad: v0,
            pt_open,
            encroached: true,
        };
    }

    if pad_outer.len() < 2 || open.polygon.outer.len() < 2 {
        return MinExpansionEval::Exact {
            expansion_nm: 0,
            pt_pad: v0,
            pt_open: v0,
            encroached: true,
        };
    }

    // Collect opening edges in canonical `(ring, edge)` order within `req_nm - 1` of `pad.bbox`.
    let window = bbox_expanded(pad.bbox, req_nm - 1);
    window_edges.clear();
    let mut any_edge_in_pad_bbox = false;

    if let Some(ref idx) = open_prep.edge_index {
        hit_indices.clear();
        let q = bbox_to_aabb(window);
        for hit in idx.tree.locate_in_envelope_intersecting(&q) {
            hit_indices.push(hit.idx);
        }
        hit_indices.sort_unstable();
        window_edges.reserve(hit_indices.len());
        for &eidx in hit_indices.iter() {
            let entry = idx.edges[eidx];
            any_edge_in_pad_bbox |= bboxes_overlap(entry.2, pad.bbox);
            window_edges.push(entry);
        }
    } else {
        let outer = &open.polygon.outer;
        let m_outer = outer.len();
        for (j, &o0) in outer.iter().enumerate() {
            let o1 = if j + 1 < m_outer {
                outer[j + 1]
            } else {
                outer[0]
            };
            let ob = seg_bbox(o0, o1);
            if bboxes_overlap(ob, window) {
                any_edge_in_pad_bbox |= bboxes_overlap(ob, pad.bbox);
                window_edges.push((o0, o1, ob));
            }
        }
        for (hole, &hbb) in open.polygon.holes.iter().zip(&open_prep.hole_bboxes) {
            let m = hole.len();
            if m < 2 || !bboxes_overlap(hbb, window) {
                continue;
            }
            for (j, &o0) in hole.iter().enumerate() {
                let o1 = if j + 1 < m { hole[j + 1] } else { hole[0] };
                let ob = seg_bbox(o0, o1);
                if bboxes_overlap(ob, window) {
                    any_edge_in_pad_bbox |= bboxes_overlap(ob, pad.bbox);
                    window_edges.push((o0, o1, ob));
                }
            }
        }
    }

    // Fast pass: `v0` is inside `open` and no boundary edge of `open` comes within `< req_nm`
    // of `pad.bbox`, so all pad vertices lie strictly inside `open` and `min_d >= req_nm`.
    if window_edges.is_empty() {
        return MinExpansionEval::MeetsRequirement;
    }

    // If no boundary edge of `open` intersects `pad.bbox`, the connected ring `pad_outer`
    // (starting at `v0` inside `open`) cannot cross `open`'s boundary, so every vertex is inside.
    if any_edge_in_pad_bbox {
        for &v in &pad_outer[1..] {
            if !open_prep.contains_point(v) {
                let pt_open =
                    point_to_polygon_boundary_witness(v, &open.polygon).map_or(v, |(_, pt)| pt);
                return MinExpansionEval::Exact {
                    expansion_nm: 0,
                    pt_pad: v,
                    pt_open,
                    encroached: true,
                };
            }
        }
    }

    let n_pad = pad_outer.len();
    let k_open = window_edges.len();
    let mut best: Option<(i64, PointNm, PointNm)> = None;
    let mut cur_limit = req_nm;

    if n_pad * k_open < 192 {
        for (i, &p0) in pad_outer.iter().enumerate() {
            let p1 = if i + 1 < n_pad {
                pad_outer[i + 1]
            } else {
                pad_outer[0]
            };
            let pb = seg_bbox(p0, p1);
            for &(o0, o1, ob) in window_edges.iter() {
                if bbox_dist_sq_ge(pb, ob, cur_limit) {
                    continue;
                }
                let (d, pp, po, hit) = segment_to_segment_exact(p0, p1, o0, o1);
                if hit || d == 0 {
                    return MinExpansionEval::Exact {
                        expansion_nm: 0,
                        pt_pad: pp,
                        pt_open: po,
                        encroached: true,
                    };
                }
                if d < cur_limit {
                    best = Some((d, pp, po));
                    cur_limit = d;
                }
            }
        }
    } else {
        // 16x16 bitset spatial grid over `window`: trailing_zeros() visits candidate
        // opening edges in strictly ascending canonical order without sorting or duplicates.
        let words = k_open.div_ceil(64);
        let mut x_stack = [0u64; 16 * 4];
        let mut y_stack = [0u64; 16 * 4];
        let mut x_heap: Vec<u64>;
        let mut y_heap: Vec<u64>;
        let (x_strips, y_strips): (&mut [u64], &mut [u64]) = if words <= 4 {
            (&mut x_stack[..16 * words], &mut y_stack[..16 * words])
        } else {
            x_heap = vec![0u64; 16 * words];
            y_heap = vec![0u64; 16 * words];
            (&mut x_heap[..], &mut y_heap[..])
        };

        let w_denom = (i128::from(window.max.x) - i128::from(window.min.x) + 1).max(1);
        let h_denom = (i128::from(window.max.y) - i128::from(window.min.y) + 1).max(1);

        for (s_idx, &(_, _, ob)) in window_edges.iter().enumerate() {
            let w = s_idx >> 6;
            let mask = 1u64 << (s_idx & 63);
            let bx0 = strip_coord_16(ob.min.x, window.min.x, w_denom);
            let bx1 = strip_coord_16(ob.max.x, window.min.x, w_denom);
            for bx in bx0..=bx1 {
                x_strips[bx * words + w] |= mask;
            }
            let by0 = strip_coord_16(ob.min.y, window.min.y, h_denom);
            let by1 = strip_coord_16(ob.max.y, window.min.y, h_denom);
            for by in by0..=by1 {
                y_strips[by * words + w] |= mask;
            }
        }

        for (i, &p0) in pad_outer.iter().enumerate() {
            let p1 = if i + 1 < n_pad {
                pad_outer[i + 1]
            } else {
                pad_outer[0]
            };
            let pb = seg_bbox(p0, p1);
            let q = bbox_expanded(pb, cur_limit - 1);
            let bx0 = strip_coord_16(q.min.x, window.min.x, w_denom);
            let bx1 = strip_coord_16(q.max.x, window.min.x, w_denom);
            let by0 = strip_coord_16(q.min.y, window.min.y, h_denom);
            let by1 = strip_coord_16(q.max.y, window.min.y, h_denom);

            for w in 0..words {
                let mut xb = 0u64;
                for bx in bx0..=bx1 {
                    xb |= x_strips[bx * words + w];
                }
                if xb == 0 {
                    continue;
                }
                let mut yb = 0u64;
                for by in by0..=by1 {
                    yb |= y_strips[by * words + w];
                }
                let mut cand = xb & yb;
                while cand != 0 {
                    let bit = cand.trailing_zeros() as usize;
                    cand &= cand - 1;
                    let s_idx = (w << 6) + bit;
                    let (o0, o1, ob) = window_edges[s_idx];
                    if bbox_dist_sq_ge(pb, ob, cur_limit) {
                        continue;
                    }
                    let (d, pp, po, hit) = segment_to_segment_exact(p0, p1, o0, o1);
                    if hit || d == 0 {
                        return MinExpansionEval::Exact {
                            expansion_nm: 0,
                            pt_pad: pp,
                            pt_open: po,
                            encroached: true,
                        };
                    }
                    if d < cur_limit {
                        best = Some((d, pp, po));
                        cur_limit = d;
                    }
                }
            }
        }
    }

    match best {
        Some((d, pp, po)) => MinExpansionEval::Exact {
            expansion_nm: d,
            pt_pad: pp,
            pt_open: po,
            encroached: false,
        },
        None => MinExpansionEval::MeetsRequirement,
    }
}

// ---------------------------------------------------------------------------
// DRC021: Maximum solder mask expansion
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct EdgePadWitness {
    dist_nm: i64,
    pt_pad: PointNm,
    pt_edge: PointNm,
    pad_idx: usize,
}

pub(super) fn check_max_mask_expansion(
    ctx: &DrcContext<'_>,
    sides: &[PreparedMaskSide<'_>],
) -> Result<RuleResult, DrcError> {
    let rule = ctx.deck.solder_mask.max_mask_expansion;
    let max_nm = rule.value_nm;
    let cap = ctx.deck.options.max_violations_per_rule;

    if max_nm <= 0 || sides.is_empty() {
        return Ok(RuleResult {
            rule_id: DrcRuleId::Drc021MaxMaskExpansion,
            violations: Vec::new(),
            capped: false,
        });
    }

    let mut violations = Vec::new();
    let mut capped = false;

    'sides: for side_data in sides {
        check_cancelled(ctx.cancel)?;
        let pad_metas: Vec<PreparedPad> = side_data.pads.par_iter().map(PreparedPad::new).collect();

        let side_violations: Vec<Option<DrcViolation>> = side_data
            .openings
            .par_iter()
            .enumerate()
            .map_init(
                || {
                    (
                        Vec::<usize>::new(),
                        Vec::<usize>::new(),
                        Vec::<usize>::new(),
                    )
                },
                |(raw_hits, pad_candidates, shortlist),
                 (i, open)|
                 -> Result<Option<DrcViolation>, DrcError> {
                    if i & 63 == 0 {
                        check_cancelled(ctx.cancel)?;
                    }

                    let query = bbox_to_aabb(open.bbox);
                    raw_hits.clear();
                    for hit in side_data.pad_tree.locate_in_envelope_intersecting(&query) {
                        raw_hits.push(hit.idx);
                    }
                    if raw_hits.is_empty() {
                        return Ok(None);
                    }
                    raw_hits.sort_unstable();

                    let multi_pad = raw_hits.len() >= 4;
                    let open_prep = PreparedOpening::new(open, multi_pad, multi_pad);

                    pad_candidates.clear();
                    for &pidx in raw_hits.iter() {
                        let pad = &side_data.pads[pidx];
                        let pad_meta = &pad_metas[pidx];
                        if polygons_overlap_or_touch(&open_prep, pad, pad_meta) {
                            pad_candidates.push(pidx);
                        }
                    }
                    if pad_candidates.is_empty() {
                        return Ok(None);
                    }

                    let cand_tree: Option<RTree<IndexedBox>> =
                        (pad_candidates.len() >= CAND_PAD_RTREE_MIN).then(|| {
                            RTree::bulk_load(
                                pad_candidates
                                    .iter()
                                    .enumerate()
                                    .map(|(cpos, &pidx)| {
                                        IndexedBox::new(side_data.pads[pidx].bbox, cpos)
                                    })
                                    .collect(),
                            )
                        });

                    let outer = &open.polygon.outer;
                    let n = outer.len();
                    let mut worst_edge: Option<EdgePadWitness> = None;
                    let mut cutoff_low: i64 = max_nm;
                    let mut last_cand_pos: usize = 0;
                    let mut last_pad_pt: PointNm =
                        side_data.pads[pad_candidates[0]].polygon.outer[0];

                    'edges: for (k, &e0) in outer.iter().enumerate() {
                        if k & 255 == 0 {
                            check_cancelled(ctx.cancel)?;
                        }
                        if cutoff_low == i64::MAX {
                            break;
                        }
                        let e1 = if k + 1 < n { outer[k + 1] } else { outer[0] };

                        // Fast O(1) upper bound from the last confirmed pad witness point:
                        // `last_pad_pt` may be a rounded interior projection (up to sqrt(2)/2 < 1 nm
                        // outside the pad), so tighten the cutoff by 1 nm to guarantee exactness.
                        let ab_box = seg_bbox(e0, e1);
                        let cutoff_plus1 = cutoff_low + 1;
                        if cutoff_low > 0 {
                            let safe_cutoff = cutoff_low - 1;
                            if point_dist_le(e0, last_pad_pt, safe_cutoff)
                                || point_dist_le(e1, last_pad_pt, safe_cutoff)
                            {
                                continue 'edges;
                            }
                            if !bbox_dist_sq_ge(ab_box, BBoxNm::from_point(last_pad_pt), cutoff_low)
                                && point_to_segment_exact(last_pad_pt, e0, e1).1 <= safe_cutoff
                            {
                                continue 'edges;
                            }
                        }

                        // Test the spatially coherent pad from the previous edge first.
                        let last_pidx = pad_candidates[last_cand_pos];
                        let last_pad = &side_data.pads[last_pidx];
                        let last_meta = &pad_metas[last_pidx];
                        for &sv in last_meta.sample_slice() {
                            if point_dist_le(e0, sv, cutoff_low)
                                || point_dist_le(e1, sv, cutoff_low)
                            {
                                last_pad_pt = sv;
                                continue 'edges;
                            }
                        }

                        let (last_d, last_pt_edge, last_pt_pad, _) =
                            segment_to_pad_witness_exact(e0, e1, ab_box, last_pad, last_meta);
                        if last_d <= cutoff_low {
                            last_pad_pt = last_pt_pad;
                            continue 'edges;
                        }

                        if pad_candidates.len() == 1 {
                            worst_edge = Some(EdgePadWitness {
                                dist_nm: last_d,
                                pt_pad: last_pt_pad,
                                pt_edge: last_pt_edge,
                                pad_idx: last_pidx,
                            });
                            cutoff_low = last_d;
                            last_pad_pt = last_pt_pad;
                            continue 'edges;
                        }

                        // Multi-pad early exit: if any other candidate pad lies within `cutoff_low`,
                        // `D(k) <= cutoff_low` so this edge cannot improve `worst_edge` or exceed `max_nm`.
                        if let Some(ref tree) = cand_tree {
                            let q = bbox_to_aabb(bbox_expanded(ab_box, cutoff_low));
                            for hit in tree.locate_in_envelope_intersecting(&q) {
                                let cpos = hit.idx;
                                if cpos == last_cand_pos {
                                    continue;
                                }
                                let pidx = pad_candidates[cpos];
                                let pad = &side_data.pads[pidx];
                                let meta = &pad_metas[pidx];
                                if bbox_dist_sq_ge(ab_box, pad.bbox, cutoff_plus1) {
                                    continue;
                                }
                                for &sv in meta.sample_slice() {
                                    if point_dist_le(e0, sv, cutoff_low)
                                        || point_dist_le(e1, sv, cutoff_low)
                                    {
                                        last_cand_pos = cpos;
                                        last_pad_pt = sv;
                                        continue 'edges;
                                    }
                                }
                                if let Some((_, _, pt_pad, _)) = segment_to_pad_witness_bounded(
                                    e0,
                                    e1,
                                    ab_box,
                                    pad,
                                    meta,
                                    cutoff_plus1,
                                ) {
                                    last_cand_pos = cpos;
                                    last_pad_pt = pt_pad;
                                    continue 'edges;
                                }
                            }
                        } else {
                            for (cpos, &pidx) in pad_candidates.iter().enumerate() {
                                if cpos == last_cand_pos {
                                    continue;
                                }
                                let pad = &side_data.pads[pidx];
                                let meta = &pad_metas[pidx];
                                if bbox_dist_sq_ge(ab_box, pad.bbox, cutoff_plus1) {
                                    continue;
                                }
                                for &sv in meta.sample_slice() {
                                    if point_dist_le(e0, sv, cutoff_low)
                                        || point_dist_le(e1, sv, cutoff_low)
                                    {
                                        last_cand_pos = cpos;
                                        last_pad_pt = sv;
                                        continue 'edges;
                                    }
                                }
                                if let Some((_, _, pt_pad, _)) = segment_to_pad_witness_bounded(
                                    e0,
                                    e1,
                                    ab_box,
                                    pad,
                                    meta,
                                    cutoff_plus1,
                                ) {
                                    last_cand_pos = cpos;
                                    last_pad_pt = pt_pad;
                                    continue 'edges;
                                }
                            }
                        }

                        // `D(k) > cutoff_low` is now proven: resolve exact nearest pad in ascending
                        // `pidx` order so witness and `affected_features` tie-breaking stay identical.
                        let best_for_edge = resolve_exact_nearest_pad(
                            e0,
                            e1,
                            ab_box,
                            &side_data.pads,
                            &pad_metas,
                            pad_candidates,
                            cand_tree.as_ref(),
                            (last_cand_pos, last_d, last_pt_edge, last_pt_pad),
                            shortlist,
                        );

                        if let Some((w, best_cpos)) = best_for_edge
                            && worst_edge.is_none_or(|prev| w.dist_nm > prev.dist_nm)
                        {
                            worst_edge = Some(w);
                            cutoff_low = w.dist_nm;
                            last_cand_pos = best_cpos;
                            last_pad_pt = w.pt_pad;
                        }
                    }

                    if let Some(w) = worst_edge
                        && w.dist_nm > max_nm
                    {
                        let pad = &side_data.pads[w.pad_idx];
                        return Ok(Some(
                            DrcViolation::new(
                                DrcRuleId::Drc021MaxMaskExpansion,
                                DrcCategory::SolderMask,
                                rule.severity,
                                format!("Oversized mask opening on {}", open.layer_name),
                                format!(
                                    "Solder mask opening expansion exceeds maximum limit on {}",
                                    open.layer_name
                                ),
                                Some(w.dist_nm),
                                Some(max_nm),
                                Some(open.layer_idx),
                                midpoint_nm(w.pt_pad, w.pt_edge),
                                Some((w.pt_pad, w.pt_edge)),
                                vec![(pad.layer_idx, pad.prim_idx)],
                            )
                            .with_nets(ctx.net_label(pad.net_id), None),
                        ));
                    }

                    Ok(None)
                },
            )
            .collect::<Result<Vec<_>, DrcError>>()?;

        for v in side_violations.into_iter().flatten() {
            if !push_violation(&mut violations, &mut capped, cap, v) {
                break 'sides;
            }
        }
    }

    sort_violations(&mut violations);
    if cap > 0 && violations.len() > cap {
        violations.truncate(cap);
        capped = true;
    }

    Ok(RuleResult {
        rule_id: DrcRuleId::Drc021MaxMaskExpansion,
        violations,
        capped,
    })
}

#[allow(clippy::too_many_arguments)]
fn resolve_exact_nearest_pad(
    e0: PointNm,
    e1: PointNm,
    ab_box: BBoxNm,
    pads: &[CopperPad],
    pad_metas: &[PreparedPad],
    pad_candidates: &[usize],
    cand_tree: Option<&RTree<IndexedBox>>,
    last_known: (usize, i64, PointNm, PointNm),
    shortlist: &mut Vec<usize>,
) -> Option<(EdgePadWitness, usize)> {
    let (last_cand_pos, last_d, last_pt_edge, last_pt_pad) = last_known;
    let last_fallback = (
        EdgePadWitness {
            dist_nm: last_d,
            pt_pad: last_pt_pad,
            pt_edge: last_pt_edge,
            pad_idx: pad_candidates[last_cand_pos],
        },
        last_cand_pos,
    );

    if let Some(tree) = cand_tree {
        let mut ub_d = last_d;
        let mut nn_cached: Option<(usize, i64, PointNm, PointNm)> = None;

        if let Some(nn) = tree.nearest_neighbor(&[e0.x, e0.y])
            && nn.idx != last_cand_pos
        {
            let nn_pidx = pad_candidates[nn.idx];
            if let Some((nd, n_pt_edge, n_pt_pad, _)) = segment_to_pad_witness_bounded(
                e0,
                e1,
                ab_box,
                &pads[nn_pidx],
                &pad_metas[nn_pidx],
                ub_d,
            ) {
                ub_d = nd;
                nn_cached = Some((nn.idx, nd, n_pt_edge, n_pt_pad));
            }
        }

        let mid = midpoint_nm(e0, e1);
        if mid != e0
            && let Some(nn_mid) = tree.nearest_neighbor(&[mid.x, mid.y])
            && nn_mid.idx != last_cand_pos
            && nn_cached.is_none_or(|(ci, _, _, _)| ci != nn_mid.idx)
        {
            let nn_pidx = pad_candidates[nn_mid.idx];
            if let Some((nd, n_pt_edge, n_pt_pad, _)) = segment_to_pad_witness_bounded(
                e0,
                e1,
                ab_box,
                &pads[nn_pidx],
                &pad_metas[nn_pidx],
                ub_d,
            ) {
                ub_d = nd;
                nn_cached = Some((nn_mid.idx, nd, n_pt_edge, n_pt_pad));
            }
        }

        shortlist.clear();
        let q = bbox_to_aabb(bbox_expanded(ab_box, ub_d));
        for hit in tree.locate_in_envelope_intersecting(&q) {
            shortlist.push(hit.idx);
        }
        shortlist.sort_unstable();

        let mut best: Option<(EdgePadWitness, usize)> = None;
        let mut cur_lim = ub_d.saturating_add(1);
        for &cpos in shortlist.iter() {
            let pidx = pad_candidates[cpos];
            if cpos == last_cand_pos {
                if last_d < cur_lim {
                    best = Some((
                        EdgePadWitness {
                            dist_nm: last_d,
                            pt_pad: last_pt_pad,
                            pt_edge: last_pt_edge,
                            pad_idx: pidx,
                        },
                        cpos,
                    ));
                    cur_lim = last_d;
                }
                continue;
            }
            if let Some((ci, nd, n_pt_edge, n_pt_pad)) = nn_cached
                && cpos == ci
            {
                if nd < cur_lim {
                    best = Some((
                        EdgePadWitness {
                            dist_nm: nd,
                            pt_pad: n_pt_pad,
                            pt_edge: n_pt_edge,
                            pad_idx: pidx,
                        },
                        cpos,
                    ));
                    cur_lim = nd;
                }
                continue;
            }
            if let Some((d, pt_edge, pt_pad, _)) = segment_to_pad_witness_bounded(
                e0,
                e1,
                ab_box,
                &pads[pidx],
                &pad_metas[pidx],
                cur_lim,
            ) {
                best = Some((
                    EdgePadWitness {
                        dist_nm: d,
                        pt_pad,
                        pt_edge,
                        pad_idx: pidx,
                    },
                    cpos,
                ));
                cur_lim = d;
            }
        }
        best.or(Some(last_fallback))
    } else {
        let mut best: Option<(EdgePadWitness, usize)> = None;
        let mut cur_lim = last_d.saturating_add(1);
        for (cpos, &pidx) in pad_candidates.iter().enumerate() {
            if cpos == last_cand_pos {
                if last_d < cur_lim {
                    best = Some((
                        EdgePadWitness {
                            dist_nm: last_d,
                            pt_pad: last_pt_pad,
                            pt_edge: last_pt_edge,
                            pad_idx: pidx,
                        },
                        cpos,
                    ));
                    cur_lim = last_d;
                }
                continue;
            }
            if let Some((d, pt_edge, pt_pad, _)) = segment_to_pad_witness_bounded(
                e0,
                e1,
                ab_box,
                &pads[pidx],
                &pad_metas[pidx],
                cur_lim,
            ) {
                best = Some((
                    EdgePadWitness {
                        dist_nm: d,
                        pt_pad,
                        pt_edge,
                        pad_idx: pidx,
                    },
                    cpos,
                ));
                cur_lim = d;
            }
        }
        best.or(Some(last_fallback))
    }
}

/// Exact distance from segment `a..=b` to `pad.polygon` when `dist_nm < limit_nm`.
///
/// Whenever `Some(...)` is returned, `(dist_nm, pt_on_seg, pt_on_pad, hit)` is bit-for-bit
/// identical to [`segment_to_polygon_witness`].
fn segment_to_pad_witness_bounded(
    a: PointNm,
    b: PointNm,
    ab_box: BBoxNm,
    pad: &CopperPad,
    pad_meta: &PreparedPad,
    limit_nm: i64,
) -> Option<(i64, PointNm, PointNm, bool)> {
    if limit_nm <= 0 || pad.polygon.outer.len() < 3 {
        return None;
    }
    if bbox_dist_sq_ge(ab_box, pad.bbox, limit_nm) {
        return None;
    }
    if pad_meta.contains_point(a, pad) {
        return Some((0, a, a, true));
    }
    if pad_meta.contains_point(b, pad) {
        return Some((0, b, b, true));
    }

    let mut cur_limit = limit_nm;
    if pad.polygon.outer.len() > 12 {
        let mut min_d2 = u128::MAX;
        for &sv in pad_meta.sample_slice() {
            let d2_a = point_dist_sq_u128(a, sv);
            if d2_a < min_d2 {
                min_d2 = d2_a;
            }
            let d2_b = point_dist_sq_u128(b, sv);
            if d2_b < min_d2 {
                min_d2 = d2_b;
            }
        }
        if min_d2 < u128::MAX {
            let ub = isqrt_u128(min_d2).min(i64::MAX as u128) as i64;
            cur_limit = cur_limit.min(ub.saturating_add(1));
        }
    }

    let mut best: Option<(i64, PointNm, PointNm)> = None;
    if scan_ring_for_segment(a, b, ab_box, &pad.polygon.outer, &mut cur_limit, &mut best) {
        return best.map(|(d, ps, pp)| (d, ps, pp, true));
    }
    for (hole, &hbb) in pad.polygon.holes.iter().zip(&pad_meta.hole_bboxes) {
        if hole.len() < 2 || bbox_dist_sq_ge(ab_box, hbb, cur_limit) {
            continue;
        }
        if scan_ring_for_segment(a, b, ab_box, hole, &mut cur_limit, &mut best) {
            return best.map(|(d, ps, pp)| (d, ps, pp, true));
        }
    }

    best.map(|(d, ps, pp)| (d, ps, pp, d == 0))
}

#[inline]
fn segment_to_pad_witness_exact(
    a: PointNm,
    b: PointNm,
    ab_box: BBoxNm,
    pad: &CopperPad,
    pad_meta: &PreparedPad,
) -> (i64, PointNm, PointNm, bool) {
    if pad.polygon.outer.len() < 3 {
        return (i64::MAX, a, a, false);
    }
    segment_to_pad_witness_bounded(a, b, ab_box, pad, pad_meta, i64::MAX)
        .unwrap_or_else(|| segment_to_polygon_witness(a, b, &pad.polygon))
}

#[inline]
fn scan_ring_for_segment(
    a: PointNm,
    b: PointNm,
    ab_box: BBoxNm,
    ring: &[PointNm],
    cur_limit: &mut i64,
    best: &mut Option<(i64, PointNm, PointNm)>,
) -> bool {
    let n = ring.len();
    if n < 2 {
        return false;
    }
    for (i, &e0) in ring.iter().enumerate() {
        let e1 = if i + 1 < n { ring[i + 1] } else { ring[0] };
        let eb = seg_bbox(e0, e1);
        if bbox_dist_sq_ge(ab_box, eb, *cur_limit) {
            continue;
        }
        let (d, ps, pp, hit) = segment_to_segment_exact(a, b, e0, e1);
        if hit || d == 0 {
            *best = Some((0, ps, pp));
            return true;
        }
        if d < *cur_limit {
            *best = Some((d, ps, pp));
            *cur_limit = d;
        }
    }
    false
}

// ---------------------------------------------------------------------------
// DRC022: Exposed non-pad copper of a different net inside a mask opening
// ---------------------------------------------------------------------------

pub(super) fn check_exposed_non_pad_copper(
    ctx: &DrcContext<'_>,
    sides: &[PreparedMaskSide<'_>],
) -> Result<RuleResult, DrcError> {
    let rule = ctx.deck.solder_mask.exposed_non_pad_copper;
    let cap = ctx.deck.options.max_violations_per_rule;
    let same_net_filtering = ctx.deck.options.same_net_filtering;
    let arc_tol = ctx.arc_tol_nm();

    if sides.is_empty() {
        return Ok(RuleResult {
            rule_id: DrcRuleId::Drc022ExposedNonPadCopper,
            violations: Vec::new(),
            capped: false,
        });
    }

    let mut violations = Vec::new();
    let mut capped = false;

    'sides: for side_data in sides {
        check_cancelled(ctx.cancel)?;
        let cu_layer = side_data.cu_layer;
        if cu_layer.polys.is_empty() {
            continue;
        }

        let mut traces: Option<(Vec<TracePoly>, RTree<IndexedBox>)> = None;

        let mut pad_candidates: Vec<usize> = Vec::new();
        let mut cu_candidates: Vec<usize> = Vec::new();

        for (i, open) in side_data.openings.iter().enumerate() {
            if i & 63 == 0 {
                check_cancelled(ctx.cancel)?;
            }
            let query = bbox_to_aabb(open.bbox);

            pad_candidates.clear();
            for hit in side_data.pad_tree.locate_in_envelope_intersecting(&query) {
                let pad = &side_data.pads[hit.idx];
                if polygon_to_polygon_witness_within(
                    &open.polygon,
                    open.bbox,
                    &pad.polygon,
                    pad.bbox,
                    0,
                )
                .is_some()
                {
                    pad_candidates.push(hit.idx);
                }
            }

            if !pad_candidates.is_empty() {
                let mut pad_islands: HashSet<usize> = HashSet::new();
                let mut pad_nets: HashSet<PhysicalNetId> = HashSet::new();
                for &pidx in &pad_candidates {
                    let pad = &side_data.pads[pidx];
                    if let Some(net) = pad.net_id {
                        pad_nets.insert(net);
                    }
                    let pq = bbox_to_aabb(pad.bbox);
                    for cu_hit in cu_layer.tree.locate_in_envelope_intersecting(&pq) {
                        let entry = &cu_layer.polys[cu_hit.idx];
                        if entry.bbox.contains_point(pad.center)
                            && point_in_polygon(pad.center, &entry.polygon)
                        {
                            pad_islands.insert(entry.idx);
                            if let Some(net) = entry.net_id {
                                pad_nets.insert(net);
                            }
                        }
                    }
                }
                let primary_pad_net = pad_nets.iter().min().copied();

                cu_candidates.clear();
                for cu_hit in cu_layer.tree.locate_in_envelope_intersecting(&query) {
                    cu_candidates.push(cu_hit.idx);
                }
                cu_candidates.sort_unstable();

                for &cu_idx in &cu_candidates {
                    let entry = &cu_layer.polys[cu_idx];
                    if pad_islands.contains(&entry.idx) {
                        continue;
                    }
                    if same_net_filtering
                        && let Some(net) = entry.net_id
                        && pad_nets.contains(&net)
                    {
                        continue;
                    }
                    if let Some((_, pt_open, _, true)) = polygon_to_polygon_witness_within(
                        &open.polygon,
                        open.bbox,
                        &entry.polygon,
                        entry.bbox,
                        0,
                    ) {
                        let affected_features = entry
                            .source_prim
                            .map_or_else(Vec::new, |p| vec![(cu_layer.layer_idx, p)]);
                        let pushed = push_violation(
                            &mut violations,
                            &mut capped,
                            cap,
                            DrcViolation::new(
                                DrcRuleId::Drc022ExposedNonPadCopper,
                                DrcCategory::SolderMask,
                                rule.severity,
                                format!("Exposed non-pad copper on {}", open.layer_name),
                                format!(
                                    "Solder mask opening exposes unrelated copper on {}",
                                    cu_layer.name
                                ),
                                None,
                                None,
                                Some(open.layer_idx),
                                pt_open,
                                None,
                                affected_features,
                            )
                            .with_nets(ctx.net_label(primary_pad_net), ctx.net_label(entry.net_id)),
                        );
                        if !pushed {
                            break 'sides;
                        }
                    }
                }
            } else {
                let (trace_polys, trace_tree) = traces.get_or_insert_with(|| {
                    let collected =
                        collect_trace_polys(&ctx.board.layers[cu_layer.layer_idx], arc_tol);
                    let tree = RTree::bulk_load(
                        collected
                            .iter()
                            .enumerate()
                            .map(|(k, t)| IndexedBox::new(t.bbox, k))
                            .collect(),
                    );
                    (collected, tree)
                });
                let mut trace_hits: Vec<usize> = trace_tree
                    .locate_in_envelope_intersecting(&query)
                    .map(|h| h.idx)
                    .collect();
                trace_hits.sort_unstable();
                for tidx in trace_hits {
                    let tr = &trace_polys[tidx];
                    if let Some((_, pt_open, _, true)) = polygon_to_polygon_witness_within(
                        &open.polygon,
                        open.bbox,
                        &tr.polygon,
                        tr.bbox,
                        0,
                    ) {
                        let pushed = push_violation(
                            &mut violations,
                            &mut capped,
                            cap,
                            DrcViolation::new(
                                DrcRuleId::Drc022ExposedNonPadCopper,
                                DrcCategory::SolderMask,
                                rule.severity,
                                format!("Exposed trace copper on {}", open.layer_name),
                                format!(
                                    "Solder mask opening exposes copper trace on {}",
                                    cu_layer.name
                                ),
                                None,
                                None,
                                Some(open.layer_idx),
                                pt_open,
                                None,
                                vec![(cu_layer.layer_idx, tr.prim_idx)],
                            ),
                        );
                        if !pushed {
                            break 'sides;
                        }
                    }
                }
            }
        }
    }

    sort_violations(&mut violations);
    if cap > 0 && violations.len() > cap {
        violations.truncate(cap);
        capped = true;
    }

    Ok(RuleResult {
        rule_id: DrcRuleId::Drc022ExposedNonPadCopper,
        violations,
        capped,
    })
}

fn collect_trace_polys(layer: &Layer, arc_tol: i64) -> Vec<TracePoly> {
    let mut out = Vec::new();
    collect_trace_stream(
        layer,
        &layer.primitives,
        PointNm::ZERO,
        ApertureTransform::IDENTITY,
        false,
        0,
        None,
        arc_tol,
        &mut out,
    );
    out
}

#[allow(clippy::too_many_arguments)]
fn collect_trace_stream(
    layer: &Layer,
    primitives: &[Primitive],
    offset: PointNm,
    transform: ApertureTransform,
    invert_polarity: bool,
    depth: usize,
    parent_prim_idx: Option<usize>,
    arc_tol: i64,
    out: &mut Vec<TracePoly>,
) {
    if depth > MAX_BLOCK_DEPTH {
        return;
    }
    let xform_pt = |p: PointNm| -> PointNm {
        let lp = transform.apply_point(p);
        PointNm::new(lp.x.saturating_add(offset.x), lp.y.saturating_add(offset.y))
    };

    for (i, prim) in primitives.iter().enumerate() {
        let eff_pol = if invert_polarity {
            prim.polarity.toggled()
        } else {
            prim.polarity
        };
        let prim_idx = parent_prim_idx.unwrap_or(i);
        match &prim.kind {
            PrimitiveKind::BlockInstance {
                block_id,
                offset: block_offset,
                transform: block_transform,
                invert_polarity: inst_invert,
            } => {
                if let Some(block) = layer.blocks.iter().find(|b| b.id == *block_id) {
                    collect_trace_stream(
                        layer,
                        &block.primitives,
                        xform_pt(*block_offset),
                        transform.compose(*block_transform),
                        invert_polarity ^ *inst_invert,
                        depth + 1,
                        Some(prim_idx),
                        arc_tol,
                        out,
                    );
                }
            }
            PrimitiveKind::TraceSegment {
                start,
                end,
                width_nm,
                cap_style,
            } => {
                if eff_pol == Polarity::Clear || *width_nm <= 0 {
                    continue;
                }
                let scaled_w = ((*width_nm as f64) * transform.scale_f64()).round() as i64;
                let tmp = Primitive {
                    polarity: Polarity::Dark,
                    draw_order: prim.draw_order,
                    meta_id: prim.meta_id,
                    kind: PrimitiveKind::TraceSegment {
                        start: xform_pt(*start),
                        end: xform_pt(*end),
                        width_nm: scaled_w,
                        cap_style: *cap_style,
                    },
                };
                for polygon in flatten_primitive(layer, &tmp, arc_tol) {
                    if polygon.outer.len() >= 3
                        && let Some(bbox) = polygon_bbox(&polygon)
                    {
                        out.push(TracePoly {
                            polygon,
                            bbox,
                            prim_idx,
                        });
                    }
                }
            }
            PrimitiveKind::TraceArc {
                start,
                end,
                center,
                clockwise,
                full_circle,
                width_nm,
            } => {
                if eff_pol == Polarity::Clear || *width_nm <= 0 {
                    continue;
                }
                let scaled_w = ((*width_nm as f64) * transform.scale_f64()).round() as i64;
                let cw = if transform.is_odd_mirror() {
                    !*clockwise
                } else {
                    *clockwise
                };
                let tmp = Primitive {
                    polarity: Polarity::Dark,
                    draw_order: prim.draw_order,
                    meta_id: prim.meta_id,
                    kind: PrimitiveKind::TraceArc {
                        start: xform_pt(*start),
                        end: xform_pt(*end),
                        center: xform_pt(*center),
                        clockwise: cw,
                        full_circle: *full_circle,
                        width_nm: scaled_w,
                    },
                };
                for polygon in flatten_primitive(layer, &tmp, arc_tol) {
                    if polygon.outer.len() >= 3
                        && let Some(bbox) = polygon_bbox(&polygon)
                    {
                        out.push(TracePoly {
                            polygon,
                            bbox,
                            prim_idx,
                        });
                    }
                }
            }
            _ => {}
        }
    }
}
