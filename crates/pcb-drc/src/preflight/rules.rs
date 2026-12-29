//! Pre-Flight Audit rule identifiers, severities, quick actions, and report data structures.

use pcb_ir::{PhysicalNetId, PointNm};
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

/// Stable rule identifier for CAM Intake Pre-Flight checks (`PF001`–`PF024`).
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
    PF021NetlistOpen,
    PF022NetlistShort,
    PF023UnmatchedNetlistPad,
    PF024GuessedOutline,
}

impl PreflightRuleId {
    /// All 24 canonical Pre-Flight rules in order (`PF001`–`PF024`).
    pub const ALL: [Self; 24] = [
        Self::PF001MissingOutline,
        Self::PF002UnclosedOutline,
        Self::PF003DrillRegistrationMismatch,
        Self::PF004LayerExtentsOutsideProfile,
        Self::PF005SameCoordinatesMismatch,
        Self::PF006NegativeCopperWithoutProfile,
        Self::PF007MissingSolderMask,
        Self::PF008MissingDrillsOnMultilayer,
        Self::PF009TruncatedFile,
        Self::PF010ZeroSizePhysicalAperture,
        Self::PF011SelfIntersectingCutIn,
        Self::PF012PaintedPadsDetected,
        Self::PF013DuplicateLayerRole,
        Self::PF014EmptyPhysicalLayer,
        Self::PF015ImplicitDrillTools,
        Self::PF016ZeroDiameterDrillTool,
        Self::PF017InferredExcellonFormat,
        Self::PF018UnclassifiedLayer,
        Self::PF019LegacyNegativeImagePolarity,
        Self::PF020MisalignedNetlist,
        Self::PF021NetlistOpen,
        Self::PF022NetlistShort,
        Self::PF023UnmatchedNetlistPad,
        Self::PF024GuessedOutline,
    ];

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
            Self::PF021NetlistOpen => "PF021",
            Self::PF022NetlistShort => "PF022",
            Self::PF023UnmatchedNetlistPad => "PF023",
            Self::PF024GuessedOutline => "PF024",
        }
    }

    /// Short human-readable check name for the expandable Pre-Flight checklist.
    pub const fn check_name(self) -> &'static str {
        match self {
            Self::PF001MissingOutline => "Board outline present",
            Self::PF002UnclosedOutline => "Board outline closed",
            Self::PF003DrillRegistrationMismatch => "Drill-to-outline registration",
            Self::PF004LayerExtentsOutsideProfile => "Layer extents within profile",
            Self::PF005SameCoordinatesMismatch => "Matching coordinate origins",
            Self::PF006NegativeCopperWithoutProfile => "Negative copper has outline",
            Self::PF007MissingSolderMask => "Solder mask coverage",
            Self::PF008MissingDrillsOnMultilayer => "Drills present on multilayer",
            Self::PF009TruncatedFile => "Complete file EOF markers",
            Self::PF010ZeroSizePhysicalAperture => "Non-zero physical apertures",
            Self::PF011SelfIntersectingCutIn => "Clean polygon cut-ins",
            Self::PF012PaintedPadsDetected => "Flashed vs. painted pads",
            Self::PF013DuplicateLayerRole => "Unique stackup layer roles",
            Self::PF014EmptyPhysicalLayer => "Non-empty physical layers",
            Self::PF015ImplicitDrillTools => "Explicit drill tool definitions",
            Self::PF016ZeroDiameterDrillTool => "Non-zero drill tool sizes",
            Self::PF017InferredExcellonFormat => "Explicit drill format header",
            Self::PF018UnclassifiedLayer => "All layers classified",
            Self::PF019LegacyNegativeImagePolarity => "Modern positive image polarity",
            Self::PF020MisalignedNetlist => "IPC-D-356 netlist alignment",
            Self::PF021NetlistOpen => "Netlist open (disconnected net)",
            Self::PF022NetlistShort => "Netlist short (bridged nets)",
            Self::PF023UnmatchedNetlistPad => "Unmatched netlist pad",
            Self::PF024GuessedOutline => "Board outline verified",
        }
    }

    /// Plain-language summary of what this rule detected.
    pub const fn plain_summary(self) -> &'static str {
        match self {
            Self::PF001MissingOutline => "No board outline layer was found in this package.",
            Self::PF002UnclosedOutline => {
                "The board outline has open gaps and does not form a closed perimeter."
            }
            Self::PF003DrillRegistrationMismatch => {
                "The drill holes appear much larger, smaller, or offset compared to the board outline."
            }
            Self::PF004LayerExtentsOutsideProfile => {
                "Copper, mask, or silkscreen features extend beyond the board outline."
            }
            Self::PF005SameCoordinatesMismatch => {
                "Layers report mismatched coordinate origins or job metadata."
            }
            Self::PF006NegativeCopperWithoutProfile => {
                "A negative-polarity copper plane was found without a closed board outline."
            }
            Self::PF007MissingSolderMask => {
                "A copper side is present without a matching solder mask layer."
            }
            Self::PF008MissingDrillsOnMultilayer => {
                "Multiple copper layers were loaded, but no drill file is present."
            }
            Self::PF009TruncatedFile => {
                "A Gerber or drill file ended without its standard end-of-file command."
            }
            Self::PF010ZeroSizePhysicalAperture => {
                "A physical fabrication layer uses a zero-size aperture."
            }
            Self::PF011SelfIntersectingCutIn => {
                "A copper pour contains a self-intersecting cut-in or degenerate contour."
            }
            Self::PF012PaintedPadsDetected => {
                "Some pads are drawn with strokes instead of flashed apertures."
            }
            Self::PF013DuplicateLayerRole => {
                "Two or more files are assigned to the same fabrication layer role."
            }
            Self::PF014EmptyPhysicalLayer => {
                "A physical fabrication file contains no drawable geometry."
            }
            Self::PF015ImplicitDrillTools => {
                "Drill holes reference tool numbers without explicit diameter definitions in the header."
            }
            Self::PF016ZeroDiameterDrillTool => "A drill tool is defined with a zero diameter.",
            Self::PF017InferredExcellonFormat => {
                "The drill file omitted its coordinate format header, so GerberKit auto-matched the scale."
            }
            Self::PF018UnclassifiedLayer => {
                "One or more files could not be automatically assigned a PCB layer role."
            }
            Self::PF019LegacyNegativeImagePolarity => {
                "A layer uses legacy negative image polarity (%IPNEG%)."
            }
            Self::PF020MisalignedNetlist => {
                "The IPC-D-356 netlist test points do not align cleanly with the board outline."
            }
            Self::PF021NetlistOpen => {
                "A logical net is split across two or more disconnected copper islands."
            }
            Self::PF022NetlistShort => {
                "Copper physically connects two or more nets that should be separate."
            }
            Self::PF023UnmatchedNetlistPad => "A netlist pad does not land on any copper feature.",
            Self::PF024GuessedOutline => {
                "No dedicated outline layer was found; the board outline was guessed from another layer."
            }
        }
    }

    /// Plain-English explanation of why this issue matters for PCB fabrication.
    pub const fn why_it_matters(self) -> &'static str {
        match self {
            Self::PF001MissingOutline => {
                "Fabricators need a board outline to know the exact PCB dimensions and routing path."
            }
            Self::PF002UnclosedOutline => {
                "An open outline can confuse CAM routing tools and trigger an engineering hold at the fab house."
            }
            Self::PF003DrillRegistrationMismatch => {
                "A fab house would drill holes in the wrong places or at the wrong scale — fix by auto-aligning the drill origin or adjusting drill units and decimal digits."
            }
            Self::PF004LayerExtentsOutsideProfile => {
                "Features outside the outline may indicate a layer offset error or stray fab notes mixed onto a copper/mask layer."
            }
            Self::PF005SameCoordinatesMismatch => {
                "Layers exported with different origins will not align when laminated together."
            }
            Self::PF006NegativeCopperWithoutProfile => {
                "Negative planes require a closed board boundary so the fab knows where the copper sheet ends."
            }
            Self::PF007MissingSolderMask => {
                "Without solder mask, exposed copper traces can bridge with solder during assembly."
            }
            Self::PF008MissingDrillsOnMultilayer => {
                "Multilayer boards normally require plated vias or through-holes to connect inner and outer layers."
            }
            Self::PF009TruncatedFile => {
                "A truncated file may be missing traces, pads, or drills due to an incomplete export or copy."
            }
            Self::PF010ZeroSizePhysicalAperture => {
                "Zero-size apertures cannot be photoplotted and are often ignored or flagged by fab CAM checks."
            }
            Self::PF011SelfIntersectingCutIn => {
                "Self-intersecting polygons can invert fills or produce unintended shorts in older CAM software."
            }
            Self::PF012PaintedPadsDetected => {
                "Painted pads are harder for automated optical inspection (AOI) and paste stencil generators to recognize accurately."
            }
            Self::PF013DuplicateLayerRole => {
                "Duplicate layer roles can cause a fab house to merge or reject conflicting Gerber files."
            }
            Self::PF014EmptyPhysicalLayer => {
                "An empty layer may mean the wrong CAD layer was exported or an expected plane is missing."
            }
            Self::PF015ImplicitDrillTools => {
                "Without explicit tool sizes in the header, the fab house must guess or ask for hole diameters."
            }
            Self::PF016ZeroDiameterDrillTool => {
                "A zero-diameter drill cannot be manufactured and usually indicates an export glitch."
            }
            Self::PF017InferredExcellonFormat => {
                "Verify that the auto-matched drill holes align with copper pads; confirm the exact units and digits before sending to fab."
            }
            Self::PF018UnclassifiedLayer => {
                "Assigning the right layer role ensures accurate stackup preview, realistic rendering, and fab packaging."
            }
            Self::PF019LegacyNegativeImagePolarity => {
                "Legacy negative polarity is deprecated in Gerber X2/X3 and can be misinterpreted by some fab workflows."
            }
            Self::PF020MisalignedNetlist => {
                "A misaligned IPC-D-356 netlist will cause false opens/shorts during electrical flying-probe testing."
            }
            Self::PF021NetlistOpen => {
                "An open means pins that should be connected are not, so the board will fail electrical test or not work."
            }
            Self::PF022NetlistShort => {
                "A short connects signals that must stay separate, which can damage parts or make the board unusable."
            }
            Self::PF023UnmatchedNetlistPad => {
                "A pad with no copper underneath suggests missing copper, a stale netlist, or a registration offset."
            }
            Self::PF024GuessedOutline => {
                "Heuristic outline detection may not match the intended routing perimeter; verify or override before fabrication."
            }
        }
    }
}

