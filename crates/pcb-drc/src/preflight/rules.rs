//! Pre-Flight Audit rule identifiers, severities, quick actions, and report data structures.

use pcb_ir::PointNm;
use serde::{Deserialize, Serialize};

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

/// Single diagnostic finding emitted by [`super::run_preflight`].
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

/// Complete, deterministically sorted output of [`super::run_preflight`].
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
