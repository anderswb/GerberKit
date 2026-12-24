//! Geometric DRC / DFM verification engine (`docs/DRC_SPEC.md` §6).
//!
//! Pure, deterministic, `rayon`-parallelized geometric checks operating on exact `i64`
//! nanometers with zero GPU or UI dependencies.

pub(crate) mod copper;
pub(crate) mod drills;
pub(crate) mod mask;
pub(crate) mod silk;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Instant;

use pcb_geom::{
    FlattenError, flatten_layer, linearize_contour, point_in_polygon, polygon_bbox,
    segments_intersect,
};
use pcb_ir::{
    BBoxNm, Board, CopperSide, LayerRole, LayerSpan, PhysicalNetId, PhysicalNetlist, PointNm,
    PolygonNm,
};
use rayon::prelude::*;
use rstar::{AABB, PointDistance, RTree, RTreeObject};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::rules::{DrcCategory, DrcRuleDeck, DrcSeverity};

// ---------------------------------------------------------------------------
// Public error, progress, rule ID, violation, and report types
// ---------------------------------------------------------------------------

/// Error returned by [`run_drc`].
#[derive(Debug, Error)]
pub enum DrcError {
    #[error("DRC run cancelled")]
    Cancelled,
    #[error("geometry error: {0}")]
    Geometry(String),
}

impl From<FlattenError> for DrcError {
    fn from(err: FlattenError) -> Self {
        match err {
            FlattenError::Cancelled => Self::Cancelled,
            other => Self::Geometry(other.to_string()),
        }
    }
}

/// Live progress snapshot emitted by [`run_drc`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DrcProgress {
    pub completed_checks: usize,
    pub total_checks: usize,
    pub current_stage: String,
}

/// Stable identifier for every Milestone 3a geometric DRC rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum DrcRuleId {
    Drc001CopperClearance,
    Drc002CopperToBoardEdge,
    Drc003CopperToCutout,
    Drc010PthAnnularRing,
    Drc011ViaAnnularRing,
    Drc012MinHoleSize,
    Drc013MaxAspectRatio,
    Drc014PthToCopper,
    Drc015NpthToCopper,
    Drc016DrillToDrill,
    Drc017DrillToBoardEdge,
    Drc018BackdrillToCopper,
    Drc020MinMaskExpansion,
    Drc021MaxMaskExpansion,
    Drc022ExposedNonPadCopper,
    Drc030SilkToPad,
    Drc031SilkToDrill,
    Drc032SilkToBoardEdge,
    Drc040MinSlotWidth,
    Drc041CopperToVScore,
}

impl DrcRuleId {
    /// Short stable rule code (e.g. `"DRC001"`).
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::Drc001CopperClearance => "DRC001",
            Self::Drc002CopperToBoardEdge => "DRC002",
            Self::Drc003CopperToCutout => "DRC003",
            Self::Drc010PthAnnularRing => "DRC010",
            Self::Drc011ViaAnnularRing => "DRC011",
            Self::Drc012MinHoleSize => "DRC012",
            Self::Drc013MaxAspectRatio => "DRC013",
            Self::Drc014PthToCopper => "DRC014",
            Self::Drc015NpthToCopper => "DRC015",
            Self::Drc016DrillToDrill => "DRC016",
            Self::Drc017DrillToBoardEdge => "DRC017",
            Self::Drc018BackdrillToCopper => "DRC018",
            Self::Drc020MinMaskExpansion => "DRC020",
            Self::Drc021MaxMaskExpansion => "DRC021",
            Self::Drc022ExposedNonPadCopper => "DRC022",
            Self::Drc030SilkToPad => "DRC030",
            Self::Drc031SilkToDrill => "DRC031",
            Self::Drc032SilkToBoardEdge => "DRC032",
            Self::Drc040MinSlotWidth => "DRC040",
            Self::Drc041CopperToVScore => "DRC041",
        }
    }

    /// Concise human-readable rule name.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Drc001CopperClearance => "Copper Clearance",
            Self::Drc002CopperToBoardEdge => "Copper to Board Edge",
            Self::Drc003CopperToCutout => "Copper to Cutout",
            Self::Drc010PthAnnularRing => "PTH Annular Ring",
            Self::Drc011ViaAnnularRing => "Via Annular Ring",
            Self::Drc012MinHoleSize => "Minimum Hole Size",
            Self::Drc013MaxAspectRatio => "Max Drill Aspect Ratio",
            Self::Drc014PthToCopper => "PTH to Copper",
            Self::Drc015NpthToCopper => "NPTH to Copper",
            Self::Drc016DrillToDrill => "Drill to Drill",
            Self::Drc017DrillToBoardEdge => "Drill to Board Edge",
            Self::Drc018BackdrillToCopper => "Backdrill to Copper",
            Self::Drc020MinMaskExpansion => "Min Mask Expansion",
            Self::Drc021MaxMaskExpansion => "Max Mask Expansion",
            Self::Drc022ExposedNonPadCopper => "Exposed Non-Pad Copper",
            Self::Drc030SilkToPad => "Silkscreen to Pad",
            Self::Drc031SilkToDrill => "Silkscreen to Drill",
            Self::Drc032SilkToBoardEdge => "Silkscreen to Board Edge",
            Self::Drc040MinSlotWidth => "Minimum Slot Width",
            Self::Drc041CopperToVScore => "Copper to V-Score",
        }
    }

    /// Top-level rule category for UI grouping and filtering.
    #[must_use]
    pub const fn category(self) -> DrcCategory {
        match self {
            Self::Drc001CopperClearance
            | Self::Drc002CopperToBoardEdge
            | Self::Drc003CopperToCutout => DrcCategory::Copper,
            Self::Drc010PthAnnularRing
            | Self::Drc011ViaAnnularRing
            | Self::Drc012MinHoleSize
            | Self::Drc013MaxAspectRatio
            | Self::Drc014PthToCopper
            | Self::Drc015NpthToCopper
            | Self::Drc016DrillToDrill
            | Self::Drc017DrillToBoardEdge
            | Self::Drc018BackdrillToCopper => DrcCategory::Drills,
            Self::Drc020MinMaskExpansion
            | Self::Drc021MaxMaskExpansion
            | Self::Drc022ExposedNonPadCopper => DrcCategory::SolderMask,
            Self::Drc030SilkToPad | Self::Drc031SilkToDrill | Self::Drc032SilkToBoardEdge => {
                DrcCategory::Silkscreen
            }
            Self::Drc040MinSlotWidth | Self::Drc041CopperToVScore => DrcCategory::Board,
        }
    }
}

/// A single geometric DRC violation with exact integer nanometer coordinates and witness segment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DrcViolation {
    pub rule_id: DrcRuleId,
    pub category: DrcCategory,
    pub severity: DrcSeverity,
    pub title: String,
    pub detail: String,
    pub measured_nm: Option<i64>,
    pub required_nm: Option<i64>,
    pub layer_idx: Option<usize>,
    pub location_nm: PointNm,
    /// Exact closest-point witness segment between the two offending edges (drawn on canvas).
    pub witness_segment_nm: Option<(PointNm, PointNm)>,
    /// Optional `(layer_idx, prim_idx)` pairs highlighted on canvas when selected.
    pub affected_features: Vec<(usize, usize)>,
}

/// Summary report returned by [`run_drc`].
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DrcReport {
    pub preset_name: String,
    pub violations: Vec<DrcViolation>,
    pub checks_run: usize,
    pub capped_rules: Vec<DrcRuleId>,
    pub error_count: usize,
    pub warning_count: usize,
    pub info_count: usize,
    pub elapsed_ms: u64,
}

// ---------------------------------------------------------------------------
// Orchestrator entry point
// ---------------------------------------------------------------------------

