//! Drill & rout hit/slot diff and tool histogram delta.

use std::collections::BTreeMap;

use pcb_ir::{Board, ContourSegment, LayerRole, LayerSpan, PointNm, PrimitiveKind};
use rstar::{AABB, RTree, RTreeObject};
use serde::{Deserialize, Serialize};

use crate::DiffConfig;
use crate::align::AlignmentOffset;

/// Classification of a drill/rout hit or slot difference between Old and New.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DrillChangeKind {
    Added,
    Removed,
    Resized { old_diam_nm: i64, new_diam_nm: i64 },
    PlatingOrSpanChanged,
}

/// Individual drill hit or slot difference entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DrillDiffItem {
    pub kind: DrillChangeKind,
    pub is_slot: bool,
    pub location_nm: PointNm,
    pub diameter_nm: i64,
    pub layer_a: Option<usize>,
    pub layer_b: Option<usize>,
}

/// Aggregated tool count delta grouped by `(diameter_nm, plated, span)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DrillToolDelta {
    pub diameter_nm: i64,
    pub plated: bool,
    pub span: LayerSpan,
    pub count_a: usize,
    pub count_b: usize,
}

/// Complete drill & rout diff summary between Old and New boards.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DrillDiffSummary {
    pub items: Vec<DrillDiffItem>,
    pub tool_deltas: Vec<DrillToolDelta>,
    pub added_count: usize,
    pub removed_count: usize,
    pub resized_count: usize,
    pub attribute_changed_count: usize,
}

#[derive(Debug, Clone)]
struct ExtractedHole {
    is_slot: bool,
    location: PointNm,
    diameter_nm: i64,
    plated: bool,
    span: LayerSpan,
    layer_idx: usize,
}

#[derive(Clone, Copy)]
struct IndexedHole {
    idx: usize,
    pt: [i64; 2],
}

impl RTreeObject for IndexedHole {
    type Envelope = AABB<[i64; 2]>;
    fn envelope(&self) -> Self::Envelope {
        AABB::from_point(self.pt)
    }
}

fn extract_holes(board: &Board, offset: AlignmentOffset) -> Vec<ExtractedHole> {
    let mut holes = Vec::new();
    for (layer_idx, layer) in board.layers.iter().enumerate() {
        if !matches!(layer.role, LayerRole::Drill { .. }) {
            continue;
        }
        for prim in &layer.primitives {
            match &prim.kind {
                PrimitiveKind::DrillHit {
                    center,
                    finished_diameter_nm,
                    plated,
                    span,
                    ..
                } => {
                    holes.push(ExtractedHole {
                        is_slot: false,
                        location: offset.apply(*center),
                        diameter_nm: *finished_diameter_nm,
                        plated: *plated,
                        span: *span,
                        layer_idx,
                    });
                }
                PrimitiveKind::DrillSlot {
                    path,
                    width_nm,
                    plated,
                    span,
                    ..
                } => {
                    let mid = slot_midpoint(path);
                    holes.push(ExtractedHole {
                        is_slot: true,
                        location: offset.apply(mid),
                        diameter_nm: *width_nm,
                        plated: *plated,
                        span: *span,
                        layer_idx,
                    });
                }
                _ => {}
            }
        }
    }
    holes
}

