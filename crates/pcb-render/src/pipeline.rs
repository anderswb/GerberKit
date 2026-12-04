//! Unified single-pass `4x` MSAA `R8Unorm` layer renderer and fullscreen compositor.

use pcb_ir::Board;

use crate::camera::Camera2D;

/// Persistent `wgpu` renderer state managing shared transient `4x` MSAA memory and per-layer targets.
#[derive(Debug, Default)]
pub struct BoardRenderer {
    pub viewport_size: (u32, u32),
}

impl BoardRenderer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Synchronize board geometry buffers with the GPU (wired during Milestone 1 renderer implementation).
    pub fn sync_board(&mut self, _device: &wgpu::Device, _queue: &wgpu::Queue, _board: &Board) {}

    /// Update viewport dimensions and invalidate per-layer `1x R8Unorm` targets on resize.
    pub fn resize(&mut self, width: u32, height: u32) {
        self.viewport_size = (width.max(1), height.max(1));
    }

    /// Render visible dirty layers and composite into the active render pass.
    pub fn render_frame(&mut self, _camera: &Camera2D, _board: &Board) {}
}
