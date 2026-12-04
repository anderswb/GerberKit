//! Magnetic anchor snapping for the point-to-point measurement ruler.

use pcb_ir::{
    ApertureTransform, BBoxNm, BoardProfile, Contour, ContourSegment, Layer, LayerId, PointNm,
    Primitive, PrimitiveKind,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SnapKind {
    PadCenter,
    DrillCenter,
    SlotCenter,
    TraceEndpoint,
    ArcCenter,
    ProfileVertex,
    Grid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SnapTarget {
    pub point: PointNm,
    pub kind: SnapKind,
    pub layer_id: Option<LayerId>,
}

/// Find the nearest magnetic snap anchor across visible `layers` and optional `profile`
/// within `max_radius_nm` of `cursor`.
pub fn find_nearest_snap(
    layers: &[Layer],
    profile: Option<&BoardProfile>,
    cursor: PointNm,
    max_radius_nm: i64,
) -> Option<SnapTarget> {
    let radius = max_radius_nm.max(0);
    let max_dist_sq = i128::from(radius) * i128::from(radius);
    let query_bbox = BBoxNm::from_point(cursor).expand_by(radius);

    let mut best: Option<(i128, SnapTarget)> = None;

    let mut consider = |point: PointNm, kind: SnapKind, layer_id: Option<LayerId>| {
        if !query_bbox.contains_point(point) {
            return;
        }
        let d2 = cursor.dist_sq(point);
        if d2 <= max_dist_sq {
            let replace = match best {
                None => true,
                Some((best_d2, best_t)) => {
                    d2 < best_d2 || (d2 == best_d2 && snap_priority(kind) < snap_priority(best_t.kind))
                }
            };
            if replace {
                best = Some((
                    d2,
                    SnapTarget {
                        point,
                        kind,
                        layer_id,
                    },
                ));
            }
        }
    };

    for layer in layers {
        if !layer.display.visible {
            continue;
        }
        if let Some(lb) = layer.bbox
            && (lb.max.x < query_bbox.min.x
                || lb.min.x > query_bbox.max.x
                || lb.max.y < query_bbox.min.y
                || lb.min.y > query_bbox.max.y)
        {
            continue;
        }
        visit_primitives_for_snap(
            &layer.primitives,
            layer,
            PointNm::ZERO,
            ApertureTransform::IDENTITY,
            &mut |pt, kind| consider(pt, kind, Some(layer.id)),
        );
    }

    if let Some(prof) = profile {
        visit_contour_vertices(&prof.outer, &mut |pt| {
            consider(pt, SnapKind::ProfileVertex, None)
        });
        for cutout in &prof.cutouts {
            visit_contour_vertices(cutout, &mut |pt| {
                consider(pt, SnapKind::ProfileVertex, None)
            });
        }
    }

    best.map(|(_, target)| target)
}

fn snap_priority(kind: SnapKind) -> u8 {
    match kind {
        SnapKind::DrillCenter => 0,
        SnapKind::PadCenter => 1,
        SnapKind::SlotCenter => 2,
        SnapKind::TraceEndpoint => 3,
        SnapKind::ArcCenter => 4,
        SnapKind::ProfileVertex => 5,
        SnapKind::Grid => 6,
    }
}

fn visit_contour_vertices(contour: &Contour, cb: &mut impl FnMut(PointNm)) {
    for seg in &contour.segments {
        match *seg {
            ContourSegment::Line { start, end }
            | ContourSegment::Arc { start, end, .. } => {
                cb(start);
                cb(end);
            }
        }
    }
}

fn visit_primitives_for_snap(
    primitives: &[Primitive],
    layer: &Layer,
    offset: PointNm,
    transform: ApertureTransform,
    cb: &mut impl FnMut(PointNm, SnapKind),
) {
    let xform = |p: PointNm| transform.apply_point_with_offset(p, offset);
    for prim in primitives {
        match &prim.kind {
            PrimitiveKind::Flash { position, .. } => {
                cb(xform(*position), SnapKind::PadCenter);
            }
            PrimitiveKind::TraceSegment { start, end, .. } => {
                cb(xform(*start), SnapKind::TraceEndpoint);
                cb(xform(*end), SnapKind::TraceEndpoint);
            }
            PrimitiveKind::TraceArc {
                start, end, center, ..
            } => {
                cb(xform(*start), SnapKind::TraceEndpoint);
                cb(xform(*end), SnapKind::TraceEndpoint);
                cb(xform(*center), SnapKind::ArcCenter);
            }
            PrimitiveKind::DrillHit { center, .. } => {
                cb(xform(*center), SnapKind::DrillCenter);
            }
            PrimitiveKind::DrillSlot { path, .. } => {
                if let (Some(first), Some(last)) = (path.first(), path.last()) {
                    let s = match *first {
                        ContourSegment::Line { start, .. } | ContourSegment::Arc { start, .. } => {
                            start
                        }
                    };
                    let e = match *last {
                        ContourSegment::Line { end, .. } | ContourSegment::Arc { end, .. } => end,
                    };
                    let mid = PointNm::new(
                        ((i128::from(s.x) + i128::from(e.x)) / 2) as i64,
                        ((i128::from(s.y) + i128::from(e.y)) / 2) as i64,
                    );
                    cb(xform(mid), SnapKind::SlotCenter);
                    cb(xform(s), SnapKind::TraceEndpoint);
                    cb(xform(e), SnapKind::TraceEndpoint);
                }
            }
            PrimitiveKind::BlockInstance {
                block_id,
                offset: b_off,
                transform: b_xf,
                ..
            } => {
                if let Some(block) = layer.blocks.get(block_id.0 as usize) {
                    let combined_off = xform(*b_off);
                    let combined_xf = transform.compose(*b_xf);
                    visit_primitives_for_snap(
                        &block.primitives,
                        layer,
                        combined_off,
                        combined_xf,
                        cb,
                    );
                }
            }
            PrimitiveKind::Region { .. } => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pcb_ir::{ApertureId, CopperSide, LayerRole, MetaId, Polarity, MM_NM};

    #[test]
    fn snaps_to_nearest_pad_center() {
        let mut layer = Layer::new(
            LayerId(0),
            "Top".into(),
            "top.gbr".into(),
            LayerRole::Copper {
                index: 1,
                side: CopperSide::Top,
                kind: None,
            },
        );
        layer.primitives.push(Primitive {
            polarity: Polarity::Dark,
            draw_order: 0,
            meta_id: MetaId::NONE,
            kind: PrimitiveKind::Flash {
                aperture_id: ApertureId(0),
                position: PointNm::new(10 * MM_NM, 20 * MM_NM),
                transform: ApertureTransform::IDENTITY,
            },
        });
        let hit = find_nearest_snap(
            &[layer],
            None,
            PointNm::new(10 * MM_NM + 200_000, 20 * MM_NM - 100_000),
            MM_NM,
        )
        .expect("should snap");
        assert_eq!(hit.kind, SnapKind::PadCenter);
        assert_eq!(hit.point, PointNm::new(10 * MM_NM, 20 * MM_NM));
    }
}
