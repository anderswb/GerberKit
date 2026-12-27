//! Geometric DRC / DFM verification engine (`docs/DRC_SPEC.md` §6).
//!
//! Pure, deterministic, `rayon`-parallelized geometric checks operating on exact `i64`
//! nanometers with zero GPU or UI dependencies.

pub(crate) mod copper;
pub(crate) mod drills;
pub(crate) mod mask;
pub(crate) mod morpho;
pub(crate) mod prep;
pub(crate) mod silk;
pub(crate) mod spatial;

#[cfg(test)]
mod tests;

use std::str::FromStr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Instant;

use pcb_geom::FlattenError;
use pcb_ir::{Board, LayerRole, NetRef, PhysicalNetlist, PointNm};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::rules::{DrcCategory, DrcRuleDeck, DrcSeverity};

pub(crate) use prep::*;
pub(crate) use spatial::*;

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

/// Stable identifier for every Milestone 3a & 3b geometric DRC rule.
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
    Drc050MinTraceWidth,
    Drc051CopperSliver,
    Drc052AcidTrap,
    Drc053MinMaskBridge,
    Drc054MinSilkWidth,
}

impl DrcRuleId {
    /// All Milestone 3a & 3b rule identifiers in canonical order.
    pub const ALL: [Self; 25] = [
        Self::Drc001CopperClearance,
        Self::Drc002CopperToBoardEdge,
        Self::Drc003CopperToCutout,
        Self::Drc010PthAnnularRing,
        Self::Drc011ViaAnnularRing,
        Self::Drc012MinHoleSize,
        Self::Drc013MaxAspectRatio,
        Self::Drc014PthToCopper,
        Self::Drc015NpthToCopper,
        Self::Drc016DrillToDrill,
        Self::Drc017DrillToBoardEdge,
        Self::Drc018BackdrillToCopper,
        Self::Drc020MinMaskExpansion,
        Self::Drc021MaxMaskExpansion,
        Self::Drc022ExposedNonPadCopper,
        Self::Drc030SilkToPad,
        Self::Drc031SilkToDrill,
        Self::Drc032SilkToBoardEdge,
        Self::Drc040MinSlotWidth,
        Self::Drc041CopperToVScore,
        Self::Drc050MinTraceWidth,
        Self::Drc051CopperSliver,
        Self::Drc052AcidTrap,
        Self::Drc053MinMaskBridge,
        Self::Drc054MinSilkWidth,
    ];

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
            Self::Drc050MinTraceWidth => "DRC050",
            Self::Drc051CopperSliver => "DRC051",
            Self::Drc052AcidTrap => "DRC052",
            Self::Drc053MinMaskBridge => "DRC053",
            Self::Drc054MinSilkWidth => "DRC054",
        }
    }

    /// Exact PascalCase enum variant name (e.g. `"Drc001CopperClearance"`).
    #[must_use]
    pub const fn variant_name(self) -> &'static str {
        match self {
            Self::Drc001CopperClearance => "Drc001CopperClearance",
            Self::Drc002CopperToBoardEdge => "Drc002CopperToBoardEdge",
            Self::Drc003CopperToCutout => "Drc003CopperToCutout",
            Self::Drc010PthAnnularRing => "Drc010PthAnnularRing",
            Self::Drc011ViaAnnularRing => "Drc011ViaAnnularRing",
            Self::Drc012MinHoleSize => "Drc012MinHoleSize",
            Self::Drc013MaxAspectRatio => "Drc013MaxAspectRatio",
            Self::Drc014PthToCopper => "Drc014PthToCopper",
            Self::Drc015NpthToCopper => "Drc015NpthToCopper",
            Self::Drc016DrillToDrill => "Drc016DrillToDrill",
            Self::Drc017DrillToBoardEdge => "Drc017DrillToBoardEdge",
            Self::Drc018BackdrillToCopper => "Drc018BackdrillToCopper",
            Self::Drc020MinMaskExpansion => "Drc020MinMaskExpansion",
            Self::Drc021MaxMaskExpansion => "Drc021MaxMaskExpansion",
            Self::Drc022ExposedNonPadCopper => "Drc022ExposedNonPadCopper",
            Self::Drc030SilkToPad => "Drc030SilkToPad",
            Self::Drc031SilkToDrill => "Drc031SilkToDrill",
            Self::Drc032SilkToBoardEdge => "Drc032SilkToBoardEdge",
            Self::Drc040MinSlotWidth => "Drc040MinSlotWidth",
            Self::Drc041CopperToVScore => "Drc041CopperToVScore",
            Self::Drc050MinTraceWidth => "Drc050MinTraceWidth",
            Self::Drc051CopperSliver => "Drc051CopperSliver",
            Self::Drc052AcidTrap => "Drc052AcidTrap",
            Self::Drc053MinMaskBridge => "Drc053MinMaskBridge",
            Self::Drc054MinSilkWidth => "Drc054MinSilkWidth",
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
            Self::Drc050MinTraceWidth => "Minimum Trace Width",
            Self::Drc051CopperSliver => "Minimum Copper Sliver",
            Self::Drc052AcidTrap => "Acid Trap Angle",
            Self::Drc053MinMaskBridge => "Minimum Mask Bridge",
            Self::Drc054MinSilkWidth => "Minimum Silkscreen Width",
        }
    }

    /// Top-level rule category for UI grouping and filtering.
    #[must_use]
    pub const fn category(self) -> DrcCategory {
        match self {
            Self::Drc001CopperClearance
            | Self::Drc002CopperToBoardEdge
            | Self::Drc003CopperToCutout
            | Self::Drc050MinTraceWidth
            | Self::Drc051CopperSliver
            | Self::Drc052AcidTrap => DrcCategory::Copper,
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
            | Self::Drc022ExposedNonPadCopper
            | Self::Drc053MinMaskBridge => DrcCategory::SolderMask,
            Self::Drc030SilkToPad
            | Self::Drc031SilkToDrill
            | Self::Drc032SilkToBoardEdge
            | Self::Drc054MinSilkWidth => DrcCategory::Silkscreen,
            Self::Drc040MinSlotWidth | Self::Drc041CopperToVScore => DrcCategory::Board,
        }
    }

    /// Parse a rule identifier from a short code (`"DRC001"`, `"DRC-001"`), PascalCase variant
    /// name (`"Drc001CopperClearance"`), or snake_case name (`"drc001_copper_clearance"`).
    #[must_use]
    pub fn parse_id(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        let compact: String = trimmed
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .map(|c| c.to_ascii_lowercase())
            .collect();
        for id in Self::ALL {
            let code_lc = id.code().to_ascii_lowercase();
            let var_lc = id.variant_name().to_ascii_lowercase();
            if compact == code_lc || compact == var_lc {
                return Some(id);
            }
        }
        None
    }
}

