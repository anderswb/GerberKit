//! CAM Intake Pre-Flight Audit (`PF001`–`PF020`).
//!
//! Pure, deterministic structural, registration, stackup, and Gerber/Excellon hygiene checks
//! that complete in `< 25 ms` on dense multi-layer boards.

use std::collections::{BTreeMap, HashMap, VecDeque};

use pcb_geom::{LayerSpatialIndex, RENDER_ARC_TOL_NM, linearize_contour, ring_signed_area2_i128};
use pcb_ir::{
    BBoxNm, Board, BoardProfile, CopperSide, FilePolarity, Layer, LayerRole, MM_NM, PointNm,
    Polarity, PrimitiveKind, Side, WarningCategory, WarningSeverity,
};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

/// Maximum margin outside a closed board profile before `PF004` fires (2.0 mm).
const PROFILE_MARGIN_NM: i64 = 2 * MM_NM;
/// Maximum bounding-box span of a single painted-pad cluster for `PF012` (5.0 mm).
const PAINTED_PAD_MAX_SPAN_NM: i128 = 5 * (MM_NM as i128);
/// Maximum number of painted-pad findings reported per copper layer.
const MAX_PAINTED_PAD_SAMPLES_PER_LAYER: usize = 10;

/// Severity of a Pre-Flight Audit finding.
///
/// Ordered from highest to lowest severity (`Error < Warning < Info`) so sorting
/// naturally places errors first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum PreflightSeverity {
    /// Likely fab hold / broken manufacturing output.
    Error,
    /// Suspicious or incomplete package; verify before fab.
    Warning,
    /// CAM hygiene / best-practice notice.
    Info,
}

impl PreflightSeverity {
    /// Short uppercase badge label used in UI and CLI output.
    pub const fn badge(self) -> &'static str {
        match self {
            Self::Error => "ERROR",
            Self::Warning => "WARN",
            Self::Info => "INFO",
        }
    }
}

/// Stable rule identifier for CAM Intake Pre-Flight checks (`PF001`–`PF020`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum PreflightRuleId {
    PF001MissingOutline,
    PF002UnclosedOutline,
    PF003DrillRegistrationMismatch,
    PF004LayerExtentsOutsideProfile,
    PF005SameCoordinatesMismatch,
    PF006NegativeCopperWithoutProfile,
    PF007MissingSolderMask,
    PF008MissingDrillsOnMultilayer,
    PF009TruncatedFile,
    PF010ZeroSizePhysicalAperture,
    PF011SelfIntersectingCutIn,
    PF012PaintedPadsDetected,
    PF013DuplicateLayerRole,
    PF014EmptyPhysicalLayer,
    PF015ImplicitDrillTools,
    PF016ZeroDiameterDrillTool,
    PF017InferredExcellonFormat,
    PF018UnclassifiedLayer,
    PF019LegacyNegativeImagePolarity,
    PF020MisalignedNetlist,
}

impl PreflightRuleId {
    /// Canonical short rule code (e.g. `"PF003"`).
    pub const fn code(self) -> &'static str {
        match self {
            Self::PF001MissingOutline => "PF001",
            Self::PF002UnclosedOutline => "PF002",
            Self::PF003DrillRegistrationMismatch => "PF003",
            Self::PF004LayerExtentsOutsideProfile => "PF004",
            Self::PF005SameCoordinatesMismatch => "PF005",
            Self::PF006NegativeCopperWithoutProfile => "PF006",
            Self::PF007MissingSolderMask => "PF007",
            Self::PF008MissingDrillsOnMultilayer => "PF008",
            Self::PF009TruncatedFile => "PF009",
            Self::PF010ZeroSizePhysicalAperture => "PF010",
            Self::PF011SelfIntersectingCutIn => "PF011",
            Self::PF012PaintedPadsDetected => "PF012",
            Self::PF013DuplicateLayerRole => "PF013",
            Self::PF014EmptyPhysicalLayer => "PF014",
            Self::PF015ImplicitDrillTools => "PF015",
            Self::PF016ZeroDiameterDrillTool => "PF016",
            Self::PF017InferredExcellonFormat => "PF017",
            Self::PF018UnclassifiedLayer => "PF018",
            Self::PF019LegacyNegativeImagePolarity => "PF019",
            Self::PF020MisalignedNetlist => "PF020",
        }
    }
}

/// Contextual quick action attached to a Pre-Flight finding for one-click remediation in `pcb-ui`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PreflightQuickAction {
    /// Open the Stackup & Formats editor with the Drill Format popover scoped to `layer_idx`.
    OpenExcellonFormatOverride { layer_idx: usize },
    /// Expand and focus `layer_idx` in the Layers panel.
    FocusLayer { layer_idx: usize },
}

/// Single diagnostic finding emitted by [`run_preflight`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreflightFinding {
    pub rule_id: PreflightRuleId,
    pub severity: PreflightSeverity,
    pub title: String,
    pub detail: String,
    pub layer_idx: Option<usize>,
    pub file: Option<String>,
    pub location_nm: Option<PointNm>,
    /// Optional `(layer_idx, prim_idx)` pairs highlighted on the canvas when selected.
    pub affected_features: Vec<(usize, usize)>,
    pub quick_action: Option<PreflightQuickAction>,
}

/// Complete, deterministically sorted output of [`run_preflight`].
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PreflightReport {
    pub findings: Vec<PreflightFinding>,
    pub checks_run: usize,
    pub error_count: usize,
    pub warning_count: usize,
    pub info_count: usize,
}

impl PreflightReport {
    /// Returns `true` when there are zero `Error` and zero `Warning` findings.
    #[inline]
    pub const fn is_clean(&self) -> bool {
        self.error_count == 0 && self.warning_count == 0
    }
}

