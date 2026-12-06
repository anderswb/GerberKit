//! Canonical format-agnostic logical netlist (`LogicalNetlist`) and format-specific sidecars.
//!
//! Designed so IPC-D-356/356A/356B, ODB++, IPC-2581, and Gerber X2 all normalize into one
//! shared core consumed by `pcb-geom`, `pcb-drc`, `pcb-ui`, and `pcb-cli`, while preserving
//! lossless format-specific details inside [`NetlistExtras`].

use serde::{Deserialize, Serialize};
use smallvec::SmallVec;

use crate::coords::{BBoxNm, PointNm};
use crate::intern::SymbolId;
use crate::layer::LayerId;

/// Source format that produced a [`LogicalNetlist`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum NetlistSourceKind {
    IpcD356,
    IpcD356A,
    IpcD356B,
    OdbPP,
    Ipc2581,
    GerberX2,
}

/// Classification of a logical net.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum NetKind {
    /// Normal named electrical net.
    Named,
    /// Generated/numeric net from a CAM-extracted netlist (useful for connectivity, not naming).
    Anonymous,
    /// Explicitly unconnected (`N/C` or blank) single-point net.
    Unconnected,
}

/// Resolved copper-layer location of a netlist pad or test point.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ResolvedLayer {
    Top,
    Bottom,
    Inner(u16),
    Both,
    Span { from: u16, to: u16 },
    Unknown,
}

/// Advisory pad shape recorded on a [`NetlistPadPoint`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum NetlistPadShape {
    #[default]
    Unknown,
    Circle {
        diameter_nm: i64,
    },
    Rectangle {
        width_nm: i64,
        height_nm: i64,
    },
    /// `X == Y > 0` (e.g., CAM350 writes round pads as `X = Y`); disambiguated against Gerber aperture.
    RoundOrSquare {
        size_nm: i64,
    },
    /// IPC-D-356B shape syntax preserved raw until full Tier 2 decoding is implemented.
    RawB(SymbolId),
}

/// Drilled hole attached to a [`NetlistPadstack`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct NetlistHole {
    pub diameter_nm: i64,
    pub plated: bool,
    /// `true` when the raw fixed-width field hit its maximum clamp (e.g. `9999` in IPC-D-356).
    pub clamped_max: bool,
}

/// One accessible surface pad/point belonging to a [`NetlistPadstack`] (format-agnostic).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetlistPadPoint {
    pub resolved_layer: ResolvedLayer,
    pub pad_shape: NetlistPadShape,
    /// Pad rotation in microdegrees CCW (when `rotation_sense_known` is `true`).
    pub rotation_udeg: Option<i32>,
    /// `false` when the writer's rotation sense is ambiguous (e.g. KiCad negates pad angles).
    pub rotation_sense_known: bool,
    /// `Some(true)` = exposed through solder mask opening, `Some(false)` = tented/covered, `None` = unknown.
    pub solder_mask_open: Option<bool>,
    /// Optional index into format-specific per-point metadata (e.g. [`Ipc356Extras::point_meta`]).
    pub format_meta_idx: Option<u32>,
}

/// One physical padstack / net node (primary record + merged continuations, or ODB++/IPC-2581 pin/via).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetlistPadstack {
    pub net_idx: u32,
    pub component: Option<SymbolId>,
    pub pin: Option<SymbolId>,
    pub is_via: bool,
    pub is_midpoint: bool,
    /// File-space coordinates in `i64` nm prior to [`NetlistRegistration`].
    pub position_nm: PointNm,
    pub hole: Option<NetlistHole>,
    /// 1-based `(from_layer, to_layer)` copper span when drilled/spanned.
    pub span: Option<(u16, u16)>,
    pub points: SmallVec<[NetlistPadPoint; 1]>,
    /// Optional direct `(LayerId, prim_idx)` links populated by ODB++ / IPC-2581 / Gerber X2.
    pub feature_refs: SmallVec<[(LayerId, u32); 2]>,
}

/// Logical net entry in [`LogicalNetlist::nets`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogicalNet {
    /// Resolved full net name (or synthetic unique name for [`NetKind::Unconnected`]).
    pub name: SymbolId,
    /// Raw file-space net identifier or alias when it differs from `name`.
    pub file_name: Option<SymbolId>,
    /// Alias key used in the source file (e.g. `NNAME00001` or `m0000`).
    pub alias_key: Option<SymbolId>,
    /// Optional net class (populated by ODB++ / IPC-2581).
    pub net_class: Option<SymbolId>,
    pub kind: NetKind,
    pub padstack_indices: Vec<u32>,
    /// `true` if a 14-char net appeared in a file with zero `NNAME` definitions.
    pub possibly_truncated: bool,
    /// `true` if a KiCad 58-char aliased name may be tail-truncated.
    pub tail_truncated: bool,
}

