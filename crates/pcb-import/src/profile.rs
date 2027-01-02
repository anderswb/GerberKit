//! Board profile (`BoardProfile`) contour reconstruction from `Outline` layers
//! with copper/drill overlap scoring and cross-layer fallback guessing.

use pcb_geom::{
    DRC_ARC_TOL_NM, ExtractedLoops, extract_closed_loops_from_layer, linearize_contour,
    point_in_ring, ring_signed_area2_i128,
};
use pcb_ir::{
    ApertureTransform, BBoxNm, Board, BoardProfile, Contour, ContourSegment, DrawingKind, Layer,
    LayerRole, MM_NM, ParseWarning, PointNm, Polarity, Primitive, PrimitiveKind, ProfileSource,
    WarningCategory, WarningSeverity,
};

/// Primary endpoint snap tolerance when chaining `D01` outline strokes (`5 µm`).
const PROFILE_SNAP_TOL_NM: i64 = 5_000;
/// Fallback snap tolerance (`50 µm`) when rounding between metric/imperial leaves tiny gaps.
const PROFILE_FALLBACK_SNAP_TOL_NM: i64 = 50_000;
/// Upper bound on stroke-width-aware fallback snap tolerance (`350 µm`) on dedicated
/// `Outline` layers when coarse board-outline strokes leave small endpoint gaps.
const PROFILE_MAX_STROKE_SNAP_TOL_NM: i64 = 350_000;
/// Minimum enclosed area (`1 mm²` in `2*area` units = `2 * 10^12 nm²`) so stray vector text
/// letters like `'o'` or `'O'` on an outline layer are never mistaken for the board profile.
const MIN_OUTER_AREA2_NM2: i128 = 2_000_000_000_000;
/// Minimum enclosed area for an internal cutout (`0.25 mm²` in `2*area` units).
const MIN_CUTOUT_AREA2_NM2: i128 = 500_000_000_000;
/// Minimum fraction of board content bbox area that a `Guessed` profile must cover so
/// tiny/degenerate loops on non-outline layers never become sliver profiles.
const MIN_GUESSED_CONTENT_AREA_RATIO: f64 = 0.15;
/// Minimum fraction of board content bbox width/height that a `Guessed` profile must span.
const MIN_GUESSED_CONTENT_SPAN_RATIO: f64 = 0.25;
/// Cap on content sample points for fast sub-millisecond scoring on large boards.
const MAX_CONTENT_SAMPLES: usize = 2_000;

/// Sampled copper and drill geometry used to score candidate board-outline loops.
#[derive(Debug, Clone, Default)]
struct BoardContentSamples {
    copper_samples: Vec<PointNm>,
    drill_samples: Vec<PointNm>,
    content_bbox: Option<BBoxNm>,
}

impl BoardContentSamples {
    fn from_board(board: &Board) -> Self {
        let mut raw_copper = Vec::new();
        let mut raw_drills = Vec::new();

        for layer in &board.layers {
            match layer.role {
                LayerRole::Copper { .. } => {
                    collect_content_samples(
                        &layer.primitives,
                        layer,
                        PointNm::ZERO,
                        ApertureTransform::IDENTITY,
                        true,
                        &mut raw_copper,
                    );
                }
                LayerRole::Drill { .. } => {
                    collect_content_samples(
                        &layer.primitives,
                        layer,
                        PointNm::ZERO,
                        ApertureTransform::IDENTITY,
                        false,
                        &mut raw_drills,
                    );
                }
                _ => {}
            }
        }

        let mut content_bbox: Option<BBoxNm> = None;
        for &pt in raw_copper.iter().chain(raw_drills.iter()) {
            content_bbox = Some(match content_bbox {
                Some(bb) => bb.expand_point(pt),
                None => BBoxNm::from_point(pt),
            });
        }

        Self {
            copper_samples: downsample_points(raw_copper, MAX_CONTENT_SAMPLES),
            drill_samples: downsample_points(raw_drills, MAX_CONTENT_SAMPLES),
            content_bbox,
        }
    }

    fn is_empty(&self) -> bool {
        self.copper_samples.is_empty() && self.drill_samples.is_empty()
    }
}

fn downsample_points(raw: Vec<PointNm>, cap: usize) -> Vec<PointNm> {
    if raw.len() <= cap {
        return raw;
    }
    let step = (raw.len() as f64) / (cap as f64);
    (0..cap).map(|i| raw[(i as f64 * step) as usize]).collect()
}

#[derive(Debug, Clone)]
struct ScoredLoop {
    contour: Contour,
    ring: Vec<PointNm>,
    bbox: BBoxNm,
    area2: i128,
    covered_ratio: f64,
    fill_tightness: f64,
    inside_bbox: Option<BBoxNm>,
}

/// Reconstruct a closed outer profile + internal cutouts from a single `Outline` layer
/// without board-level copper/drill scoring (falls back to largest enclosed area).
pub fn reconstruct_board_profile(
    outline_layer: &Layer,
    warnings: &mut Vec<ParseWarning>,
) -> Option<BoardProfile> {
    reconstruct_from_outline_layer(outline_layer, None, warnings)
}

/// Reconstruct a closed outer profile from `outline_layer`, then merge any closed loops
/// from dedicated `LayerRole::Cutout` layers that lie strictly inside `outer` into
/// `BoardProfile::cutouts`. Never allows a `Cutout` or `KeepOut` layer to overwrite `outer`.
pub fn reconstruct_board_profile_with_cutouts(
    outline_layer: &Layer,
    cutout_layers: &[&Layer],
    warnings: &mut Vec<ParseWarning>,
) -> Option<BoardProfile> {
    let mut profile = reconstruct_from_outline_layer(outline_layer, None, warnings)?;
    merge_cutout_layers(&mut profile, cutout_layers, None);
    Some(profile)
}