/// Run geometric DRC checks on `board` against `deck`.
///
/// Pure, deterministic, side-effect-free, and parallelized via `rayon`. When
/// `physical_netlist` is supplied, its flattened copper islands and `PhysicalNetId`
/// assignments are reused directly for same-net filtering and source-primitive attribution.
pub fn run_drc(
    board: &Board,
    physical_netlist: Option<&PhysicalNetlist>,
    deck: &DrcRuleDeck,
    cancel: &AtomicBool,
    on_progress: impl Fn(DrcProgress) + Sync,
) -> Result<DrcReport, DrcError> {
    let start = Instant::now();
    check_cancelled(cancel)?;

    let (enabled_rules, _) = deck.enabled_counts();
    let has_vscore = board
        .layers
        .iter()
        .any(|l| matches!(l.role, LayerRole::VScore { .. }));
    let total_checks = enabled_rules
        .saturating_sub(usize::from(
            deck.board.copper_to_vscore.enabled && !has_vscore,
        ))
        .max(1);
    let tracker = ProgressTracker::new(total_checks, &on_progress);
    tracker.set_stage("Preparing copper and board geometry");

    let ctx = DrcContext::build(board, physical_netlist, deck, cancel)?;
    check_cancelled(cancel)?;

    let mut rule_results: Vec<RuleResult> = Vec::new();
    rule_results.extend(copper::check_copper_and_board(&ctx, &tracker)?);
    rule_results.extend(drills::check_drills(&ctx, &tracker)?);
    rule_results.extend(mask::check_mask(&ctx, &tracker)?);
    rule_results.extend(silk::check_silk(&ctx, &tracker)?);

    check_cancelled(cancel)?;

    let checks_run = rule_results.len();
    let mut violations: Vec<DrcViolation> = Vec::new();
    let mut capped_rules: Vec<DrcRuleId> = Vec::new();
    for res in rule_results {
        if res.capped {
            capped_rules.push(res.rule_id);
        }
        violations.extend(res.violations);
    }

    capped_rules.sort();
    capped_rules.dedup();
    sort_violations(&mut violations);

    let mut error_count = 0usize;
    let mut warning_count = 0usize;
    let mut info_count = 0usize;
    for v in &violations {
        match v.severity {
            DrcSeverity::Error => error_count += 1,
            DrcSeverity::Warning => warning_count += 1,
            DrcSeverity::Info => info_count += 1,
        }
    }

    let elapsed_ms = start.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
    Ok(DrcReport {
        preset_name: String::new(),
        violations,
        checks_run,
        capped_rules,
        error_count,
        warning_count,
        info_count,
        elapsed_ms,
    })
}

/// Deterministic violation sort: severity (`Error` < `Warning` < `Info`), `rule_id`,
/// `layer_idx` (`None` last), worst shortfall descending, then `(x, y)` and `title`.
pub(crate) fn sort_violations(violations: &mut [DrcViolation]) {
    violations.sort_by(|a, b| {
        a.severity
            .cmp(&b.severity)
            .then_with(|| a.rule_id.cmp(&b.rule_id))
            .then_with(|| {
                a.layer_idx
                    .unwrap_or(usize::MAX)
                    .cmp(&b.layer_idx.unwrap_or(usize::MAX))
            })
            .then_with(|| violation_shortfall(b).cmp(&violation_shortfall(a)))
            .then_with(|| a.location_nm.x.cmp(&b.location_nm.x))
            .then_with(|| a.location_nm.y.cmp(&b.location_nm.y))
            .then_with(|| a.title.cmp(&b.title))
    });
}

fn violation_shortfall(v: &DrcViolation) -> i64 {
    match (v.required_nm, v.measured_nm) {
        (Some(req), Some(meas)) => {
            if matches!(
                v.rule_id,
                DrcRuleId::Drc013MaxAspectRatio | DrcRuleId::Drc021MaxMaskExpansion
            ) {
                meas.saturating_sub(req)
            } else {
                req.saturating_sub(meas)
            }
        }
        _ => i64::MIN,
    }
}

// ---------------------------------------------------------------------------
// Shared internal context & spatial index types (reused by drills/mask/silk)
// ---------------------------------------------------------------------------

/// `rstar` envelope entry pairing a bounding box with a slice index.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct IndexedBox {
    pub bbox: BBoxNm,
    pub idx: usize,
}

impl IndexedBox {
    #[inline]
    pub(crate) const fn new(bbox: BBoxNm, idx: usize) -> Self {
        Self { bbox, idx }
    }
}

impl RTreeObject for IndexedBox {
    type Envelope = AABB<[i64; 2]>;

    #[inline]
    fn envelope(&self) -> Self::Envelope {
        bbox_to_aabb(self.bbox)
    }
}

impl PointDistance for IndexedBox {
    fn distance_2(&self, point: &[i64; 2]) -> i64 {
        let px = i128::from(point[0]);
        let py = i128::from(point[1]);
        let dx = if px < i128::from(self.bbox.min.x) {
            i128::from(self.bbox.min.x) - px
        } else if px > i128::from(self.bbox.max.x) {
            px - i128::from(self.bbox.max.x)
        } else {
            0
        };
        let dy = if py < i128::from(self.bbox.min.y) {
            i128::from(self.bbox.min.y) - py
        } else if py > i128::from(self.bbox.max.y) {
            py - i128::from(self.bbox.max.y)
        } else {
            0
        };
        (dx * dx + dy * dy).min(i128::from(i64::MAX)) as i64
    }
}

/// Flattened polygon entry on a prepared layer.
#[allow(dead_code)]
pub(crate) struct PolyEntry {
    pub polygon: PolygonNm,
    pub bbox: BBoxNm,
    /// Precomputed bounding box for each hole ring in `polygon.holes` (parallel indexing).
    pub hole_bboxes: Vec<BBoxNm>,
    pub net_id: Option<PhysicalNetId>,
    pub source_prim: Option<usize>,
    pub idx: usize,
}

/// Flattened copper layer with spatial R-tree index.
#[allow(dead_code)]
pub(crate) struct PreparedCopperLayer {
    pub layer_idx: usize,
    pub copper_layer_index: u16,
    pub is_inner: bool,
    pub name: String,
    pub polys: Vec<PolyEntry>,
    pub tree: RTree<IndexedBox>,
}

/// Shared prepared geometry and metadata passed to all DRC rule modules.
#[allow(dead_code)]
pub(crate) struct DrcContext<'a> {
    pub board: &'a Board,
    pub physical_netlist: Option<&'a PhysicalNetlist>,
    pub deck: &'a DrcRuleDeck,
    pub cancel: &'a AtomicBool,
    pub copper_layers: Vec<PreparedCopperLayer>,
    pub outer_profile: Option<Vec<PointNm>>,
    pub cutouts: Vec<Vec<PointNm>>,
    pub all_copper_indices: Vec<u16>,
}

impl<'a> DrcContext<'a> {
    /// Effective arc linearization tolerance in nanometers (clamped to `>= 10` nm).
    #[inline]
    pub(crate) fn arc_tol_nm(&self) -> i64 {
        self.deck.options.arc_tolerance_nm.max(10)
    }

