//! Shared headless `egui` + `wgpu` rendering harness for screenshots and demo clips.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use egui::{
    Color32, Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, Stroke, pos2, vec2,
};
use image::RgbaImage;
use pcb_render::BoardRenderer;

use crate::app::GerberKitApp;
use crate::viewport::PcbGpuResource;

pub(crate) struct HeadlessUiContext {
    pub(crate) logical_w: f32,
    pub(crate) logical_h: f32,
    pub(crate) pixels_per_point: f32,
    pub(crate) capture_w: u32,
    pub(crate) capture_h: u32,
    device: wgpu::Device,
    queue: wgpu::Queue,
    target_tex: wgpu::Texture,
    target_view: wgpu::TextureView,
    staging_buf: wgpu::Buffer,
    unpadded_row: u32,
    padded_row: u32,
    pub(crate) egui_ctx: egui::Context,
    egui_renderer: egui_wgpu::Renderer,
    pub(crate) gpu_info: wgpu::AdapterInfo,
    pub(crate) sim_time_sec: f64,
    /// Optional synthetic pointer position painted on the foreground debug layer (used by demos).
    pub(crate) cursor_pos: Option<Pos2>,
    /// Visual click ripple accent on the synthetic cursor.
    pub(crate) cursor_pressed: bool,
}

impl HeadlessUiContext {
    pub(crate) fn new(
        logical_w: f32,
        logical_h: f32,
        pixels_per_point: f32,
    ) -> Result<Self, String> {
        pollster::block_on(Self::new_async(logical_w, logical_h, pixels_per_point))
    }

    async fn new_async(
        logical_w: f32,
        logical_h: f32,
        pixels_per_point: f32,
    ) -> Result<Self, String> {
        let capture_w = (logical_w * pixels_per_point).round() as u32;
        let capture_h = (logical_h * pixels_per_point).round() as u32;

        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter = match instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::None,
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
                .map_err(|e| format!("no compatible wgpu adapter: {e}"))?,
        };