/// Run the full CAM Intake Pre-Flight Audit (`PF001`–`PF020`) against `board`.
///
/// This function is pure, deterministic, and side-effect-free. `spatial_indices` should be
/// aligned with `board.layers` (if shorter or empty, spatial checks gracefully fall back).
pub fn run_preflight(board: &Board, spatial_indices: &[LayerSpatialIndex]) -> PreflightReport {
    let single_file = board.layers.len() <= 1;
    let mut findings = Vec::new();

    // Precompute closed board profile bbox & area once
    let closed_profile_bbox = board
        .profile
        .as_ref()
        .filter(|p| p.is_closed)
        .and_then(|p| {
            let (bbox, area2) = profile_bbox_and_area2(p)?;
            (area2 > 0).then_some(bbox)
        });

    let has_outline_layer = board
        .layers
        .iter()
        .any(|l| matches!(l.role, LayerRole::Outline { .. }));

    // Build quick filename -> first layer index lookup
    let mut layer_by_file: HashMap<&str, usize> = HashMap::with_capacity(board.layers.len());
    for (idx, layer) in board.layers.iter().enumerate() {
        layer_by_file
            .entry(layer.source_filename.as_str())
            .or_insert(idx);
    }

    // PF001: Missing Board Outline (suppressed in single-file mode)
    if !single_file && !has_outline_layer && board.profile.is_none() {
        findings.push(PreflightFinding {
            rule_id: PreflightRuleId::PF001MissingOutline,
            severity: PreflightSeverity::Error,
            title: "Missing board outline".into(),
            detail: "No Outline/Profile layer was found in this package. Fab houses require a closed board profile to route the PCB.".into(),
            layer_idx: None,
            file: None,
            location_nm: None,
            affected_features: Vec::new(),
            quick_action: None,
        });
    }

    // PF002: Unclosed Board Outline
    if (has_outline_layer || board.profile.is_some()) && closed_profile_bbox.is_none() {
        let outline_idx = board
            .layers
            .iter()
            .position(|l| matches!(l.role, LayerRole::Outline { .. }));
        let gap_warning = board
            .warnings
            .iter()
            .filter(|w| w.category == WarningCategory::ProfileGap)
            .find(|w| w.severity != WarningSeverity::Info && w.location_nm.is_some())
            .or_else(|| {
                board
                    .warnings
                    .iter()
                    .find(|w| w.category == WarningCategory::ProfileGap)
            });

        let location_nm = gap_warning.and_then(|w| w.location_nm);
        let file = outline_idx
            .map(|i| board.layers[i].source_filename.clone())
            .or_else(|| gap_warning.map(|w| w.file.clone()));
        let detail = if let Some(w) = gap_warning {
            w.message.clone()
        } else {
            "Board outline layer does not form a closed non-zero-area contour.".into()
        };

        findings.push(PreflightFinding {
            rule_id: PreflightRuleId::PF002UnclosedOutline,
            severity: PreflightSeverity::Error,
            title: "Unclosed board outline".into(),
            detail,
            layer_idx: outline_idx,
            file,
            location_nm,
            affected_features: Vec::new(),
            quick_action: outline_idx
                .map(|layer_idx| PreflightQuickAction::FocusLayer { layer_idx }),
        });
    }

    // PF003: Drill Registration / Scale Mismatch
    let ref_envelope = closed_profile_bbox.or_else(|| {
        let mut merged: Option<BBoxNm> = None;
        for layer in &board.layers {
            if matches!(layer.role, LayerRole::Copper { .. })
                && let Some(lb) = layer.bbox
            {
                merged = Some(match merged {
                    Some(acc) => acc.union(lb),
                    None => lb,
                });
            }
        }
        merged
    });

    if let Some(ref_bbox) = ref_envelope
        && (ref_bbox.width() > 0 || ref_bbox.height() > 0)
    {
        let expanded = ref_bbox.expand_by(PROFILE_MARGIN_NM);
        for (li, layer) in board.layers.iter().enumerate() {
            if !matches!(layer.role, LayerRole::Drill { .. }) || layer.primitives.is_empty() {
                continue;
            }
            let Some(db) = layer.bbox else {
                continue;
            };

            let has_nc_drill_prims = layer.primitives.iter().any(|p| {
                matches!(
                    p.kind,
                    PrimitiveKind::DrillHit { .. } | PrimitiveKind::DrillSlot { .. }
                )
            });
            let hit_count = layer
                .primitives
                .iter()
                .filter(|p| {
                    matches!(
                        p.kind,
                        PrimitiveKind::DrillHit { .. }
                            | PrimitiveKind::DrillSlot { .. }
                            | PrimitiveKind::Flash { .. }
                    )
                })
                .count();

            let disjoint = !bboxes_intersect(db, expanded);
            let oversized = (ref_bbox.width() > 0 && db.width() * 2 > ref_bbox.width() * 5)
                || (ref_bbox.height() > 0 && db.height() * 2 > ref_bbox.height() * 5);
            let undersized = hit_count >= 10
                && ref_bbox.width() > 0
                && ref_bbox.height() > 0
                && db.width() * 10 < ref_bbox.width()
                && db.height() * 10 < ref_bbox.height();

            if disjoint || oversized || undersized {
                let reason = if disjoint {
                    "Drill extents do not overlap the board envelope (offset or wrong units/format)."
                } else if oversized {
                    "Drill extents exceed 2.5x the board envelope (likely mm/inch or missing-decimal scale mismatch)."
                } else {
                    "Drill extents span less than 0.1x of the board envelope across 10+ hits (likely wrong int:dec or LZ/TZ format)."
                };
                let quick_action = if has_nc_drill_prims {
                    PreflightQuickAction::OpenExcellonFormatOverride { layer_idx: li }
                } else {
                    PreflightQuickAction::FocusLayer { layer_idx: li }
                };
                findings.push(PreflightFinding {
                    rule_id: PreflightRuleId::PF003DrillRegistrationMismatch,
                    severity: PreflightSeverity::Error,
                    title: format!("Drill registration mismatch ({})", layer.name),
                    detail: reason.into(),
                    layer_idx: Some(li),
                    file: Some(layer.source_filename.clone()),
                    location_nm: Some(db.center()),
                    affected_features: Vec::new(),
                    quick_action: Some(quick_action),
                });
            }
        }
    }

    // PF004: Layer Extents Outside Profile
    if let Some(pb) = closed_profile_bbox {
        let margin = i128::from(PROFILE_MARGIN_NM);
        for (li, layer) in board.layers.iter().enumerate() {
            if !layer.role.is_physical_imaging_layer() {
                continue;
            }
            let Some(lb) = layer.bbox else {
                continue;
            };
            let over_left = i128::from(pb.min.x) - i128::from(lb.min.x);
            let over_right = i128::from(lb.max.x) - i128::from(pb.max.x);
            let over_bottom = i128::from(pb.min.y) - i128::from(lb.min.y);
            let over_top = i128::from(lb.max.y) - i128::from(pb.max.y);
            let max_over = over_left.max(over_right).max(over_bottom).max(over_top);
            if max_over > margin {
                let corner = PointNm::new(
                    if over_right >= over_left {
                        lb.max.x
                    } else {
                        lb.min.x
                    },
                    if over_top >= over_bottom {
                        lb.max.y
                    } else {
                        lb.min.y
                    },
                );
                let over_mm = (max_over as f64) / (MM_NM as f64);
                findings.push(PreflightFinding {
                    rule_id: PreflightRuleId::PF004LayerExtentsOutsideProfile,
                    severity: PreflightSeverity::Warning,
                    title: format!("Layer extends outside board profile ({})", layer.name),
                    detail: format!(
                        "Bounding box extends {over_mm:.2} mm beyond the closed board profile (> 2.0 mm threshold)."
                    ),
                    layer_idx: Some(li),
                    file: Some(layer.source_filename.clone()),
                    location_nm: Some(corner),
                    affected_features: Vec::new(),
                    quick_action: Some(PreflightQuickAction::FocusLayer { layer_idx: li }),
                });
            }
        }
    }

    // PF005: Mismatched %TF.SameCoordinates GUID
    {
        let mut by_guid: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
        for (li, layer) in board.layers.iter().enumerate() {
            if let Some(sym) = layer.same_coordinates_id
                && let Some(raw_guid) = board.interner.resolve(sym)
            {
                let guid = raw_guid.trim();
                if !guid.is_empty() {
                    by_guid.entry(guid).or_default().push(li);
                }
            }
        }
        if by_guid.len() >= 2 {
            let summary: Vec<String> = by_guid
                .iter()
                .map(|(guid, idxs)| format!("{guid} ({} layer(s))", idxs.len()))
                .collect();
            let first_layer = by_guid.values().next().and_then(|v| v.first().copied());
            findings.push(PreflightFinding {
                rule_id: PreflightRuleId::PF005SameCoordinatesMismatch,
                severity: PreflightSeverity::Warning,
                title: "Mismatched %TF.SameCoordinates GUIDs".into(),
                detail: format!(
                    "Gerber X2 layers declare {} distinct SameCoordinates GUIDs: {}. Files may come from different export revisions or origins.",
                    by_guid.len(),
                    summary.join(", ")
                ),
                layer_idx: first_layer,
                file: first_layer.map(|i| board.layers[i].source_filename.clone()),
                location_nm: None,
                affected_features: Vec::new(),
                quick_action: first_layer
                    .map(|layer_idx| PreflightQuickAction::FocusLayer { layer_idx }),
            });
        }
    }

    // PF006: Negative Copper Without Closed Profile
    if closed_profile_bbox.is_none() {
        for (li, layer) in board.layers.iter().enumerate() {
            if matches!(layer.role, LayerRole::Copper { .. })
                && layer.file_polarity == FilePolarity::Negative
            {
                findings.push(PreflightFinding {
                    rule_id: PreflightRuleId::PF006NegativeCopperWithoutProfile,
                    severity: PreflightSeverity::Error,
                    title: format!("Negative copper layer without closed profile ({})", layer.name),
                    detail: "Negative-polarity copper plane requires a closed board outline so the fabricator can bound the physical copper area.".into(),
                    layer_idx: Some(li),
                    file: Some(layer.source_filename.clone()),
                    location_nm: None,
                    affected_features: Vec::new(),
                    quick_action: Some(PreflightQuickAction::FocusLayer { layer_idx: li }),
                });
            }
        }
    }

    // PF007: Missing Solder Mask (suppressed in single-file mode)
    if !single_file {
        let has_top_cu = board.layers.iter().any(|l| {
            matches!(
                l.role,
                LayerRole::Copper {
                    side: CopperSide::Top,
                    ..
                }
            )
        });
        let has_bot_cu = board.layers.iter().any(|l| {
            matches!(
                l.role,
                LayerRole::Copper {
                    side: CopperSide::Bottom,
                    ..
                }
            )
        });
        let has_top_sm = board.layers.iter().any(|l| {
            matches!(
                l.role,
                LayerRole::SolderMask {
                    side: Side::Top,
                    ..
                }
            )
        });
        let has_bot_sm = board.layers.iter().any(|l| {
            matches!(
                l.role,
                LayerRole::SolderMask {
                    side: Side::Bottom,
                    ..
                }
            )
        });

        if has_top_cu && !has_top_sm {
            findings.push(PreflightFinding {
                rule_id: PreflightRuleId::PF007MissingSolderMask,
                severity: PreflightSeverity::Warning,
                title: "Missing Top solder mask layer".into(),
                detail: "Top copper layer is present, but no Top SolderMask layer was found in the package.".into(),
                layer_idx: None,
                file: None,
                location_nm: None,
                affected_features: Vec::new(),
                quick_action: None,
            });
        }
        if has_bot_cu && !has_bot_sm {
            findings.push(PreflightFinding {
                rule_id: PreflightRuleId::PF007MissingSolderMask,
                severity: PreflightSeverity::Warning,
                title: "Missing Bottom solder mask layer".into(),
                detail: "Bottom copper layer is present, but no Bottom SolderMask layer was found in the package.".into(),
                layer_idx: None,
                file: None,
                location_nm: None,
                affected_features: Vec::new(),
                quick_action: None,
            });
        }
    }

    // PF008: Missing Drill File on Multi-Layer Board (suppressed in single-file mode)
    if !single_file {
        let copper_count = board
            .layers
            .iter()
            .filter(|l| matches!(l.role, LayerRole::Copper { .. }))
            .count();
        let drill_count = board
            .layers
            .iter()
            .filter(|l| matches!(l.role, LayerRole::Drill { .. }))
            .count();
        if copper_count >= 2 && drill_count == 0 {
            findings.push(PreflightFinding {
                rule_id: PreflightRuleId::PF008MissingDrillsOnMultilayer,
                severity: PreflightSeverity::Warning,
                title: "Missing drill file on multi-layer board".into(),
                detail: format!(
                    "Board has {copper_count} copper layers but no Excellon/XNC or Gerber drill layer."
                ),
                layer_idx: None,
                file: None,
                location_nm: None,
                affected_features: Vec::new(),
                quick_action: None,
            });
        }
    }

    // PF009: Truncated File (Missing M02* / M30 / 999)
    {
        let mut by_file: BTreeMap<&str, (Option<PointNm>, &str)> = BTreeMap::new();
        for w in &board.warnings {
            if w.category == WarningCategory::Truncation {
                by_file
                    .entry(w.file.as_str())
                    .or_insert((w.location_nm, w.message.as_str()));
            }
        }
        for (file, (loc, msg)) in by_file {
            let layer_idx = layer_by_file.get(file).copied();
            findings.push(PreflightFinding {
                rule_id: PreflightRuleId::PF009TruncatedFile,
                severity: PreflightSeverity::Error,
                title: format!("Truncated CAM file ({file})"),
                detail: msg.to_owned(),
                layer_idx,
                file: Some(file.to_owned()),
                location_nm: loc,
                affected_features: Vec::new(),
                quick_action: layer_idx
                    .map(|layer_idx| PreflightQuickAction::FocusLayer { layer_idx }),
            });
        }
    }

    // PF010: Zero-Size Aperture on Physical Layer
    {
        let mut by_file: BTreeMap<&str, (usize, Option<PointNm>, &str)> = BTreeMap::new();
        for w in &board.warnings {
            if w.category == WarningCategory::ZeroSizeAperture {
                let entry = by_file.entry(w.file.as_str()).or_insert((
                    0,
                    w.location_nm,
                    w.message.as_str(),
                ));
                entry.0 += 1;
                if entry.1.is_none() && w.location_nm.is_some() {
                    entry.1 = w.location_nm;
                }
            }
        }
        for (file, (count, loc, first_msg)) in by_file {
            let layer_idx = layer_by_file.get(file).copied();
            let detail = if count == 1 {
                first_msg.to_owned()
            } else {
                format!("{count} zero-size apertures used on physical layer (first: {first_msg}).")
            };
            findings.push(PreflightFinding {
                rule_id: PreflightRuleId::PF010ZeroSizePhysicalAperture,
                severity: PreflightSeverity::Warning,
                title: format!("Zero-size aperture on physical layer ({file})"),
                detail,
                layer_idx,
                file: Some(file.to_owned()),
                location_nm: loc,
                affected_features: Vec::new(),
                quick_action: layer_idx
                    .map(|layer_idx| PreflightQuickAction::FocusLayer { layer_idx }),
            });
        }
    }

    // PF011: Self-Intersecting G36/G37 Cut-In
    {
        let mut by_file: BTreeMap<&str, (usize, Option<PointNm>, &str)> = BTreeMap::new();
        for w in &board.warnings {
            if w.category == WarningCategory::SelfIntersectingCutIn {
                let entry = by_file.entry(w.file.as_str()).or_insert((
                    0,
                    w.location_nm,
                    w.message.as_str(),
                ));
                entry.0 += 1;
                if entry.1.is_none() && w.location_nm.is_some() {
                    entry.1 = w.location_nm;
                }
            }
        }
        for (file, (count, loc, first_msg)) in by_file {
            let layer_idx = layer_by_file.get(file).copied();
            let detail = if count == 1 {
                first_msg.to_owned()
            } else {
                format!("{count} self-intersecting region cut-ins detected (first: {first_msg}).")
            };
            findings.push(PreflightFinding {
                rule_id: PreflightRuleId::PF011SelfIntersectingCutIn,
                severity: PreflightSeverity::Warning,
                title: format!("Self-intersecting G36/G37 cut-in ({file})"),
                detail,
                layer_idx,
                file: Some(file.to_owned()),
                location_nm: loc,
                affected_features: Vec::new(),
                quick_action: layer_idx
                    .map(|layer_idx| PreflightQuickAction::FocusLayer { layer_idx }),
            });
        }
    }

    // PF012: Painted Pads Heuristic (parallel per copper layer)
    findings.extend(detect_painted_pads(board, spatial_indices));

    // PF013: Duplicate / Conflicting Layer Role
    {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
        enum RoleSlot {
            Copper(u8, u16),
            SolderMask(u8, u8),
            Silkscreen(u8, u8),
            Paste(u8),
        }

        let side_ord = |s: Side| match s {
            Side::Top => 0u8,
            Side::Bottom => 1u8,
        };
        let cu_side_ord = |s: CopperSide| match s {
            CopperSide::Top => 0u8,
            CopperSide::Inner => 1u8,
            CopperSide::Bottom => 2u8,
        };

        let mut slots: BTreeMap<RoleSlot, Vec<usize>> = BTreeMap::new();
        for (li, layer) in board.layers.iter().enumerate() {
            let slot = match layer.role {
                LayerRole::Copper { side, index, .. } => {
                    Some(RoleSlot::Copper(cu_side_ord(side), index))
                }
                LayerRole::SolderMask { side, index } => {
                    Some(RoleSlot::SolderMask(side_ord(side), index))
                }
                LayerRole::Silkscreen { side, index } => {
                    Some(RoleSlot::Silkscreen(side_ord(side), index))
                }
                LayerRole::Paste { side } => Some(RoleSlot::Paste(side_ord(side))),
                _ => None,
            };
            if let Some(s) = slot {
                slots.entry(s).or_default().push(li);
            }
        }

        for (_slot, indices) in slots {
            if indices.len() >= 2 {
                let first_idx = indices[0];
                let files: Vec<&str> = indices
                    .iter()
                    .map(|&i| board.layers[i].source_filename.as_str())
                    .collect();
                findings.push(PreflightFinding {
                    rule_id: PreflightRuleId::PF013DuplicateLayerRole,
                    severity: PreflightSeverity::Warning,
                    title: format!(
                        "Duplicate layer role ({})",
                        role_slot_label(board.layers[first_idx].role)
                    ),
                    detail: format!(
                        "{} layers claim the same stackup slot: {}.",
                        indices.len(),
                        files.join(", ")
                    ),
                    layer_idx: Some(first_idx),
                    file: Some(board.layers[first_idx].source_filename.clone()),
                    location_nm: None,
                    affected_features: Vec::new(),
                    quick_action: Some(PreflightQuickAction::FocusLayer {
                        layer_idx: first_idx,
                    }),
                });
            }
        }
    }

    // PF014: Empty Physical Layer
    for (li, layer) in board.layers.iter().enumerate() {
        let is_physical =
            layer.role.is_physical_imaging_layer() || matches!(layer.role, LayerRole::Drill { .. });
        if is_physical && layer.primitives.is_empty() {
            findings.push(PreflightFinding {
                rule_id: PreflightRuleId::PF014EmptyPhysicalLayer,
                severity: PreflightSeverity::Info,
                title: format!("Empty physical layer ({})", layer.name),
                detail: "Layer was imported with 0 drawn primitives.".into(),
                layer_idx: Some(li),
                file: Some(layer.source_filename.clone()),
                location_nm: None,
                affected_features: Vec::new(),
                quick_action: Some(PreflightQuickAction::FocusLayer { layer_idx: li }),
            });
        }
    }

    // PF015: Implicit / Comment-Only Drill Tool Definitions (`TOOL-SELECT NO`)
    {
        let mut by_file: BTreeMap<&str, &str> = BTreeMap::new();
        for w in &board.warnings {
            if w.category == WarningCategory::ImplicitDrillTools {
                by_file.entry(w.file.as_str()).or_insert(w.message.as_str());
            }
        }
        for (file, msg) in by_file {
            let layer_idx = layer_by_file.get(file).copied();
            findings.push(PreflightFinding {
                rule_id: PreflightRuleId::PF015ImplicitDrillTools,
                severity: PreflightSeverity::Warning,
                title: format!("Comment-only drill tools ({file})"),
                detail: msg.to_owned(),
                layer_idx,
                file: Some(file.to_owned()),
                location_nm: None,
                affected_features: Vec::new(),
                quick_action: layer_idx
                    .map(|layer_idx| PreflightQuickAction::FocusLayer { layer_idx }),
            });
        }
    }

    // PF016: Zero-Diameter Drill Tool
    for (li, layer) in board.layers.iter().enumerate() {
        if !matches!(layer.role, LayerRole::Drill { .. }) {
            continue;
        }
        let mut zero_count = 0usize;
        let mut first_loc: Option<PointNm> = None;
        for prim in &layer.primitives {
            match &prim.kind {
                PrimitiveKind::DrillHit {
                    center,
                    finished_diameter_nm,
                    ..
                } if *finished_diameter_nm <= 0 => {
                    zero_count += 1;
                    if first_loc.is_none() {
                        first_loc = Some(*center);
                    }
                }
                PrimitiveKind::DrillSlot { path, width_nm, .. } if *width_nm <= 0 => {
                    zero_count += 1;
                    if first_loc.is_none() {
                        first_loc = path.first().map(|seg| match *seg {
                            pcb_ir::ContourSegment::Line { start, .. }
                            | pcb_ir::ContourSegment::Arc { start, .. } => start,
                        });
                    }
                }
                _ => {}
            }
        }
        if zero_count > 0 {
            findings.push(PreflightFinding {
                rule_id: PreflightRuleId::PF016ZeroDiameterDrillTool,
                severity: PreflightSeverity::Warning,
                title: format!("Zero-diameter drill tool ({})", layer.name),
                detail: format!(
                    "{zero_count} drill hit(s)/slot(s) have a 0-diameter tool definition. Verify the tool table before fabrication."
                ),
                layer_idx: Some(li),
                file: Some(layer.source_filename.clone()),
                location_nm: first_loc,
                affected_features: Vec::new(),
                quick_action: Some(PreflightQuickAction::FocusLayer { layer_idx: li }),
            });
        }
    }

    // PF017: Inferred Excellon Coordinate Format
    {
        let mut by_file: BTreeMap<&str, &str> = BTreeMap::new();
        for w in &board.warnings {
            if w.category == WarningCategory::InferredFormat {
                by_file.entry(w.file.as_str()).or_insert(w.message.as_str());
            }
        }
        for (file, msg) in by_file {
            let Some(li) = layer_by_file.get(file).copied() else {
                continue;
            };
            if !matches!(board.layers[li].role, LayerRole::Drill { .. }) {
                continue;
            }
            let is_nc = board.layers[li].primitives.iter().any(|p| {
                matches!(
                    p.kind,
                    PrimitiveKind::DrillHit { .. } | PrimitiveKind::DrillSlot { .. }
                )
            });
            let quick_action = Some(if is_nc {
                PreflightQuickAction::OpenExcellonFormatOverride { layer_idx: li }
            } else {
                PreflightQuickAction::FocusLayer { layer_idx: li }
            });
            findings.push(PreflightFinding {
                rule_id: PreflightRuleId::PF017InferredExcellonFormat,
                severity: PreflightSeverity::Warning,
                title: format!("Inferred Excellon format ({file})"),
                detail: format!(
                    "{msg}. File lacks an explicit coordinate format header; verify drill alignment or re-export with explicit decimals/format."
                ),
                layer_idx: Some(li),
                file: Some(file.to_owned()),
                location_nm: None,
                affected_features: Vec::new(),
                quick_action,
            });
        }
    }

    // PF018: Unclassified Layer (Info, suppressed in single-file mode)
    if !single_file {
        for (li, layer) in board.layers.iter().enumerate() {
            if layer.role == LayerRole::Unknown && !layer.primitives.is_empty() {
                findings.push(PreflightFinding {
                    rule_id: PreflightRuleId::PF018UnclassifiedLayer,
                    severity: PreflightSeverity::Info,
                    title: format!("Unclassified layer ({})", layer.name),
                    detail: "File could not be automatically classified into a standard PCB layer role. Confirm its intended function with your fabricator or assign a role in the Import dialog.".into(),
                    layer_idx: Some(li),
                    file: Some(layer.source_filename.clone()),
                    location_nm: None,
                    affected_features: Vec::new(),
                    quick_action: Some(PreflightQuickAction::FocusLayer { layer_idx: li }),
                });
            }
        }
    }

    // PF019: Legacy Negative Image Polarity (`%IPNEG*%`)
    for (li, layer) in board.layers.iter().enumerate() {
        if layer.image_polarity == Polarity::Clear {
            findings.push(PreflightFinding {
                rule_id: PreflightRuleId::PF019LegacyNegativeImagePolarity,
                severity: PreflightSeverity::Warning,
                title: format!("Legacy negative image polarity ({})", layer.name),
                detail: "Layer uses deprecated Gerber %IPNEG*% image polarity. Automated fab RIPs sometimes mishandle %IPNEG*%; verify polarity or re-export as positive Gerber X2.".into(),
                layer_idx: Some(li),
                file: Some(layer.source_filename.clone()),
                location_nm: None,
                affected_features: Vec::new(),
                quick_action: Some(PreflightQuickAction::FocusLayer { layer_idx: li }),
            });
        }
    }

    // PF020: Misaligned IPC-D-356 Netlist
    if let Some(nl) = &board.netlist
        && nl.padstacks.len() >= 4
    {
        let check_layers: Vec<usize> = board
            .layers
            .iter()
            .enumerate()
            .filter_map(|(li, l)| {
                (matches!(l.role, LayerRole::Copper { .. } | LayerRole::Drill { .. })
                    && spatial_indices.get(li).is_some_and(|idx| !idx.is_empty()))
                .then_some(li)
            })
            .collect();

        if !check_layers.is_empty() {
            const MAX_NETLIST_SAMPLES: usize = 200;
            const MATCH_TOL_NM: i64 = 250_000; // 250 um
            let total = nl.padstacks.len();
            let step = (total / MAX_NETLIST_SAMPLES).max(1);
            let mut sampled = 0usize;
            let mut matched = 0usize;

            for ps in nl.padstacks.iter().step_by(step).take(MAX_NETLIST_SAMPLES) {
                sampled += 1;
                let pt = nl.registered_position(ps);
                let query = BBoxNm::from_point(pt).expand_by(MATCH_TOL_NM);
                let mut hit = false;
                for &li in &check_layers {
                    if let Some(idx) = spatial_indices.get(li) {
                        idx.visit_in_bbox(query, |_| {
                            hit = true;
                        });
                    }
                    if hit {
                        break;
                    }
                }
                if hit {
                    matched += 1;
                }
            }

            if sampled >= 4 && matched * 2 < sampled {
                let pct = (matched * 100) / sampled;
                findings.push(PreflightFinding {
                    rule_id: PreflightRuleId::PF020MisalignedNetlist,
                    severity: PreflightSeverity::Warning,
                    title: format!("Misaligned IPC-D-356 netlist ({}% matched)", pct),
                    detail: format!(
                        "Only {matched}/{sampled} sampled netlist padstacks align with copper or drill features within 0.25 mm. Verify netlist revision, origin offset, or rotation."
                    ),
                    layer_idx: None,
                    file: Some(nl.source_filename.clone()),
                    location_nm: None,
                    affected_features: Vec::new(),
                    quick_action: None,
                });
            }
        }
    }

    // Deterministic sort: Error -> Warning -> Info, then rule_id, then layer_idx
    findings.sort_by(|a, b| {
        (
            a.severity,
            a.rule_id,
            a.layer_idx.unwrap_or(usize::MAX),
            a.file.as_deref().unwrap_or(""),
            a.title.as_str(),
        )
            .cmp(&(
                b.severity,
                b.rule_id,
                b.layer_idx.unwrap_or(usize::MAX),
                b.file.as_deref().unwrap_or(""),
                b.title.as_str(),
            ))
    });

    let mut error_count = 0usize;
    let mut warning_count = 0usize;
    let mut info_count = 0usize;
    for f in &findings {
        match f.severity {
            PreflightSeverity::Error => error_count += 1,
            PreflightSeverity::Warning => warning_count += 1,
            PreflightSeverity::Info => info_count += 1,
        }
    }

    PreflightReport {
        findings,
        checks_run: if single_file { 16 } else { 20 },
        error_count,
        warning_count,
        info_count,
    }
}

