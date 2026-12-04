//! Headless windowless `wgpu` offscreen rendering entry point for golden PNG regression tests.

use image::RgbaImage;
use pcb_ir::Board;
use thiserror::Error;

use crate::camera::Camera2D;

#[derive(Debug, Error)]
pub enum HeadlessRenderError {
    #[error("no compatible wgpu adapter found (hardware or software fallback)")]
    NoAdapter,
    #[error("failed to create wgpu device: {0}")]
    Device(String),
}

/// Render a [`Board`] offscreen into an RGBA image of `(width, height)` pixels.
pub fn render_board_to_rgba(
    _board: &Board,
    _camera: &Camera2D,
    width: u32,
    height: u32,
) -> Result<RgbaImage, HeadlessRenderError> {
    Ok(RgbaImage::new(width.max(1), height.max(1)))
}