    fn build(
        board: &'a Board,
        physical_netlist: Option<&'a PhysicalNetlist>,
        deck: &'a DrcRuleDeck,
        cancel: &'a AtomicBool,
    ) -> Result<Self, DrcError> {
        check_cancelled(cancel)?;
        let arc_tol = deck.options.arc_tolerance_nm.max(10);

        let mut copper_meta: Vec<(usize, u16, bool, String)> = board
            .layers
            .iter()
            .enumerate()
            .filter_map(|(layer_idx, layer)| match layer.role {
                LayerRole::Copper { index, side, .. } => Some((
                    layer_idx,
                    index,
                    matches!(side, CopperSide::Inner),
                    layer.name.clone(),
                )),
                _ => None,
            })
            .collect();
        copper_meta.sort_by_key(|&(layer_idx, cu_idx, _, _)| (cu_idx, layer_idx));

        let mut all_copper_indices: Vec<u16> = copper_meta
            .iter()
            .map(|&(_, cu_idx, _, _)| cu_idx)
            .collect();
        all_copper_indices.sort_unstable();
        all_copper_indices.dedup();

        let copper_layers = if let Some(netlist) = physical_netlist {
            let mut by_layer: HashMap<usize, Vec<(usize, PhysicalNetId)>> = HashMap::new();
            for (island_idx, (isl, &net_id)) in netlist
                .islands
                .iter()
                .zip(&netlist.island_to_net)
                .enumerate()
            {
                by_layer
                    .entry(isl.layer_idx)
                    .or_default()
                    .push((island_idx, net_id));
            }
            copper_meta
                .into_par_iter()
                .map(|(layer_idx, copper_layer_index, is_inner, name)| {
                    check_cancelled(cancel)?;
                    let mut polys = Vec::new();
                    let mut boxes = Vec::new();
                    if let Some(entries) = by_layer.get(&layer_idx) {
                        polys.reserve(entries.len());
                        boxes.reserve(entries.len());
                        for &(island_idx, net_id) in entries {
                            let isl = &netlist.islands[island_idx];
                            if isl.polygon.outer.len() < 3 {
                                continue;
                            }
                            let idx = polys.len();
                            boxes.push(IndexedBox::new(isl.bbox, idx));
                            let hole_bboxes = compute_hole_bboxes(&isl.polygon.holes);
                            polys.push(PolyEntry {
                                polygon: isl.polygon.clone(),
                                bbox: isl.bbox,
                                hole_bboxes,
                                net_id: Some(net_id),
                                source_prim: isl.source_primitives.first().map(|&p| p as usize),
                                idx,
                            });
                        }
                    }
                    let tree = RTree::bulk_load(boxes);
                    Ok(PreparedCopperLayer {
                        layer_idx,
                        copper_layer_index,
                        is_inner,
                        name,
                        polys,
                        tree,
                    })
                })
                .collect::<Result<Vec<_>, DrcError>>()?
        } else {
            copper_meta
                .into_par_iter()
                .map(|(layer_idx, copper_layer_index, is_inner, name)| {
                    check_cancelled(cancel)?;
                    let layer = &board.layers[layer_idx];
                    let flattened =
                        flatten_layer(layer, board.profile.as_ref(), board.bbox, arc_tol, cancel)?;
                    let mut polys = Vec::with_capacity(flattened.len());
                    let mut boxes = Vec::with_capacity(flattened.len());
                    for polygon in flattened {
                        let Some(bbox) = polygon_bbox(&polygon) else {
                            continue;
                        };
                        if polygon.outer.len() < 3 {
                            continue;
                        }
                        let idx = polys.len();
                        boxes.push(IndexedBox::new(bbox, idx));
                        let hole_bboxes = compute_hole_bboxes(&polygon.holes);
                        polys.push(PolyEntry {
                            polygon,
                            bbox,
                            hole_bboxes,
                            net_id: None,
                            source_prim: None,
                            idx,
                        });
                    }
                    let tree = RTree::bulk_load(boxes);
                    Ok(PreparedCopperLayer {
                        layer_idx,
                        copper_layer_index,
                        is_inner,
                        name,
                        polys,
                        tree,
                    })
                })
                .collect::<Result<Vec<_>, DrcError>>()?
        };

        let outer_profile = board.profile.as_ref().and_then(|profile| {
            if profile.outer.segments.is_empty() {
                return None;
            }
            let ring = linearize_contour(&profile.outer, arc_tol);
            (ring.len() >= 3).then_some(ring)
        });

        let cutouts: Vec<Vec<PointNm>> = board
            .profile
            .as_ref()
            .map(|profile| {
                profile
                    .cutouts
                    .iter()
                    .map(|c| linearize_contour(c, arc_tol))
                    .filter(|ring| ring.len() >= 3)
                    .collect()
            })
            .unwrap_or_default();

        Ok(Self {
            board,
            physical_netlist,
            deck,
            cancel,
            copper_layers,
            outer_profile,
            cutouts,
            all_copper_indices,
        })
    }
}

/// Output of a single evaluated DRC rule.
pub(crate) struct RuleResult {
    pub rule_id: DrcRuleId,
    pub violations: Vec<DrcViolation>,
    pub capped: bool,
}

/// Thread-safe progress emitter shared across rule modules.
pub(crate) struct ProgressTracker<'a> {
    completed: AtomicUsize,
    total: usize,
    callback: &'a (dyn Fn(DrcProgress) + Sync),
}

impl<'a> ProgressTracker<'a> {
    pub(crate) fn new(total: usize, callback: &'a (dyn Fn(DrcProgress) + Sync)) -> Self {
        Self {
            completed: AtomicUsize::new(0),
            total,
            callback,
        }
    }

    pub(crate) fn set_stage(&self, stage: impl Into<String>) {
        (self.callback)(DrcProgress {
            completed_checks: self.completed.load(Ordering::Relaxed).min(self.total),
            total_checks: self.total,
            current_stage: stage.into(),
        });
    }

    pub(crate) fn complete_check(&self, stage: impl Into<String>) {
        let completed_checks = self.completed.fetch_add(1, Ordering::Relaxed) + 1;
        (self.callback)(DrcProgress {
            completed_checks: completed_checks.min(self.total),
            total_checks: self.total,
            current_stage: stage.into(),
        });
    }
}

// ---------------------------------------------------------------------------
// Cancellation, capping, and drill-span helpers
// ---------------------------------------------------------------------------

/// Return `Err(DrcError::Cancelled)` if the cancellation flag has been raised.
#[inline]
pub(crate) fn check_cancelled(cancel: &AtomicBool) -> Result<(), DrcError> {
    if cancel.load(Ordering::Relaxed) {
        Err(DrcError::Cancelled)
    } else {
        Ok(())
    }
}

/// Append a violation unless `cap` has been reached.
///
/// Returns `true` if pushed, or `false` (marking `*capped = true`) when already at `cap`.
/// A `cap` of `0` is treated as unlimited.
#[inline]
pub(crate) fn push_violation(
    out: &mut Vec<DrcViolation>,
    capped: &mut bool,
    cap: usize,
    v: DrcViolation,
) -> bool {
    if cap > 0 && out.len() >= cap {
        *capped = true;
        return false;
    }
    out.push(v);
    true
}

/// Resolve the effective `LayerSpan` of a drill primitive given its parent layer's span.
#[inline]
#[allow(dead_code)]
pub(crate) fn effective_prim_span(layer_span: LayerSpan, prim_span: LayerSpan) -> LayerSpan {
    if prim_span == LayerSpan::ThroughHole {
        layer_span
    } else {
        prim_span
    }
}

/// Returns `true` if a drill primitive/span represents a backdrill.
#[inline]
#[allow(dead_code)]
pub(crate) fn is_backdrill_layer(span: LayerSpan, prim_is_backdrill: bool) -> bool {
    prim_is_backdrill || matches!(span, LayerSpan::Backdrill { .. })
}

/// Map a [`LayerSpan`] to an ordered inclusive 1-based `(from, to)` copper layer range
/// clamped against sorted `all_copper`. Returns `(0, 0)` if no copper layers are spanned.
#[allow(dead_code)]
pub(crate) fn drill_layer_copper_span(span: LayerSpan, all_copper: &[u16]) -> (u16, u16) {
    let (Some(&min_cu), Some(&max_cu)) = (all_copper.first(), all_copper.last()) else {
        return (0, 0);
    };
    let (a, b) = match span {
        LayerSpan::ThroughHole => (min_cu, max_cu),
        LayerSpan::Blind { from, to }
        | LayerSpan::Buried { from, to }
        | LayerSpan::Backdrill { from, to } => (from.min(to), from.max(to)),
    };
    let lo = a.max(min_cu);
    let hi = b.min(max_cu);
    if lo <= hi { (lo, hi) } else { (0, 0) }
}

/// Trim plated copper span `span` by removing layers cleared by backdrill span `bd`.
/// Returns `None` if no plated copper layers remain.
#[allow(dead_code)]
pub(crate) fn trim_span_by_backdrill(span: (u16, u16), bd: (u16, u16)) -> Option<(u16, u16)> {
    let (from, to) = span;
    let (bf, bt) = bd;
    if bt < from || bf > to {
        return Some(span);
    }
    if bf <= from && bt >= to {
        return None;
    }
    if bf <= from {
        Some((bt.saturating_add(1), to))
    } else {
        Some((from, bf.saturating_sub(1)))
    }
}

// ---------------------------------------------------------------------------
// Exact integer / i128 geometry & witness helpers
// ---------------------------------------------------------------------------

/// Convert a [`BBoxNm`] into an `rstar` [`AABB`].
#[inline]
pub(crate) fn bbox_to_aabb(b: BBoxNm) -> AABB<[i64; 2]> {
    AABB::from_corners([b.min.x, b.min.y], [b.max.x, b.max.y])
}

/// Expand `b` symmetrically by `margin` nanometers using saturating arithmetic.
#[inline]
pub(crate) fn bbox_expanded(b: BBoxNm, margin: i64) -> BBoxNm {
    b.expand_by(margin)
}

/// Returns `true` if two axis-aligned bounding boxes overlap (inclusive of shared edges).
#[inline]
pub(crate) fn bboxes_overlap(a: BBoxNm, b: BBoxNm) -> bool {
    !(a.max.x < b.min.x || a.max.y < b.min.y || b.max.x < a.min.x || b.max.y < a.min.y)
}

/// Compute the bounding box of a vertex slice, or `None` if empty.
pub(crate) fn ring_to_bbox(ring: &[PointNm]) -> Option<BBoxNm> {
    let (&first, rest) = ring.split_first()?;
    let mut bbox = BBoxNm::from_point(first);
    for &p in rest {
        bbox = bbox.expand_point(p);
    }
    Some(bbox)
}