fn bboxes_intersect(a: BBoxNm, b: BBoxNm) -> bool {
    a.min.x <= b.max.x && a.max.x >= b.min.x && a.min.y <= b.max.y && a.max.y >= b.min.y
}

fn profile_bbox_and_area2(profile: &BoardProfile) -> Option<(BBoxNm, i128)> {
    let pts = linearize_contour(&profile.outer, RENDER_ARC_TOL_NM);
    let &first = pts.first()?;
    let mut bbox = BBoxNm::from_point(first);
    for &p in &pts[1..] {
        bbox = bbox.expand_point(p);
    }
    let area2 = ring_signed_area2_i128(&pts).abs();
    Some((bbox, area2))
}

fn role_slot_label(role: LayerRole) -> String {
    match role {
        LayerRole::Copper {
            side: CopperSide::Top,
            index,
            ..
        } => format!("Top Copper L{index}"),
        LayerRole::Copper {
            side: CopperSide::Bottom,
            index,
            ..
        } => format!("Bottom Copper L{index}"),
        LayerRole::Copper {
            side: CopperSide::Inner,
            index,
            ..
        } => format!("Inner Copper L{index}"),
        LayerRole::SolderMask { side, .. } => format!("{side:?} Solder Mask"),
        LayerRole::Silkscreen { side, .. } => format!("{side:?} Silkscreen"),
        LayerRole::Paste { side } => format!("{side:?} Paste"),
        other => format!("{other:?}"),
    }
}