/// Reconstruct the best [`BoardProfile`] for an entire [`Board`]:
/// 1. Tries dedicated `LayerRole::Outline` layer(s) using copper/drill overlap scoring
///    and merges any `LayerRole::Cutout` layers.
/// 2. If no `Outline` layer exists or none yields a valid profile, and the board has
///    copper or drill layers, runs cross-layer fallback guessing in priority order
///    (`Drawing/Fab/Mechanical` → `Silkscreen` → `SolderMask/Copper` strokes only).
pub fn reconstruct_board_profile_for_board(
    board: &Board,
    warnings: &mut Vec<ParseWarning>,
) -> Option<BoardProfile> {
    let content = BoardContentSamples::from_board(board);
    let content_opt = (!content.is_empty()).then_some(&content);
    let cutout_layers: Vec<&Layer> = board
        .layers
        .iter()
        .filter(|l| matches!(l.role, LayerRole::Cutout))
        .collect();

    // 1. Primary path: dedicated Outline layer(s).
    let outline_layers: Vec<&Layer> = board
        .layers
        .iter()
        .filter(|l| matches!(l.role, LayerRole::Outline { .. }))
        .collect();

    for outline_layer in &outline_layers {
        let mut layer_warnings = Vec::new();
        if let Some(mut profile) =
            reconstruct_from_outline_layer(outline_layer, content_opt, &mut layer_warnings)
        {
            warnings.extend(layer_warnings);
            merge_cutout_layers(&mut profile, &cutout_layers, content_opt);
            return Some(profile);
        }
        warnings.extend(layer_warnings);
    }

    // 2. Cross-layer fallback guessing (only when the board has copper or drill content).
    let has_board_content_layer = board
        .layers
        .iter()
        .any(|l| matches!(l.role, LayerRole::Copper { .. } | LayerRole::Drill { .. }));
    if !has_board_content_layer || content.is_empty() {
        return None;
    }

    // Priority buckets: (layers_filter, include_regions)
    let buckets: [(&dyn Fn(LayerRole) -> bool, bool); 4] = [
        (
            &|r| {
                matches!(
                    r,
                    LayerRole::Drawing(DrawingKind::Fabrication | DrawingKind::Mechanical)
                )
            },
            true,
        ),
        (
            &|r| {
                matches!(
                    r,
                    LayerRole::Drawing(
                        DrawingKind::Assembly
                            | DrawingKind::Other
                            | DrawingKind::DrillMap
                            | DrawingKind::Array
                    )
                )
            },
            true,
        ),
        (&|r| matches!(r, LayerRole::Silkscreen { .. }), true),
        (
            &|r| matches!(r, LayerRole::SolderMask { .. } | LayerRole::Copper { .. }),
            false,
        ),
    ];

    for (matches_role, include_regions) in buckets {
        let mut best_guess: Option<(ScoredLoop, &Layer)> = None;

        for layer in &board.layers {
            if !matches_role(layer.role) {
                continue;
            }
            let extracted = extract_loops_with_fallback(layer, include_regions);
            let scored = score_candidate_loops(extracted.closed, Some(&content));
            let Some(best_loop) = select_best_guessed_loop(&scored, &content) else {
                continue;
            };

            let replace = match &best_guess {
                None => true,
                Some((prev, _)) => is_better_outer(best_loop, prev),
            };
            if replace {
                best_guess = Some((best_loop.clone(), layer));
            }
        }

        if let Some((best_loop, layer)) = best_guess {
            // Never promote interior closed shapes (vector text letters, component boxes,
            // copper pours) on non-outline layers into board cutouts; only dedicated
            // `LayerRole::Cutout` layers may contribute cutouts to a guessed profile.
            let mut profile = BoardProfile {
                outer: best_loop.contour,
                cutouts: Vec::new(),
                is_closed: true,
                source: ProfileSource::Guessed {
                    layer_name: layer.name.clone(),
                },
            };
            merge_cutout_layers(&mut profile, &cutout_layers, Some(&content));
            warnings.push(ParseWarning {
                file: layer.source_filename.clone(),
                line: None,
                severity: WarningSeverity::Warning,
                category: WarningCategory::Classification,
                message: format!(
                    "No dedicated outline layer produced a closed profile; guessed board outline from '{}' ({:.0}% copper/drill coverage)",
                    layer.name,
                    best_loop.covered_ratio * 100.0
                ),
                location_nm: None,
            });
            return Some(profile);
        }
    }

    None
}

fn reconstruct_from_outline_layer(
    outline_layer: &Layer,
    content: Option<&BoardContentSamples>,
    warnings: &mut Vec<ParseWarning>,
) -> Option<BoardProfile> {
    let mut tolerances = Vec::with_capacity(3);
    tolerances.push(PROFILE_SNAP_TOL_NM);
    tolerances.push(PROFILE_FALLBACK_SNAP_TOL_NM);
    if let Some(stroke_tol_nm) = outline_stroke_snap_tol_nm(outline_layer) {
        tolerances.push(stroke_tol_nm);
    }

    let mut primary_open: Option<(usize, Option<PointNm>)> = None;
    for (idx, tol_nm) in tolerances.into_iter().enumerate() {
        let extracted = extract_closed_loops_from_layer(outline_layer, tol_nm, true);
        if idx == 0 && extracted.open_chains > 0 {
            primary_open = Some((extracted.open_chains, extracted.first_open_endpoint));
        }
        if extracted.closed.is_empty() {
            continue;
        }
        let open_chains = extracted.open_chains;
        let scored = score_candidate_loops(extracted.closed, content);
        if let Some((best_idx, best_loop)) = select_best_outer_loop(&scored, content) {
            let cutouts = collect_internal_cutouts(&scored, best_idx, content);
            if open_chains > 0 {
                warnings.push(ParseWarning {
                    file: outline_layer.source_filename.clone(),
                    line: None,
                    severity: WarningSeverity::Info,
                    category: WarningCategory::ProfileGap,
                    message: format!(
                        "Reconstructed closed board outline; ignored {open_chains} non-closed stroke chain(s) on outline layer"
                    ),
                    location_nm: None,
                });
            }

            return Some(BoardProfile {
                outer: best_loop.contour.clone(),
                cutouts,
                is_closed: true,
                source: ProfileSource::Auto {
                    layer_name: Some(outline_layer.name.clone()),
                },
            });
        }
    }

    if let Some((open_chains, first_open_endpoint)) = primary_open {
        warnings.push(ParseWarning {
            file: outline_layer.source_filename.clone(),
            line: None,
            severity: WarningSeverity::Warning,
            category: WarningCategory::ProfileGap,
            message: format!(
                "Board outline has {open_chains} unclosed chain(s); no closed board profile found"
            ),
            location_nm: first_open_endpoint,
        });
    }
    None
}