/// Exact integer midpoint between `a` and `b` without `i64` overflow.
#[inline]
pub(crate) fn midpoint_nm(a: PointNm, b: PointNm) -> PointNm {
    let x = (i128::from(a.x) + i128::from(b.x)) / 2;
    let y = (i128::from(a.y) + i128::from(b.y)) / 2;
    PointNm::new(x as i64, y as i64)
}

/// Axis-aligned Chebyshev lower bound on the Euclidean distance between two bounding boxes.
#[inline]
pub(crate) fn bbox_axis_distance_nm(a: BBoxNm, b: BBoxNm) -> i64 {
    let dx = if a.max.x < b.min.x {
        i128::from(b.min.x) - i128::from(a.max.x)
    } else if b.max.x < a.min.x {
        i128::from(a.min.x) - i128::from(b.max.x)
    } else {
        0
    };
    let dy = if a.max.y < b.min.y {
        i128::from(b.min.y) - i128::from(a.max.y)
    } else if b.max.y < a.min.y {
        i128::from(a.min.y) - i128::from(b.max.y)
    } else {
        0
    };
    dx.max(dy).min(i128::from(i64::MAX)) as i64
}

/// Exact floored integer square root `floor(sqrt(n))` for `u128`.
#[inline]
pub(crate) fn isqrt_u128(n: u128) -> u128 {
    if n < 2 {
        return n;
    }
    let mut x = (n as f64).sqrt() as u128;
    if x == 0 {
        x = 1;
    }
    // Newton refinement handles precision beyond 53 bits of f64 mantissa.
    loop {
        let next = (x + n / x) >> 1;
        if next >= x {
            break;
        }
        x = next;
    }
    while let Some(sq) = (x + 1).checked_mul(x + 1) {
        if sq <= n {
            x += 1;
        } else {
            break;
        }
    }
    while x.checked_mul(x).is_none_or(|sq| sq > n) {
        x -= 1;
    }
    x
}

/// Exact floored Euclidean distance in nanometers (`i64`) using `i128` squared distance.
///
/// Exact for every integer distance (including axis-aligned and Pythagorean offsets),
/// and satisfies `dist_nm_i64(a, b) < req  <==>  dist_sq(a, b) < req^2` for `req >= 0`.
#[inline]
pub(crate) fn dist_nm_i64(a: PointNm, b: PointNm) -> i64 {
    let d2 = a.dist_sq(b) as u128;
    isqrt_u128(d2).min(i64::MAX as u128) as i64
}

/// Exact closest point and floored distance (`i64` nm) from `p` to closed segment `a..=b`.
pub(crate) fn point_to_segment_exact(p: PointNm, a: PointNm, b: PointNm) -> (PointNm, i64) {
    let vx = i128::from(b.x) - i128::from(a.x);
    let vy = i128::from(b.y) - i128::from(a.y);
    let len_sq = vx * vx + vy * vy;
    if len_sq == 0 {
        return (a, dist_nm_i64(p, a));
    }

    let wx = i128::from(p.x) - i128::from(a.x);
    let wy = i128::from(p.y) - i128::from(a.y);
    let dot = wx * vx + wy * vy;
    if dot <= 0 {
        return (a, dist_nm_i64(p, a));
    }
    if dot >= len_sq {
        return (b, dist_nm_i64(p, b));
    }

    // Interior projection: fast exact paths for axis-aligned segments.
    if vx == 0 {
        let pt = PointNm::new(a.x, p.y);
        let d = (i128::from(p.x) - i128::from(a.x))
            .unsigned_abs()
            .min(i64::MAX as u128) as i64;
        return (pt, d);
    }
    if vy == 0 {
        let pt = PointNm::new(p.x, a.y);
        let d = (i128::from(p.y) - i128::from(a.y))
            .unsigned_abs()
            .min(i64::MAX as u128) as i64;
        return (pt, d);
    }

    let t = (dot as f64 / len_sq as f64).clamp(0.0, 1.0);
    let cx = (i128::from(a.x) + (t * vx as f64).round() as i128)
        .clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64;
    let cy = (i128::from(a.y) + (t * vy as f64).round() as i128)
        .clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64;
    let closest = PointNm::new(cx, cy);

    let cross = (vx * wy - vy * wx).unsigned_abs();
    let len_sq_u = len_sq as u128;
    let dist_f = (cross as f64) / (len_sq_u as f64).sqrt();
    let mut k = dist_f.floor().max(0.0) as u128;

    // Refine `k = floor(|cross| / sqrt(len_sq))` with exact u128 arithmetic when in range.
    if let Some(c_sq) = cross.checked_mul(cross) {
        while let Some(next_sq) = (k + 1)
            .checked_mul(k + 1)
            .and_then(|s| s.checked_mul(len_sq_u))
        {
            if next_sq <= c_sq {
                k += 1;
            } else {
                break;
            }
        }
        while k > 0 {
            match k.checked_mul(k).and_then(|s| s.checked_mul(len_sq_u)) {
                Some(cur_sq) if cur_sq > c_sq => k -= 1,
                _ => break,
            }
        }
    }

    (closest, k.min(i64::MAX as u128) as i64)
}

/// Exact closest pair of points and floored distance (`i64` nm) between closed segments
/// `a0..=a1` and `b0..=b1`.
///
/// Returns `(distance_nm, pt_on_a, pt_on_b, intersecting)`.
pub(crate) fn segment_to_segment_exact(
    a0: PointNm,
    a1: PointNm,
    b0: PointNm,
    b1: PointNm,
) -> (i64, PointNm, PointNm, bool) {
    if segments_intersect(a0, a1, b0, b1) {
        let ax = (i128::from(a1.x) - i128::from(a0.x)) as f64;
        let ay = (i128::from(a1.y) - i128::from(a0.y)) as f64;
        let bx = (i128::from(b1.x) - i128::from(b0.x)) as f64;
        let by = (i128::from(b1.y) - i128::from(b0.y)) as f64;
        let denom = ax * by - ay * bx;
        let pt = if denom.abs() > 1e-9 {
            let cx = (i128::from(b0.x) - i128::from(a0.x)) as f64;
            let cy = (i128::from(b0.y) - i128::from(a0.y)) as f64;
            let t = ((cx * by - cy * bx) / denom).clamp(0.0, 1.0);
            PointNm::new(
                (i128::from(a0.x) + (t * ax).round() as i128)
                    .clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64,
                (i128::from(a0.y) + (t * ay).round() as i128)
                    .clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64,
            )
        } else if on_segment_bbox(a0, b0, b1) {
            a0
        } else if on_segment_bbox(a1, b0, b1) {
            a1
        } else if on_segment_bbox(b0, a0, a1) {
            b0
        } else {
            b1
        };
        return (0, pt, pt, true);
    }

    let (pb0, d0) = point_to_segment_exact(a0, b0, b1);
    let mut best = (d0, a0, pb0);

    let (pb1, d1) = point_to_segment_exact(a1, b0, b1);
    if d1 < best.0 {
        best = (d1, a1, pb1);
    }

    let (pa0, d2) = point_to_segment_exact(b0, a0, a1);
    if d2 < best.0 {
        best = (d2, pa0, b0);
    }

    let (pa1, d3) = point_to_segment_exact(b1, a0, a1);
    if d3 < best.0 {
        best = (d3, pa1, b1);
    }

    (best.0, best.1, best.2, false)
}

#[inline]
fn on_segment_bbox(p: PointNm, a: PointNm, b: PointNm) -> bool {
    p.x >= a.x.min(b.x) && p.x <= a.x.max(b.x) && p.y >= a.y.min(b.y) && p.y <= a.y.max(b.y)
}

#[inline]
fn poly_rings(poly: &PolygonNm) -> impl Iterator<Item = &Vec<PointNm>> {
    std::iter::once(&poly.outer).chain(poly.holes.iter())
}

#[inline]
fn closed_ring_edges(ring: &[PointNm]) -> impl Iterator<Item = (PointNm, PointNm)> + '_ {
    let n = ring.len();
    (0..n).map(move |i| (ring[i], ring[(i + 1) % n]))
}

#[inline]
fn seg_bbox(a: PointNm, b: PointNm) -> BBoxNm {
    BBoxNm::from_point(a).expand_point(b)
}

fn compute_hole_bboxes(holes: &[Vec<PointNm>]) -> Vec<BBoxNm> {
    holes
        .iter()
        .map(|h| ring_to_bbox(h).unwrap_or_else(|| BBoxNm::from_point(PointNm::new(0, 0))))
        .collect()
}

