//! DRC rule deck data model, defaults, and unit-aware TOML wire conversion.
//!
//! All runtime thresholds are stored as exact `i64` nanometers so geometric DRC
//! comparisons stay integer-exact and free of floating-point drift.

use pcb_ir::coords::{MIL_NM, mm_to_nm, nm_to_mil, nm_to_mm};
use serde::{Deserialize, Serialize};

/// Schema version for `.toml` DRC preset files.
pub const DRC_PRESET_SCHEMA_VERSION: u32 = 1;

/// Convert mils (`f64`, 0.001 inch) to rounded nanometers (`i64`).
#[inline]
pub fn mil_to_nm(mil: f64) -> i64 {
    (mil * (MIL_NM as f64)).round() as i64
}

/// Severity assigned to a DRC rule and its resulting violations.
///
/// Ordered `Error < Warning < Info` so sorting violations puts errors first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DrcSeverity {
    Error,
    Warning,
    Info,
}

impl DrcSeverity {
    /// Human-readable display label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Error => "Error",
            Self::Warning => "Warning",
            Self::Info => "Info",
        }
    }
}

/// Top-level rule category for grouping in the Rules Editor and Violations UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DrcCategory {
    Copper,
    Drills,
    SolderMask,
    Silkscreen,
    Board,
}

impl DrcCategory {
    /// All categories in canonical display order.
    pub const ALL: [Self; 5] = [
        Self::Copper,
        Self::Drills,
        Self::SolderMask,
        Self::Silkscreen,
        Self::Board,
    ];

    /// Human-readable display label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Copper => "Copper",
            Self::Drills => "Drills & Rings",
            Self::SolderMask => "Solder Mask",
            Self::Silkscreen => "Silkscreen",
            Self::Board => "Board & Edge",
        }
    }
}

/// Unit used for numeric distance fields in a `.toml` preset file.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PresetUnit {
    #[default]
    Mm,
    Mil,
}

impl PresetUnit {
    /// Convert a decimal value in this unit to exact `i64` nanometers.
    #[must_use]
    pub fn to_nm(self, value: f64) -> i64 {
        match self {
            Self::Mm => mm_to_nm(value),
            Self::Mil => mil_to_nm(value),
        }
    }

    /// Convert exact `i64` nanometers to a decimal value in this unit.
    #[must_use]
    pub fn from_nm(self, nm: i64) -> f64 {
        match self {
            Self::Mm => nm_to_mm(nm),
            Self::Mil => nm_to_mil(nm),
        }
    }
}

/// A single distance/dimension threshold rule (stored internally in exact `i64` nm).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DistanceRule {
    pub enabled: bool,
    pub severity: DrcSeverity,
    pub value_nm: i64,
}

impl Default for DistanceRule {
    fn default() -> Self {
        Self {
            enabled: true,
            severity: DrcSeverity::Error,
            value_nm: 0,
        }
    }
}

/// A distance rule supporting an optional separate Inner Copper threshold.
///
/// When `inner_value_nm` is `None`, `value_nm` applies uniformly to all copper layers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CopperDistanceRule {
    pub enabled: bool,
    pub severity: DrcSeverity,
    /// Outer copper (Top / Bottom) threshold, or global threshold when `inner_value_nm` is `None`.
    pub value_nm: i64,
    /// Optional separate threshold for Inner copper layers.
    pub inner_value_nm: Option<i64>,
}

impl Default for CopperDistanceRule {
    fn default() -> Self {
        Self {
            enabled: true,
            severity: DrcSeverity::Error,
            value_nm: 0,
            inner_value_nm: None,
        }
    }
}

impl CopperDistanceRule {
    /// Return the effective threshold in nanometers for an outer or inner copper layer.
    #[must_use]
    pub const fn effective_nm(self, is_inner: bool) -> i64 {
        if is_inner {
            match self.inner_value_nm {
                Some(v) => v,
                None => self.value_nm,
            }
        } else {
            self.value_nm
        }
    }
}