fn outline_stroke_snap_tol_nm(layer: &Layer) -> Option<i64> {
    let max_stroke_nm = collect_max_stroke_width_nm(&layer.primitives, layer, 0);
    if max_stroke_nm <= 0 {
        return None;
    }
    let tol_nm = ((i128::from(max_stroke_nm) * 3) / 2)
        .min(i128::from(PROFILE_MAX_STROKE_SNAP_TOL_NM)) as i64;
    (tol_nm > PROFILE_FALLBACK_SNAP_TOL_NM).then_some(tol_nm)
}

fn collect_max_stroke_width_nm(primitives: &[Primitive], layer: &Layer, depth: u8) -> i64 {
    if depth >= 8 {
        return 0;
    }
    let mut max_w = 0_i64;
    for prim in primitives {
        if prim.polarity != Polarity::Dark {
            continue;
        }
        match &prim.kind {
            PrimitiveKind::TraceSegment { width_nm, .. }
            | PrimitiveKind::TraceArc { width_nm, .. } => {
                max_w = max_w.max(*width_nm);
            }
            PrimitiveKind::BlockInstance { block_id, .. } => {
                if let Some(block) = layer.blocks.get(block_id.0 as usize) {
                    max_w = max_w.max(collect_max_stroke_width_nm(
                        &block.primitives,
                        layer,
                        depth + 1,
                    ));
                }
            }
            _ => {}
        }
    }
    max_w
}

fn extract_loops_with_fallback(layer: &Layer, include_regions: bool) -> ExtractedLoops {
    let primary = extract_closed_loops_from_layer(layer, PROFILE_SNAP_TOL_NM, include_regions);
    if primary
        .closed
        .iter()
        .any(|c| contour_abs_area2(c) >= MIN_OUTER_AREA2_NM2)
    {
        return primary;
    }
    let fallback =
        extract_closed_loops_from_layer(layer, PROFILE_FALLBACK_SNAP_TOL_NM, include_regions);
    if !fallback.closed.is_empty() {
        fallback
    } else {
        primary
    }
}

fn score_candidate_loops(
    loops: Vec<Contour>,
    content: Option<&BoardContentSamples>,
) -> Vec<ScoredLoop> {
    let mut scored = Vec::with_capacity(loops.len());
    for contour in loops {
        let ring = linearize_contour(&contour, DRC_ARC_TOL_NM);
        if ring.len() < 3 {
            continue;
        }
        let area2 = ring_signed_area2_i128(&ring).abs();
        if area2 < MIN_CUTOUT_AREA2_NM2 {
            continue;
        }
        let mut bbox = BBoxNm::from_point(ring[0]);
        for &pt in &ring[1..] {
            bbox = bbox.expand_point(pt);
        }

        let (covered_ratio, fill_tightness, inside_bbox) = match content {
            Some(samples) if !samples.is_empty() => {
                let mut in_bb: Option<BBoxNm> = None;
                let mut count_inside = |pts: &[PointNm]| -> usize {
                    let mut c = 0usize;
                    for &pt in pts {
                        if bbox.contains_point(pt) && point_in_ring(pt, &ring) {
                            c += 1;
                            in_bb = Some(match in_bb {
                                Some(acc) => acc.expand_point(pt),
                                None => BBoxNm::from_point(pt),
                            });
                        }
                    }
                    c
                };

                let copper_in = count_inside(&samples.copper_samples);
                let drill_in = count_inside(&samples.drill_samples);
                let has_copper = !samples.copper_samples.is_empty();
                let has_drills = !samples.drill_samples.is_empty();

                let copper_cov = if has_copper {
                    copper_in as f64 / samples.copper_samples.len() as f64
                } else {
                    0.0
                };
                let drill_cov = if has_drills {
                    drill_in as f64 / samples.drill_samples.len() as f64
                } else {
                    0.0
                };

                // Physical drills are never exterior photoplot title-block text: when a loop
                // encloses >= 90% of drills and >= 60% of copper, exterior copper text strokes
                // (common on Allegro films) should not penalize its coverage score.
                let cov = match (has_copper, has_drills) {
                    (true, true) => {
                        if samples.drill_samples.len() >= 4
                            && drill_cov >= 0.90
                            && copper_cov >= 0.60
                        {
                            drill_cov
                        } else {
                            0.5 * drill_cov + 0.5 * copper_cov
                        }
                    }
                    (true, false) => copper_cov,
                    (false, true) => drill_cov,
                    (false, false) => 0.0,
                };

                let tightness = in_bb.map_or(0.0, |bb| {
                    let bb_area = (bb.width() as f64) * (bb.height() as f64);
                    let loop_area = (area2 as f64) * 0.5;
                    if loop_area > 0.0 {
                        (bb_area / loop_area).clamp(0.0, 1.0)
                    } else {
                        0.0
                    }
                });
                (cov, tightness, in_bb)
            }
            _ => (0.0, 0.0, None),
        };

        scored.push(ScoredLoop {
            contour,
            ring,
            bbox,
            area2,
            covered_ratio,
            fill_tightness,
            inside_bbox,
        });
    }
    scored
}

