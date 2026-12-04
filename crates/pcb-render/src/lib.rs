//! `wgpu` 2D hybrid vector renderer (`pcb-render`).
//!
//! Architecture:
//! - `f64` CPU camera + `i64` board-origin rebasing into local `f32` GPU geometry.
//! - Unified single-pass `4x` MSAA `R8Unorm` layer pass combining instanced analytic SDFs
//!   and transformed triangulated meshes (regions, curved slots, instanced `%AM%` macros).
//! - Shared transient `4x` MSAA attachment resolved into lazy per-layer `1x R8Unorm` targets.
//! - Instant fullscreen composite pass + headless `render_board_to_rgba` for golden PNG tests.

pub mod camera;
pub mod headless;
pub mod mesh;
pub mod pipeline;

pub use camera::Camera2D;
pub use headless::{HeadlessRenderError, HeadlessRenderer, render_board_to_rgba};
pub use mesh::{
    Affine2D, BlockGpuData, DrawItem, DrawRun, DrawRunKind, LayerGpuData, MeshInstance, MeshVertex,
    ProfileGpuData, SdfInstance, build_all_layers_gpu_data, build_layer_gpu_data,
    build_profile_gpu_data,
};
pub use pipeline::BoardRenderer;