        let gpu_info = adapter.get_info();

        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                label: Some("gerberkit_ui_capture_device"),
                required_features: wgpu::Features::empty(),
                required_limits: wgpu::Limits::default(),
                ..Default::default()
            })
            .await
            .map_err(|e| format!("request_device failed: {e}"))?;

        let target_format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let target_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("ui_capture_target"),
            size: wgpu::Extent3d {
                width: capture_w,
                height: capture_h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: target_format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let target_view = target_tex.create_view(&wgpu::TextureViewDescriptor::default());

        let bytes_per_pixel = 4u32;
        let unpadded_row = capture_w * bytes_per_pixel;
        let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let padded_row = unpadded_row.div_ceil(align) * align;
        let buf_size = (padded_row * capture_h) as u64;

        let staging_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ui_capture_readback_reusable"),
            size: buf_size,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });

        let mut egui_renderer = egui_wgpu::Renderer::new(
            &device,
            target_format,
            egui_wgpu::RendererOptions::default(),
        );
        let board_renderer = BoardRenderer::new(&device, &queue, target_format);
        egui_renderer.callback_resources.insert(PcbGpuResource {
            renderer: board_renderer,
            synced_board_gen: 0,
            synced_layer_revs: Vec::new(),
            synced_diff_board_gen: 0,
            synced_net_highlight: None,
        });

        let egui_ctx = egui::Context::default();
        egui_ctx.set_pixels_per_point(pixels_per_point);

        Ok(Self {
            logical_w,
            logical_h,
            pixels_per_point,
            capture_w,
            capture_h,
            device,
            queue,
            target_tex,
            target_view,
            staging_buf,
            unpadded_row,
            padded_row,
            egui_ctx,
            egui_renderer,
            gpu_info,
            sim_time_sec: 1.0,
            cursor_pos: None,
            cursor_pressed: false,
        })
    }

    /// Run a single frame advancing simulated time by 0.5 s (screenshot default).
    pub(crate) fn step_frame(&mut self, app: &mut GerberKitApp, events: Vec<Event>) {
        self.step_frame_dt(app, events, 0.5);
    }

    /// Run a single frame advancing simulated time by `dt_sec`, optionally painting a synthetic
    /// cursor arrow on the foreground layer when `self.cursor_pos` is set.
    pub(crate) fn step_frame_dt(
        &mut self,
        app: &mut GerberKitApp,
        events: Vec<Event>,
        dt_sec: f64,
    ) {
        let screen_desc = egui_wgpu::ScreenDescriptor {
            size_in_pixels: [self.capture_w, self.capture_h],
            pixels_per_point: self.pixels_per_point,
        };
        self.sim_time_sec += dt_sec;
        let raw_input = RawInput {
            screen_rect: Some(Rect::from_min_size(
                pos2(0.0, 0.0),
                vec2(self.logical_w, self.logical_h),
            )),
            time: Some(self.sim_time_sec),
            events,
            ..Default::default()
        };
        let cursor_pos = self.cursor_pos;
        let cursor_pressed = self.cursor_pressed;
        let mut full_output = self.egui_ctx.run_ui(raw_input, |ui| {
            app.render_ui(ui);
            if let Some(pos) = cursor_pos {
                paint_synthetic_cursor(ui.ctx(), pos, cursor_pressed);
            }
        });

        for (id, deltas) in &full_output.textures_delta.set {
            for delta in deltas {
                self.egui_renderer
                    .update_texture(&self.device, &self.queue, *id, delta);
            }
        }

        let tris = self
            .egui_ctx
            .tessellate(full_output.shapes, full_output.pixels_per_point);

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("ui_capture_encoder"),
            });

        let extra_cbs = self.egui_renderer.update_buffers(
            &self.device,
            &self.queue,
            &mut encoder,
            &tris,
            &screen_desc,
        );

        {
            let pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("ui_capture_pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.target_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                occlusion_query_set: None,
                timestamp_writes: None,
                multiview_mask: None,
            });
            self.egui_renderer
                .render(&mut pass.forget_lifetime(), &tris, &screen_desc);
        }

        self.queue.submit(
            extra_cbs
                .into_iter()
                .chain(std::iter::once(encoder.finish())),
        );

        for id in &full_output.textures_delta.free {
            self.egui_renderer.free_texture(id);
        }
        full_output.textures_delta.clear();
    }

    /// Click at `pos` across two frames (press + release) so `egui` menu popups open cleanly.
    pub(crate) fn click_at(&mut self, app: &mut GerberKitApp, pos: Pos2) {
        self.step_frame(
            app,
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
            ],
        );
        self.step_frame(
            app,
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: false,
                    modifiers: Modifiers::NONE,
                },
            ],
        );
    }

    /// Press `Escape` to close any open menu popup.
    pub(crate) fn press_escape(&mut self, app: &mut GerberKitApp) {
        self.step_frame(
            app,
            vec![Event::Key {
                key: Key::Escape,
                physical_key: Some(Key::Escape),
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }],
        );
        self.step_frame(app, Vec::new());
    }

    /// Copy the offscreen render target into `dst` as tightly packed opaque RGBA8 bytes,
    /// reusing the pre-allocated GPU staging buffer.
    pub(crate) fn readback_rgba_into(&mut self, dst: &mut Vec<u8>) -> Result<(), String> {
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("ui_capture_copy"),
            });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &self.target_tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &self.staging_buf,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(self.padded_row),
                    rows_per_image: Some(self.capture_h),
                },
            },
            wgpu::Extent3d {
                width: self.capture_w,
                height: self.capture_h,
                depth_or_array_layers: 1,
            },
        );
        self.queue.submit(std::iter::once(encoder.finish()));

        let slice = self.staging_buf.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
        rx.recv()
            .map_err(|e| format!("readback channel error: {e}"))?
            .map_err(|e| format!("buffer map failed: {e:?}"))?;

        let mapped = slice
            .get_mapped_range()
            .map_err(|e| format!("get_mapped_range failed: {e}"))?;
        let total_bytes = (self.capture_w * self.capture_h * 4) as usize;
        dst.clear();
        dst.reserve(total_bytes);
        let unpadded = self.unpadded_row as usize;
        let padded = self.padded_row as usize;
        for row in 0..self.capture_h as usize {
            let start = row * padded;
            let row_bytes = &mapped[start..start + unpadded];
            for px in row_bytes.as_chunks::<4>().0 {
                dst.extend_from_slice(&[px[0], px[1], px[2], 255]);
            }
        }
        drop(mapped);
        self.staging_buf.unmap();
        Ok(())
    }

    /// Run `frames` layout/render ticks and read back the final opaque RGBA PNG image.
    pub(crate) fn render_and_capture(
        &mut self,
        app: &mut GerberKitApp,
        frames: usize,
    ) -> Result<RgbaImage, String> {
        for _ in 0..frames.max(1) {
            self.step_frame(app, Vec::new());
        }
        let mut rgba = Vec::new();
        self.readback_rgba_into(&mut rgba)?;
        RgbaImage::from_raw(self.capture_w, self.capture_h, rgba)
            .ok_or_else(|| "failed to build RgbaImage from readback".to_string())
    }
}