/// Detect legacy "painted" (stroked-fill) pads on copper layers (`PF012`).
///
/// Looks for connected clusters of `>= 4` parallel, closely-spaced `TraceSegment`s of identical
/// width whose combined bounding box is compact (`<= 5 mm × 5 mm`) and overlaps a matching
/// `SolderMask` opening when a mask layer is present for that outer side.
fn detect_painted_pads(
    board: &Board,
    spatial_indices: &[LayerSpatialIndex],
) -> Vec<PreflightFinding> {
    let top_mask_idx = board.layers.iter().position(|l| {
        matches!(
            l.role,
            LayerRole::SolderMask {
                side: Side::Top,
                ..
            }
        )
    });
    let bot_mask_idx = board.layers.iter().position(|l| {
        matches!(
            l.role,
            LayerRole::SolderMask {
                side: Side::Bottom,
                ..
            }
        )
    });

    let copper_layers: Vec<(usize, CopperSide)> = board
        .layers
        .iter()
        .enumerate()
        .filter_map(|(i, l)| match l.role {
            LayerRole::Copper {
                side: side @ (CopperSide::Top | CopperSide::Bottom),
                ..
            } => Some((i, side)),
            _ => None,
        })
        .collect();

    copper_layers
        .into_par_iter()
        .flat_map(|(li, side)| {
            let layer = &board.layers[li];
            let Some(index) = spatial_indices.get(li) else {
                return Vec::new();
            };
            if layer.primitives.len() < 4 || index.is_empty() {
                return Vec::new();
            }
            let mask_layer_and_idx =
                match side {
                    CopperSide::Top => top_mask_idx
                        .and_then(|mi| Some((&board.layers[mi], spatial_indices.get(mi)?))),
                    CopperSide::Bottom => bot_mask_idx
                        .and_then(|mi| Some((&board.layers[mi], spatial_indices.get(mi)?))),
                    CopperSide::Inner => None,
                };
            detect_painted_pads_in_layer(li, layer, index, mask_layer_and_idx)
        })
        .collect()
}

