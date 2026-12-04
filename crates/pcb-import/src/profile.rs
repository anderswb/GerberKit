//! Board profile (`BoardProfile`) contour reconstruction from `Outline` layer geometry.

use pcb_geom::{DRC_ARC_TOL_NM, linearize_contour, ring_signed_area2_i128};
use pcb_ir::{
    ApertureTransform, BoardProfile, Contour, ContourSegment, Layer, ParseWarning, PointNm,
    Primitive, PrimitiveKind, WarningCategory, WarningSeverity,
};

/// Maximum endpoint snap tolerance when chaining `D01` outline strokes (`5 µm`).
const PROFILE_SNAP_TOL_NM: i64 = 5_000;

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
    if !loose_segments.is_empty() {
        let (chained_closed, open_count) = chain_segments_into_loops(loose_segments);
        closed_loops.extend(chained_closed);
        open_chains = open_count;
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
                location_nm: None,
            });
        }
        return None;
    }

    // Sort loops by descending absolute enclosed area so the largest loop is `outer`
    closed_loops.sort_by(|a, b| {
        let area_a = contour_abs_area(a);
        let area_b = contour_abs_area(b);
        area_b.cmp(&area_a)
    });

    let mut iter = closed_loops.into_iter();
    let outer = iter.next().unwrap();
    let cutouts: Vec<Contour> = iter.collect();
    let is_closed = open_chains == 0;

    if !is_closed {
        warnings.push(ParseWarning {
            file: outline_layer.source_filename.clone(),
            line: None,
            severity: WarningSeverity::Warning,
            category: WarningCategory::ProfileGap,
            message: format!(
                "Board outline contains {open_chains} unclosed gap(s) outside the reconstructed profile"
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

fn chain_segments_into_loops(mut segs: Vec<ContourSegment>) -> (Vec<Contour>, usize) {
    let tol_sq = i128::from(PROFILE_SNAP_TOL_NM) * i128::from(PROFILE_SNAP_TOL_NM);
    let mut used = vec![false; segs.len()];
    let mut closed = Vec::new();
    let mut open_count = 0usize;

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
                break;
            }
        }
    }

    // Silence unused-mut lint on segs
    segs.clear();
    (closed, open_count)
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
    use pcb_ir::{CapStyle, LayerId, LayerRole, MetaId, Polarity, MM_NM};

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
            (PointNm::new(100 * MM_NM, 50 * MM_NM), PointNm::new(100 * MM_NM, 0)),
            (PointNm::new(0, 50 * MM_NM), PointNm::new(100 * MM_NM, 50 * MM_NM)),
            (PointNm::new(0, 0), PointNm::new(0, 50 * MM_NM)),
            // Inner 10x10 mm cutout
            (PointNm::new(20 * MM_NM, 20 * MM_NM), PointNm::new(30 * MM_NM, 20 * MM_NM)),
            (PointNm::new(30 * MM_NM, 20 * MM_NM), PointNm::new(30 * MM_NM, 30 * MM_NM)),
            (PointNm::new(30 * MM_NM, 30 * MM_NM), PointNm::new(20 * MM_NM, 30 * MM_NM)),
            (PointNm::new(20 * MM_NM, 30 * MM_NM), PointNm::new(20 * MM_NM, 20 * MM_NM)),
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
}