/// Contextual quick action attached to a Pre-Flight finding for one-click remediation in `pcb-ui`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PreflightQuickAction {
    /// Open the Stackup & Formats editor with the Drill Format popover scoped to `layer_idx`.
    OpenExcellonFormatOverride { layer_idx: usize },
    /// Automatically translate drill layer `layer_idx` (and any PTH/NPTH sibling) to match copper pads.
    AutoAlignDrillLayer { layer_idx: usize },
    /// Expand and focus `layer_idx` in the Layers panel.
    FocusLayer { layer_idx: usize },
    /// Open the interactive Define Board Outline tool.
    OpenDefineOutline,
    /// Promote a heuristically guessed board outline to a confirmed user outline.
    ConfirmGuessedOutline,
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
    /// Physical nets involved in a netlist verification finding (`PF021`/`PF022`), highlighted when selected.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub physical_nets: Vec<PhysicalNetId>,
    pub quick_action: Option<PreflightQuickAction>,
}

impl PreflightFinding {
    /// Plain-language summary of this finding's rule.
    #[inline]
    pub const fn plain_summary(&self) -> &'static str {
        self.rule_id.plain_summary()
    }

    /// Plain-English explanation of why this finding matters for manufacturing.
    #[inline]
    pub const fn why_it_matters(&self) -> &'static str {
        self.rule_id.why_it_matters()
    }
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
    /// Unified `(errors, warnings, infos)` severity counts shared by banner, status pill, and drawer.
    #[inline]
    pub const fn counts(&self) -> (usize, usize, usize) {
        (self.error_count, self.warning_count, self.info_count)
    }

    /// Returns `true` when there are zero `Error` and zero `Warning` findings.
    #[inline]
    pub const fn is_clean(&self) -> bool {
        self.error_count == 0 && self.warning_count == 0
    }
}