#[derive(Clone, Copy)]
struct SegInfo {
    start: PointNm,
    end: PointNm,
    width_nm: i64,
    dx: i128,
    dy: i128,
    len_sq: i128,
    bbox: BBoxNm,
}

fn extract_compact_seg(layer: &Layer, prim_idx: usize) -> Option<SegInfo> {
    let prim = layer.primitives.get(prim_idx)?;
    if prim.polarity != Polarity::Dark {
        return None;
    }
    let PrimitiveKind::TraceSegment {
        start,
        end,
        width_nm,
        ..
    } = prim.kind
    else {
        return None;
    };
    if width_nm <= 0 {
        return None;
    }
    let dx = i128::from(end.x) - i128::from(start.x);
    let dy = i128::from(end.y) - i128::from(start.y);
    let len_sq = dx * dx + dy * dy;
    if len_sq == 0 || len_sq > PAINTED_PAD_MAX_SPAN_NM * PAINTED_PAD_MAX_SPAN_NM {
        return None;
    }
    let half = width_nm / 2;
    let bbox = BBoxNm::new(
        PointNm::new(
            start.x.min(end.x).saturating_sub(half),
            start.y.min(end.y).saturating_sub(half),
        ),
        PointNm::new(
            start.x.max(end.x).saturating_add(half),
            start.y.max(end.y).saturating_add(half),
        ),
    );
    Some(SegInfo {
        start,
        end,
        width_nm,
        dx,
        dy,
        len_sq,
        bbox,
    })
}

/// Returns `true` if `a` and `b` are side-by-side parallel strokes of equal width that:
/// 1. Are parallel within ~2 degrees,
/// 2. Are separated perpendicularly by `0.25 * width <= d_perp <= 1.05 * width`
///    (rejecting both air-gapped bus traces AND near-collinear micro-jogged trace segments), and
/// 3. Actually overlap longitudinally along `a`'s axis by at least 50% of `min(len_a, len_b)`
///    (rejecting end-to-end segments of a single trace).
fn are_parallel_adjacent_strokes(a: SegInfo, b: SegInfo) -> bool {
    if a.width_nm != b.width_nm {
        return false;
    }
    // Check parallelism: sin^2(theta) = cross^2 / (len_a^2 * len_b^2) <= sin^2(2 deg) ~= 1/820
    let cross = a.dx * b.dy - a.dy * b.dx;
    let cross_sq = cross * cross;
    if cross_sq.saturating_mul(820) > a.len_sq.saturating_mul(b.len_sq) {
        return false;
    }

    // Midpoint offset vector from `a` to `b` (scaled by 2 to stay exact in integers)
    let mx_2 = (i128::from(b.start.x) + i128::from(b.end.x))
        - (i128::from(a.start.x) + i128::from(a.end.x));
    let my_2 = (i128::from(b.start.y) + i128::from(b.end.y))
        - (i128::from(a.start.y) + i128::from(a.end.y));

    // Perpendicular distance squared: ((mx_2 * dy - my_2 * dx) / 2)^2 / len_a^2
    let perp_num = mx_2 * a.dy - my_2 * a.dx;
    let perp_num_sq = perp_num * perp_num;
    // Require genuine sideways step (0.25 * width <= d_perp <= 1.05 * width)
    let min_perp = i128::from(a.width_nm) * 25 / 100;
    let max_perp = i128::from(a.width_nm) * 105 / 100;
    if perp_num_sq < 4 * min_perp * min_perp * a.len_sq
        || perp_num_sq > 4 * max_perp * max_perp * a.len_sq
    {
        return false;
    }

    // True longitudinal overlap along `a`'s direction axis:
    // Project `b.start` and `b.end` relative to `a.start` onto `(a.dx, a.dy)`.
    // On `a`'s axis, `a` spans `[0, a.len_sq]`.
    let p0 = (i128::from(b.start.x) - i128::from(a.start.x)) * a.dx
        + (i128::from(b.start.y) - i128::from(a.start.y)) * a.dy;
    let p1 = (i128::from(b.end.x) - i128::from(a.start.x)) * a.dx
        + (i128::from(b.end.y) - i128::from(a.start.y)) * a.dy;
    let b_min = p0.min(p1);
    let b_max = p0.max(p1);
    let overlap = b_max.min(a.len_sq) - b_min.max(0);
    if overlap <= 0 {
        return false;
    }
    let b_proj_len = (b_max - b_min).max(1);
    let min_span = a.len_sq.min(b_proj_len);
    // Require at least 50% longitudinal overlap of the shorter stroke
    overlap * 2 >= min_span
}

fn detect_painted_pads_in_layer(
    layer_idx: usize,
    layer: &Layer,
    index: &LayerSpatialIndex,
    mask_layer_and_idx: Option<(&Layer, &LayerSpatialIndex)>,
) -> Vec<PreflightFinding> {
    let mut visited = vec![false; layer.primitives.len()];
    let mut findings: Vec<PreflightFinding> = Vec::new();
    let mut queue: VecDeque<SegInfo> = VecDeque::new();
    let mut cluster_prims: Vec<usize> = Vec::new();

    for prim_idx in 0..layer.primitives.len() {
        if findings.len() >= MAX_PAINTED_PAD_SAMPLES_PER_LAYER {
            break;
        }
        if visited[prim_idx] {
            continue;
        }
        let Some(seed) = extract_compact_seg(layer, prim_idx) else {
            continue;
        };
        visited[prim_idx] = true;
        queue.clear();
        cluster_prims.clear();
        queue.push_back(seed);
        cluster_prims.push(prim_idx);
        let mut cluster_bbox = seed.bbox;
        let mut oversized = false;

        while let Some(cur) = queue.pop_front() {
            // `cur.bbox` already expands by width/2; expanding by width/2 + 10% finds touching strokes
            let search_pad = cur.width_nm / 2 + cur.width_nm / 10 + 1;
            let search_bbox = cur.bbox.expand_by(search_pad);
            index.visit_in_bbox(search_bbox, |entry| {
                if oversized || visited[entry.primitive_index] {
                    return;
                }
                if let Some(cand) = extract_compact_seg(layer, entry.primitive_index)
                    && are_parallel_adjacent_strokes(cur, cand)
                {
                    visited[entry.primitive_index] = true;
                    cluster_bbox = cluster_bbox.union(cand.bbox);
                    if cluster_bbox.width() > PAINTED_PAD_MAX_SPAN_NM
                        || cluster_bbox.height() > PAINTED_PAD_MAX_SPAN_NM
                    {
                        oversized = true;
                        return;
                    }
                    cluster_prims.push(entry.primitive_index);
                    queue.push_back(cand);
                }
            });
            if oversized {
                break;
            }
        }

        if oversized || cluster_prims.len() < 4 {
            continue;
        }

        // When a matching outer SolderMask layer exists, require overlap with a mask opening
        if let Some((mask_layer, mask_index)) = mask_layer_and_idx {
            let mut has_mask_overlap = false;
            mask_index.visit_in_bbox(cluster_bbox, |entry| {
                if !has_mask_overlap
                    && mask_layer
                        .primitives
                        .get(entry.primitive_index)
                        .is_some_and(|p| p.polarity == Polarity::Dark)
                {
                    has_mask_overlap = true;
                }
            });
            if !has_mask_overlap {
                continue;
            }
        }

        let affected_features: Vec<(usize, usize)> =
            cluster_prims.iter().map(|&pi| (layer_idx, pi)).collect();
        let stroke_count = cluster_prims.len();
        findings.push(PreflightFinding {
            rule_id: PreflightRuleId::PF012PaintedPadsDetected,
            severity: PreflightSeverity::Info,
            title: format!("Painted (stroked) pad detected ({})", layer.name),
            detail: format!(
                "Compact cluster of {stroke_count} side-by-side parallel strokes resembling a legacy painted pad instead of a flashed aperture."
            ),
            layer_idx: Some(layer_idx),
            file: Some(layer.source_filename.clone()),
            location_nm: Some(cluster_bbox.center()),
            affected_features,
            quick_action: Some(PreflightQuickAction::FocusLayer { layer_idx }),
        });
    }

    findings
}

