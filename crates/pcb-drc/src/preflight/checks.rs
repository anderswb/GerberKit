//! Execution of CAM Intake Pre-Flight checks (`PF001`–`PF023`) and painted-pad detection.

use std::collections::{BTreeMap, HashMap, VecDeque};

use pcb_geom::{
    CopperPadIndex, DEFAULT_DRILL_ALIGN_TOL_NM, LayerSpatialIndex, RENDER_ARC_TOL_NM,
    auto_align_drill_hits_with_index, collect_drill_hit_centers, linearize_contour,
    ring_signed_area2_i128,
};
use pcb_ir::{
    BBoxNm, Board, BoardProfile, CopperSide, FilePolarity, Layer, LayerRole, MM_NM, PointNm,
    Polarity, PrimitiveKind, ProfileSource, Side, WarningCategory, WarningSeverity,
};
use rayon::prelude::*;

use super::rules::{
    PreflightFinding, PreflightQuickAction, PreflightReport, PreflightRuleId, PreflightSeverity,
};

/// Maximum margin outside a closed board profile before `PF004` fires (2.0 mm).
const PROFILE_MARGIN_NM: i64 = 2 * MM_NM;
/// Maximum bounding-box span of a single painted-pad cluster for `PF012` (5.0 mm).
const PAINTED_PAD_MAX_SPAN_NM: i128 = 5 * (MM_NM as i128);
/// Maximum number of painted-pad findings reported per copper layer.
const MAX_PAINTED_PAD_SAMPLES_PER_LAYER: usize = 10;