/// Embedded (`370`) or on-board (`380`) two-terminal passive component joining two nets by design.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetlistPassive {
    /// `'R'`, `'C'`, or `'L'`.
    pub kind: char,
    pub name: SymbolId,
    pub layer: u16,
    /// `(net_idx, position_nm)` for both terminals.
    pub terminals: [(u32, PointNm); 2],
    pub raw_values: String,
}

/// Non-destructive registration/unit transform applied on read, never baked into raw coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct NetlistRegistration {
    pub offset_nm: PointNm,
    pub mirror_y: bool,
    /// Clockwise rotation in degrees (`0`, `90`, `180`, `270`).
    pub rotation_cw_deg: u16,
    pub scale_num: i64,
    pub scale_den: i64,
}

impl Default for NetlistRegistration {
    fn default() -> Self {
        Self::identity()
    }
}

impl NetlistRegistration {
    #[inline]
    pub const fn identity() -> Self {
        Self {
            offset_nm: PointNm::ZERO,
            mirror_y: false,
            rotation_cw_deg: 0,
            scale_num: 1,
            scale_den: 1,
        }
    }

    #[inline]
    pub const fn is_identity(self) -> bool {
        self.offset_nm.x == 0
            && self.offset_nm.y == 0
            && !self.mirror_y
            && self.rotation_cw_deg.is_multiple_of(360)
            && self.scale_num == self.scale_den
    }

    /// Map a file-space point into board-space coordinates (`Scale -> MirrorY -> CW Rotate -> Offset`).
    pub fn transform_point(self, pt: PointNm) -> PointNm {
        let den = if self.scale_den == 0 {
            1i128
        } else {
            self.scale_den as i128
        };
        let num = self.scale_num as i128;

        let mut x = (pt.x as i128 * num) / den;
        let mut y = (pt.y as i128 * num) / den;

        if self.mirror_y {
            y = -y;
        }

        let (rx, ry) = match self.rotation_cw_deg % 360 {
            90 => (y, -x),
            180 => (-x, -y),
            270 => (-y, x),
            _ => (x, y),
        };
        x = rx + self.offset_nm.x as i128;
        y = ry + self.offset_nm.y as i128;

        PointNm::new(x as i64, y as i64)
    }
}

// ---------------------------------------------------------------------------
// IPC-D-356 / 356A / 356B format-specific sidecar types
// ---------------------------------------------------------------------------

/// IPC-D-356 operation-code feature class.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Ipc356RecordKind {
    ThroughHole,     // 317
    SmdPad,          // 327
    BlindBuriedVia,  // 307
    ToolingFeature,  // 337
    ToolingHole,     // 347, 367
    SpecializedTest, // 357, 377, other 3x7
}

/// Raw IPC-D-356 access code (`A00`, `A01`, `Ann`, or `307` span).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Ipc356TestAccess {
    BothSides,
    Layer(u16),
    Span { from: u16, to: u16 },
    Unknown,
}

/// Raw IPC-D-356 soldermask code (`S0`..`S3`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SolderMaskCode {
    S0,
    S1,
    S2,
    S3,
}

/// Detected semantic meaning of `S0`..`S3` in an IPC-D-356 file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum SolderMaskConvention {
    #[default]
    Unknown,
    /// Literal IPC-D-356A: `S0` = exposed, `S1` = top masked, `S2` = bot masked, `S3` = both masked.
    MaskPresence,
    /// Allegro 23.1 convention: `S0` = tented, `S1` = top open, `S2` = bot open, `S3` = both open.
    MaskOpening,
}

/// Assigned test-point / fixture probe location from an `099` continuation record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssignedProbe {
    pub tester_side: u16,
    pub position_nm: PointNm,
    pub z_depth_nm: Option<i64>,
    pub image_number: Option<u16>,
    pub tester_field_raw: String,
}

/// Per-point IPC-D-356 provenance & wire metadata referenced by [`NetlistPadPoint::format_meta_idx`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ipc356PointMeta {
    pub opcode: u16,
    pub kind: Ipc356RecordKind,
    pub access: Ipc356TestAccess,
    pub solder_mask: Option<SolderMaskCode>,
    pub probe: Option<AssignedProbe>,
    /// `1` = strict fixed-column parse, `2` = anchor/token recovery.
    pub parse_level: u8,
    pub source_line: u32,
}

