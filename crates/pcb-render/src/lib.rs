//! `wgpu` 2D hybrid vector renderer (`pcb-render`).
//!
//! Architecture:
//! - `f64` CPU camera + `i64` board-origin rebasing into local `f32` GPU geometry.
//! - Single-pass reverse-order `Stencil8` renderer (`1x` interactive / `4x` MSAA settled) into
//!   `Rgba8Unorm` combining per-sample analytic SDFs and triangulated meshes.
//! - Morton spatial chunking with on-the-fly reverse-order draw coalescing.
//! - Cached 1x resolved `Rgba8Unorm` blit + headless `render_board_to_rgba` for golden PNG tests.

pub mod camera;
pub mod diff;
pub mod headless;
pub mod mesh;
pub mod net_highlight;
pub mod pipeline;
pub mod realistic;

pub use camera::Camera2D;
pub use diff::{DiffPalette, DiffRenderItem, DiffStyle, DiffStyleUniform, DiffViewMode};
pub use headless::{HeadlessRenderError, HeadlessRenderer, render_board_to_rgba};
pub use mesh::{
    Affine2D, BlockGpuData, DrawItem, DrawRun, DrawRunKind, LayerGpuData, MeshInstance, MeshVertex,
    ProfileGpuData, SdfInstance, build_all_layers_gpu_data, build_layer_gpu_data,
    build_profile_gpu_data,
};
pub use net_highlight::{
    NET_HIGHLIGHT_DIM_FACTOR, NetHighlightGpuData, NetHighlightGroup, NetHighlightMesh,
};
pub use pipeline::BoardRenderer;
pub use realistic::{RealisticStyle, RenderMode, SilkscreenColor, SolderMaskColor, SurfaceFinish};
