//! Headless windowless `wgpu` offscreen rendering entry point for golden PNG regression tests.

use image::RgbaImage;
use pcb_ir::{Board, PointNm};
use thiserror::Error;

use crate::camera::Camera2D;
use crate::diff::{DiffRenderItem, DiffStyle};
use crate::pipeline::BoardRenderer;
use crate::realistic::{RealisticStyle, RenderMode};

#[derive(Debug, Error)]
pub enum HeadlessRenderError {
    #[error("no compatible wgpu adapter found (hardware or software fallback)")]
    NoAdapter,
    #[error("failed to create wgpu device: {0}")]
    Device(String),
    #[error("failed to map readback buffer: {0}")]
    Readback(String),
}

/// Reusable headless `wgpu` device, queue, and [`BoardRenderer`] for offscreen rendering.
pub struct HeadlessRenderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    renderer: BoardRenderer,
}

impl HeadlessRenderer {
    /// Initialize a headless `wgpu` context, preferring hardware and falling back to software/WARP.
    pub fn new() -> Result<Self, HeadlessRenderError> {
        pollster::block_on(Self::new_async())
    }

    async fn new_async() -> Result<Self, HeadlessRenderError> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());

        let adapter = match instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                compatible_surface: None,
                force_fallback_adapter: false,
                ..Default::default()
            })
            .await
        {
            Ok(a) => a,
            Err(_) => instance
                .request_adapter(&wgpu::RequestAdapterOptions {
                    power_preference: wgpu::PowerPreference::LowPower,
                    compatible_surface: None,
                    force_fallback_adapter: true,
                    ..Default::default()
                })
                .await
                .map_err(|_| HeadlessRenderError::NoAdapter)?,
        };

        let info = adapter.get_info();
        tracing::debug!(
            adapter = %info.name,
            backend = ?info.backend,
            device_type = ?info.device_type,
            "initialized headless wgpu adapter"
        );

        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                label: Some("pcb_headless_device"),
                ..Default::default()
            })
            .await
            .map_err(|e| HeadlessRenderError::Device(e.to_string()))?;

        let renderer = BoardRenderer::new(&device, &queue, wgpu::TextureFormat::Rgba8Unorm);

        Ok(Self {
            device,
            queue,
            renderer,
        })
    }

    /// Render a [`Board`] offscreen into an RGBA image of `(width, height)` pixels.
    pub fn render_board_to_rgba(
        &mut self,
        board: &Board,
        camera: &Camera2D,
        width: u32,
        height: u32,
        clear_color: wgpu::Color,
    ) -> Result<RgbaImage, HeadlessRenderError> {
        self.render_board_to_rgba_with_mode(
            board,
            camera,
            width,
            height,
            clear_color,
            RenderMode::CamXRay,
            RealisticStyle::default(),
        )
    }

    /// Render a [`Board`] offscreen in a specific [`RenderMode`] (`CamXRay` or `Realistic2D`).
    #[allow(clippy::too_many_arguments)]
    pub fn render_board_to_rgba_with_mode(
        &mut self,
        board: &Board,
        camera: &Camera2D,
        width: u32,
        height: u32,
        clear_color: wgpu::Color,
        render_mode: RenderMode,
        realistic_style: RealisticStyle,
    ) -> Result<RgbaImage, HeadlessRenderError> {
        let width = width.max(1);
        let height = height.max(1);

        self.renderer.resize(width, height);
        self.renderer.sync_board(&self.device, board);

        let color_tex = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("pcb_headless_rgba"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let color_view = color_tex.create_view(&wgpu::TextureViewDescriptor::default());

        let unpadded_bytes_per_row = width * 4;
        let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let padded_bytes_per_row = unpadded_bytes_per_row.div_ceil(align) * align;
        let buffer_size = u64::from(padded_bytes_per_row) * u64::from(height);

        let readback_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("pcb_headless_readback"),
            size: buffer_size,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("pcb_headless_encoder"),
            });

        self.renderer.render_to_view_with_mode(
            &self.device,
            &self.queue,
            &mut encoder,
            &color_view,
            clear_color,
            camera,
            board,
            render_mode,
            realistic_style,
        );

        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &color_tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &readback_buf,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded_bytes_per_row),
                    rows_per_image: Some(height),
                },
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );

        self.queue.submit(Some(encoder.finish()));

        let slice = readback_buf.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
        rx.recv()
            .map_err(|e| HeadlessRenderError::Readback(e.to_string()))?
            .map_err(|e| HeadlessRenderError::Readback(e.to_string()))?;

        let data = slice
            .get_mapped_range()
            .map_err(|e| HeadlessRenderError::Readback(e.to_string()))?;
        let mut pixels = vec![0u8; (width * height * 4) as usize];
        for row in 0..height as usize {
            let src_start = row * padded_bytes_per_row as usize;
            let dst_start = row * unpadded_bytes_per_row as usize;
            pixels[dst_start..dst_start + unpadded_bytes_per_row as usize]
                .copy_from_slice(&data[src_start..src_start + unpadded_bytes_per_row as usize]);
        }
        drop(data);
        readback_buf.unmap();

        RgbaImage::from_raw(width, height, pixels)
            .ok_or_else(|| HeadlessRenderError::Readback("pixel buffer size mismatch".to_string()))
    }

    /// Render a Gerber Revision Diff frame offscreen into an RGBA image of `(width, height)` pixels.
    #[allow(clippy::too_many_arguments)]
    pub fn render_diff_to_rgba(
        &mut self,
        board_old: &Board,
        board_new: &Board,
        alignment_nm: PointNm,
        items: &[DiffRenderItem],
        style: DiffStyle,
        camera: &Camera2D,
        width: u32,
        height: u32,
        clear_color: wgpu::Color,
    ) -> Result<RgbaImage, HeadlessRenderError> {
        let width = width.max(1);
        let height = height.max(1);

        self.renderer.resize(width, height);
        self.renderer.sync_board(&self.device, board_old);
        self.renderer.sync_diff_board(&self.device, board_new);

        let color_tex = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("pcb_headless_diff_rgba"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let color_view = color_tex.create_view(&wgpu::TextureViewDescriptor::default());

        let unpadded_bytes_per_row = width * 4;
        let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let padded_bytes_per_row = unpadded_bytes_per_row.div_ceil(align) * align;
        let buffer_size = u64::from(padded_bytes_per_row) * u64::from(height);

        let readback_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("pcb_headless_diff_readback"),
            size: buffer_size,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("pcb_headless_diff_encoder"),
            });

        self.renderer.render_diff_to_view(
            &self.device,
            &self.queue,
            &mut encoder,
            &color_view,
            clear_color,
            camera,
            board_old,
            board_new,
            alignment_nm,
            items,
            style,
        );

        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &color_tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &readback_buf,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded_bytes_per_row),
                    rows_per_image: Some(height),
                },
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );

        self.queue.submit(Some(encoder.finish()));
        let slice = readback_buf.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
        rx.recv()
            .map_err(|e| HeadlessRenderError::Readback(e.to_string()))?
            .map_err(|e| HeadlessRenderError::Readback(e.to_string()))?;

        let data = slice
            .get_mapped_range()
            .map_err(|e| HeadlessRenderError::Readback(e.to_string()))?;
        let mut pixels = vec![0u8; (width * height * 4) as usize];
        for row in 0..height as usize {
            let src_start = row * padded_bytes_per_row as usize;
            let dst_start = row * unpadded_bytes_per_row as usize;
            pixels[dst_start..dst_start + unpadded_bytes_per_row as usize]
                .copy_from_slice(&data[src_start..src_start + unpadded_bytes_per_row as usize]);
        }
        drop(data);
        readback_buf.unmap();

        RgbaImage::from_raw(width, height, pixels)
            .ok_or_else(|| HeadlessRenderError::Readback("pixel buffer size mismatch".to_string()))
    }
}

/// Render a [`Board`] offscreen into an RGBA image of `(width, height)` pixels on a black background.
pub fn render_board_to_rgba(
    board: &Board,
    camera: &Camera2D,
    width: u32,
    height: u32,
) -> Result<RgbaImage, HeadlessRenderError> {
    let mut headless = HeadlessRenderer::new()?;
    headless.render_board_to_rgba(board, camera, width, height, wgpu::Color::BLACK)
}