#[inline]
fn point_to_bbox_axis_dist(p: PointNm, b: BBoxNm) -> i64 {
    let dx = if p.x < b.min.x {
        b.min.x.saturating_sub(p.x)
    } else if p.x > b.max.x {
        p.x.saturating_sub(b.max.x)
    } else {
        0
    };
    let dy = if p.y < b.min.y {
        b.min.y.saturating_sub(p.y)
    } else if p.y > b.max.y {
        p.y.saturating_sub(b.max.y)
    } else {
        0
    };
    dx.max(dy)
}

#[inline]
fn update_best_from_ring(p: PointNm, ring: &[PointNm], best: &mut Option<(i64, PointNm)>) -> bool {
    if ring.len() < 2 {
        return false;
    }
    for (a, b) in closed_ring_edges(ring) {
        if let Some((bd, _)) = *best {
            let min_x = a.x.min(b.x);
            let max_x = a.x.max(b.x);
            let min_y = a.y.min(b.y);
            let max_y = a.y.max(b.y);
            if p.x < min_x.saturating_sub(bd)
                || p.x > max_x.saturating_add(bd)
                || p.y < min_y.saturating_sub(bd)
                || p.y > max_y.saturating_add(bd)
            {
                continue;
            }
        }
        let (pt, d) = point_to_segment_exact(p, a, b);
        if best.is_none_or(|(bd, _)| d < bd) {
            *best = Some((d, pt));
            if d == 0 {
                return true;
            }
        }
    }
    false
}

/// Exact point-in-polygon test against a `PolyEntry`, pruning holes via `hole_bboxes`.
///
/// Bit-for-bit equivalent to `pcb_geom::point_in_polygon(p, &entry.polygon)`.
pub(crate) fn point_in_poly_entry(p: PointNm, entry: &PolyEntry) -> bool {
    if !entry.bbox.contains_point(p) || !pcb_geom::point_in_ring(p, &entry.polygon.outer) {
        return false;
    }
    for (hole, &hbb) in entry.polygon.holes.iter().zip(&entry.hole_bboxes) {
        if hole.len() < 3 || !hbb.contains_point(p) {
            continue;
        }
        if pcb_geom::point_in_ring(p, hole)
            && !pcb_geom::predicates::point_on_ring_boundary(p, hole)
        {
            return false;
        }
    }
    true
}

/// Exact distance from point `p` to the boundary edges of `entry.polygon`,
/// using `hole_bboxes` and per-edge bbox pruning to skip distant holes/edges in O(1).
pub(crate) fn point_to_poly_entry_boundary_witness(
    p: PointNm,
    entry: &PolyEntry,
) -> Option<(i64, PointNm)> {
    let mut best: Option<(i64, PointNm)> = None;
    let holes = &entry.polygon.holes;
    if holes.is_empty() {
        update_best_from_ring(p, &entry.polygon.outer, &mut best);
        return best;
    }

    // Seed `best` from the hole with the smallest axis distance to `p` so distant
    // plane holes and outer edges are pruned immediately.
    let mut nearest_hole: Option<(usize, i64)> = None;
    for (idx, (hole, &hbb)) in holes.iter().zip(&entry.hole_bboxes).enumerate() {
        if hole.len() < 2 {
            continue;
        }
        let d = point_to_bbox_axis_dist(p, hbb);
        if nearest_hole.is_none_or(|(_, bd)| d < bd) {
            nearest_hole = Some((idx, d));
            if d == 0 {
                break;
            }
        }
    }

    if let Some((nh_idx, _)) = nearest_hole
        && update_best_from_ring(p, &holes[nh_idx], &mut best)
    {
        return best;
    }

    if update_best_from_ring(p, &entry.polygon.outer, &mut best) {
        return best;
    }

    let skip_idx = nearest_hole.map(|(i, _)| i);
    for (idx, (hole, &hbb)) in holes.iter().zip(&entry.hole_bboxes).enumerate() {
        if Some(idx) == skip_idx || hole.len() < 2 {
            continue;
        }
        if let Some((bd, _)) = best
            && point_to_bbox_axis_dist(p, hbb) >= bd
        {
            continue;
        }
        if update_best_from_ring(p, hole, &mut best) {
            return best;
        }
    }
    best
}

/// Exact distance from point `p` to solid polygon `entry.polygon` with `hole_bboxes` pruning.
pub(crate) fn point_to_poly_entry_witness(p: PointNm, entry: &PolyEntry) -> (i64, PointNm, bool) {
    if entry.polygon.outer.len() < 3 {
        return (i64::MAX, p, false);
    }
    if point_in_poly_entry(p, entry) {
        return (0, p, true);
    }
    match point_to_poly_entry_boundary_witness(p, entry) {
        Some((d, pt)) => (d, pt, d == 0),
        None => (i64::MAX, p, false),
    }
}

/// Exact distance from point `p` to the boundary edges of `poly` (ignoring containment).
///
/// Useful for annular-ring measurements where the drill center lies inside a copper pad.
pub(crate) fn point_to_polygon_boundary_witness(
    p: PointNm,
    poly: &PolygonNm,
) -> Option<(i64, PointNm)> {
    let mut best: Option<(i64, PointNm)> = None;
    for ring in poly_rings(poly) {
        if update_best_from_ring(p, ring, &mut best) {
            return best;
        }
    }
    best
}

/// Exact distance from point `p` to solid polygon `poly`.
///
/// Returns `(distance_nm, closest_pt_on_poly, inside_or_touching)`.
pub(crate) fn point_to_polygon_witness(p: PointNm, poly: &PolygonNm) -> (i64, PointNm, bool) {
    if poly.outer.len() < 3 {
        return (i64::MAX, p, false);
    }
    if point_in_polygon(p, poly) {
        return (0, p, true);
    }
    match point_to_polygon_boundary_witness(p, poly) {
        Some((d, pt)) => (d, pt, d == 0),
        None => (i64::MAX, p, false),
    }
}

/// Exact distance from closed segment `a..=b` to solid polygon `poly`.
///
/// Returns `(distance_nm, pt_on_segment, pt_on_poly, overlapping_or_touching)`.
pub(crate) fn segment_to_polygon_witness(
    a: PointNm,
    b: PointNm,
    poly: &PolygonNm,
) -> (i64, PointNm, PointNm, bool) {
    if poly.outer.len() < 3 {
        return (i64::MAX, a, a, false);
    }
    if point_in_polygon(a, poly) {
        return (0, a, a, true);
    }
    if point_in_polygon(b, poly) {
        return (0, b, b, true);
    }
    let ab_box = seg_bbox(a, b);
    let mut best: Option<(i64, PointNm, PointNm)> = None;
    for ring in poly_rings(poly) {
        if ring.len() < 2 {
            continue;
        }
        for (e0, e1) in closed_ring_edges(ring) {
            if let Some((bd, _, _)) = best
                && bbox_axis_distance_nm(ab_box, seg_bbox(e0, e1)) >= bd
            {
                continue;
            }
            let (d, ps, pp, hit) = segment_to_segment_exact(a, b, e0, e1);
            if hit || d == 0 {
                return (0, ps, pp, true);
            }
            if best.is_none_or(|(bd, _, _)| d < bd) {
                best = Some((d, ps, pp));
            }
        }
    }
    match best {
        Some((d, ps, pp)) => (d, ps, pp, d == 0),
        None => (i64::MAX, a, a, false),
    }
}

/// Exact distance from closed segment `a..=b` to the boundary edges of `poly` (ignoring containment).
#[allow(dead_code)]
pub(crate) fn segment_to_polygon_boundary_witness(
    a: PointNm,
    b: PointNm,
    poly: &PolygonNm,
) -> Option<(i64, PointNm, PointNm)> {
    let ab_box = seg_bbox(a, b);
    let mut best: Option<(i64, PointNm, PointNm)> = None;
    for ring in poly_rings(poly) {
        if ring.len() < 2 {
            continue;
        }
        for (e0, e1) in closed_ring_edges(ring) {
            if let Some((bd, _, _)) = best
                && bbox_axis_distance_nm(ab_box, seg_bbox(e0, e1)) >= bd
            {
                continue;
            }
            let (d, ps, pp, hit) = segment_to_segment_exact(a, b, e0, e1);
            if hit || d == 0 {
                return Some((0, ps, pp));
            }
            if best.is_none_or(|(bd, _, _)| d < bd) {
                best = Some((d, ps, pp));
            }
        }
    }
    best
}