/// Paint a crisp, high-contrast pointer arrow (with optional click ring) on the foreground layer.
fn paint_synthetic_cursor(ctx: &egui::Context, pos: Pos2, pressed: bool) {
    let painter = ctx.layer_painter(egui::LayerId::new(
        egui::Order::Debug,
        egui::Id::unique("demo_synthetic_cursor"),
    ));
    if pressed {
        painter.circle_stroke(
            pos,
            11.0,
            Stroke::new(2.0, Color32::from_rgba_unmultiplied(96, 195, 255, 220)),
        );
        painter.circle_filled(pos, 4.5, Color32::from_rgba_unmultiplied(96, 195, 255, 110));
    }
    let arrow = vec![
        pos,
        pos + vec2(0.0, 17.0),
        pos + vec2(4.2, 13.0),
        pos + vec2(7.6, 19.2),
        pos + vec2(10.0, 18.0),
        pos + vec2(6.6, 11.8),
        pos + vec2(12.2, 11.4),
    ];
    // Subtle dark drop shadow for legibility on both light and dark regions
    let shadow: Vec<Pos2> = arrow.iter().map(|p| *p + vec2(1.2, 1.5)).collect();
    painter.add(egui::Shape::convex_polygon(
        shadow,
        Color32::from_rgba_unmultiplied(0, 0, 0, 110),
        Stroke::NONE,
    ));
    painter.add(egui::Shape::convex_polygon(
        arrow,
        Color32::WHITE,
        Stroke::new(1.5, Color32::from_rgb(18, 22, 28)),
    ));
}

pub(crate) fn default_sample_paths() -> (Option<PathBuf>, Option<PathBuf>) {
    let old = PathBuf::from("reference/samples/3305546-12 - old");
    let new = PathBuf::from("reference/samples/3305546-12 - new");
    let board = if old.exists() {
        Some(old)
    } else {
        let zip = PathBuf::from("reference/samples/3306707-12.zip");
        zip.exists().then_some(zip)
    };
    let diff_new = new.exists().then_some(new);
    (board, diff_new)
}

/// Synchronously load `board_path`, fit the board on a warm-up frame, and position the pointer
/// over the canvas so the status bar shows real world coordinates.
pub(crate) fn load_board_and_warm_up(
    ctx: &mut HeadlessUiContext,
    app: &mut GerberKitApp,
    board_path: &Path,
) -> Result<(), String> {
    app.load_board_sync(&[board_path.to_path_buf()])?;
    ctx.step_frame(app, Vec::new());
    ctx.step_frame(
        app,
        vec![Event::PointerMoved(pos2(
            ctx.logical_w * 0.52,
            ctx.logical_h * 0.48,
        ))],
    );
    Ok(())
}

/// Poll the background Revision Diff XOR worker until completion or `timeout`.
pub(crate) fn wait_for_diff_worker(
    ctx: &mut HeadlessUiContext,
    app: &mut GerberKitApp,
    timeout: Duration,
) -> Result<(), String> {
    let deadline = Instant::now() + timeout;
    while app.capture_diff_worker_running() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(100));
        ctx.step_frame(app, Vec::new());
    }
    ctx.step_frame(app, Vec::new());
    Ok(())
}

/// Poll the background physical netlist extraction & verification worker until completion or `timeout`.
pub(crate) fn wait_for_netlist_worker(
    ctx: &mut HeadlessUiContext,
    app: &mut GerberKitApp,
    timeout: Duration,
) -> Result<(), String> {
    app.capture_ensure_netlist_extraction_started(&ctx.egui_ctx);
    let deadline = Instant::now() + timeout;
    loop {
        app.capture_poll_physical_nets(&ctx.egui_ctx);
        ctx.step_frame(app, Vec::new());
        if !app.capture_netlist_worker_running() {
            // Poll one extra cycle so Extracted -> Verify handoff is observed if spawned.
            app.capture_poll_physical_nets(&ctx.egui_ctx);
            ctx.step_frame(app, Vec::new());
            if !app.capture_netlist_worker_running() {
                break;
            }
        }
        if Instant::now() >= deadline {
            return Err("timed out waiting for physical netlist worker".to_string());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(())
}