/// A ratio threshold rule (e.g. maximum drill aspect ratio).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RatioRule {
    pub enabled: bool,
    pub severity: DrcSeverity,
    pub max_ratio: f64,
}

impl Default for RatioRule {
    fn default() -> Self {
        Self {
            enabled: true,
            severity: DrcSeverity::Warning,
            max_ratio: 10.0,
        }
    }
}

/// A boolean check rule (no numeric threshold).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FlagRule {
    pub enabled: bool,
    pub severity: DrcSeverity,
}

impl Default for FlagRule {
    fn default() -> Self {
        Self {
            enabled: true,
            severity: DrcSeverity::Warning,
        }
    }
}

/// Category 1: Copper clearance and edge rules.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CopperRules {
    pub min_clearance: CopperDistanceRule,
    pub to_board_edge: CopperDistanceRule,
    pub to_cutout: CopperDistanceRule,
    /// Milestone 3b minimum copper conductor width (supports Outer vs. Inner split).
    #[serde(default)]
    pub min_trace_width: Option<CopperDistanceRule>,
    /// Milestone 3b minimum surviving copper island / sliver width.
    #[serde(default)]
    pub min_copper_sliver: Option<DistanceRule>,
    /// Milestone 3b acute acid-trap angle threshold (degrees, `(0, 180)`).
    #[serde(default)]
    pub acid_trap_angle_deg: Option<f64>,
}

impl Default for CopperRules {
    fn default() -> Self {
        Self {
            min_clearance: CopperDistanceRule {
                enabled: true,
                severity: DrcSeverity::Error,
                value_nm: 150_000,
                inner_value_nm: None,
            },
            to_board_edge: CopperDistanceRule {
                enabled: true,
                severity: DrcSeverity::Error,
                value_nm: 300_000,
                inner_value_nm: None,
            },
            to_cutout: CopperDistanceRule {
                enabled: true,
                severity: DrcSeverity::Error,
                value_nm: 300_000,
                inner_value_nm: None,
            },
            min_trace_width: None,
            min_copper_sliver: None,
            acid_trap_angle_deg: None,
        }
    }
}

/// Category 2: Drill, annular ring, and hole-to-copper rules.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DrillRules {
    pub min_pth_annular_ring: CopperDistanceRule,
    pub min_via_annular_ring: CopperDistanceRule,
    pub min_hole_size: DistanceRule,
    pub max_aspect_ratio: RatioRule,
    pub pth_to_copper: CopperDistanceRule,
    pub npth_to_copper: DistanceRule,
    pub drill_to_drill: DistanceRule,
    pub drill_to_board_edge: DistanceRule,
    pub backdrill_to_copper: DistanceRule,
}

impl Default for DrillRules {
    fn default() -> Self {
        Self {
            min_pth_annular_ring: CopperDistanceRule {
                enabled: true,
                severity: DrcSeverity::Error,
                value_nm: 125_000,
                inner_value_nm: None,
            },
            min_via_annular_ring: CopperDistanceRule {
                enabled: true,
                severity: DrcSeverity::Error,
                value_nm: 100_000,
                inner_value_nm: None,
            },
            min_hole_size: DistanceRule {
                enabled: true,
                severity: DrcSeverity::Error,
                value_nm: 200_000,
            },
            max_aspect_ratio: RatioRule {
                enabled: true,
                severity: DrcSeverity::Warning,
                max_ratio: 10.0,
            },
            pth_to_copper: CopperDistanceRule {
                enabled: true,
                severity: DrcSeverity::Error,
                value_nm: 250_000,
                inner_value_nm: None,
            },
            npth_to_copper: DistanceRule {
                enabled: true,
                severity: DrcSeverity::Error,
                value_nm: 300_000,
            },
            drill_to_drill: DistanceRule {
                enabled: true,
                severity: DrcSeverity::Error,
                value_nm: 250_000,
            },
            drill_to_board_edge: DistanceRule {
                enabled: true,
                severity: DrcSeverity::Error,
                value_nm: 300_000,
            },
            backdrill_to_copper: DistanceRule {
                enabled: true,
                severity: DrcSeverity::Error,
                value_nm: 250_000,
            },
        }
    }
}