/// Conductor polyline chains from `378`/`078` records.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ipc356Conductor {
    pub net_idx: u32,
    pub layer: u16,
    pub aperture_x_nm: i64,
    pub aperture_y_nm: Option<i64>,
    pub chains: Vec<Vec<PointNm>>,
    pub source_line: u32,
}

/// Board/panel/score outline chains from `389`/`089` records.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ipc356Outline {
    pub outline_type: SymbolId,
    pub data_tag: Option<SymbolId>,
    pub aperture_nm: i64,
    pub chains: Vec<Vec<PointNm>>,
    pub in_panel_section: bool,
    pub source_line: u32,
}

/// Non-test feature (fiducial, tooling, hi-pot, impedance) from `390`/`090` records.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ipc356NonTestFeature {
    pub feature_type: SymbolId,
    /// `0` = all layers (`L00`).
    pub layer: u16,
    pub position_nm: PointNm,
    pub size_nm: Option<(i64, i64)>,
    pub raw_tail: String,
    pub source_line: u32,
}

/// Stepped-image translation from a `309` record (`MirrorX -> CW Rotate -> Offset`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PanelImageTransform {
    pub image_number: u16,
    pub mirror_x: bool,
    pub rotation_cw_deg: u16,
    pub offset_nm: PointNm,
}

/// Verbatim preserved record for unknown or Revision B unparsed op-codes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RawNetlistRecord {
    pub opcode: String,
    pub text: String,
    pub line: u32,
    pub parent_line: Option<u32>,
}

/// Lossless IPC-D-356 / 356A / 356B sidecar payload attached to [`LogicalNetlist::extras`].
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Ipc356Extras {
    pub declared_revision: Option<NetlistSourceKind>,
    pub inferred_revision: Option<NetlistSourceKind>,
    pub writer: Option<String>,
    pub writer_evidence: Option<String>,
    pub bottom_layer: Option<u16>,
    pub mask_convention: SolderMaskConvention,
    pub point_meta: Vec<Ipc356PointMeta>,
    pub conductors: Vec<Ipc356Conductor>,
    pub outlines: Vec<Ipc356Outline>,
    pub non_test_features: Vec<Ipc356NonTestFeature>,
    pub panel_images: Vec<PanelImageTransform>,
    pub raw_records: Vec<RawNetlistRecord>,
}

/// Format-specific sidecar payload on [`LogicalNetlist`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum NetlistExtras {
    Ipc356(Box<Ipc356Extras>),
}

/// Canonical board-level logical netlist (stored as `Board::netlist`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LogicalNetlist {
    pub source_filename: String,
    pub source_kind: Option<NetlistSourceKind>,
    pub copper_layer_count: Option<u16>,
    pub registration: NetlistRegistration,
    pub nets: Vec<LogicalNet>,
    pub padstacks: Vec<NetlistPadstack>,
    /// Symmetric adjacent `net_idx` pairs.
    pub adjacencies: Vec<(u32, u32)>,
    pub passives: Vec<NetlistPassive>,
    pub bbox: Option<BBoxNm>,
    pub extras: Option<NetlistExtras>,
}

impl LogicalNetlist {
    /// Borrow IPC-D-356 sidecar metadata when this netlist came from an IPC-D-356 file.
    #[inline]
    pub fn ipc356_extras(&self) -> Option<&Ipc356Extras> {
        match self.extras.as_ref()? {
            NetlistExtras::Ipc356(ext) => Some(ext),
        }
    }

    /// Return the board-space (registered) position of `padstack`.
    #[inline]
    pub fn registered_position(&self, padstack: &NetlistPadstack) -> PointNm {
        self.registration.transform_point(padstack.position_nm)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registration_identity_is_noop() {
        let reg = NetlistRegistration::default();
        assert!(reg.is_identity());
        let p = PointNm::new(12_345_000, -67_890_000);
        assert_eq!(reg.transform_point(p), p);
    }

    #[test]
    fn registration_applies_scale_mirror_cw_rotate_offset() {
        let reg = NetlistRegistration {
            offset_nm: PointNm::new(10_000_000, 20_000_000),
            mirror_y: true,
            rotation_cw_deg: 90,
            scale_num: 2,
            scale_den: 1,
        };
        // (1, 3) --scale*2--> (2, 6) --mirrorY--> (2, -6) --CW90 (y, -x)--> (-6, -2) --offset--> (4, 18)
        let out = reg.transform_point(PointNm::new(1_000_000, 3_000_000));
        assert_eq!(out, PointNm::new(4_000_000, 18_000_000));
    }
}
