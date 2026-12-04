//! Magnetic anchor snapping for the point-to-point measurement ruler.

use pcb_ir::{LayerId, PointNm};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SnapKind {
    PadCenter,
    DrillCenter,
    SlotCenter,
    TraceEndpoint,
    ArcCenter,
    ProfileVertex,
    Grid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SnapTarget {
    pub point: PointNm,
    pub kind: SnapKind,
    pub layer_id: Option<LayerId>,
}