/// Exact distance between two solid polygons `a` and `b`.
///
/// Returns `(distance_nm, pt_on_a, pt_on_b, overlapping_or_touching)`.
#[allow(dead_code)]
pub(crate) fn polygon_to_polygon_witness(
    a: &PolygonNm,
    b: &PolygonNm,
) -> (i64, PointNm, PointNm, bool) {
    let (Some(ba), Some(bb)) = (polygon_bbox(a), polygon_bbox(b)) else {
        return (i64::MAX, PointNm::ZERO, PointNm::ZERO, false);
    };
    polygon_to_polygon_witness_within(a, ba, b, bb, i64::MAX).unwrap_or((
        i64::MAX,
        PointNm::ZERO,
        PointNm::ZERO,
        false,
    ))
}

/// Cutoff-accelerated exact distance between two solid polygons with precomputed bboxes.
///
/// Returns `Some((dist_nm, pt_on_a, pt_on_b, overlapping_or_touching))` if `dist_nm <= max_dist_nm`,
/// or `None` if the polygons are provably strictly farther apart than `max_dist_nm`.
pub(crate) fn polygon_to_polygon_witness_within(
    a: &PolygonNm,
    ba: BBoxNm,
    b: &PolygonNm,
    bb: BBoxNm,
    max_dist_nm: i64,
) -> Option<(i64, PointNm, PointNm, bool)> {
    if a.outer.len() < 3 || b.outer.len() < 3 {
        return None;
    }
    if bbox_axis_distance_nm(ba, bb) > max_dist_nm {
        return None;
    }

    if bboxes_overlap(ba, bb) {
        let p_a = a.outer[0];
        if bb.contains_point(p_a) && point_in_polygon(p_a, b) {
            return Some((0, p_a, p_a, true));
        }
        let p_b = b.outer[0];
        if ba.contains_point(p_b) && point_in_polygon(p_b, a) {
            return Some((0, p_b, p_b, true));
        }
    }

    let window_a = bbox_expanded(bb, max_dist_nm);
    let window_b = bbox_expanded(ba, max_dist_nm);

    let edges_a: Vec<(PointNm, PointNm, BBoxNm)> = poly_rings(a)
        .filter(|r| r.len() >= 2)
        .flat_map(|r| closed_ring_edges(r))
        .filter_map(|(s, e)| {
            let eb = seg_bbox(s, e);
            bboxes_overlap(eb, window_a).then_some((s, e, eb))
        })
        .collect();
    if edges_a.is_empty() {
        return None;
    }

    let edges_b: Vec<(PointNm, PointNm, BBoxNm)> = poly_rings(b)
        .filter(|r| r.len() >= 2)
        .flat_map(|r| closed_ring_edges(r))
        .filter_map(|(s, e)| {
            let eb = seg_bbox(s, e);
            bboxes_overlap(eb, window_b).then_some((s, e, eb))
        })
        .collect();
    if edges_b.is_empty() {
        return None;
    }

    edge_sets_witness_within(&edges_a, &edges_b, max_dist_nm)
}

/// Exact distance between solid polygon `poly` and a 1D polyline/ring `line`.
///
/// Returns `(distance_nm, pt_on_poly, pt_on_line, overlapping_or_touching)`.
#[allow(dead_code)]
pub(crate) fn polygon_to_polyline_witness(
    poly: &PolygonNm,
    line: &[PointNm],
    closed: bool,
) -> (i64, PointNm, PointNm, bool) {
    let Some(pb) = polygon_bbox(poly) else {
        return (i64::MAX, PointNm::ZERO, PointNm::ZERO, false);
    };
    polygon_to_polyline_witness_within(poly, pb, line, closed, i64::MAX).unwrap_or((
        i64::MAX,
        PointNm::ZERO,
        PointNm::ZERO,
        false,
    ))
}

/// Cutoff-accelerated exact distance between solid polygon `poly` and polyline/ring `line`.
///
/// Returns `Some((dist_nm, pt_on_poly, pt_on_line, overlapping_or_touching))` if `dist_nm <= max_dist_nm`.
pub(crate) fn polygon_to_polyline_witness_within(
    poly: &PolygonNm,
    poly_bbox: BBoxNm,
    line: &[PointNm],
    closed: bool,
    max_dist_nm: i64,
) -> Option<(i64, PointNm, PointNm, bool)> {
    if poly.outer.len() < 3 || line.is_empty() {
        return None;
    }
    if line.len() == 1 {
        let p = line[0];
        let (d, pt_poly, hit) = point_to_polygon_witness(p, poly);
        return (d <= max_dist_nm).then_some((d, pt_poly, p, hit));
    }

    let line_bbox = ring_to_bbox(line)?;
    if bbox_axis_distance_nm(poly_bbox, line_bbox) > max_dist_nm {
        return None;
    }

    if poly_bbox.contains_point(line[0]) && point_in_polygon(line[0], poly) {
        return Some((0, line[0], line[0], true));
    }

    let window_line = bbox_expanded(poly_bbox, max_dist_nm);
    let mut line_edges: Vec<(PointNm, PointNm, BBoxNm)> = Vec::new();
    let seg_count = if closed && line.len() >= 3 {
        line.len()
    } else {
        line.len() - 1
    };
    for i in 0..seg_count {
        let s = line[i];
        let e = line[(i + 1) % line.len()];
        let eb = seg_bbox(s, e);
        if bboxes_overlap(eb, window_line) {
            // Check vertex inside poly for disconnected nearby curve pieces
            if poly_bbox.contains_point(s) && point_in_polygon(s, poly) {
                return Some((0, s, s, true));
            }
            line_edges.push((s, e, eb));
        }
    }
    if line_edges.is_empty() {
        return None;
    }

    let window_poly = bbox_expanded(line_bbox, max_dist_nm);
    let poly_edges: Vec<(PointNm, PointNm, BBoxNm)> = poly_rings(poly)
        .filter(|r| r.len() >= 2)
        .flat_map(|r| closed_ring_edges(r))
        .filter_map(|(s, e)| {
            let eb = seg_bbox(s, e);
            bboxes_overlap(eb, window_poly).then_some((s, e, eb))
        })
        .collect();
    if poly_edges.is_empty() {
        return None;
    }

    edge_sets_witness_within(&poly_edges, &line_edges, max_dist_nm)
}