fn select_best_outer_loop<'a>(
    scored: &'a [ScoredLoop],
    content: Option<&BoardContentSamples>,
) -> Option<(usize, &'a ScoredLoop)> {
    let valid_outer = |s: &ScoredLoop| s.area2 >= MIN_OUTER_AREA2_NM2;

    let Some(samples) = content.filter(|c| !c.is_empty()) else {
        // No copper/drill content: fall back to largest enclosed area >= 1 mm².
        return scored
            .iter()
            .enumerate()
            .filter(|(_, s)| valid_outer(s))
            .max_by_key(|(_, s)| s.area2);
    };
    let _ = samples;

    let eligible: Vec<(usize, &ScoredLoop)> = scored
        .iter()
        .enumerate()
        .filter(|(_, s)| valid_outer(s) && s.covered_ratio >= 0.50)
        .collect();

    if eligible.is_empty() {
        return None;
    }

    let max_cov = eligible
        .iter()
        .map(|(_, s)| s.covered_ratio)
        .fold(0.0_f64, f64::max);

    let top_tier: Vec<(usize, &ScoredLoop)> = eligible
        .into_iter()
        .filter(|(_, s)| s.covered_ratio >= 0.85 || s.covered_ratio >= max_cov - 0.05)
        .collect();

    top_tier
        .into_iter()
        .max_by(|(_, a), (_, b)| compare_outer_preference(a, b))
}

fn select_best_guessed_loop<'a>(
    scored: &'a [ScoredLoop],
    content: &BoardContentSamples,
) -> Option<&'a ScoredLoop> {
    let content_bb = content.content_bbox;
    let eligible: Vec<&ScoredLoop> = scored
        .iter()
        .filter(|s| {
            if s.area2 < MIN_OUTER_AREA2_NM2 || s.covered_ratio < 0.90 || s.fill_tightness < 0.35 {
                return false;
            }
            let Some(in_bb) = s.inside_bbox else {
                return false;
            };
            if let Some(cbb) = content_bb {
                let cbb_w = cbb.width() as f64;
                let cbb_h = cbb.height() as f64;
                let cbb_area = cbb_w * cbb_h;
                let loop_area = (s.area2 as f64) * 0.5;
                if cbb_area > 0.0 && loop_area < MIN_GUESSED_CONTENT_AREA_RATIO * cbb_area {
                    return false;
                }
                if cbb_w > 0.0 && (s.bbox.width() as f64) < MIN_GUESSED_CONTENT_SPAN_RATIO * cbb_w {
                    return false;
                }
                if cbb_h > 0.0 && (s.bbox.height() as f64) < MIN_GUESSED_CONTENT_SPAN_RATIO * cbb_h
                {
                    return false;
                }
            }
            let max_w = 1.5 * (in_bb.width().max(i128::from(MM_NM)) as f64);
            let max_h = 1.5 * (in_bb.height().max(i128::from(MM_NM)) as f64);
            (s.bbox.width() as f64) <= max_w && (s.bbox.height() as f64) <= max_h
        })
        .collect();

    eligible
        .into_iter()
        .max_by(|a, b| compare_outer_preference(a, b))
}

fn compare_outer_preference(a: &ScoredLoop, b: &ScoredLoop) -> std::cmp::Ordering {
    a.fill_tightness
        .total_cmp(&b.fill_tightness)
        .then_with(|| b.area2.cmp(&a.area2))
        .then_with(|| a.covered_ratio.total_cmp(&b.covered_ratio))
}

fn is_better_outer(candidate: &ScoredLoop, current: &ScoredLoop) -> bool {
    compare_outer_preference(candidate, current) == std::cmp::Ordering::Greater
}

fn collect_internal_cutouts(
    scored: &[ScoredLoop],
    outer_idx: usize,
    content: Option<&BoardContentSamples>,
) -> Vec<Contour> {
    let outer = &scored[outer_idx];
    let has_content = content.is_some_and(|c| !c.is_empty());
    let mut cutouts = Vec::new();
    for (idx, cand) in scored.iter().enumerate() {
        if idx == outer_idx || cand.area2 < MIN_CUTOUT_AREA2_NM2 || cand.area2 >= outer.area2 {
            continue;
        }
        if has_content && cand.covered_ratio >= 0.50 {
            continue;
        }
        if cand
            .ring
            .first()
            .is_some_and(|&pt| outer.bbox.contains_point(pt) && point_in_ring(pt, &outer.ring))
        {
            cutouts.push(cand.contour.clone());
        }
    }
    cutouts
}

fn merge_cutout_layers(
    profile: &mut BoardProfile,
    cutout_layers: &[&Layer],
    content: Option<&BoardContentSamples>,
) {
    if cutout_layers.is_empty() {
        return;
    }
    let outer_ring = linearize_contour(&profile.outer, DRC_ARC_TOL_NM);
    let outer_area2 = ring_signed_area2_i128(&outer_ring).abs();
    let has_content = content.is_some_and(|c| !c.is_empty());

    for cutout_layer in cutout_layers {
        let extracted = extract_loops_with_fallback(cutout_layer, true);
        let scored = score_candidate_loops(extracted.closed, content);
        for cand in scored {
            if cand.area2 < MIN_CUTOUT_AREA2_NM2 || cand.area2 >= outer_area2 {
                continue;
            }
            if has_content && cand.covered_ratio >= 0.50 {
                continue;
            }
            if cand
                .ring
                .first()
                .is_some_and(|&pt| point_in_ring(pt, &outer_ring))
            {
                profile.cutouts.push(cand.contour);
            }
        }
    }
}

