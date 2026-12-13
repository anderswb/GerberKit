//! Format-specific parser statistics and legacy metadata sidecars attached to [`crate::Layer`].

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Code-level statistics captured while parsing a Gerber RS-274X / RS-274D layer.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GerberCodeStats {
    /// Counts of every observed G-code (`G01`, `G02`, `G03`, `G04`, `G36`, `G37`, `G74`, `G75`, ...).
    pub g_codes: BTreeMap<u16, u64>,
    /// Count of `D01` (draw/interpolate) operations.
    pub d01_count: u64,
    /// Count of `D02` (move) operations.
    pub d02_count: u64,
    /// Count of `D03` (flash) operations.
    pub d03_count: u64,
    /// Per `ApertureId` raw index: `(flash_count, draw_count, move_count)`.
    pub aperture_usage: BTreeMap<u32, (u64, u64, u64)>,
    /// Counts of M-codes (`M00`, `M01`, `M02`, ...).
    pub m_codes: BTreeMap<u16, u64>,
    pub unknown_codes: u64,
    pub error_count: u64,
    pub warning_count: u64,
    /// `true` if file lacked embedded `%AD` definitions and was rendered with RS-274D dummy apertures.
    pub is_rs274d: bool,
}

/// Per-tool drill/rout usage statistics for an Excellon/XNC layer.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DrillToolStats {
    pub diameter_nm: i64,
    pub hit_count: u64,
    pub slot_count: u64,
    pub route_count: u64,
    pub total_slot_length_nm: i64,
    pub from_external_table: bool,
    pub synthesized_default: bool,
}

/// Code-level statistics captured while parsing an Excellon / XNC / `.rou` layer.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DrillCodeStats {
    pub g_codes: BTreeMap<u16, u64>,
    pub m_codes: BTreeMap<u16, u64>,
    pub repeat_count: u64,
    pub detected_format_string: String,
    /// Per tool number `Tnn`: usage and provenance stats.
    pub tool_usage: BTreeMap<u32, DrillToolStats>,
    /// Captured `;` comments and `M45`/`M47`/`M97`/`M98` operator text, capped at 256 entries.
    pub comments: Vec<String>,
    /// Bookkeeping notes (`DETECT`, `ATC`, `VER`, `TCST`, spindle `S`, `AFS`, `BLKD`, `SBK`, `SG`).
    pub machine_notes: Vec<String>,
    pub error_count: u64,
    pub warning_count: u64,
}

/// Format-specific parser statistics sidecar attached to a [`crate::Layer`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum LayerParseStats {
    Gerber(GerberCodeStats),
    Drill(DrillCodeStats),
}

/// Legacy RS-274X metadata directives (`%IN`, `%LN`, `%PF`, `%IC`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LegacyGerberMeta {
    /// `%IN` image name.
    pub image_name: Option<String>,
    /// `%PF` plotter film.
    pub plotter_film: Option<String>,
    /// Raw `%IP` image polarity directive text.
    pub image_polarity_cmd: Option<String>,
    /// Observed `%LN` level names in declaration order.
    pub level_names: Vec<String>,
}