impl FromStr for DrcRuleId {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse_id(s).ok_or_else(|| format!("unknown DRC rule_id '{s}'"))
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
    /// Resolved layer name (populated automatically by [`run_drc`] when `layer_idx` is `Some`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layer_name: Option<String>,
    /// Primary involved net name (when physical/X2 net metadata is available).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub net_a: Option<String>,
    /// Secondary involved net name (for pairwise clearance / net-tie / RF-short violations).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub net_b: Option<String>,
    /// Deterministic 16-hex-character finding hash for persistent waiver matching.
    #[serde(default)]
    pub fingerprint: String,
    /// Whether this finding has been waived by an applied [`crate::waivers::DrcWaiverFile`].
    #[serde(default)]
    pub waived: bool,
    /// Approval reason recorded when `waived` is `true`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiver_reason: Option<String>,
}

impl DrcViolation {
    /// Construct an unwaived [`DrcViolation`] (metadata fields are enriched at the end of [`run_drc`]).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        rule_id: DrcRuleId,
        category: DrcCategory,
        severity: DrcSeverity,
        title: String,
        detail: String,
        measured_nm: Option<i64>,
        required_nm: Option<i64>,
        layer_idx: Option<usize>,
        location_nm: PointNm,
        witness_segment_nm: Option<(PointNm, PointNm)>,
        affected_features: Vec<(usize, usize)>,
    ) -> Self {
        Self {
            rule_id,
            category,
            severity,
            title,
            detail,
            measured_nm,
            required_nm,
            layer_idx,
            location_nm,
            witness_segment_nm,
            affected_features,
            layer_name: None,
            net_a: None,
            net_b: None,
            fingerprint: String::new(),
            waived: false,
            waiver_reason: None,
        }
    }

    /// Attach primary and secondary involved net names.
    #[inline]
    pub(crate) fn with_nets(mut self, net_a: Option<String>, net_b: Option<String>) -> Self {
        self.net_a = net_a;
        self.net_b = net_b;
        self
    }

    /// Return [`Self::fingerprint`], or compute it deterministically if empty.
    #[must_use]
    pub fn effective_fingerprint(&self) -> String {
        if self.fingerprint.is_empty() {
            violation_fingerprint(self)
        } else {
            self.fingerprint.clone()
        }
    }
}