/// Category 3: Solder mask expansion and exposure rules.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SolderMaskRules {
    pub min_mask_expansion: DistanceRule,
    pub max_mask_expansion: DistanceRule,
    pub exposed_non_pad_copper: FlagRule,
    pub ignore_tented_vias: bool,
    /// Milestone 3b minimum solder mask dam/bridge width between adjacent mask openings.
    #[serde(default)]
    pub min_mask_bridge: Option<DistanceRule>,
}

impl Default for SolderMaskRules {
    fn default() -> Self {
        Self {
            min_mask_expansion: DistanceRule {
                enabled: true,
                severity: DrcSeverity::Warning,
                value_nm: 50_000,
            },
            max_mask_expansion: DistanceRule {
                enabled: false,
                severity: DrcSeverity::Info,
                value_nm: 200_000,
            },
            exposed_non_pad_copper: FlagRule {
                enabled: true,
                severity: DrcSeverity::Warning,
            },
            ignore_tented_vias: true,
            min_mask_bridge: None,
        }
    }
}

/// Category 4: Silkscreen clearance rules.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SilkscreenRules {
    pub to_pad: DistanceRule,
    pub to_drill: DistanceRule,
    pub to_board_edge: DistanceRule,
    /// Milestone 3b minimum silkscreen stroke/feature width.
    #[serde(default)]
    pub min_line_width: Option<DistanceRule>,
}

impl Default for SilkscreenRules {
    fn default() -> Self {
        Self {
            to_pad: DistanceRule {
                enabled: true,
                severity: DrcSeverity::Warning,
                value_nm: 100_000,
            },
            to_drill: DistanceRule {
                enabled: true,
                severity: DrcSeverity::Warning,
                value_nm: 100_000,
            },
            to_board_edge: DistanceRule {
                enabled: true,
                severity: DrcSeverity::Info,
                value_nm: 150_000,
            },
            min_line_width: None,
        }
    }
}

/// Category 5: Board outline, slot, and V-score rules.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BoardRules {
    pub min_slot_width: DistanceRule,
    pub copper_to_vscore: DistanceRule,
}

impl Default for BoardRules {
    fn default() -> Self {
        Self {
            min_slot_width: DistanceRule {
                enabled: true,
                severity: DrcSeverity::Error,
                value_nm: 800_000,
            },
            copper_to_vscore: DistanceRule {
                enabled: true,
                severity: DrcSeverity::Warning,
                value_nm: 400_000,
            },
        }
    }
}

/// Category 6: Engine execution options.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DrcRunOptions {
    pub same_net_filtering: bool,
    pub via_max_drill_nm: i64,
    pub max_violations_per_rule: usize,
    pub arc_tolerance_nm: i64,
    /// When `false` (default) and a closed `BoardProfile` is present, features
    /// completely outside `BoardProfile::outer` are excluded from DRC checks.
    pub check_outside_profile: bool,
}

impl Default for DrcRunOptions {
    fn default() -> Self {
        Self {
            same_net_filtering: true,
            via_max_drill_nm: 450_000,
            max_violations_per_rule: 500,
            arc_tolerance_nm: 100,
            check_outside_profile: false,
        }
    }
}

/// Complete DRC rule deck combining all 5 rule categories and run options.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DrcRuleDeck {
    pub copper: CopperRules,
    pub drills: DrillRules,
    pub solder_mask: SolderMaskRules,
    pub silkscreen: SilkscreenRules,
    pub board: BoardRules,
    pub options: DrcRunOptions,
}