#[cfg(test)]
mod tests {
    use super::*;
    use pcb_ir::{
        ApertureDef, ApertureId, ApertureShape, ApertureTransform, CapStyle, Contour,
        ContourSegment, DrillLayerKind, LayerId, LayerSpan, MetaId, ParseWarning, Primitive,
    };

    fn rect_contour(w_mm: i64, h_mm: i64) -> Contour {
        let p0 = PointNm::new(0, 0);
        let p1 = PointNm::new(w_mm * MM_NM, 0);
        let p2 = PointNm::new(w_mm * MM_NM, h_mm * MM_NM);
        let p3 = PointNm::new(0, h_mm * MM_NM);
        Contour {
            segments: vec![
                ContourSegment::Line { start: p0, end: p1 },
                ContourSegment::Line { start: p1, end: p2 },
                ContourSegment::Line { start: p2, end: p3 },
                ContourSegment::Line { start: p3, end: p0 },
            ],
        }
    }

    fn make_valid_2layer_board() -> Board {
        let mut board = Board::new("TestBoard");
        board.profile = Some(BoardProfile {
            outer: rect_contour(50, 40),
            cutouts: Vec::new(),
            is_closed: true,
        });

        let mut top_cu = Layer::new(
            LayerId(0),
            "Top Copper".into(),
            "top.gtl".into(),
            LayerRole::Copper {
                index: 1,
                side: CopperSide::Top,
                kind: None,
            },
        );
        top_cu.primitives.push(Primitive {
            polarity: Polarity::Dark,
            draw_order: 0,
            meta_id: MetaId::NONE,
            kind: PrimitiveKind::TraceSegment {
                start: PointNm::new(5 * MM_NM, 5 * MM_NM),
                end: PointNm::new(45 * MM_NM, 35 * MM_NM),
                width_nm: 250_000,
                cap_style: CapStyle::Round,
            },
        });
        top_cu.bbox = pcb_geom::compute_layer_bbox(&top_cu);

        let mut bot_cu = Layer::new(
            LayerId(1),
            "Bottom Copper".into(),
            "bot.gbl".into(),
            LayerRole::Copper {
                index: 2,
                side: CopperSide::Bottom,
                kind: None,
            },
        );
        bot_cu.primitives.push(Primitive {
            polarity: Polarity::Dark,
            draw_order: 0,
            meta_id: MetaId::NONE,
            kind: PrimitiveKind::TraceSegment {
                start: PointNm::new(5 * MM_NM, 35 * MM_NM),
                end: PointNm::new(45 * MM_NM, 5 * MM_NM),
                width_nm: 250_000,
                cap_style: CapStyle::Round,
            },
        });
        bot_cu.bbox = pcb_geom::compute_layer_bbox(&bot_cu);

        let mut top_sm = Layer::new(
            LayerId(2),
            "Top Mask".into(),
            "top.gts".into(),
            LayerRole::SolderMask {
                side: Side::Top,
                index: 0,
            },
        );
        top_sm.apertures.push(ApertureDef {
            id: ApertureId(0),
            d_code: 10,
            shape: ApertureShape::Circle {
                diameter_nm: 1_000_000,
                hole_diameter_nm: None,
            },
            meta_id: MetaId::NONE,
        });
        top_sm.primitives.push(Primitive {
            polarity: Polarity::Dark,
            draw_order: 0,
            meta_id: MetaId::NONE,
            kind: PrimitiveKind::Flash {
                aperture_id: ApertureId(0),
                position: PointNm::new(10 * MM_NM, 10 * MM_NM),
                transform: ApertureTransform::IDENTITY,
            },
        });
        top_sm.bbox = pcb_geom::compute_layer_bbox(&top_sm);

        let mut bot_sm = Layer::new(
            LayerId(3),
            "Bottom Mask".into(),
            "bot.gbs".into(),
            LayerRole::SolderMask {
                side: Side::Bottom,
                index: 0,
            },
        );
        bot_sm.apertures = top_sm.apertures.clone();
        bot_sm.primitives = top_sm.primitives.clone();
        bot_sm.bbox = pcb_geom::compute_layer_bbox(&bot_sm);

        let mut outline = Layer::new(
            LayerId(4),
            "Outline".into(),
            "board.gm1".into(),
            LayerRole::Outline { edge_plated: false },
        );
        outline.primitives.push(Primitive {
            polarity: Polarity::Dark,
            draw_order: 0,
            meta_id: MetaId::NONE,
            kind: PrimitiveKind::TraceSegment {
                start: PointNm::new(0, 0),
                end: PointNm::new(50 * MM_NM, 0),
                width_nm: 100_000,
                cap_style: CapStyle::Round,
            },
        });
        outline.bbox = Some(BBoxNm::new(
            PointNm::new(0, 0),
            PointNm::new(50 * MM_NM, 40 * MM_NM),
        ));

        let mut drill = Layer::new(
            LayerId(5),
            "Drills".into(),
            "board.drl".into(),
            LayerRole::Drill {
                plated: true,
                mixed_plating: false,
                span: LayerSpan::ThroughHole,
                kind: DrillLayerKind::Drill,
            },
        );
        for i in 0..12 {
            drill.primitives.push(Primitive {
                polarity: Polarity::Dark,
                draw_order: i,
                meta_id: MetaId::NONE,
                kind: PrimitiveKind::DrillHit {
                    center: PointNm::new(
                        (5 + i as i64 * 3) * MM_NM,
                        (10 + (i as i64 % 3) * 8) * MM_NM,
                    ),
                    finished_diameter_nm: 800_000,
                    plated: true,
                    span: LayerSpan::ThroughHole,
                    is_backdrill: false,
                    tool_number: Some(1),
                },
            });
        }
        drill.bbox = pcb_geom::compute_layer_bbox(&drill);

        board.layers = vec![top_cu, bot_cu, top_sm, bot_sm, outline, drill];
        board.recompute_bounds();
        board
    }

    fn run_with_indices(board: &Board) -> PreflightReport {
        let indices: Vec<LayerSpatialIndex> = board
            .layers
            .iter()
            .map(LayerSpatialIndex::from_layer)
            .collect();
        run_preflight(board, &indices)
    }

    #[test]
    fn clean_valid_board_produces_zero_findings() {
        let board = make_valid_2layer_board();
        let report = run_with_indices(&board);
        assert!(
            report.findings.is_empty(),
            "Unexpected findings: {:?}",
            report.findings
        );
        assert!(report.is_clean());
        assert_eq!(report.checks_run, 20);
    }

    #[test]
    fn empty_board_suppresses_pf001() {
        let board = Board::new("Empty");
        let report = run_preflight(&board, &[]);
        assert_eq!(report.checks_run, 16);
        assert!(report.findings.is_empty());
    }

    #[test]
    fn single_file_guard_suppresses_pf001_pf007_pf008() {
        let mut board = Board::new("SingleGerber");
        let mut cu = Layer::new(
            LayerId(0),
            "Top".into(),
            "top.gtl".into(),
            LayerRole::Copper {
                index: 1,
                side: CopperSide::Top,
                kind: None,
            },
        );
        cu.primitives.push(Primitive {
            polarity: Polarity::Dark,
            draw_order: 0,
            meta_id: MetaId::NONE,
            kind: PrimitiveKind::TraceSegment {
                start: PointNm::new(0, 0),
                end: PointNm::new(10 * MM_NM, 0),
                width_nm: 200_000,
                cap_style: CapStyle::Round,
            },
        });
        cu.bbox = pcb_geom::compute_layer_bbox(&cu);
        board.layers.push(cu);

        let report = run_with_indices(&board);
        assert_eq!(report.checks_run, 16);
        assert!(!report.findings.iter().any(|f| matches!(
            f.rule_id,
            PreflightRuleId::PF001MissingOutline
                | PreflightRuleId::PF007MissingSolderMask
                | PreflightRuleId::PF008MissingDrillsOnMultilayer
        )));
    }

    #[test]
    fn pf001_missing_outline() {
        let mut board = make_valid_2layer_board();
        board.profile = None;
        board
            .layers
            .retain(|l| !matches!(l.role, LayerRole::Outline { .. }));
        let report = run_with_indices(&board);
        assert!(report.findings.iter().any(|f| {
            f.rule_id == PreflightRuleId::PF001MissingOutline
                && f.severity == PreflightSeverity::Error
        }));
    }