/// Run the full CAM Intake Pre-Flight Audit (`PF001`–`PF023`) against `board`.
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
            physical_nets: Vec::new(),
            quick_action: Some(PreflightQuickAction::OpenDefineOutline),
        });
    }

    // PF024: Guessed Board Outline
    if let Some(p) = &board.profile
        && let ProfileSource::Guessed { layer_name } = &p.source
    {
        findings.push(PreflightFinding {
            rule_id: PreflightRuleId::PF024GuessedOutline,
            severity: PreflightSeverity::Warning,
            title: format!("Board outline guessed from {layer_name}"),
            detail: format!(
                "Board outline was guessed from {layer_name} — verify or override before fabrication."
            ),
            layer_idx: None,
            file: None,
            location_nm: None,
            affected_features: Vec::new(),
            physical_nets: Vec::new(),
            quick_action: Some(PreflightQuickAction::OpenDefineOutline),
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
            physical_nets: Vec::new(),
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
        let has_any_drill = board
            .layers
            .iter()
            .any(|l| matches!(l.role, LayerRole::Drill { .. }) && !l.primitives.is_empty());
        let pad_index = if has_any_drill {
            CopperPadIndex::from_board(board)
        } else {
            CopperPadIndex::default()
        };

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

            let default_action = if has_nc_drill_prims {
                PreflightQuickAction::OpenExcellonFormatOverride { layer_idx: li }
            } else {
                PreflightQuickAction::FocusLayer { layer_idx: li }
            };

            if oversized || undersized {
                let reason = if oversized {
                    "Drill extents exceed 2.5x the board envelope (likely mm/inch or missing-decimal scale mismatch)."
                } else {
                    "Drill extents span less than 0.1x of the board envelope across 10+ hits (likely wrong int:dec or LZ/TZ format)."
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
                    physical_nets: Vec::new(),
                    quick_action: Some(default_action),
                });
                continue;
            }

            let plated_hits = if pad_index.len() >= 3 {
                collect_drill_hit_centers(&[layer], true)
            } else {
                Vec::new()
            };

            if disjoint {
                // For disjoint drill layers, check whether a pure translation aligns hits to pads.
                let align_res = if pad_index.len() >= 3 {
                    let probe_hits = if plated_hits.len() >= 3 {
                        plated_hits
                    } else if !layer.source_filename.is_empty() {
                        // Split NPTH sibling: probe with sibling PTH hits from the same drill file.
                        let siblings: Vec<&Layer> = board
                            .layers
                            .iter()
                            .filter(|l| {
                                matches!(l.role, LayerRole::Drill { .. })
                                    && l.source_filename == layer.source_filename
                            })
                            .collect();
                        let sib_plated = collect_drill_hit_centers(&siblings, true);
                        if sib_plated.len() >= 3 {
                            sib_plated
                        } else {
                            collect_drill_hit_centers(&[layer], false)
                        }
                    } else {
                        collect_drill_hit_centers(&[layer], false)
                    };
                    auto_align_drill_hits_with_index(
                        &probe_hits,
                        &pad_index,
                        DEFAULT_DRILL_ALIGN_TOL_NM,
                    )
                } else {
                    None
                };

                let (detail, quick_action) = if let Some(align) = align_res {
                    let dx_mm = align.delta_nm.x as f64 / MM_NM as f64;
                    let dy_mm = align.delta_nm.y as f64 / MM_NM as f64;
                    (
                        format!(
                            "Drill holes are offset from copper pads by ({dx_mm:+.2}, {dy_mm:+.2}) mm — {}/{} hits align cleanly (origin offset, not a scale mismatch).",
                            align.matched_hits, align.total_hits
                        ),
                        PreflightQuickAction::AutoAlignDrillLayer { layer_idx: li },
                    )
                } else {
                    (
                        "Drill extents do not overlap the board envelope (offset or wrong units/format)."
                            .into(),
                        default_action,
                    )
                };

                findings.push(PreflightFinding {
                    rule_id: PreflightRuleId::PF003DrillRegistrationMismatch,
                    severity: PreflightSeverity::Error,
                    title: format!("Drill registration mismatch ({})", layer.name),
                    detail,
                    layer_idx: Some(li),
                    file: Some(layer.source_filename.clone()),
                    location_nm: Some(db.center()),
                    affected_features: Vec::new(),
                    physical_nets: Vec::new(),
                    quick_action: Some(quick_action),
                });
            } else if plated_hits.len() >= 3
                && pad_index.len() >= 3
                && let Some(align) = auto_align_drill_hits_with_index(
                    &plated_hits,
                    &pad_index,
                    DEFAULT_DRILL_ALIGN_TOL_NM,
                )
                && align.before_matched_hits.saturating_mul(5) < align.total_hits
                && align.confidence >= 0.60
            {
                let dx_mm = align.delta_nm.x as f64 / MM_NM as f64;
                let dy_mm = align.delta_nm.y as f64 / MM_NM as f64;
                findings.push(PreflightFinding {
                    rule_id: PreflightRuleId::PF003DrillRegistrationMismatch,
                    severity: PreflightSeverity::Error,
                    title: format!("Drill registration mismatch ({})", layer.name),
                    detail: format!(
                        "Only {}/{} plated drill hits land on copper pads; shifting by ({dx_mm:+.2}, {dy_mm:+.2}) mm aligns {}/{} hits (origin offset, not a scale mismatch).",
                        align.before_matched_hits,
                        align.total_hits,
                        align.matched_hits,
                        align.total_hits,
                    ),
                    layer_idx: Some(li),
                    file: Some(layer.source_filename.clone()),
                    location_nm: Some(db.center()),
                    affected_features: Vec::new(),
                    physical_nets: Vec::new(),
                    quick_action: Some(PreflightQuickAction::AutoAlignDrillLayer { layer_idx: li }),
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
                    physical_nets: Vec::new(),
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
                physical_nets: Vec::new(),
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
                    physical_nets: Vec::new(),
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
                physical_nets: Vec::new(),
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
                physical_nets: Vec::new(),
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
                physical_nets: Vec::new(),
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
                physical_nets: Vec::new(),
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
                physical_nets: Vec::new(),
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
                physical_nets: Vec::new(),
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
                    physical_nets: Vec::new(),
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
                physical_nets: Vec::new(),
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
                physical_nets: Vec::new(),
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
                physical_nets: Vec::new(),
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
                physical_nets: Vec::new(),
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
                    physical_nets: Vec::new(),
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
                physical_nets: Vec::new(),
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
                    physical_nets: Vec::new(),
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
            physical_nets: Vec::new(),
            quick_action: Some(PreflightQuickAction::FocusLayer { layer_idx }),
        });
    }

    findings
}