/// Core exact edge-set vs edge-set minimum distance with automatic R-tree acceleration
/// for large polygons (e.g. copper pours).
fn edge_sets_witness_within(
    edges_a: &[(PointNm, PointNm, BBoxNm)],
    edges_b: &[(PointNm, PointNm, BBoxNm)],
    max_dist_nm: i64,
) -> Option<(i64, PointNm, PointNm, bool)> {
    const RTREE_EDGE_THRESHOLD: usize = 64;

    let mut best: Option<(i64, PointNm, PointNm)> = None;
    let mut cutoff = max_dist_nm;

    if edges_a.len() > RTREE_EDGE_THRESHOLD && edges_b.len() > RTREE_EDGE_THRESHOLD {
        // Seed `cutoff` with a quick upper bound if currently unbounded (`i64::MAX`).
        if cutoff == i64::MAX {
            let seed_d = dist_nm_i64(edges_a[0].0, edges_b[0].0);
            best = Some((seed_d, edges_a[0].0, edges_b[0].0));
            cutoff = seed_d;
        }
        let swap = edges_a.len() > edges_b.len();
        let (outer_edges, indexed_edges) = if swap {
            (edges_b, edges_a)
        } else {
            (edges_a, edges_b)
        };
        let tree: RTree<IndexedBox> = RTree::bulk_load(
            indexed_edges
                .iter()
                .enumerate()
                .map(|(i, &(_, _, eb))| IndexedBox::new(eb, i))
                .collect(),
        );
        for &(o0, o1, ob) in outer_edges {
            let query = bbox_to_aabb(bbox_expanded(ob, cutoff));
            for entry in tree.locate_in_envelope_intersecting(&query) {
                let (i0, i1, ib) = indexed_edges[entry.idx];
                if bbox_axis_distance_nm(ob, ib) > cutoff {
                    continue;
                }
                let (d, po, pi, hit) = segment_to_segment_exact(o0, o1, i0, i1);
                let (pa, pb) = if swap { (pi, po) } else { (po, pi) };
                if hit || d == 0 {
                    return Some((0, pa, pb, true));
                }
                if d <= cutoff && best.is_none_or(|(bd, _, _)| d < bd) {
                    best = Some((d, pa, pb));
                    cutoff = d;
                }
            }
        }
    } else {
        for &(a0, a1, ab) in edges_a {
            for &(b0, b1, bb) in edges_b {
                if bbox_axis_distance_nm(ab, bb) > cutoff {
                    continue;
                }
                let (d, pa, pb, hit) = segment_to_segment_exact(a0, a1, b0, b1);
                if hit || d == 0 {
                    return Some((0, pa, pb, true));
                }
                if d <= cutoff && best.is_none_or(|(bd, _, _)| d < bd) {
                    best = Some((d, pa, pb));
                    cutoff = d;
                }
            }
        }
    }

    best.and_then(|(d, pa, pb)| (d <= max_dist_nm).then_some((d, pa, pb, d == 0)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pcb_ir::{
        ApertureDef, ApertureId, ApertureShape, BoardProfile, CapStyle, Contour, ContourSegment,
        Layer, LayerId, LayerSpan, MetaId, Polarity, Primitive, PrimitiveKind,
    };

    fn rect_poly(x0: i64, y0: i64, x1: i64, y1: i64) -> PolygonNm {
        PolygonNm {
            outer: vec![
                PointNm::new(x0, y0),
                PointNm::new(x1, y0),
                PointNm::new(x1, y1),
                PointNm::new(x0, y1),
            ],
            holes: Vec::new(),
        }
    }

    fn rect_contour(x0: i64, y0: i64, x1: i64, y1: i64) -> Contour {
        let p0 = PointNm::new(x0, y0);
        let p1 = PointNm::new(x1, y0);
        let p2 = PointNm::new(x1, y1);
        let p3 = PointNm::new(x0, y1);
        Contour {
            segments: vec![
                ContourSegment::Line { start: p0, end: p1 },
                ContourSegment::Line { start: p1, end: p2 },
                ContourSegment::Line { start: p2, end: p3 },
                ContourSegment::Line { start: p3, end: p0 },
            ],
        }
    }

    fn copper_layer_with_rects(
        id: u32,
        index: u16,
        side: CopperSide,
        rects: &[(i64, i64, i64, i64)],
    ) -> Layer {
        let mut layer = Layer::new(
            LayerId(id),
            format!("L{index}"),
            format!("l{index}.gbr"),
            LayerRole::Copper {
                index,
                side,
                kind: None,
            },
        );
        for (i, &(x0, y0, x1, y1)) in rects.iter().enumerate() {
            layer.primitives.push(Primitive {
                polarity: Polarity::Dark,
                draw_order: i as u32,
                meta_id: MetaId::NONE,
                kind: PrimitiveKind::Region {
                    contours: vec![rect_contour(x0, y0, x1, y1)],
                },
            });
        }
        layer
    }

    #[test]
    fn exact_distances_and_witnesses() {
        assert_eq!(
            dist_nm_i64(PointNm::new(0, 0), PointNm::new(300_000, 400_000)),
            500_000
        );
        let (pt, d) = point_to_segment_exact(
            PointNm::new(50_000, 150_000),
            PointNm::new(0, 0),
            PointNm::new(100_000, 0),
        );
        assert_eq!(pt, PointNm::new(50_000, 0));
        assert_eq!(d, 150_000);

        let a = rect_poly(0, 0, 1_000_000, 1_000_000);
        let b = rect_poly(1_150_000, 0, 2_150_000, 1_000_000);
        let (dist, _, _, hit) = polygon_to_polygon_witness(&a, &b);
        assert_eq!(dist, 150_000);
        assert!(!hit);
    }

    #[test]
    fn drc001_exact_boundary_passes_and_1nm_under_fails() {
        let mut board = Board::new("clearance_test");
        // Two pads separated by exactly 150_000 nm (should pass) and a third separated by 149_999 nm (should fail).
        board.layers.push(copper_layer_with_rects(
            0,
            1,
            CopperSide::Top,
            &[
                (0, 0, 1_000_000, 1_000_000),
                (1_150_000, 0, 2_150_000, 1_000_000),
                (2_299_999, 0, 3_299_999, 1_000_000),
            ],
        ));
        let mut deck = DrcRuleDeck::default();
        deck.copper.min_clearance.value_nm = 150_000;
        deck.copper.to_board_edge.enabled = false;
        deck.copper.to_cutout.enabled = false;
        deck.board.min_slot_width.enabled = false;
        deck.board.copper_to_vscore.enabled = false;

        let cancel = AtomicBool::new(false);
        let report = run_drc(&board, None, &deck, &cancel, |_| {}).expect("drc ok");
        assert_eq!(report.violations.len(), 1);
        let v = &report.violations[0];
        assert_eq!(v.rule_id, DrcRuleId::Drc001CopperClearance);
        assert_eq!(v.measured_nm, Some(149_999));
        assert_eq!(v.required_nm, Some(150_000));
        assert!(v.witness_segment_nm.is_some());
    }

    #[test]
    fn drc001_outer_vs_inner_threshold_and_same_net_filtering() {
        let mut board = Board::new("inner_and_net");
        // Top layer: two pads 140 um apart (violates outer 150 um).
        board.layers.push(copper_layer_with_rects(
            0,
            1,
            CopperSide::Top,
            &[
                (0, 0, 1_000_000, 1_000_000),
                (1_140_000, 0, 2_140_000, 1_000_000),
            ],
        ));
        // Inner layer: two pads 140 um apart (passes inner 125 um).
        board.layers.push(copper_layer_with_rects(
            1,
            2,
            CopperSide::Inner,
            &[
                (0, 0, 1_000_000, 1_000_000),
                (1_140_000, 0, 2_140_000, 1_000_000),
            ],
        ));
        let mut deck = DrcRuleDeck::default();
        deck.copper.min_clearance.value_nm = 150_000;
        deck.copper.min_clearance.inner_value_nm = Some(125_000);

        let cancel = AtomicBool::new(false);
        let report = run_drc(&board, None, &deck, &cancel, |_| {}).expect("drc ok");
        assert_eq!(report.violations.len(), 1);
        assert_eq!(report.violations[0].layer_idx, Some(0));

        // Now supply a PhysicalNetlist putting both Top islands on the same net -> filtered out.
        let mut nl = PhysicalNetlist::default();
        let isl0 = pcb_ir::CopperIsland {
            layer_idx: 0,
            copper_layer_index: 1,
            polygon: rect_poly(0, 0, 1_000_000, 1_000_000),
            bbox: BBoxNm::new(PointNm::new(0, 0), PointNm::new(1_000_000, 1_000_000)),
            source_primitives: vec![0],
        };
        let isl1 = pcb_ir::CopperIsland {
            layer_idx: 0,
            copper_layer_index: 1,
            polygon: rect_poly(1_140_000, 0, 2_140_000, 1_000_000),
            bbox: BBoxNm::new(
                PointNm::new(1_140_000, 0),
                PointNm::new(2_140_000, 1_000_000),
            ),
            source_primitives: vec![1],
        };
        nl.islands = vec![isl0, isl1];
        nl.island_to_net = vec![PhysicalNetId(0), PhysicalNetId(0)];

        let report_same_net = run_drc(&board, Some(&nl), &deck, &cancel, |_| {}).expect("drc ok");
        assert!(report_same_net.violations.is_empty());

        deck.options.same_net_filtering = false;
        let report_no_filter = run_drc(&board, Some(&nl), &deck, &cancel, |_| {}).expect("drc ok");
        assert_eq!(report_no_filter.violations.len(), 1);
        assert_eq!(
            report_no_filter.violations[0].affected_features,
            vec![(0, 0), (0, 1)]
        );
    }

    #[test]
    fn drc002_edge_drc003_cutout_drc040_slot_drc041_vscore() {
        let mut board = Board::new("board_checks");
        board.profile = Some(BoardProfile {
            outer: rect_contour(0, 0, 20_000_000, 20_000_000),
            cutouts: vec![
                // Narrow cutout 500 um wide (< 800 um min slot width)
                rect_contour(10_000_000, 10_000_000, 15_000_000, 10_500_000),
            ],
            is_closed: true,
        });
        board.layers.push(copper_layer_with_rects(
            0,
            1,
            CopperSide::Top,
            &[
                // 200 um from left board edge (< 300 um -> DRC002)
                (200_000, 5_000_000, 1_200_000, 6_000_000),
                // 100 um from cutout (< 300 um -> DRC003)
                (10_000_000, 9_400_000, 11_000_000, 9_900_000),
                // 250 um from V-score at y = 18_000_000 (< 400 um -> DRC041)
                (5_000_000, 17_000_000, 6_000_000, 17_750_000),
            ],
        ));

        // Drill layer with narrow 600 um slot (< 800 um -> DRC040)
        let mut drill = Layer::new(
            LayerId(1),
            "Drill".into(),
            "drill.xln".into(),
            LayerRole::Drill {
                plated: false,
                mixed_plating: false,
                span: LayerSpan::ThroughHole,
                kind: pcb_ir::DrillLayerKind::Rout,
            },
        );
        drill.primitives.push(Primitive {
            polarity: Polarity::Dark,
            draw_order: 0,
            meta_id: MetaId::NONE,
            kind: PrimitiveKind::DrillSlot {
                path: vec![ContourSegment::Line {
                    start: PointNm::new(3_000_000, 3_000_000),
                    end: PointNm::new(5_000_000, 3_000_000),
                }],
                width_nm: 600_000,
                plated: false,
                span: LayerSpan::ThroughHole,
                tool_number: Some(1),
            },
        });
        board.layers.push(drill);

        // V-Score layer with horizontal scoring line at y = 18 mm
        let mut vscore = Layer::new(
            LayerId(2),
            "VScore".into(),
            "vscore.gbr".into(),
            LayerRole::VScore { side: None },
        );
        vscore.apertures.push(ApertureDef {
            id: ApertureId(0),
            d_code: 10,
            shape: ApertureShape::Circle {
                diameter_nm: 0,
                hole_diameter_nm: None,
            },
            meta_id: MetaId::NONE,
        });
        vscore.primitives.push(Primitive {
            polarity: Polarity::Dark,
            draw_order: 0,
            meta_id: MetaId::NONE,
            kind: PrimitiveKind::TraceSegment {
                start: PointNm::new(0, 18_000_000),
                end: PointNm::new(20_000_000, 18_000_000),
                width_nm: 0,
                cap_style: CapStyle::Round,
            },
        });
        board.layers.push(vscore);

        let deck = DrcRuleDeck::default();
        let cancel = AtomicBool::new(false);
        let report = run_drc(&board, None, &deck, &cancel, |_| {}).expect("drc ok");

        let has_rule = |id: DrcRuleId| report.violations.iter().any(|v| v.rule_id == id);
        assert!(has_rule(DrcRuleId::Drc002CopperToBoardEdge));
        assert!(has_rule(DrcRuleId::Drc003CopperToCutout));
        assert!(has_rule(DrcRuleId::Drc041CopperToVScore));
        let slot_violations: Vec<_> = report
            .violations
            .iter()
            .filter(|v| v.rule_id == DrcRuleId::Drc040MinSlotWidth)
            .collect();
        assert_eq!(slot_violations.len(), 2);
        // Drill slot (layer_idx = Some(1)) sorts before board-level cutout (layer_idx = None).
        assert_eq!(slot_violations[0].layer_idx, Some(1));
        assert_eq!(slot_violations[0].measured_nm, Some(600_000));
        assert_eq!(slot_violations[1].layer_idx, None);
        assert_eq!(slot_violations[1].measured_nm, Some(500_000));
    }

    #[test]
    fn cancellation_returns_cancelled_error() {
        let board = Board::new("cancel");
        let deck = DrcRuleDeck::default();
        let cancel = AtomicBool::new(true);
        let err = run_drc(&board, None, &deck, &cancel, |_| {}).unwrap_err();
        assert!(matches!(err, DrcError::Cancelled));
    }

    #[test]
    fn helpers_antipad_containment_and_drill_spans() {
        // Polygon with a hole (anti-pad) enclosing an inner pad cleanly.
        let pour = PolygonNm {
            outer: vec![
                PointNm::new(0, 0),
                PointNm::new(10_000_000, 0),
                PointNm::new(10_000_000, 10_000_000),
                PointNm::new(0, 10_000_000),
            ],
            holes: vec![vec![
                PointNm::new(3_000_000, 3_000_000),
                PointNm::new(3_000_000, 7_000_000),
                PointNm::new(7_000_000, 7_000_000),
                PointNm::new(7_000_000, 3_000_000),
            ]],
        };
        let inner_pad = rect_poly(4_000_000, 4_000_000, 6_000_000, 6_000_000);
        let (d, _, _, hit) = polygon_to_polygon_witness(&pour, &inner_pad);
        assert_eq!(d, 1_000_000);
        assert!(!hit);

        // Point inside pad -> boundary distance is 1_000_000 nm (for annular ring calculation).
        let (d_solid, _, inside) =
            point_to_polygon_witness(PointNm::new(5_000_000, 5_000_000), &inner_pad);
        assert_eq!(d_solid, 0);
        assert!(inside);
        let (d_bound, _) =
            point_to_polygon_boundary_witness(PointNm::new(5_000_000, 5_000_000), &inner_pad)
                .unwrap();
        assert_eq!(d_bound, 1_000_000);

        // Drill span & backdrill trimming helpers.
        let cu = [1u16, 2, 3, 4];
        assert_eq!(drill_layer_copper_span(LayerSpan::ThroughHole, &cu), (1, 4));
        assert_eq!(
            drill_layer_copper_span(LayerSpan::Blind { from: 4, to: 2 }, &cu),
            (2, 4)
        );
        assert_eq!(trim_span_by_backdrill((1, 4), (3, 4)), Some((1, 2)));
        assert_eq!(trim_span_by_backdrill((1, 4), (1, 2)), Some((3, 4)));
        assert_eq!(trim_span_by_backdrill((1, 4), (1, 4)), None);
    }

    #[test]
    fn drc040_rotated_narrow_cutout_and_large_circle_cutout() {
        // 45-deg rotated narrow slot (width ~ 400 um < 800 um -> must fail)
        let rotated_narrow = Contour {
            segments: vec![
                ContourSegment::Line {
                    start: PointNm::new(2_000_000, 2_000_000),
                    end: PointNm::new(5_000_000, 5_000_000),
                },
                ContourSegment::Line {
                    start: PointNm::new(5_000_000, 5_000_000),
                    end: PointNm::new(4_717_157, 5_282_843),
                },
                ContourSegment::Line {
                    start: PointNm::new(4_717_157, 5_282_843),
                    end: PointNm::new(1_717_157, 2_282_843),
                },
                ContourSegment::Line {
                    start: PointNm::new(1_717_157, 2_282_843),
                    end: PointNm::new(2_000_000, 2_000_000),
                },
            ],
        };
        // Large 3 mm diameter circular cutout (must pass 800 um min slot width)
        let large_circle = Contour {
            segments: vec![ContourSegment::Arc {
                start: PointNm::new(11_500_000, 10_000_000),
                end: PointNm::new(11_500_000, 10_000_000),
                center: PointNm::new(10_000_000, 10_000_000),
                clockwise: false,
                full_circle: true,
            }],
        };

        let mut board = Board::new("rotated_cutouts");
        board.profile = Some(BoardProfile {
            outer: rect_contour(0, 0, 20_000_000, 20_000_000),
            cutouts: vec![rotated_narrow, large_circle],
            is_closed: true,
        });
        let deck = DrcRuleDeck::default();
        let cancel = AtomicBool::new(false);
        let report = run_drc(&board, None, &deck, &cancel, |_| {}).expect("drc ok");
        assert_eq!(report.violations.len(), 1);
        assert_eq!(report.violations[0].rule_id, DrcRuleId::Drc040MinSlotWidth);
        let measured = report.violations[0].measured_nm.unwrap();
        assert!(
            (395_000..=405_000).contains(&measured),
            "measured={measured}"
        );
    }

    #[test]
    fn violation_cap_records_capped_rule() {
        let mut board = Board::new("cap_test");
        // 5 pads spaced 50 um apart (at least 4 adjacent pairs violate 150 um).
        let mut rects = Vec::new();
        for i in 0..5 {
            let x0 = i * 1_050_000;
            rects.push((x0, 0, x0 + 1_000_000, 1_000_000));
        }
        board
            .layers
            .push(copper_layer_with_rects(0, 1, CopperSide::Top, &rects));

        let mut deck = DrcRuleDeck::default();
        deck.options.max_violations_per_rule = 2;
        let cancel = AtomicBool::new(false);
        let report = run_drc(&board, None, &deck, &cancel, |_| {}).expect("drc ok");
        assert_eq!(report.violations.len(), 2);
        assert_eq!(report.capped_rules, vec![DrcRuleId::Drc001CopperClearance]);
    }
}

#[cfg(test)]
#[path = "tests.rs"]
mod suite_tests;