fn collect_content_samples(
    primitives: &[Primitive],
    layer: &Layer,
    offset: PointNm,
    transform: ApertureTransform,
    is_copper: bool,
    samples: &mut Vec<PointNm>,
) {
    let xform = |p: PointNm| transform.apply_point_with_offset(p, offset);

    for prim in primitives {
        if is_copper && prim.polarity != Polarity::Dark {
            continue;
        }
        match &prim.kind {
            PrimitiveKind::DrillHit { center, .. } => {
                samples.push(xform(*center));
            }
            PrimitiveKind::DrillSlot { path, .. } => {
                for seg in path {
                    match *seg {
                        ContourSegment::Line { start, end }
                        | ContourSegment::Arc { start, end, .. } => {
                            samples.push(xform(start));
                            samples.push(xform(end));
                        }
                    }
                }
            }
            PrimitiveKind::Flash { position, .. } if is_copper => {
                samples.push(xform(*position));
            }
            PrimitiveKind::TraceSegment { start, end, .. } if is_copper => {
                let s = xform(*start);
                let e = xform(*end);
                samples.push(PointNm::new((s.x + e.x) / 2, (s.y + e.y) / 2));
            }
            PrimitiveKind::TraceArc { start, .. } if is_copper => {
                samples.push(xform(*start));
            }
            PrimitiveKind::Region { contours } if is_copper => {
                for c in contours {
                    if let Some(first) = c.segments.first() {
                        let p = match *first {
                            ContourSegment::Line { start, .. }
                            | ContourSegment::Arc { start, .. } => xform(start),
                        };
                        samples.push(p);
                    }
                }
            }
            PrimitiveKind::BlockInstance {
                block_id,
                offset: b_off,
                transform: b_xf,
                ..
            } => {
                if let Some(block) = layer.blocks.get(block_id.0 as usize) {
                    collect_content_samples(
                        &block.primitives,
                        layer,
                        xform(*b_off),
                        transform.compose(*b_xf),
                        is_copper,
                        samples,
                    );
                }
            }
            _ => {}
        }
    }
}

fn contour_abs_area2(c: &Contour) -> i128 {
    let ring = linearize_contour(c, DRC_ARC_TOL_NM);
    ring_signed_area2_i128(&ring).abs()
}

#[cfg(test)]
mod tests {
    use super::*;
    use pcb_ir::{
        ApertureId, CapStyle, CopperSide, DrillLayerKind, LayerId, LayerSpan, MetaId, Side,
    };

    fn push_rect_strokes(layer: &mut Layer, x0_mm: i64, y0_mm: i64, x1_mm: i64, y1_mm: i64) {
        let pts = [
            PointNm::new(x0_mm * MM_NM, y0_mm * MM_NM),
            PointNm::new(x1_mm * MM_NM, y0_mm * MM_NM),
            PointNm::new(x1_mm * MM_NM, y1_mm * MM_NM),
            PointNm::new(x0_mm * MM_NM, y1_mm * MM_NM),
        ];
        for i in 0..4 {
            layer.primitives.push(Primitive {
                polarity: Polarity::Dark,
                draw_order: layer.primitives.len() as u32,
                meta_id: MetaId::NONE,
                kind: PrimitiveKind::TraceSegment {
                    start: pts[i],
                    end: pts[(i + 1) % 4],
                    width_nm: 100_000,
                    cap_style: CapStyle::Round,
                },
            });
        }
    }

    fn make_copper_and_drill_layers(
        x0_mm: i64,
        y0_mm: i64,
        x1_mm: i64,
        y1_mm: i64,
    ) -> (Layer, Layer) {
        let mut copper = Layer::new(
            LayerId(1),
            "Top.GTL".into(),
            "Top.GTL".into(),
            LayerRole::Copper {
                index: 1,
                side: CopperSide::Top,
                kind: None,
            },
        );
        for gx in 1..=5 {
            for gy in 1..=5 {
                let x = x0_mm + (x1_mm - x0_mm) * gx / 6;
                let y = y0_mm + (y1_mm - y0_mm) * gy / 6;
                copper.primitives.push(Primitive {
                    polarity: Polarity::Dark,
                    draw_order: copper.primitives.len() as u32,
                    meta_id: MetaId::NONE,
                    kind: PrimitiveKind::Flash {
                        aperture_id: ApertureId(0),
                        position: PointNm::new(x * MM_NM, y * MM_NM),
                        transform: ApertureTransform::IDENTITY,
                    },
                });
            }
        }
        let mut drill = Layer::new(
            LayerId(2),
            "Drill.TXT".into(),
            "Drill.TXT".into(),
            LayerRole::Drill {
                plated: true,
                mixed_plating: false,
                span: LayerSpan::ThroughHole,
                kind: DrillLayerKind::Drill,
            },
        );
        for (dx, dy) in [
            (x0_mm + 5, y0_mm + 5),
            (x1_mm - 5, y0_mm + 5),
            (x1_mm - 5, y1_mm - 5),
            (x0_mm + 5, y1_mm - 5),
        ] {
            drill.primitives.push(Primitive {
                polarity: Polarity::Dark,
                draw_order: drill.primitives.len() as u32,
                meta_id: MetaId::NONE,
                kind: PrimitiveKind::DrillHit {
                    center: PointNm::new(dx * MM_NM, dy * MM_NM),
                    finished_diameter_nm: 3_000_000,
                    plated: false,
                    span: LayerSpan::ThroughHole,
                    is_backdrill: false,
                    tool_number: Some(1),
                },
            });
        }
        (copper, drill)
    }