fn slot_midpoint(path: &[ContourSegment]) -> PointNm {
    let Some(first) = path.first() else {
        return PointNm::ZERO;
    };
    let start = match *first {
        ContourSegment::Line { start, .. } | ContourSegment::Arc { start, .. } => start,
    };
    let end = match *path.last().unwrap_or(first) {
        ContourSegment::Line { end, .. } | ContourSegment::Arc { end, .. } => end,
    };
    PointNm::new(
        ((i128::from(start.x) + i128::from(end.x)) / 2) as i64,
        ((i128::from(start.y) + i128::from(end.y)) / 2) as i64,
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct ToolKey {
    diameter_nm: i64,
    plated: bool,
    span_kind: u8,
    from: u16,
    to: u16,
}

fn tool_key(diameter_nm: i64, plated: bool, span: LayerSpan) -> ToolKey {
    let (span_kind, from, to) = match span {
        LayerSpan::ThroughHole => (0, 0, 0),
        LayerSpan::Blind { from, to } => (1, from, to),
        LayerSpan::Buried { from, to } => (2, from, to),
        LayerSpan::Backdrill { from, to } => (3, from, to),
    };
    ToolKey {
        diameter_nm,
        plated,
        span_kind,
        from,
        to,
    }
}

fn key_to_span(k: ToolKey) -> LayerSpan {
    match k.span_kind {
        1 => LayerSpan::Blind {
            from: k.from,
            to: k.to,
        },
        2 => LayerSpan::Buried {
            from: k.from,
            to: k.to,
        },
        3 => LayerSpan::Backdrill {
            from: k.from,
            to: k.to,
        },
        _ => LayerSpan::ThroughHole,
    }
}

/// Compare all drill hits and routed slots between `board_a` (Old) and `board_b` (New).
pub fn compute_drill_diff(
    board_a: &Board,
    board_b: &Board,
    alignment: AlignmentOffset,
    config: &DiffConfig,
) -> DrillDiffSummary {
    let holes_a = extract_holes(board_a, AlignmentOffset::ZERO);
    let holes_b = extract_holes(board_b, alignment);

    // Build tool histogram
    let mut hist: BTreeMap<ToolKey, (usize, usize)> = BTreeMap::new();
    for h in &holes_a {
        hist.entry(tool_key(h.diameter_nm, h.plated, h.span))
            .or_default()
            .0 += 1;
    }
    for h in &holes_b {
        hist.entry(tool_key(h.diameter_nm, h.plated, h.span))
            .or_default()
            .1 += 1;
    }
    let tool_deltas: Vec<DrillToolDelta> = hist
        .into_iter()
        .map(|(k, (count_a, count_b))| DrillToolDelta {
            diameter_nm: k.diameter_nm,
            plated: k.plated,
            span: key_to_span(k),
            count_a,
            count_b,
        })
        .collect();

    // Spatial matching of holes/slots
    let tree_b = RTree::bulk_load(
        holes_b
            .iter()
            .enumerate()
            .map(|(idx, h)| IndexedHole {
                idx,
                pt: [h.location.x, h.location.y],
            })
            .collect(),
    );
    let mut matched_b = vec![false; holes_b.len()];
    let mut items = Vec::new();
    let tol = config.drill_pos_tol_nm.max(0);
    let tol_sq = i128::from(tol) * i128::from(tol);

    let mut added_count = 0usize;
    let mut removed_count = 0usize;
    let mut resized_count = 0usize;
    let mut attribute_changed_count = 0usize;

    for ha in &holes_a {
        let query = AABB::from_corners(
            [
                ha.location.x.saturating_sub(tol),
                ha.location.y.saturating_sub(tol),
            ],
            [
                ha.location.x.saturating_add(tol),
                ha.location.y.saturating_add(tol),
            ],
        );
        let mut best: Option<(usize, i128)> = None;
        for cand in tree_b.locate_in_envelope_intersecting(&query) {
            if matched_b[cand.idx] {
                continue;
            }
            let hb = &holes_b[cand.idx];
            if hb.is_slot != ha.is_slot {
                continue;
            }
            let dx = i128::from(hb.location.x) - i128::from(ha.location.x);
            let dy = i128::from(hb.location.y) - i128::from(ha.location.y);
            let d2 = dx * dx + dy * dy;
            if d2 <= tol_sq && best.is_none_or(|(_, bd2)| d2 < bd2) {
                best = Some((cand.idx, d2));
            }
        }

        if let Some((b_idx, _)) = best {
            matched_b[b_idx] = true;
            let hb = &holes_b[b_idx];
            if (ha.diameter_nm - hb.diameter_nm).abs() > config.drill_diam_tol_nm {
                resized_count += 1;
                items.push(DrillDiffItem {
                    kind: DrillChangeKind::Resized {
                        old_diam_nm: ha.diameter_nm,
                        new_diam_nm: hb.diameter_nm,
                    },
                    is_slot: ha.is_slot,
                    location_nm: hb.location,
                    diameter_nm: hb.diameter_nm,
                    layer_a: Some(ha.layer_idx),
                    layer_b: Some(hb.layer_idx),
                });
            } else if ha.plated != hb.plated || ha.span != hb.span {
                attribute_changed_count += 1;
                items.push(DrillDiffItem {
                    kind: DrillChangeKind::PlatingOrSpanChanged,
                    is_slot: ha.is_slot,
                    location_nm: hb.location,
                    diameter_nm: hb.diameter_nm,
                    layer_a: Some(ha.layer_idx),
                    layer_b: Some(hb.layer_idx),
                });
            }
        } else {
            removed_count += 1;
            items.push(DrillDiffItem {
                kind: DrillChangeKind::Removed,
                is_slot: ha.is_slot,
                location_nm: ha.location,
                diameter_nm: ha.diameter_nm,
                layer_a: Some(ha.layer_idx),
                layer_b: None,
            });
        }
    }

    for (b_idx, hb) in holes_b.iter().enumerate() {
        if !matched_b[b_idx] {
            added_count += 1;
            items.push(DrillDiffItem {
                kind: DrillChangeKind::Added,
                is_slot: hb.is_slot,
                location_nm: hb.location,
                diameter_nm: hb.diameter_nm,
                layer_a: None,
                layer_b: Some(hb.layer_idx),
            });
        }
    }

    DrillDiffSummary {
        items,
        tool_deltas,
        added_count,
        removed_count,
        resized_count,
        attribute_changed_count,
    }
}
