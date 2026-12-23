use image::RgbaImage;
use pcb_ir::{Board, PointNm};

use crate::camera::Camera2D;
use crate::diff::{DiffRenderItem, DiffStyle};
use crate::pipeline::BoardRenderer;
use crate::realistic::{RealisticStyle, RenderMode};

use super::{
    EXPORT_TILE_SIZE, ExportBackground, HeadlessRenderError, PngExportOptions, PngExportOutput,
    background_clear_color, board_export_bbox, compute_png_export_layout, diff_export_bbox,
    unpremultiply_rgba_in_place,
};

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

    /// Maximum tile dimension supported by this device (capped at [`EXPORT_TILE_SIZE`]).
    #[inline]
    pub fn max_export_tile_size(&self) -> u32 {
        self.device
            .limits()
            .max_texture_dimension_2d
            .clamp(1, EXPORT_TILE_SIZE)
    }

    /// Export a [`Board`] to a straight-alpha RGBA image using tiled offscreen rendering when
    /// the output exceeds [`Self::max_export_tile_size`].
    pub fn export_board_png(
        &mut self,
        board: &Board,
        options: &PngExportOptions,
        on_progress: Option<&mut dyn FnMut(u32, u32)>,
    ) -> Result<PngExportOutput, HeadlessRenderError> {
        let layout = compute_png_export_layout(board_export_bbox(board), options)?;
        let tile_size = self.max_export_tile_size();
        let image = self.export_board_png_with_tile_size(
            board,
            &layout.camera,
            layout.width,
            layout.height,
            options,
            tile_size,
            on_progress,
        )?;
        Ok(PngExportOutput {
            image,
            dpi: layout.dpi,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn export_board_png_with_tile_size(
        &mut self,
        board: &Board,
        camera: &Camera2D,
        width: u32,
        height: u32,
        options: &PngExportOptions,
        tile_size: u32,
        mut on_progress: Option<&mut dyn FnMut(u32, u32)>,
    ) -> Result<RgbaImage, HeadlessRenderError> {
        let width = width.max(1);
        let height = height.max(1);
        let tile_size = tile_size.clamp(1, self.device.limits().max_texture_dimension_2d.max(1));
        let clear_color = background_clear_color(options.background);
        let transparent = matches!(options.background, ExportBackground::Transparent);

        if width <= tile_size && height <= tile_size {
            let mut img = self.render_board_to_rgba_with_mode(
                board,
                camera,
                width,
                height,
                clear_color,
                options.render_mode,
                options.realistic_style,
            )?;
            if transparent {
                unpremultiply_rgba_in_place(&mut img);
            }
            if let Some(cb) = on_progress.as_deref_mut() {
                cb(1, 1);
            }
            return Ok(img);
        }

        let render_mode = options.render_mode;
        let realistic_style = options.realistic_style;
        // Realistic2D samples 4-connected neighbors for relief/rim gradients, so pad each tile
        // by 1 px on every side and crop to the interior step to eliminate tile seam artifacts.
        let pad = u32::from(render_mode == RenderMode::Realistic2D && tile_size >= 3);
        self.renderer.sync_board(&self.device, board);
        self.render_tiled(
            camera,
            width,
            height,
            tile_size,
            pad,
            transparent,
            on_progress,
            |renderer, device, queue, encoder, color_view, tile_camera| {
                renderer.render_to_view_with_mode(
                    device,
                    queue,
                    encoder,
                    color_view,
                    clear_color,
                    tile_camera,
                    board,
                    render_mode,
                    realistic_style,
                );
            },
        )
    }

    /// Export a Revision Diff frame to a straight-alpha RGBA image using tiled offscreen rendering
    /// when the output exceeds [`Self::max_export_tile_size`].
    #[allow(clippy::too_many_arguments)]
    pub fn export_diff_png(
        &mut self,
        board_old: &Board,
        board_new: &Board,
        alignment_nm: PointNm,
        items: &[DiffRenderItem],
        style: DiffStyle,
        options: &PngExportOptions,
        on_progress: Option<&mut dyn FnMut(u32, u32)>,
    ) -> Result<PngExportOutput, HeadlessRenderError> {
        let bbox = diff_export_bbox(board_old, board_new, alignment_nm);
        let layout = compute_png_export_layout(bbox, options)?;
        let tile_size = self.max_export_tile_size();
        let image = self.export_diff_png_with_tile_size(
            board_old,
            board_new,
            alignment_nm,
            items,
            style,
            &layout.camera,
            layout.width,
            layout.height,
            options.background,
            tile_size,
            on_progress,
        )?;
        Ok(PngExportOutput {
            image,
            dpi: layout.dpi,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn export_diff_png_with_tile_size(
        &mut self,
        board_old: &Board,
        board_new: &Board,
        alignment_nm: PointNm,
        items: &[DiffRenderItem],
        style: DiffStyle,
        camera: &Camera2D,
        width: u32,
        height: u32,
        background: ExportBackground,
        tile_size: u32,
        mut on_progress: Option<&mut dyn FnMut(u32, u32)>,
    ) -> Result<RgbaImage, HeadlessRenderError> {
        let width = width.max(1);
        let height = height.max(1);
        let tile_size = tile_size.clamp(1, self.device.limits().max_texture_dimension_2d.max(1));
        let clear_color = background_clear_color(background);
        let transparent = matches!(background, ExportBackground::Transparent);

        if width <= tile_size && height <= tile_size {
            let mut img = self.render_diff_to_rgba(
                board_old,
                board_new,
                alignment_nm,
                items,
                style,
                camera,
                width,
                height,
                clear_color,
            )?;
            if transparent {
                unpremultiply_rgba_in_place(&mut img);
            }
            if let Some(cb) = on_progress.as_deref_mut() {
                cb(1, 1);
            }
            return Ok(img);
        }

        self.renderer.sync_board(&self.device, board_old);
        self.renderer.sync_diff_board(&self.device, board_new);
        self.render_tiled(
            camera,
            width,
            height,
            tile_size,
            0,
            transparent,
            on_progress,
            |renderer, device, queue, encoder, color_view, tile_camera| {
                renderer.render_diff_to_view(
                    device,
                    queue,
                    encoder,
                    color_view,
                    clear_color,
                    tile_camera,
                    board_old,
                    board_new,
                    alignment_nm,
                    items,
                    style,
                );
            },
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn render_tiled<F>(
        &mut self,
        camera: &Camera2D,
        width: u32,
        height: u32,
        tile_size: u32,
        pad: u32,
        transparent: bool,
        mut on_progress: Option<&mut dyn FnMut(u32, u32)>,
        mut render_pass: F,
    ) -> Result<RgbaImage, HeadlessRenderError>
    where
        F: FnMut(
            &mut BoardRenderer,
            &wgpu::Device,
            &wgpu::Queue,
            &mut wgpu::CommandEncoder,
            &wgpu::TextureView,
            &Camera2D,
        ),
    {
        let total_bytes = (width as usize)
            .checked_mul(height as usize)
            .and_then(|px| px.checked_mul(4))
            .ok_or_else(|| {
                HeadlessRenderError::InvalidRegion("export dimensions overflow".to_string())
            })?;
        let mut dst =
            RgbaImage::from_raw(width, height, vec![0u8; total_bytes]).ok_or_else(|| {
                HeadlessRenderError::Readback("pixel buffer size mismatch".to_string())
            })?;

        // Allocate a single reusable tile target + readback buffer so MSAA/stencil targets
        // inside BoardRenderer are created once across the entire export.
        let step = tile_size.saturating_sub(2 * pad).max(1);
        let alloc_w = width.min(step) + 2 * pad;
        let alloc_h = height.min(step) + 2 * pad;
        self.renderer.resize(alloc_w, alloc_h);

        let color_tex = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("pcb_headless_tile_rgba"),
            size: wgpu::Extent3d {
                width: alloc_w,
                height: alloc_h,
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

        let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let unpadded_bytes_per_row = alloc_w * 4;
        let padded_bytes_per_row = unpadded_bytes_per_row.div_ceil(align) * align;
        let buffer_size = u64::from(padded_bytes_per_row) * u64::from(alloc_h);
        let readback_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("pcb_headless_tile_readback"),
            size: buffer_size,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });

        let tiles_x = width.div_ceil(step);
        let tiles_y = height.div_ceil(step);
        let total_tiles = tiles_x * tiles_y;
        let mut tiles_done = 0u32;

        let full_cx = f64::from(width) * 0.5;
        let full_cy = f64::from(height) * 0.5;
        let flip = if camera.flipped_x { -1.0 } else { 1.0 };
        let dst_stride = (width as usize) * 4;

        let mut ty = 0u32;
        while ty < height {
            let th = step.min(height - ty);
            let mut tx = 0u32;
            while tx < width {
                let tw = step.min(width - tx);
                let tile_cx = f64::from(tx) - f64::from(pad) + f64::from(alloc_w) * 0.5;
                let tile_cy = f64::from(ty) - f64::from(pad) + f64::from(alloc_h) * 0.5;
                let tile_camera = Camera2D {
                    center_x_nm: camera.center_x_nm
                        + (tile_cx - full_cx) * camera.nm_per_pixel * flip,
                    center_y_nm: camera.center_y_nm - (tile_cy - full_cy) * camera.nm_per_pixel,
                    nm_per_pixel: camera.nm_per_pixel,
                    flipped_x: camera.flipped_x,
                };

                let mut encoder =
                    self.device
                        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                            label: Some("pcb_headless_tile_encoder"),
                        });

                render_pass(
                    &mut self.renderer,
                    &self.device,
                    &self.queue,
                    &mut encoder,
                    &color_view,
                    &tile_camera,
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
                            rows_per_image: Some(alloc_h),
                        },
                    },
                    wgpu::Extent3d {
                        width: alloc_w,
                        height: alloc_h,
                        depth_or_array_layers: 1,
                    },
                );

                self.queue.submit(Some(encoder.finish()));

                let slice = readback_buf.slice(..);
                let (sender, receiver) = std::sync::mpsc::channel();
                slice.map_async(wgpu::MapMode::Read, move |res| {
                    let _ = sender.send(res);
                });
                let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
                receiver
                    .recv()
                    .map_err(|e| HeadlessRenderError::Readback(e.to_string()))?
                    .map_err(|e| HeadlessRenderError::Readback(e.to_string()))?;

                {
                    let data = slice
                        .get_mapped_range()
                        .map_err(|e| HeadlessRenderError::Readback(e.to_string()))?;
                    let copy_bytes = (tw as usize) * 4;
                    let dst_pixels = dst.as_mut();
                    for row in 0..th as usize {
                        let src_start = (row + pad as usize) * padded_bytes_per_row as usize
                            + (pad as usize) * 4;
                        let dst_start = (ty as usize + row) * dst_stride + (tx as usize) * 4;
                        dst_pixels[dst_start..dst_start + copy_bytes]
                            .copy_from_slice(&data[src_start..src_start + copy_bytes]);
                    }
                }
                readback_buf.unmap();

                tiles_done += 1;
                if let Some(cb) = on_progress.as_deref_mut() {
                    cb(tiles_done, total_tiles);
                }

                tx += step;
            }
            ty += step;
        }

        if transparent {
            unpremultiply_rgba_in_place(&mut dst);
        }

        Ok(dst)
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