    #[test]
    fn reconstructs_closed_outer_and_cutout_from_unordered_strokes() {
        let mut layer = Layer::new(
            LayerId(0),
            "Outline".into(),
            "outline.gbr".into(),
            LayerRole::Outline { edge_plated: false },
        );
        let segs = [
            // Outer 100x50 mm (deliberately unordered & reversed)
            (PointNm::new(0, 0), PointNm::new(100 * MM_NM, 0)),
            (
                PointNm::new(100 * MM_NM, 50 * MM_NM),
                PointNm::new(100 * MM_NM, 0),
            ),
            (
                PointNm::new(0, 50 * MM_NM),
                PointNm::new(100 * MM_NM, 50 * MM_NM),
            ),
            (PointNm::new(0, 0), PointNm::new(0, 50 * MM_NM)),
            // Inner 10x10 mm cutout
            (
                PointNm::new(20 * MM_NM, 20 * MM_NM),
                PointNm::new(30 * MM_NM, 20 * MM_NM),
            ),
            (
                PointNm::new(30 * MM_NM, 20 * MM_NM),
                PointNm::new(30 * MM_NM, 30 * MM_NM),
            ),
            (
                PointNm::new(30 * MM_NM, 30 * MM_NM),
                PointNm::new(20 * MM_NM, 30 * MM_NM),
            ),
            (
                PointNm::new(20 * MM_NM, 30 * MM_NM),
                PointNm::new(20 * MM_NM, 20 * MM_NM),
            ),
        ];
        for (i, (s, e)) in segs.into_iter().enumerate() {
            layer.primitives.push(Primitive {
                polarity: Polarity::Dark,
                draw_order: i as u32,
                meta_id: MetaId::NONE,
                kind: PrimitiveKind::TraceSegment {
                    start: s,
                    end: e,
                    width_nm: 0,
                    cap_style: CapStyle::Round,
                },
            });
        }
        let mut warnings = Vec::new();
        let prof = reconstruct_board_profile(&layer, &mut warnings).expect("profile");
        assert!(prof.is_closed);
        assert!(warnings.is_empty());
        assert_eq!(prof.outer.segments.len(), 4);
        assert_eq!(prof.cutouts.len(), 1);
    }

    #[test]
    fn ignores_exterior_vector_text_and_open_annotations_on_outline() {
        let mut layer = Layer::new(
            LayerId(0),
            "MCU103A.GM1".into(),
            "MCU103A.GM1".into(),
            LayerRole::Outline { edge_plated: false },
        );
        push_rect_strokes(&mut layer, 0, 0, 60, 40);
        // Closed 2x2 mm letter 'O' below the board (outside outer)
        push_rect_strokes(&mut layer, 5, -10, 7, -8);
        // Open vector text strokes below the board (letter 'L')
        for (s, e) in [
            (
                PointNm::new(10 * MM_NM, -8 * MM_NM),
                PointNm::new(10 * MM_NM, -10 * MM_NM),
            ),
            (
                PointNm::new(10 * MM_NM, -10 * MM_NM),
                PointNm::new(12 * MM_NM, -10 * MM_NM),
            ),
        ] {
            layer.primitives.push(Primitive {
                polarity: Polarity::Dark,
                draw_order: layer.primitives.len() as u32,
                meta_id: MetaId::NONE,
                kind: PrimitiveKind::TraceSegment {
                    start: s,
                    end: e,
                    width_nm: 100_000,
                    cap_style: CapStyle::Round,
                },
            });
        }
        let mut warnings = Vec::new();
        let prof = reconstruct_board_profile(&layer, &mut warnings).expect("profile");
        assert!(
            prof.is_closed,
            "valid outer loop must stay closed despite open text strokes"
        );
        assert_eq!(prof.outer.segments.len(), 4);
        assert!(
            prof.cutouts.is_empty(),
            "exterior closed letter 'O' must not become a cutout"
        );
        assert!(
            warnings.iter().all(|w| w.severity == WarningSeverity::Info),
            "stray open annotation strokes should be downgraded to Info: {warnings:?}"
        );
    }

    #[test]
    fn title_block_frame_loses_to_tighter_pcb_outline_and_excludes_exterior_legend() {
        let mut board = Board::new("title_block_test");
        let mut outline = Layer::new(
            LayerId(0),
            "Board.GM1".into(),
            "Board.GM1".into(),
            LayerRole::Outline { edge_plated: false },
        );
        // Huge 300x200 mm drawing sheet / title-block border surrounding the PCB
        push_rect_strokes(&mut outline, -50, -50, 250, 150);
        // Exterior 80x40 mm legend box inside drawing sheet but outside PCB
        push_rect_strokes(&mut outline, 150, -30, 230, 10);
        // Actual 100x60 mm PCB outline
        push_rect_strokes(&mut outline, 0, 0, 100, 60);
        // T-junction dimension witness line touching top edge of PCB
        outline.primitives.push(Primitive {
            polarity: Polarity::Dark,
            draw_order: outline.primitives.len() as u32,
            meta_id: MetaId::NONE,
            kind: PrimitiveKind::TraceSegment {
                start: PointNm::new(50 * MM_NM, 60 * MM_NM),
                end: PointNm::new(50 * MM_NM, 75 * MM_NM),
                width_nm: 100_000,
                cap_style: CapStyle::Round,
            },
        });

        let (copper, drill) = make_copper_and_drill_layers(0, 0, 100, 60);
        board.layers = vec![outline, copper, drill];

        let mut warnings = Vec::new();
        let prof = reconstruct_board_profile_for_board(&board, &mut warnings).expect("profile");
        assert_eq!(
            prof.source,
            ProfileSource::Auto {
                layer_name: Some("Board.GM1".into())
            }
        );
        let area2 = contour_abs_area2(&prof.outer);
        let expected_area2 = 2 * i128::from(100 * MM_NM) * i128::from(60 * MM_NM);
        assert_eq!(
            area2, expected_area2,
            "tight 100x60 PCB outline must beat 300x200 title-block frame"
        );
        assert!(
            prof.cutouts.is_empty(),
            "exterior legend box must not be treated as a cutout"
        );
    }

