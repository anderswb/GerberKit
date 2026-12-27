//! Canonical Board Intermediate Representation (`pcb-ir`).
//!
//! All parsers normalize into `pcb-ir` so `pcb-geom`, `pcb-render`, `pcb-ui`,
//! and future `pcb-drc`/`pcb-cli` crates share a single source of truth.

pub mod aperture;
pub mod board;
pub mod coords;
pub mod geometry;
pub mod intern;
pub mod layer;
pub mod meta;
pub mod netlist;
pub mod physical_netlist;
pub mod stats;
pub mod transform;

pub use aperture::{ApertureDef, ApertureId, ApertureShape, MacroGeometry, PolygonNm};
pub use board::{
    Board, BoardProfile, BoardSpecs, DesignRuleEntry, MaterialStackupEntry, ParseWarning,
    ProfileSource, SavedBoardProfile, WarningCategory, WarningSeverity,
};
pub use coords::{
    BBoxNm, CoordUnits, CoordinateFormat, FormatDialect, FormatOrigin, INCH_NM, MIL_NM, MM_NM,
    PointNm, UM_NM, ZeroSuppression, nm_to_inch, nm_to_mil, nm_to_mm,
};
pub use geometry::{
    BlockDef, BlockId, CapStyle, Contour, ContourSegment, Polarity, Primitive, PrimitiveKind,
};
pub use intern::{SymbolId, SymbolInterner};
pub use layer::{
    CopperKind, CopperSide, DrawingKind, DrillLayerKind, FilePolarity, Layer, LayerDisplay,
    LayerId, LayerRole, LayerSpan, Side,
};
pub use meta::{
    AperFunction, ComponentMeta, FeatureKind, FeatureMeta, MetaId, MetaTable, MountType, NetRef,
    PinRef,
};
pub use netlist::{
    AssignedProbe, Ipc356Conductor, Ipc356Extras, Ipc356NonTestFeature, Ipc356Outline,
    Ipc356PointMeta, Ipc356RecordKind, Ipc356TestAccess, LogicalNet, LogicalNetlist, NetKind,
    NetlistExtras, NetlistHole, NetlistPadPoint, NetlistPadShape, NetlistPadstack, NetlistPassive,
    NetlistRegistration, NetlistSourceKind, PanelImageTransform, RawNetlistRecord, ResolvedLayer,
    SolderMaskCode, SolderMaskConvention,
};
pub use physical_netlist::{CopperIsland, PhysicalNet, PhysicalNetId, PhysicalNetlist, ViaBridge};
pub use stats::{
    DrillCodeStats, DrillToolStats, GerberCodeStats, LayerParseStats, LegacyGerberMeta,
};
pub use transform::{ApertureTransform, LayerTransform, MirrorMode};