/// Compute a stable, platform-independent 64-bit FNV-1a hex fingerprint (`16` lowercase hex digits)
/// for a [`DrcViolation`].
///
/// Hashes `rule_id.code()`, `layer_name` (or `layer_idx` fallback), exact `location_nm`, and
/// canonically ordered `(net_a, net_b)`.
#[must_use]
pub fn violation_fingerprint(v: &DrcViolation) -> String {
    const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0100_0000_01b3;

    fn mix_bytes(mut h: u64, bytes: &[u8]) -> u64 {
        for &b in bytes {
            h ^= u64::from(b);
            h = h.wrapping_mul(FNV_PRIME);
        }
        h ^= 0xff;
        h.wrapping_mul(FNV_PRIME)
    }

    let mut h = FNV_OFFSET;
    h = mix_bytes(h, v.rule_id.code().as_bytes());
    if let Some(ref name) = v.layer_name {
        h = mix_bytes(h, name.trim().to_ascii_lowercase().as_bytes());
    } else if let Some(idx) = v.layer_idx {
        h = mix_bytes(h, &(idx as u64).to_le_bytes());
    } else {
        h = mix_bytes(h, b"board");
    }
    h = mix_bytes(h, &v.location_nm.x.to_le_bytes());
    h = mix_bytes(h, &v.location_nm.y.to_le_bytes());

    let mut nets: Vec<String> = [v.net_a.as_deref(), v.net_b.as_deref()]
        .into_iter()
        .flatten()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();
    nets.sort();
    for n in &nets {
        h = mix_bytes(h, n.as_bytes());
    }

    format!("{h:016x}")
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
    #[serde(default)]
    pub waived_count: usize,
    #[serde(default)]
    pub excluded_outside_profile: bool,
    #[serde(default)]
    pub excluded_outside_profile_count: usize,
    pub elapsed_ms: u64,
}

impl DrcReport {
    /// Recompute active (`!waived`) severity counts and `waived_count` from `self.violations`.
    pub fn recompute_counts(&mut self) {
        let mut error_count = 0usize;
        let mut warning_count = 0usize;
        let mut info_count = 0usize;
        let mut waived_count = 0usize;
        for v in &self.violations {
            if v.waived {
                waived_count += 1;
                continue;
            }
            match v.severity {
                DrcSeverity::Error => error_count += 1,
                DrcSeverity::Warning => warning_count += 1,
                DrcSeverity::Info => info_count += 1,
            }
        }
        self.error_count = error_count;
        self.warning_count = warning_count;
        self.info_count = info_count;
        self.waived_count = waived_count;
    }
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
    rule_results.extend(morpho::check_morpho(&ctx, &tracker)?);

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
    enrich_violations(&mut violations, board, physical_netlist);

    let elapsed_ms = start.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
    let mut report = DrcReport {
        preset_name: String::new(),
        violations,
        checks_run,
        capped_rules,
        error_count: 0,
        warning_count: 0,
        info_count: 0,
        waived_count: 0,
        excluded_outside_profile: ctx.filter_outside_profile(),
        excluded_outside_profile_count: ctx.excluded_outside_profile_count.load(Ordering::Relaxed),
        elapsed_ms,
    };
    report.recompute_counts();
    Ok(report)
}

fn enrich_violations(
    violations: &mut [DrcViolation],
    board: &Board,
    physical_netlist: Option<&PhysicalNetlist>,
) {
    for v in violations {
        if v.layer_name.is_none()
            && let Some(li) = v.layer_idx
            && let Some(layer) = board.layers.get(li)
        {
            v.layer_name = Some(layer.name.clone());
        }

        if v.net_a.is_none() && v.net_b.is_none() && !v.affected_features.is_empty() {
            let mut found: Vec<String> = Vec::new();
            for &(li, pi) in &v.affected_features {
                let mut resolved: Option<String> = None;
                if let Some(nl) = physical_netlist
                    && let Ok(prim_u32) = u32::try_from(pi)
                    && let Some(net_id) = nl.net_for_primitive(li, prim_u32)
                    && let Some(net) = nl.nets.get(net_id.0 as usize)
                {
                    resolved = Some(
                        net.resolved_name
                            .clone()
                            .unwrap_or_else(|| format!("Net #{}", net.id.0 + 1)),
                    );
                }
                if resolved.is_none()
                    && let Some(layer) = board.layers.get(li)
                    && let Some(prim) = layer.primitives.get(pi)
                    && let NetRef::Nets(ref syms) = board.meta.get(prim.meta_id).nets
                {
                    for &sym in syms {
                        if let Some(s) = board.interner.resolve(sym)
                            && !found.iter().any(|existing| existing == s)
                        {
                            found.push(s.to_owned());
                        }
                    }
                } else if let Some(name) = resolved
                    && !found.iter().any(|existing| existing == &name)
                {
                    found.push(name);
                }
                if found.len() >= 2 {
                    break;
                }
            }
            let mut it = found.into_iter();
            v.net_a = it.next();
            v.net_b = it.next();
        }

        if v.fingerprint.is_empty() {
            v.fingerprint = violation_fingerprint(v);
        }
    }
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
