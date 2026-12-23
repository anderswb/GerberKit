//! Headless windowless `wgpu` offscreen rendering entry point for golden PNG regression tests
//! and tiled high-DPI PNG export.

use image::RgbaImage;
use pcb_ir::INCH_NM;
use thiserror::Error;

use crate::camera::Camera2D;
use crate::realistic::{RealisticStyle, RenderMode};

/// Hard cap for any single exported image dimension (pixels).
pub const MAX_EXPORT_DIM: u32 = 16_384;

/// Maximum offscreen tile dimension used when rendering large PNG exports.
pub const EXPORT_TILE_SIZE: u32 = 2_048;

const NM_PER_INCH: f64 = INCH_NM as f64;
const PNG_SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";

/// World-space region to export.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ExportRegion {
    /// Full board bounding box (preferring `BoardProfile` outer bbox when present,
    /// falling back to union of visible layer bboxes) plus uniform margin in millimeters.
    FullBoard { margin_mm: f64 },
    /// Exact region currently framed by the interactive viewport camera.
    CurrentViewport {
        center_x_nm: f64,
        center_y_nm: f64,
        width_nm: f64,
        height_nm: f64,
    },
}

/// Output raster resolution specification.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PngSizing {
    /// Compute pixel dimensions from physical region size and dots-per-inch (`72..=2400`).
    Dpi(u32),
    /// Explicit output pixel dimensions (width × height), fitting the region centered
    /// with preserved aspect ratio.
    ExactPixels { width: u32, height: u32 },
}

/// Background fill for PNG export.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportBackground {
    /// Opaque sRGB color (e.g., active canvas preset or custom color).
    Solid([u8; 3]),
    /// Transparent alpha (`rgba(0, 0, 0, 0)`).
    Transparent,
}

/// Full configuration for offscreen PNG export.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PngExportOptions {
    pub region: ExportRegion,
    pub sizing: PngSizing,
    pub background: ExportBackground,
    pub render_mode: RenderMode,
    pub realistic_style: RealisticStyle,
    /// Mirror horizontally (matches `Flip View (V)` / Bottom View).
    pub flipped_x: bool,
}

/// Resolved camera, pixel dimensions, and physical DPI for a PNG export.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PngExportLayout {
    pub camera: Camera2D,
    pub width: u32,
    pub height: u32,
    pub dpi: f64,
}

/// Rendered PNG pixel buffer paired with its effective physical DPI for `pHYs` metadata.
#[derive(Debug, Clone)]
pub struct PngExportOutput {
    pub image: RgbaImage,
    pub dpi: f64,
}

#[derive(Debug, Error)]
pub enum HeadlessRenderError {
    #[error("no compatible wgpu adapter found (hardware or software fallback)")]
    NoAdapter,
    #[error("failed to create wgpu device: {0}")]
    Device(String),
    #[error("failed to map readback buffer: {0}")]
    Readback(String),
    #[error("export region is empty or invalid: {0}")]
    InvalidRegion(String),
    #[error("failed to encode or write PNG: {0}")]
    Encode(String),
}

mod layout;
mod png;
mod renderer;
#[cfg(test)]
mod tests;

pub use layout::{board_export_bbox, compute_png_export_layout, diff_export_bbox};
pub use png::{
    background_clear_color, encode_png_with_dpi, inject_png_phys_chunk, save_png_with_dpi,
    unpremultiply_rgba_in_place,
};
pub use renderer::{HeadlessRenderer, render_board_to_rgba};