    #[test]
    fn cross_layer_fallback_guesses_outline_from_fab_or_silkscreen() {
        let mut board = Board::new("no_outline_layer");
        let mut fab = Layer::new(
            LayerId(0),
            "fab1.art".into(),
            "fab1.art".into(),
            LayerRole::Drawing(DrawingKind::Fabrication),
        );
        // 80x50 mm PCB outline inside fab drawing + exterior drill table box
        push_rect_strokes(&mut fab, 0, 0, 80, 50);
        push_rect_strokes(&mut fab, 100, 0, 160, 50);

        let mut silk = Layer::new(
            LayerId(3),
            "TopSilk.GTO".into(),
            "TopSilk.GTO".into(),
            LayerRole::Silkscreen {
                side: Side::Top,
                index: 1,
            },
        );
        push_rect_strokes(&mut silk, 0, 0, 80, 50);

        let (copper, drill) = make_copper_and_drill_layers(0, 0, 80, 50);
        board.layers = vec![fab, copper, drill, silk];

        let mut warnings = Vec::new();
        let prof =
            reconstruct_board_profile_for_board(&board, &mut warnings).expect("guessed profile");
        assert!(prof.is_guessed());
        assert_eq!(
            prof.source,
            ProfileSource::Guessed {
                layer_name: "fab1.art".into()
            }
        );
        assert_eq!(
            contour_abs_area2(&prof.outer),
            2 * i128::from(80 * MM_NM) * i128::from(50 * MM_NM)
        );
        assert!(
            warnings
                .iter()
                .any(|w| w.message.contains("guessed board outline from 'fab1.art'"))
        );
    }

    #[test]
    fn guessed_fallback_ignores_non_outline_interior_shapes_but_merges_cutout_layers() {
        let mut board = Board::new("guessed_no_spurious_cutouts");
        let mut silk = Layer::new(
            LayerId(0),
            "TopSilk.GTO".into(),
            "TopSilk.GTO".into(),
            LayerRole::Silkscreen {
                side: Side::Top,
                index: 1,
            },
        );
        // Outer 80x50 mm silkscreen board border
        push_rect_strokes(&mut silk, 0, 0, 80, 50);
        // Interior closed silkscreen shapes (e.g. component courtyard box + vector letter 'O')
        push_rect_strokes(&mut silk, 10, 10, 22, 20);
        push_rect_strokes(&mut silk, 55, 30, 59, 34);

        let mut cutout = Layer::new(
            LayerId(3),
            "BoardCutout.GKO".into(),
            "BoardCutout.GKO".into(),
            LayerRole::Cutout,
        );
        // Dedicated 8x6 mm mechanical cutout inside the board
        push_rect_strokes(&mut cutout, 35, 20, 43, 26);

        let (copper, drill) = make_copper_and_drill_layers(0, 0, 80, 50);
        board.layers = vec![silk, copper, drill, cutout];

        let mut warnings = Vec::new();
        let prof =
            reconstruct_board_profile_for_board(&board, &mut warnings).expect("guessed profile");
        assert!(prof.is_guessed());
        assert_eq!(
            prof.source,
            ProfileSource::Guessed {
                layer_name: "TopSilk.GTO".into()
            }
        );
        assert_eq!(
            contour_abs_area2(&prof.outer),
            2 * i128::from(80 * MM_NM) * i128::from(50 * MM_NM)
        );
        // Only the dedicated LayerRole::Cutout loop should appear, never silkscreen boxes/letters.
        assert_eq!(
            prof.cutouts.len(),
            1,
            "interior silkscreen shapes must not become cutouts, while dedicated Cutout layers are preserved"
        );
        assert_eq!(
            contour_abs_area2(&prof.cutouts[0]),
            2 * i128::from(8 * MM_NM) * i128::from(6 * MM_NM)
        );
    }

    #[test]
    fn outline_stroke_width_fallback_closes_wide_stroke_endpoint_gaps() {
        let mut board = Board::new("wide_stroke_outline_gaps");
        let mut outline = Layer::new(
            LayerId(0),
            "Board.GML".into(),
            "Board.GML".into(),
            LayerRole::Outline { edge_plated: false },
        );
        // 60x40 mm outline drawn with 203 µm (8 mil) stroke and 250 µm endpoint gaps at each corner
        // (> 50 µm standard fallback, but <= min(1.5 * 203 µm, 350 µm) = 304.5 µm).
        let gap = 250_000_i64;
        let width_nm = 203_000_i64;
        let segs = [
            (PointNm::new(gap, 0), PointNm::new(60 * MM_NM, 0)),
            (
                PointNm::new(60 * MM_NM, gap),
                PointNm::new(60 * MM_NM, 40 * MM_NM),
            ),
            (
                PointNm::new(60 * MM_NM - gap, 40 * MM_NM),
                PointNm::new(0, 40 * MM_NM),
            ),
            (PointNm::new(0, 40 * MM_NM - gap), PointNm::new(0, 0)),
        ];
        for (i, (start, end)) in segs.into_iter().enumerate() {
            outline.primitives.push(Primitive {
                polarity: Polarity::Dark,
                draw_order: i as u32,
                meta_id: MetaId::NONE,
                kind: PrimitiveKind::TraceSegment {
                    start,
                    end,
                    width_nm,
                    cap_style: CapStyle::Round,
                },
            });
        }

        let (copper, drill) = make_copper_and_drill_layers(0, 0, 60, 40);
        board.layers = vec![outline, copper, drill];

        let mut warnings = Vec::new();
        let prof = reconstruct_board_profile_for_board(&board, &mut warnings)
            .expect("stroke-width fallback should close 250 µm gaps on 203 µm outline");
        assert!(prof.is_closed);
        assert_eq!(
            prof.source,
            ProfileSource::Auto {
                layer_name: Some("Board.GML".into())
            }
        );
        assert_eq!(prof.outer.segments.len(), 4);
    }

