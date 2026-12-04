//! GPU vertex, instanced SDF, and draw-run data structures (rebased to `board_origin_nm`).

use bytemuck::{Pod, Zeroable};
use pcb_ir::Polarity;

/// Vertex in board-origin-rebased local `f32` nanometers for triangulated regions/macros/slots.
#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
pub struct MeshVertex {
    pub pos: [f32; 2],
}

/// GPU instance record for the instanced analytic SDF pipeline.
#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
pub struct SdfInstance {
    /// Primitive kind tag (`0`=circle, `1`=rect, `2`=obround, `3`=polygon, `4`=capsule, `5`=arc).
    pub kind: u32,
    /// Flags (bit 0: odd mirror / arc CW flip; bit 1: cosmetic 0-width hairline).
    pub flags: u32,
    /// Primary position / start point (rebased `f32` nm).
    pub p0: [f32; 2],
    /// Secondary point / end point / arc center (rebased `f32` nm).
    pub p1: [f32; 2],
    /// Shape parameters `(width_or_dia, height_or_radius, hole_dia, rotation_rad)`.
    pub params: [f32; 4],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DrawRunKind {
    SdfInstances,
    TriangulatedMesh,
}

/// Contiguous painter's-order draw batch sharing pipeline and polarity.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DrawRun {
    pub kind: DrawRunKind,
    pub polarity: Polarity,
    pub start: u32,
    pub count: u32,
    pub bounds_min: [f32; 2],
    pub bounds_max: [f32; 2],
}

/// CPU-prepared GPU geometry batches for a single layer.
#[derive(Debug, Default)]
pub struct LayerGpuData {
    pub sdf_instances: Vec<SdfInstance>,
    pub mesh_vertices: Vec<MeshVertex>,
    pub mesh_indices: Vec<u32>,
    pub runs: Vec<DrawRun>,
}