impl DrcRuleDeck {
    /// Return `(enabled_count, total_count)` of rules in `category`.
    ///
    /// Optional Milestone 3b rules are included whenever present (`Some`) in the deck.
    #[must_use]
    pub fn category_rule_counts(&self, category: DrcCategory) -> (usize, usize) {
        let mut enabled = 0usize;
        let mut total = 0usize;
        let mut add = |is_on: bool| {
            total += 1;
            if is_on {
                enabled += 1;
            }
        };
        match category {
            DrcCategory::Copper => {
                add(self.copper.min_clearance.enabled);
                add(self.copper.to_board_edge.enabled);
                add(self.copper.to_cutout.enabled);
                if let Some(r) = self.copper.min_trace_width {
                    add(r.enabled);
                }
                if let Some(r) = self.copper.min_copper_sliver {
                    add(r.enabled);
                }
                if let Some(deg) = self.copper.acid_trap_angle_deg {
                    add(deg.is_finite() && deg > 0.0 && deg < 180.0);
                }
            }
            DrcCategory::Drills => {
                add(self.drills.min_pth_annular_ring.enabled);
                add(self.drills.min_via_annular_ring.enabled);
                add(self.drills.min_hole_size.enabled);
                add(self.drills.max_aspect_ratio.enabled);
                add(self.drills.pth_to_copper.enabled);
                add(self.drills.npth_to_copper.enabled);
                add(self.drills.drill_to_drill.enabled);
                add(self.drills.drill_to_board_edge.enabled);
                add(self.drills.backdrill_to_copper.enabled);
            }
            DrcCategory::SolderMask => {
                add(self.solder_mask.min_mask_expansion.enabled);
                add(self.solder_mask.max_mask_expansion.enabled);
                add(self.solder_mask.exposed_non_pad_copper.enabled);
                if let Some(r) = self.solder_mask.min_mask_bridge {
                    add(r.enabled);
                }
            }
            DrcCategory::Silkscreen => {
                add(self.silkscreen.to_pad.enabled);
                add(self.silkscreen.to_drill.enabled);
                add(self.silkscreen.to_board_edge.enabled);
                if let Some(r) = self.silkscreen.min_line_width {
                    add(r.enabled);
                }
            }
            DrcCategory::Board => {
                add(self.board.min_slot_width.enabled);
                add(self.board.copper_to_vscore.enabled);
            }
        }
        (enabled, total)
    }

    /// Return `(enabled_count, total_count)` across all 5 rule categories.
    #[must_use]
    pub fn enabled_counts(&self) -> (usize, usize) {
        DrcCategory::ALL.into_iter().fold((0, 0), |(e, t), cat| {
            let (ce, ct) = self.category_rule_counts(cat);
            (e + ce, t + ct)
        })
    }

    /// Return `(category, enabled_count, total_count)` for every category in display order.
    #[must_use]
    pub fn enabled_counts_by_category(&self) -> [(DrcCategory, usize, usize); 5] {
        DrcCategory::ALL.map(|cat| {
            let (e, t) = self.category_rule_counts(cat);
            (cat, e, t)
        })
    }
}

// ---------------------------------------------------------------------------
// TOML wire representation (human-readable mm / mil <-> exact i64 nm)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct WireDistanceRule {
    pub enabled: Option<bool>,
    pub severity: Option<DrcSeverity>,
    pub value: Option<f64>,
}

impl WireDistanceRule {
    fn from_rule(rule: DistanceRule, unit: PresetUnit) -> Self {
        Self {
            enabled: Some(rule.enabled),
            severity: Some(rule.severity),
            value: Some(unit.from_nm(rule.value_nm)),
        }
    }

