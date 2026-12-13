//! Board profile (`BoardProfile`) contour reconstruction from `Outline` layer geometry.

use pcb_geom::{DRC_ARC_TOL_NM, linearize_contour, point_in_ring, ring_signed_area2_i128};
use pcb_ir::{
    ApertureTransform, BoardProfile, Contour, ContourSegment, Layer, ParseWarning, PointNm,
    Primitive, PrimitiveKind, WarningCategory, WarningSeverity,
};

/// Primary endpoint snap tolerance when chaining `D01` outline strokes (`5 µm`).
const PROFILE_SNAP_TOL_NM: i64 = 5_000;
/// Fallback snap tolerance (`50 µm`) when rounding between metric/imperial leaves tiny gaps.
const PROFILE_FALLBACK_SNAP_TOL_NM: i64 = 50_000;
/// Minimum enclosed area (`1 mm²` in `2*area` units = `2 * 10^12 nm²`) so stray vector text
/// letters like `'o'` or `'O'` on an outline layer are never mistaken for the board profile.
const MIN_OUTER_AREA2_NM2: i128 = 2_000_000_000_000;

/// Reconstruct a closed outer profile + internal cutouts from an `Outline` layer.
pub fn reconstruct_board_profile(
    outline_layer: &Layer,
    warnings: &mut Vec<ParseWarning>,
) -> Option<BoardProfile> {
    let mut region_contours: Vec<Contour> = Vec::new();
    let mut loose_segments: Vec<ContourSegment> = Vec::new();

    collect_outline_geometry(
        &outline_layer.primitives,
        outline_layer,
        PointNm::ZERO,
        ApertureTransform::IDENTITY,
        &mut region_contours,
        &mut loose_segments,
    );

    let mut closed_loops: Vec<Contour> = Vec::new();
    for c in region_contours {
        if !c.segments.is_empty() {
            closed_loops.push(c);
        }
    }

    let mut open_chains = 0usize;
    let mut first_open_endpoint: Option<PointNm> = None;
    if !loose_segments.is_empty() {
        let (chained_closed, open_count, open_pt) =
            chain_segments_into_loops(loose_segments.clone(), PROFILE_SNAP_TOL_NM);
        if chained_closed
            .iter()
            .any(|c| contour_abs_area(c) >= MIN_OUTER_AREA2_NM2)
        {
            closed_loops.extend(chained_closed);
            open_chains = open_count;
            first_open_endpoint = open_pt;
        } else {
            // Retry with a slightly looser 50 µm snap tolerance for imperial/metric rounding gaps
            let (fallback_closed, fallback_open, fallback_pt) =
                chain_segments_into_loops(loose_segments, PROFILE_FALLBACK_SNAP_TOL_NM);
            if !fallback_closed.is_empty() {
                closed_loops.extend(fallback_closed);
                open_chains = fallback_open;
                first_open_endpoint = fallback_pt;
            } else {
                closed_loops.extend(chained_closed);
                open_chains = open_count;
                first_open_endpoint = open_pt;
            }
        }
    }

    if closed_loops.is_empty() {
        if open_chains > 0 {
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
        return None;
    }

    // Sort loops by descending absolute enclosed area so the largest loop is `outer`
    closed_loops.sort_by_cached_key(|c| std::cmp::Reverse(contour_abs_area(c)));

    // Reject if even the largest closed loop is tiny (e.g. only vector text letters like 'O')
    if contour_abs_area(&closed_loops[0]) < MIN_OUTER_AREA2_NM2 {
        return None;
    }

    let mut iter = closed_loops.into_iter();
    let outer = iter.next().unwrap();
    let outer_ring = linearize_contour(&outer, DRC_ARC_TOL_NM);

    // Only keep secondary closed loops that actually lie INSIDE `outer` as board cutouts.
    // This filters out closed vector text letters (e.g. 'o'/'O' in "M1 Board Outline" below the board)
    // and title-block frames outside the board.
    let cutouts: Vec<Contour> = iter
        .filter(|c| {
            let ring = linearize_contour(c, DRC_ARC_TOL_NM);
            ring.first()
                .is_some_and(|&pt| point_in_ring(pt, &outer_ring))
        })
        .collect();

    // `outer` itself is watertight closed even if the outline layer also contains stray open
    // annotations (e.g. "M1 Board Outline" vector text or dimension lines).
    let is_closed = true;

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

    Some(BoardProfile {
        outer,
        cutouts,
        is_closed,
    })
}

/// Reconstruct a closed outer profile from `outline_layer`, then merge any closed loops
/// from dedicated `LayerRole::Cutout` layers that lie strictly inside `outer` into
/// `BoardProfile::cutouts`. Never allows a `Cutout` or `KeepOut` layer to overwrite `outer`.
pub fn reconstruct_board_profile_with_cutouts(
    outline_layer: &Layer,
    cutout_layers: &[&Layer],
    warnings: &mut Vec<ParseWarning>,
) -> Option<BoardProfile> {
    let mut profile = reconstruct_board_profile(outline_layer, warnings)?;
    if cutout_layers.is_empty() {
        return Some(profile);
    }
    let outer_ring = linearize_contour(&profile.outer, DRC_ARC_TOL_NM);
    for cutout_layer in cutout_layers {
        let mut region_contours = Vec::new();
        let mut loose_segments = Vec::new();
        collect_outline_geometry(
            &cutout_layer.primitives,
            cutout_layer,
            PointNm::ZERO,
            ApertureTransform::IDENTITY,
            &mut region_contours,
            &mut loose_segments,
        );
        let mut closed_loops: Vec<Contour> = region_contours
            .into_iter()
            .filter(|c| !c.segments.is_empty())
            .collect();
        if !loose_segments.is_empty() {
            let (chained, _, _) =
                chain_segments_into_loops(loose_segments.clone(), PROFILE_SNAP_TOL_NM);
            if !chained.is_empty() {
                closed_loops.extend(chained);
            } else {
                let (fallback, _, _) =
                    chain_segments_into_loops(loose_segments, PROFILE_FALLBACK_SNAP_TOL_NM);
                closed_loops.extend(fallback);
            }
        }
        for c in closed_loops {
            let ring = linearize_contour(&c, DRC_ARC_TOL_NM);
            if ring
                .first()
                .is_some_and(|&pt| point_in_ring(pt, &outer_ring))
            {
                profile.cutouts.push(c);
            }
        }
    }
    Some(profile)
}

fn collect_outline_geometry(
    primitives: &[Primitive],
    layer: &Layer,
    offset: PointNm,
    transform: ApertureTransform,
    regions: &mut Vec<Contour>,
    segments: &mut Vec<ContourSegment>,
) {
    let xform = |p: PointNm| transform.apply_point_with_offset(p, offset);
    let flip = transform.is_odd_mirror();

    for prim in primitives {
        match &prim.kind {
            PrimitiveKind::TraceSegment { start, end, .. } => {
                let s = xform(*start);
                let e = xform(*end);
                if s != e {
                    segments.push(ContourSegment::Line { start: s, end: e });
                }
            }
            PrimitiveKind::TraceArc {
                start,
                end,
                center,
                clockwise,
                full_circle,
                ..
            } => {
                let seg = ContourSegment::Arc {
                    start: xform(*start),
                    end: xform(*end),
                    center: xform(*center),
                    clockwise: if flip { !*clockwise } else { *clockwise },
                    full_circle: *full_circle,
                };
                if *full_circle {
                    regions.push(Contour {
                        segments: vec![seg],
                    });
                } else {
                    segments.push(seg);
                }
            }
            PrimitiveKind::Region { contours } => {
                for c in contours {
                    let xformed = Contour {
                        segments: c
                            .segments
                            .iter()
                            .map(|seg| match *seg {
                                ContourSegment::Line { start, end } => ContourSegment::Line {
                                    start: xform(start),
                                    end: xform(end),
                                },
                                ContourSegment::Arc {
                                    start,
                                    end,
                                    center,
                                    clockwise,
                                    full_circle,
                                } => ContourSegment::Arc {
                                    start: xform(start),
                                    end: xform(end),
                                    center: xform(center),
                                    clockwise: if flip { !clockwise } else { clockwise },
                                    full_circle,
                                },
                            })
                            .collect(),
                    };
                    regions.push(xformed);
                }
            }
            PrimitiveKind::BlockInstance {
                block_id,
                offset: b_off,
                transform: b_xf,
                ..
            } => {
                if let Some(block) = layer.blocks.get(block_id.0 as usize) {
                    collect_outline_geometry(
                        &block.primitives,
                        layer,
                        xform(*b_off),
                        transform.compose(*b_xf),
                        regions,
                        segments,
                    );
                }
            }
            _ => {}
        }
    }
}

fn chain_segments_into_loops(
    mut segs: Vec<ContourSegment>,
    snap_tol_nm: i64,
) -> (Vec<Contour>, usize, Option<PointNm>) {
    let tol_sq = i128::from(snap_tol_nm) * i128::from(snap_tol_nm);
    let mut used = vec![false; segs.len()];
    let mut closed = Vec::new();
    let mut open_count = 0usize;
    let mut first_open_endpoint: Option<PointNm> = None;

    for start_idx in 0..segs.len() {
        if used[start_idx] {
            continue;
        }
        used[start_idx] = true;
        let first = segs[start_idx];
        let chain_start = seg_start(first);
        let mut chain_end = seg_end(first);
        let mut chain = vec![first];

        loop {
            if chain.len() >= 2 && chain_end.dist_sq(chain_start) <= tol_sq {
                // Snap final endpoint to chain_start for watertight closure
                if chain_end != chain_start {
                    set_seg_end(chain.last_mut().unwrap(), chain_start);
                }
                closed.push(Contour { segments: chain });
                break;
            }

            // Find closest unused segment whose start or end matches `chain_end`
            let mut best_match: Option<(usize, bool, i128)> = None;
            for (i, &seg) in segs.iter().enumerate() {
                if used[i] {
                    continue;
                }
                let ds = chain_end.dist_sq(seg_start(seg));
                if ds <= tol_sq && best_match.is_none_or(|(_, _, bd)| ds < bd) {
                    best_match = Some((i, false, ds));
                }
                let de = chain_end.dist_sq(seg_end(seg));
                if de <= tol_sq && best_match.is_none_or(|(_, _, bd)| de < bd) {
                    best_match = Some((i, true, de));
                }
            }

            if let Some((idx, reversed, _)) = best_match {
                used[idx] = true;
                let mut next = segs[idx];
                if reversed {
                    next = reverse_segment(next);
                }
                set_seg_start(&mut next, chain_end);
                chain_end = seg_end(next);
                chain.push(next);
            } else {
                // Could not close this chain
                open_count += 1;
                if first_open_endpoint.is_none() {
                    first_open_endpoint = Some(chain_end);
                }
                break;
            }
        }
    }

    // Silence unused-mut lint on segs
    segs.clear();
    (closed, open_count, first_open_endpoint)
}

fn seg_start(s: ContourSegment) -> PointNm {
    match s {
        ContourSegment::Line { start, .. } | ContourSegment::Arc { start, .. } => start,
    }
}

fn seg_end(s: ContourSegment) -> PointNm {
    match s {
        ContourSegment::Line { end, .. } | ContourSegment::Arc { end, .. } => end,
    }
}

fn set_seg_start(s: &mut ContourSegment, p: PointNm) {
    match s {
        ContourSegment::Line { start, .. } | ContourSegment::Arc { start, .. } => *start = p,
    }
}

fn set_seg_end(s: &mut ContourSegment, p: PointNm) {
    match s {
        ContourSegment::Line { end, .. } | ContourSegment::Arc { end, .. } => *end = p,
    }
}

fn reverse_segment(s: ContourSegment) -> ContourSegment {
    match s {
        ContourSegment::Line { start, end } => ContourSegment::Line {
            start: end,
            end: start,
        },
        ContourSegment::Arc {
            start,
            end,
            center,
            clockwise,
            full_circle,
        } => ContourSegment::Arc {
            start: end,
            end: start,
            center,
            clockwise: !clockwise,
            full_circle,
        },
    }
}

fn contour_abs_area(c: &Contour) -> i128 {
    let ring = linearize_contour(c, DRC_ARC_TOL_NM);
    ring_signed_area2_i128(&ring).abs()
}

#[cfg(test)]
mod tests {
    use super::*;
    use pcb_ir::{CapStyle, LayerId, LayerRole, MM_NM, MetaId, Polarity};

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
        let segs = [
            // Closed 60x40 mm board outline
            (PointNm::new(0, 0), PointNm::new(60 * MM_NM, 0)),
            (
                PointNm::new(60 * MM_NM, 0),
                PointNm::new(60 * MM_NM, 40 * MM_NM),
            ),
            (
                PointNm::new(60 * MM_NM, 40 * MM_NM),
                PointNm::new(0, 40 * MM_NM),
            ),
            (PointNm::new(0, 40 * MM_NM), PointNm::new(0, 0)),
            // Closed 2x2 mm letter 'O' below the board (outside outer)
            (
                PointNm::new(5 * MM_NM, -10 * MM_NM),
                PointNm::new(7 * MM_NM, -10 * MM_NM),
            ),
            (
                PointNm::new(7 * MM_NM, -10 * MM_NM),
                PointNm::new(7 * MM_NM, -8 * MM_NM),
            ),
            (
                PointNm::new(7 * MM_NM, -8 * MM_NM),
                PointNm::new(5 * MM_NM, -8 * MM_NM),
            ),
            (
                PointNm::new(5 * MM_NM, -8 * MM_NM),
                PointNm::new(5 * MM_NM, -10 * MM_NM),
            ),
            // Open vector text strokes below the board (letter 'L')
            (
                PointNm::new(10 * MM_NM, -8 * MM_NM),
                PointNm::new(10 * MM_NM, -10 * MM_NM),
            ),
            (
                PointNm::new(10 * MM_NM, -10 * MM_NM),
                PointNm::new(12 * MM_NM, -10 * MM_NM),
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
}