    #[test]
    fn guessed_fallback_rejects_tiny_degenerate_sliver_loop() {
        let mut board = Board::new("degenerate_sliver_guess");
        let mut copper = Layer::new(
            LayerId(1),
            "Bottom.GBL".into(),
            "Bottom.GBL".into(),
            LayerRole::Copper {
                index: 2,
                side: CopperSide::Bottom,
                kind: None,
            },
        );
        // Tiny 4x4 mm closed trace loop near the origin containing a dense cluster of pads,
        // while the actual board copper spans 100x80 mm.
        push_rect_strokes(&mut copper, 0, 0, 4, 4);
        for i in 0..20 {
            let x = 1_000_000 + (i % 5) * 400_000;
            let y = 1_000_000 + (i / 5) * 400_000;
            copper.primitives.push(Primitive {
                polarity: Polarity::Dark,
                draw_order: copper.primitives.len() as u32,
                meta_id: MetaId::NONE,
                kind: PrimitiveKind::Flash {
                    aperture_id: ApertureId(0),
                    position: PointNm::new(x, y),
                    transform: ApertureTransform::IDENTITY,
                },
            });
        }
        // One distant copper pad establishing the 100x80 mm board content bbox.
        copper.primitives.push(Primitive {
            polarity: Polarity::Dark,
            draw_order: copper.primitives.len() as u32,
            meta_id: MetaId::NONE,
            kind: PrimitiveKind::Flash {
                aperture_id: ApertureId(0),
                position: PointNm::new(100 * MM_NM, 80 * MM_NM),
                transform: ApertureTransform::IDENTITY,
            },
        });

        board.layers = vec![copper];

        let mut warnings = Vec::new();
        let prof = reconstruct_board_profile_for_board(&board, &mut warnings);
        assert!(
            prof.is_none(),
            "tiny 4x4 mm sliver loop on a 100x80 mm copper bbox must be rejected: {prof:?}"
        );
    }

    #[test]
    fn mcu103a_gm1_reconstructs_closed_outline_without_text_cutouts() {
        let zip_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../reference/samples/packages/TI_ALTIUM_GERBER_NCDRILL_LAUNCHXL-F280039C_SPRR445.zip");
        if !zip_path.exists() {
            return;
        }
        let plan = crate::stage_paths(&[zip_path]).expect("stage MCU103A package");
        let board = crate::import_plan(&plan).expect("import MCU103A package");
        let prof = board.profile.as_ref().expect("MCU103A board profile");
        assert!(prof.is_closed, "MCU103A.GM1 outer profile must be closed");
        assert_eq!(
            prof.outer.segments.len(),
            20,
            "MCU103A USB-notched outline has 20 segments"
        );
        assert!(
            prof.cutouts.is_empty(),
            "vector text letters outside MCU103A must not be cutouts"
        );
        assert!(
            board.layers.iter().any(|l| l.name == "MCU103A.GM1"),
            "layer display name should include extension"
        );
    }

    #[test]
    fn reference_tida_010216_picks_tight_board_outline_over_frame() {
        let zip_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(
            "../../reference/samples/packages/TI_ALTIUM_GERBER_NCDRILL_TIDA-010216_TIDCGB3.zip",
        );
        if !zip_path.exists() {
            return;
        }
        let plan = crate::stage_paths(&[zip_path]).expect("stage TIDA-010216");
        let board = crate::import_plan(&plan).expect("import TIDA-010216");
        let prof = board
            .profile
            .as_ref()
            .expect("TIDA-010216 should reconstruct a board profile");
        assert!(prof.is_closed);
        let ring = linearize_contour(&prof.outer, DRC_ARC_TOL_NM);
        let mut bb = BBoxNm::from_point(ring[0]);
        for &pt in &ring[1..] {
            bb = bb.expand_point(pt);
        }
        let w_mm = bb.width() as f64 / MM_NM as f64;
        let h_mm = bb.height() as f64 / MM_NM as f64;
        // TIDA-010216 PCB is ~185x125 mm (much smaller than an A3/A4 title-block frame).
        assert!(
            w_mm > 50.0 && w_mm < 300.0 && h_mm > 50.0 && h_mm < 250.0,
            "unexpected TIDA-010216 outline size: {w_mm:.1} x {h_mm:.1} mm (source: {})",
            prof.source_label()
        );
    }

    #[test]
    fn reference_ev_adf4371sd2z_guesses_outline_from_fab_layer() {
        let zip_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../reference/samples/packages/ADI_ALLEGRO_GERBER_NCDRILL_ev-adf4371sd2z_gerbers.zip");
        if !zip_path.exists() {
            return;
        }
        let plan = crate::stage_paths(&[zip_path]).expect("stage ev-adf4371sd2z");
        let board = crate::import_plan(&plan).expect("import ev-adf4371sd2z");
        let prof = board
            .profile
            .as_ref()
            .expect("ev-adf4371sd2z should reconstruct/guess a board profile");
        assert!(prof.is_closed);
        assert!(
            prof.is_guessed(),
            "ev-adf4371sd2z has no dedicated outline layer"
        );
        let ring = linearize_contour(&prof.outer, DRC_ARC_TOL_NM);
        let mut bb = BBoxNm::from_point(ring[0]);
        for &pt in &ring[1..] {
            bb = bb.expand_point(pt);
        }
        let w_mm = bb.width() as f64 / MM_NM as f64;
        let h_mm = bb.height() as f64 / MM_NM as f64;
        assert!(
            w_mm > 20.0 && w_mm < 250.0 && h_mm > 20.0 && h_mm < 250.0,
            "unexpected ev-adf4371sd2z outline size: {w_mm:.1} x {h_mm:.1} mm (source: {})",
            prof.source_label()
        );
    }
}