    #[test]
    fn pf002_unclosed_outline_captures_gap_location() {
        let mut board = make_valid_2layer_board();
        board.profile = Some(BoardProfile {
            outer: rect_contour(50, 40),
            cutouts: Vec::new(),
            is_closed: false,
        });
        let gap_pt = PointNm::new(50 * MM_NM, 20 * MM_NM);
        board.warnings.push(ParseWarning {
            file: "board.gm1".into(),
            line: None,
            severity: WarningSeverity::Warning,
            category: WarningCategory::ProfileGap,
            message: "Gap in outline".into(),
            location_nm: Some(gap_pt),
        });
        let report = run_with_indices(&board);
        let f = report
            .findings
            .iter()
            .find(|f| f.rule_id == PreflightRuleId::PF002UnclosedOutline)
            .expect("PF002 expected");
        assert_eq!(f.severity, PreflightSeverity::Error);
        assert_eq!(f.location_nm, Some(gap_pt));
    }

    #[test]
    fn pf003_catches_disjoint_oversized_and_undersized_drills() {
        // (a) Far-shifted drills
        let mut b_shift = make_valid_2layer_board();
        b_shift.layers[5].bbox = Some(BBoxNm::new(
            PointNm::new(200 * MM_NM, 200 * MM_NM),
            PointNm::new(220 * MM_NM, 220 * MM_NM),
        ));
        let r_shift = run_with_indices(&b_shift);
        let f_shift = r_shift
            .findings
            .iter()
            .find(|f| f.rule_id == PreflightRuleId::PF003DrillRegistrationMismatch)
            .expect("PF003 disjoint expected");
        assert_eq!(
            f_shift.quick_action,
            Some(PreflightQuickAction::OpenExcellonFormatOverride { layer_idx: 5 })
        );

        // (b) 25.4x inch/mm blowup
        let mut b_big = make_valid_2layer_board();
        b_big.layers[5].bbox = Some(BBoxNm::new(
            PointNm::new(0, 0),
            PointNm::new(1270 * MM_NM, 1016 * MM_NM),
        ));
        let r_big = run_with_indices(&b_big);
        assert!(
            r_big
                .findings
                .iter()
                .any(|f| f.rule_id == PreflightRuleId::PF003DrillRegistrationMismatch)
        );

        // (c) 10x shrunk drills with >= 10 hits
        let mut b_small = make_valid_2layer_board();
        b_small.layers[5].bbox = Some(BBoxNm::new(
            PointNm::new(10 * MM_NM, 10 * MM_NM),
            PointNm::new(13 * MM_NM, 12 * MM_NM),
        ));
        let r_small = run_with_indices(&b_small);
        assert!(
            r_small
                .findings
                .iter()
                .any(|f| f.rule_id == PreflightRuleId::PF003DrillRegistrationMismatch)
        );
    }

    #[test]
    fn pf004_layer_extents_outside_profile() {
        let mut board = make_valid_2layer_board();
        board.layers[0].bbox = Some(BBoxNm::new(
            PointNm::new(0, 0),
            PointNm::new(60 * MM_NM, 40 * MM_NM),
        ));
        let report = run_with_indices(&board);
        let f = report
            .findings
            .iter()
            .find(|f| f.rule_id == PreflightRuleId::PF004LayerExtentsOutsideProfile)
            .expect("PF004 expected");
        assert_eq!(f.severity, PreflightSeverity::Warning);
        assert_eq!(f.layer_idx, Some(0));
        assert_eq!(f.location_nm, Some(PointNm::new(60 * MM_NM, 40 * MM_NM)));
    }

    #[test]
    fn pf005_same_coordinates_mismatch() {
        let mut board = make_valid_2layer_board();
        let g1 = board.interner.intern("GUID-AAA");
        let g2 = board.interner.intern("GUID-BBB");
        board.layers[0].same_coordinates_id = Some(g1);
        board.layers[1].same_coordinates_id = Some(g2);
        let report = run_with_indices(&board);
        assert!(
            report
                .findings
                .iter()
                .any(|f| f.rule_id == PreflightRuleId::PF005SameCoordinatesMismatch)
        );

        // Matching GUIDs should NOT trigger PF005
        board.layers[1].same_coordinates_id = Some(g1);
        let report_ok = run_with_indices(&board);
        assert!(
            !report_ok
                .findings
                .iter()
                .any(|f| f.rule_id == PreflightRuleId::PF005SameCoordinatesMismatch)
        );
    }

    #[test]
    fn pf006_negative_copper_without_closed_profile() {
        let mut board = make_valid_2layer_board();
        board.profile = None;
        board.layers[1].file_polarity = FilePolarity::Negative;
        let report = run_with_indices(&board);
        assert!(report.findings.iter().any(|f| {
            f.rule_id == PreflightRuleId::PF006NegativeCopperWithoutProfile
                && f.severity == PreflightSeverity::Error
                && f.layer_idx == Some(1)
        }));
    }

    #[test]
    fn pf007_missing_solder_mask() {
        let mut board = make_valid_2layer_board();
        board.layers.retain(|l| {
            !matches!(
                l.role,
                LayerRole::SolderMask {
                    side: Side::Bottom,
                    ..
                }
            )
        });
        let report = run_with_indices(&board);
        assert!(
            report
                .findings
                .iter()
                .any(|f| f.rule_id == PreflightRuleId::PF007MissingSolderMask
                    && f.title.contains("Bottom"))
        );
    }

    #[test]
    fn pf008_missing_drills_on_multilayer() {
        let mut board = make_valid_2layer_board();
        board
            .layers
            .retain(|l| !matches!(l.role, LayerRole::Drill { .. }));
        let report = run_with_indices(&board);
        assert!(
            report
                .findings
                .iter()
                .any(|f| f.rule_id == PreflightRuleId::PF008MissingDrillsOnMultilayer)
        );
    }

    #[test]
    fn pf009_pf010_pf011_synthesize_parse_warnings() {
        let mut board = make_valid_2layer_board();
        board.warnings.push(ParseWarning {
            file: "top.gtl".into(),
            line: Some(99),
            severity: WarningSeverity::Warning,
            category: WarningCategory::Truncation,
            message: "Missing M02*".into(),
            location_nm: None,
        });
        board.warnings.push(ParseWarning {
            file: "top.gtl".into(),
            line: Some(12),
            severity: WarningSeverity::Warning,
            category: WarningCategory::ZeroSizeAperture,
            message: "Zero-size D10".into(),
            location_nm: Some(PointNm::new(10 * MM_NM, 10 * MM_NM)),
        });
        board.warnings.push(ParseWarning {
            file: "bot.gbl".into(),
            line: Some(40),
            severity: WarningSeverity::Warning,
            category: WarningCategory::SelfIntersectingCutIn,
            message: "Self-intersecting cut-in".into(),
            location_nm: Some(PointNm::new(20 * MM_NM, 20 * MM_NM)),
        });

        let report = run_with_indices(&board);
        assert!(report.findings.iter().any(|f| {
            f.rule_id == PreflightRuleId::PF009TruncatedFile
                && f.severity == PreflightSeverity::Error
                && f.layer_idx == Some(0)
        }));
        assert!(report.findings.iter().any(|f| {
            f.rule_id == PreflightRuleId::PF010ZeroSizePhysicalAperture
                && f.location_nm == Some(PointNm::new(10 * MM_NM, 10 * MM_NM))
        }));
        assert!(report.findings.iter().any(|f| {
            f.rule_id == PreflightRuleId::PF011SelfIntersectingCutIn
                && f.location_nm == Some(PointNm::new(20 * MM_NM, 20 * MM_NM))
        }));
    }

    #[test]
    fn pf012_detects_painted_pad_overlapping_solder_mask() {
        let mut board = make_valid_2layer_board();
        // Add 5 overlapping parallel strokes (width 100 um, pitch 80 um) at (10mm, 10mm) overlapping the top mask flash
        for i in 0..5 {
            let y = 10 * MM_NM + (i - 2) * 80_000;
            board.layers[0].primitives.push(Primitive {
                polarity: Polarity::Dark,
                draw_order: 10 + i as u32,
                meta_id: MetaId::NONE,
                kind: PrimitiveKind::TraceSegment {
                    start: PointNm::new(9_500_000, y),
                    end: PointNm::new(10_500_000, y),
                    width_nm: 100_000,
                    cap_style: CapStyle::Round,
                },
            });
        }
        board.layers[0].bbox = pcb_geom::compute_layer_bbox(&board.layers[0]);

        let report = run_with_indices(&board);
        let f = report
            .findings
            .iter()
            .find(|f| f.rule_id == PreflightRuleId::PF012PaintedPadsDetected)
            .expect("PF012 expected");
        assert_eq!(f.severity, PreflightSeverity::Info);
        assert_eq!(f.layer_idx, Some(0));
        assert_eq!(f.affected_features.len(), 5);

        // Negative case: 5 parallel bus traces with a full air gap (pitch = 200 um > width 100 um)
        let mut bus_board = make_valid_2layer_board();
        for i in 0..5 {
            let y = 10 * MM_NM + (i - 2) * 200_000;
            bus_board.layers[0].primitives.push(Primitive {
                polarity: Polarity::Dark,
                draw_order: 10 + i as u32,
                meta_id: MetaId::NONE,
                kind: PrimitiveKind::TraceSegment {
                    start: PointNm::new(9_500_000, y),
                    end: PointNm::new(10_500_000, y),
                    width_nm: 100_000,
                    cap_style: CapStyle::Round,
                },
            });
        }
        bus_board.layers[0].bbox = pcb_geom::compute_layer_bbox(&bus_board.layers[0]);
        let bus_report = run_with_indices(&bus_board);
        assert!(
            !bus_report
                .findings
                .iter()
                .any(|f| f.rule_id == PreflightRuleId::PF012PaintedPadsDetected)
        );
    }