    fn apply_to(self, default: DistanceRule, unit: PresetUnit) -> DistanceRule {
        DistanceRule {
            enabled: self.enabled.unwrap_or(default.enabled),
            severity: self.severity.unwrap_or(default.severity),
            value_nm: self.value.map_or(default.value_nm, |v| unit.to_nm(v)),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct WireCopperDistanceRule {
    pub enabled: Option<bool>,
    pub severity: Option<DrcSeverity>,
    pub value: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inner_value: Option<f64>,
}

impl WireCopperDistanceRule {
    fn from_rule(rule: CopperDistanceRule, unit: PresetUnit) -> Self {
        Self {
            enabled: Some(rule.enabled),
            severity: Some(rule.severity),
            value: Some(unit.from_nm(rule.value_nm)),
            inner_value: rule.inner_value_nm.map(|v| unit.from_nm(v)),
        }
    }

    fn apply_to(self, default: CopperDistanceRule, unit: PresetUnit) -> CopperDistanceRule {
        CopperDistanceRule {
            enabled: self.enabled.unwrap_or(default.enabled),
            severity: self.severity.unwrap_or(default.severity),
            value_nm: self.value.map_or(default.value_nm, |v| unit.to_nm(v)),
            inner_value_nm: match self.inner_value {
                Some(v) => Some(unit.to_nm(v)),
                None => default.inner_value_nm,
            },
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct WireRatioRule {
    pub enabled: Option<bool>,
    pub severity: Option<DrcSeverity>,
    pub max_ratio: Option<f64>,
}

impl WireRatioRule {
    fn from_rule(rule: RatioRule) -> Self {
        Self {
            enabled: Some(rule.enabled),
            severity: Some(rule.severity),
            max_ratio: Some(rule.max_ratio),
        }
    }

    fn apply_to(self, default: RatioRule) -> RatioRule {
        RatioRule {
            enabled: self.enabled.unwrap_or(default.enabled),
            severity: self.severity.unwrap_or(default.severity),
            max_ratio: self.max_ratio.unwrap_or(default.max_ratio),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct WireFlagRule {
    pub enabled: Option<bool>,
    pub severity: Option<DrcSeverity>,
}

impl WireFlagRule {
    fn from_rule(rule: FlagRule) -> Self {
        Self {
            enabled: Some(rule.enabled),
            severity: Some(rule.severity),
        }
    }

    fn apply_to(self, default: FlagRule) -> FlagRule {
        FlagRule {
            enabled: self.enabled.unwrap_or(default.enabled),
            severity: self.severity.unwrap_or(default.severity),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct WireCopperRules {
    pub min_clearance: WireCopperDistanceRule,
    pub to_board_edge: WireCopperDistanceRule,
    pub to_cutout: WireCopperDistanceRule,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_trace_width: Option<WireCopperDistanceRule>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_copper_sliver: Option<WireDistanceRule>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub acid_trap_angle_deg: Option<f64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct WireDrillRules {
    pub min_pth_annular_ring: WireCopperDistanceRule,
    pub min_via_annular_ring: WireCopperDistanceRule,
    pub min_hole_size: WireDistanceRule,
    pub max_aspect_ratio: WireRatioRule,
    pub pth_to_copper: WireCopperDistanceRule,
    pub npth_to_copper: WireDistanceRule,
    pub drill_to_drill: WireDistanceRule,
    pub drill_to_board_edge: WireDistanceRule,
    pub backdrill_to_copper: WireDistanceRule,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct WireSolderMaskRules {
    pub ignore_tented_vias: Option<bool>,
    pub min_mask_expansion: WireDistanceRule,
    pub max_mask_expansion: WireDistanceRule,
    pub exposed_non_pad_copper: WireFlagRule,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_mask_bridge: Option<WireDistanceRule>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct WireSilkscreenRules {
    pub to_pad: WireDistanceRule,
    pub to_drill: WireDistanceRule,
    pub to_board_edge: WireDistanceRule,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_line_width: Option<WireDistanceRule>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct WireBoardRules {
    pub min_slot_width: WireDistanceRule,
    pub copper_to_vscore: WireDistanceRule,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct WireRunOptions {
    pub same_net_filtering: Option<bool>,
    pub via_max_drill: Option<f64>,
    pub max_violations_per_rule: Option<usize>,
    pub arc_tolerance_nm: Option<i64>,
    #[serde(default)]
    pub check_outside_profile: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct WireRuleDeck {
    pub copper: WireCopperRules,
    pub drills: WireDrillRules,
    pub solder_mask: WireSolderMaskRules,
    pub silkscreen: WireSilkscreenRules,
    pub board: WireBoardRules,
    pub options: WireRunOptions,
}

impl WireRuleDeck {
    pub(crate) fn from_deck(deck: &DrcRuleDeck, unit: PresetUnit) -> Self {
        Self {
            copper: WireCopperRules {
                min_clearance: WireCopperDistanceRule::from_rule(deck.copper.min_clearance, unit),
                to_board_edge: WireCopperDistanceRule::from_rule(deck.copper.to_board_edge, unit),
                to_cutout: WireCopperDistanceRule::from_rule(deck.copper.to_cutout, unit),
                min_trace_width: deck
                    .copper
                    .min_trace_width
                    .map(|r| WireCopperDistanceRule::from_rule(r, unit)),
                min_copper_sliver: deck
                    .copper
                    .min_copper_sliver
                    .map(|r| WireDistanceRule::from_rule(r, unit)),
                acid_trap_angle_deg: deck.copper.acid_trap_angle_deg,
            },
            drills: WireDrillRules {
                min_pth_annular_ring: WireCopperDistanceRule::from_rule(
                    deck.drills.min_pth_annular_ring,
                    unit,
                ),
                min_via_annular_ring: WireCopperDistanceRule::from_rule(
                    deck.drills.min_via_annular_ring,
                    unit,
                ),
                min_hole_size: WireDistanceRule::from_rule(deck.drills.min_hole_size, unit),
                max_aspect_ratio: WireRatioRule::from_rule(deck.drills.max_aspect_ratio),
                pth_to_copper: WireCopperDistanceRule::from_rule(deck.drills.pth_to_copper, unit),
                npth_to_copper: WireDistanceRule::from_rule(deck.drills.npth_to_copper, unit),
                drill_to_drill: WireDistanceRule::from_rule(deck.drills.drill_to_drill, unit),
                drill_to_board_edge: WireDistanceRule::from_rule(
                    deck.drills.drill_to_board_edge,
                    unit,
                ),
                backdrill_to_copper: WireDistanceRule::from_rule(
                    deck.drills.backdrill_to_copper,
                    unit,
                ),
            },
            solder_mask: WireSolderMaskRules {
                ignore_tented_vias: Some(deck.solder_mask.ignore_tented_vias),
                min_mask_expansion: WireDistanceRule::from_rule(
                    deck.solder_mask.min_mask_expansion,
                    unit,
                ),
                max_mask_expansion: WireDistanceRule::from_rule(
                    deck.solder_mask.max_mask_expansion,
                    unit,
                ),
                exposed_non_pad_copper: WireFlagRule::from_rule(
                    deck.solder_mask.exposed_non_pad_copper,
                ),
                min_mask_bridge: deck
                    .solder_mask
                    .min_mask_bridge
                    .map(|r| WireDistanceRule::from_rule(r, unit)),
            },
            silkscreen: WireSilkscreenRules {
                to_pad: WireDistanceRule::from_rule(deck.silkscreen.to_pad, unit),
                to_drill: WireDistanceRule::from_rule(deck.silkscreen.to_drill, unit),
                to_board_edge: WireDistanceRule::from_rule(deck.silkscreen.to_board_edge, unit),
                min_line_width: deck
                    .silkscreen
                    .min_line_width
                    .map(|r| WireDistanceRule::from_rule(r, unit)),
            },
            board: WireBoardRules {
                min_slot_width: WireDistanceRule::from_rule(deck.board.min_slot_width, unit),
                copper_to_vscore: WireDistanceRule::from_rule(deck.board.copper_to_vscore, unit),
            },
            options: WireRunOptions {
                same_net_filtering: Some(deck.options.same_net_filtering),
                via_max_drill: Some(unit.from_nm(deck.options.via_max_drill_nm)),
                max_violations_per_rule: Some(deck.options.max_violations_per_rule),
                arc_tolerance_nm: Some(deck.options.arc_tolerance_nm),
                check_outside_profile: deck.options.check_outside_profile,
            },
        }
    }

    pub(crate) fn into_deck(self, unit: PresetUnit) -> DrcRuleDeck {
        let def = DrcRuleDeck::default();
        DrcRuleDeck {
            copper: CopperRules {
                min_clearance: self
                    .copper
                    .min_clearance
                    .apply_to(def.copper.min_clearance, unit),
                to_board_edge: self
                    .copper
                    .to_board_edge
                    .apply_to(def.copper.to_board_edge, unit),
                to_cutout: self.copper.to_cutout.apply_to(def.copper.to_cutout, unit),
                min_trace_width: self
                    .copper
                    .min_trace_width
                    .map(|w| w.apply_to(CopperDistanceRule::default(), unit)),
                min_copper_sliver: self
                    .copper
                    .min_copper_sliver
                    .map(|w| w.apply_to(DistanceRule::default(), unit)),
                acid_trap_angle_deg: self.copper.acid_trap_angle_deg,
            },
            drills: DrillRules {
                min_pth_annular_ring: self
                    .drills
                    .min_pth_annular_ring
                    .apply_to(def.drills.min_pth_annular_ring, unit),
                min_via_annular_ring: self
                    .drills
                    .min_via_annular_ring
                    .apply_to(def.drills.min_via_annular_ring, unit),
                min_hole_size: self
                    .drills
                    .min_hole_size
                    .apply_to(def.drills.min_hole_size, unit),
                max_aspect_ratio: self
                    .drills
                    .max_aspect_ratio
                    .apply_to(def.drills.max_aspect_ratio),
                pth_to_copper: self
                    .drills
                    .pth_to_copper
                    .apply_to(def.drills.pth_to_copper, unit),
                npth_to_copper: self
                    .drills
                    .npth_to_copper
                    .apply_to(def.drills.npth_to_copper, unit),
                drill_to_drill: self
                    .drills
                    .drill_to_drill
                    .apply_to(def.drills.drill_to_drill, unit),
                drill_to_board_edge: self
                    .drills
                    .drill_to_board_edge
                    .apply_to(def.drills.drill_to_board_edge, unit),
                backdrill_to_copper: self
                    .drills
                    .backdrill_to_copper
                    .apply_to(def.drills.backdrill_to_copper, unit),
            },
            solder_mask: SolderMaskRules {
                ignore_tented_vias: self
                    .solder_mask
                    .ignore_tented_vias
                    .unwrap_or(def.solder_mask.ignore_tented_vias),
                min_mask_expansion: self
                    .solder_mask
                    .min_mask_expansion
                    .apply_to(def.solder_mask.min_mask_expansion, unit),
                max_mask_expansion: self
                    .solder_mask
                    .max_mask_expansion
                    .apply_to(def.solder_mask.max_mask_expansion, unit),
                exposed_non_pad_copper: self
                    .solder_mask
                    .exposed_non_pad_copper
                    .apply_to(def.solder_mask.exposed_non_pad_copper),
                min_mask_bridge: self
                    .solder_mask
                    .min_mask_bridge
                    .map(|w| w.apply_to(DistanceRule::default(), unit)),
            },
            silkscreen: SilkscreenRules {
                to_pad: self.silkscreen.to_pad.apply_to(def.silkscreen.to_pad, unit),
                to_drill: self
                    .silkscreen
                    .to_drill
                    .apply_to(def.silkscreen.to_drill, unit),
                to_board_edge: self
                    .silkscreen
                    .to_board_edge
                    .apply_to(def.silkscreen.to_board_edge, unit),
                min_line_width: self
                    .silkscreen
                    .min_line_width
                    .map(|w| w.apply_to(DistanceRule::default(), unit)),
            },
            board: BoardRules {
                min_slot_width: self
                    .board
                    .min_slot_width
                    .apply_to(def.board.min_slot_width, unit),
                copper_to_vscore: self
                    .board
                    .copper_to_vscore
                    .apply_to(def.board.copper_to_vscore, unit),
            },
            options: DrcRunOptions {
                same_net_filtering: self
                    .options
                    .same_net_filtering
                    .unwrap_or(def.options.same_net_filtering),
                via_max_drill_nm: self
                    .options
                    .via_max_drill
                    .map_or(def.options.via_max_drill_nm, |v| unit.to_nm(v)),
                max_violations_per_rule: self
                    .options
                    .max_violations_per_rule
                    .unwrap_or(def.options.max_violations_per_rule),
                arc_tolerance_nm: self
                    .options
                    .arc_tolerance_nm
                    .unwrap_or(def.options.arc_tolerance_nm),
                check_outside_profile: self.options.check_outside_profile,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn severity_orders_errors_first() {
        let mut items = [DrcSeverity::Info, DrcSeverity::Warning, DrcSeverity::Error];
        items.sort();
        assert_eq!(
            items,
            [DrcSeverity::Error, DrcSeverity::Warning, DrcSeverity::Info]
        );
    }

    #[test]
    fn copper_distance_effective_nm_handles_outer_and_inner() {
        let uniform = CopperDistanceRule {
            enabled: true,
            severity: DrcSeverity::Error,
            value_nm: 150_000,
            inner_value_nm: None,
        };
        assert_eq!(uniform.effective_nm(false), 150_000);
        assert_eq!(uniform.effective_nm(true), 150_000);

        let split = CopperDistanceRule {
            enabled: true,
            severity: DrcSeverity::Error,
            value_nm: 150_000,
            inner_value_nm: Some(125_000),
        };
        assert_eq!(split.effective_nm(false), 150_000);
        assert_eq!(split.effective_nm(true), 125_000);
    }

    #[test]
    fn enabled_counts_reflect_default_deck() {
        let mut deck = DrcRuleDeck::default();
        // max_mask_expansion is disabled by default -> 19 of 20 enabled.
        assert_eq!(deck.enabled_counts(), (19, 20));
        assert_eq!(deck.category_rule_counts(DrcCategory::Copper), (3, 3));
        assert_eq!(deck.category_rule_counts(DrcCategory::Drills), (9, 9));
        assert_eq!(deck.category_rule_counts(DrcCategory::SolderMask), (2, 3));
        assert_eq!(deck.category_rule_counts(DrcCategory::Silkscreen), (3, 3));
        assert_eq!(deck.category_rule_counts(DrcCategory::Board), (2, 2));

        deck.copper.min_clearance.enabled = false;
        assert_eq!(deck.enabled_counts(), (18, 20));
    }

    #[test]
    fn wire_roundtrip_mm_and_mil_are_exact() {
        let mut deck = DrcRuleDeck::default();
        deck.copper.min_clearance.inner_value_nm = Some(127_000); // 5 mil

        let wire_mm = WireRuleDeck::from_deck(&deck, PresetUnit::Mm);
        let toml_mm = toml::to_string_pretty(&wire_mm).expect("serialize mm");
        let parsed_mm: WireRuleDeck = toml::from_str(&toml_mm).expect("parse mm");
        assert_eq!(parsed_mm.into_deck(PresetUnit::Mm), deck);

        let wire_mil = WireRuleDeck::from_deck(&deck, PresetUnit::Mil);
        let toml_mil = toml::to_string_pretty(&wire_mil).expect("serialize mil");
        let parsed_mil: WireRuleDeck = toml::from_str(&toml_mil).expect("parse mil");
        assert_eq!(parsed_mil.into_deck(PresetUnit::Mil), deck);
    }

    #[test]
    fn partial_toml_defaults_cleanly_including_reserved_3b_fields() {
        let partial = r#"
[copper.min_clearance]
value = 5.0
inner_value = 4.0

[copper.min_trace_width]
enabled = true
severity = "error"
value = 4.0

[solder_mask.min_mask_bridge]
enabled = true
severity = "warning"
value = 3.0
"#;
        let wire: WireRuleDeck = toml::from_str(partial).expect("parse partial");
        let deck = wire.into_deck(PresetUnit::Mil);
        assert_eq!(deck.copper.min_clearance.value_nm, 127_000);
        assert_eq!(deck.copper.min_clearance.inner_value_nm, Some(101_600));
        // Unspecified fields retain exact DrcRuleDeck::default() nm values.
        assert_eq!(deck.copper.to_board_edge.value_nm, 300_000);
        assert_eq!(deck.drills.min_hole_size.value_nm, 200_000);
        assert!(deck.copper.min_trace_width.is_some());
        assert!(deck.solder_mask.min_mask_bridge.is_some());
    }
}