    #[test]
    fn pf013_duplicate_layer_role() {
        let mut board = make_valid_2layer_board();
        let mut dup = board.layers[0].clone();
        dup.id = LayerId(99);
        dup.source_filename = "top_copy.gtl".into();
        board.layers.push(dup);

        let report = run_with_indices(&board);
        assert!(
            report
                .findings
                .iter()
                .any(|f| f.rule_id == PreflightRuleId::PF013DuplicateLayerRole)
        );
    }

    #[test]
    fn pf014_empty_physical_layer() {
        let mut board = make_valid_2layer_board();
        board.layers[0].primitives.clear();
        board.layers[0].bbox = None;
        let report = run_with_indices(&board);
        assert!(report.findings.iter().any(|f| {
            f.rule_id == PreflightRuleId::PF014EmptyPhysicalLayer
                && f.severity == PreflightSeverity::Info
                && f.layer_idx == Some(0)
        }));
    }

    #[test]
    fn pf015_implicit_drill_tools() {
        let mut board = make_valid_2layer_board();
        board.warnings.push(ParseWarning {
            file: "board.drl".into(),
            line: None,
            severity: WarningSeverity::Warning,
            category: WarningCategory::ImplicitDrillTools,
            message: "Drill file relies on comment-only tool definitions".into(),
            location_nm: None,
        });
        let report = run_with_indices(&board);
        assert!(report.findings.iter().any(|f| {
            f.rule_id == PreflightRuleId::PF015ImplicitDrillTools
                && f.severity == PreflightSeverity::Warning
                && f.file.as_deref() == Some("board.drl")
        }));
    }

    #[test]
    fn pf016_zero_diameter_drill_tool() {
        let mut board = make_valid_2layer_board();
        let drill = board
            .layers
            .iter_mut()
            .find(|l| matches!(l.role, LayerRole::Drill { .. }))
            .unwrap();
        drill.primitives.push(Primitive {
            polarity: Polarity::Dark,
            draw_order: 99,
            meta_id: MetaId::NONE,
            kind: PrimitiveKind::DrillHit {
                center: PointNm::new(15 * MM_NM, 15 * MM_NM),
                finished_diameter_nm: 0,
                plated: true,
                span: LayerSpan::ThroughHole,
                is_backdrill: false,
                tool_number: Some(9),
            },
        });
        let report = run_with_indices(&board);
        assert!(report.findings.iter().any(|f| {
            f.rule_id == PreflightRuleId::PF016ZeroDiameterDrillTool
                && f.severity == PreflightSeverity::Warning
                && f.location_nm == Some(PointNm::new(15 * MM_NM, 15 * MM_NM))
        }));
    }

    #[test]
    fn pf017_inferred_excellon_format() {
        let mut board = make_valid_2layer_board();
        board.warnings.push(ParseWarning {
            file: "board.drl".into(),
            line: None,
            severity: WarningSeverity::Info,
            category: WarningCategory::InferredFormat,
            message: "Inferred Excellon format: Millimeters 3:3 Trailing".into(),
            location_nm: None,
        });
        let report = run_with_indices(&board);
        assert!(report.findings.iter().any(|f| {
            f.rule_id == PreflightRuleId::PF017InferredExcellonFormat
                && f.severity == PreflightSeverity::Warning
                && matches!(
                    f.quick_action,
                    Some(PreflightQuickAction::OpenExcellonFormatOverride { .. })
                )
        }));
    }

    #[test]
    fn pf018_unclassified_layer_is_info() {
        let mut board = make_valid_2layer_board();
        let mut unk = Layer::new(
            LayerId(50),
            "mystery.ger".into(),
            "mystery.ger".into(),
            LayerRole::Unknown,
        );
        unk.primitives.push(Primitive {
            polarity: Polarity::Dark,
            draw_order: 0,
            meta_id: MetaId::NONE,
            kind: PrimitiveKind::TraceSegment {
                start: PointNm::new(5 * MM_NM, 5 * MM_NM),
                end: PointNm::new(10 * MM_NM, 5 * MM_NM),
                width_nm: 200_000,
                cap_style: CapStyle::Round,
            },
        });
        board.layers.push(unk);
        let report = run_with_indices(&board);
        assert!(report.findings.iter().any(|f| {
            f.rule_id == PreflightRuleId::PF018UnclassifiedLayer
                && f.severity == PreflightSeverity::Info
        }));
    }

    #[test]
    fn pf019_legacy_negative_image_polarity() {
        let mut board = make_valid_2layer_board();
        board.layers[0].image_polarity = Polarity::Clear;
        let report = run_with_indices(&board);
        assert!(report.findings.iter().any(|f| {
            f.rule_id == PreflightRuleId::PF019LegacyNegativeImagePolarity
                && f.severity == PreflightSeverity::Warning
                && f.layer_idx == Some(0)
        }));
    }

    #[test]
    fn pf020_misaligned_netlist() {
        use pcb_ir::{LogicalNetlist, NetlistPadstack, NetlistRegistration};
        let mut board = make_valid_2layer_board();
        let mut nl = LogicalNetlist {
            source_filename: "board.ipc".into(),
            registration: NetlistRegistration::identity(),
            ..Default::default()
        };
        // Place 6 padstacks far away from the 50x30 mm board
        for i in 0..6 {
            nl.padstacks.push(NetlistPadstack {
                net_idx: 0,
                component: None,
                pin: None,
                is_via: false,
                is_midpoint: false,
                position_nm: PointNm::new(500 * MM_NM + i * MM_NM, 500 * MM_NM),
                hole: None,
                span: None,
                points: Default::default(),
                feature_refs: Default::default(),
            });
        }
        board.netlist = Some(nl);
        let report = run_with_indices(&board);
        assert!(report.findings.iter().any(|f| {
            f.rule_id == PreflightRuleId::PF020MisalignedNetlist
                && f.severity == PreflightSeverity::Warning
        }));
    }

    #[test]
    fn findings_are_sorted_error_then_warning_then_info() {
        let mut board = make_valid_2layer_board();
        // Trigger Info (PF014), Warning (PF004), and Error (PF009)
        board.layers[1].primitives.clear();
        board.layers[1].bbox = None;
        board.layers[0].bbox = Some(BBoxNm::new(
            PointNm::new(0, 0),
            PointNm::new(60 * MM_NM, 40 * MM_NM),
        ));
        board.warnings.push(ParseWarning {
            file: "top.gtl".into(),
            line: None,
            severity: WarningSeverity::Warning,
            category: WarningCategory::Truncation,
            message: "Missing M02*".into(),
            location_nm: None,
        });

        let report = run_with_indices(&board);
        assert_eq!(report.error_count, 1);
        assert_eq!(report.warning_count, 1);
        assert_eq!(report.info_count, 1);
        assert_eq!(report.findings[0].severity, PreflightSeverity::Error);
        assert_eq!(report.findings[1].severity, PreflightSeverity::Warning);
        assert_eq!(report.findings[2].severity, PreflightSeverity::Info);
    }

    #[test]
    fn pf012_ignores_end_to_end_micro_jogged_trace() {
        let mut board = make_valid_2layer_board();
        // 4 end-to-end segments along Y with 1-4 um X micro-jogs (a single straight trace, not painted strokes)
        let segs = [
            (43_650_000, 26_230_000, 43_650_000, 25_869_300),
            (43_649_000, 25_868_300, 43_649_000, 25_516_300),
            (43_647_500, 25_514_800, 43_647_500, 25_430_900),
            (43_643_000, 25_426_400, 43_643_000, 25_411_400),
        ];
        for (i, &(x0, y0, x1, y1)) in segs.iter().enumerate() {
            board.layers[0].primitives.push(Primitive {
                polarity: Polarity::Dark,
                draw_order: 20 + i as u32,
                meta_id: MetaId::NONE,
                kind: PrimitiveKind::TraceSegment {
                    start: PointNm::new(x0, y0),
                    end: PointNm::new(x1, y1),
                    width_nm: 78_000,
                    cap_style: CapStyle::Round,
                },
            });
        }
        let sm_idx = board
            .layers
            .iter()
            .position(|l| {
                matches!(
                    l.role,
                    LayerRole::SolderMask {
                        side: Side::Top,
                        ..
                    }
                )
            })
            .unwrap();
        board.layers[sm_idx].primitives.push(Primitive {
            polarity: Polarity::Dark,
            draw_order: 50,
            meta_id: MetaId::NONE,
            kind: PrimitiveKind::Flash {
                aperture_id: ApertureId(0),
                position: PointNm::new(43_650_000, 25_800_000),
                transform: ApertureTransform::IDENTITY,
            },
        });

        let report = run_with_indices(&board);
        assert!(
            !report
                .findings
                .iter()
                .any(|f| f.rule_id == PreflightRuleId::PF012PaintedPadsDetected),
            "End-to-end micro-jogged trace should not trigger PF012"
        );
    }
}
