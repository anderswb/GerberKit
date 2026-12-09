//! Headless `egui` + `wgpu` UI screenshot gallery capture for visual QA across Dark and Light themes.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use egui::{RawInput, Rect, pos2, vec2};
use image::RgbaImage;
use pcb_render::{BoardRenderer, RenderMode};

use crate::app::{GerberKitApp, LeftTab};
use crate::config::{ThemeMode, UserConfig};
use crate::settings_dialog::SettingsCategory;
use crate::viewport::PcbGpuResource;

const LOGICAL_W: f32 = 1440.0;
const LOGICAL_H: f32 = 900.0;
const PIXELS_PER_POINT: f32 = 2.0;
const CAPTURE_W: u32 = (LOGICAL_W * PIXELS_PER_POINT) as u32;
const CAPTURE_H: u32 = (LOGICAL_H * PIXELS_PER_POINT) as u32;

struct HeadlessUiContext {
    device: wgpu::Device,
    queue: wgpu::Queue,
    target_tex: wgpu::Texture,
    target_view: wgpu::TextureView,
    egui_ctx: egui::Context,
    egui_renderer: egui_wgpu::Renderer,
    gpu_info: wgpu::AdapterInfo,
    sim_time_sec: f64,
}

impl HeadlessUiContext {
    fn new() -> Result<Self, String> {
        pollster::block_on(Self::new_async())
    }

    async fn new_async() -> Result<Self, String> {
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
                width: CAPTURE_W,
                height: CAPTURE_H,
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
        });

        let egui_ctx = egui::Context::default();
        egui_ctx.set_pixels_per_point(PIXELS_PER_POINT);

        Ok(Self {
            device,
            queue,
            target_tex,
            target_view,
            egui_ctx,
            egui_renderer,
            gpu_info,
            sim_time_sec: 1.0,
        })
    }

    /// Run `frames` layout/render ticks and read back the final opaque RGBA PNG image.
    fn render_and_capture(
        &mut self,
        app: &mut GerberKitApp,
        frames: usize,
    ) -> Result<RgbaImage, String> {
        let screen_desc = egui_wgpu::ScreenDescriptor {
            size_in_pixels: [CAPTURE_W, CAPTURE_H],
            pixels_per_point: PIXELS_PER_POINT,
        };

        for _ in 0..frames.max(1) {
            self.sim_time_sec += 0.5;
            let raw_input = RawInput {
                screen_rect: Some(Rect::from_min_size(
                    pos2(0.0, 0.0),
                    vec2(LOGICAL_W, LOGICAL_H),
                )),
                time: Some(self.sim_time_sec),
                ..Default::default()
            };
            let mut full_output = self.egui_ctx.run_ui(raw_input, |ui| {
                app.render_ui(ui);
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

        // Copy offscreen texture to CPU staging buffer
        let bytes_per_pixel = 4u32;
        let unpadded_row = CAPTURE_W * bytes_per_pixel;
        let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let padded_row = unpadded_row.div_ceil(align) * align;
        let buf_size = (padded_row * CAPTURE_H) as u64;

        let staging = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ui_capture_readback"),
            size: buf_size,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });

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
                buffer: &staging,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded_row),
                    rows_per_image: Some(CAPTURE_H),
                },
            },
            wgpu::Extent3d {
                width: CAPTURE_W,
                height: CAPTURE_H,
                depth_or_array_layers: 1,
            },
        );
        self.queue.submit(std::iter::once(encoder.finish()));

        let slice = staging.slice(..);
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
        let mut rgba = Vec::with_capacity((CAPTURE_W * CAPTURE_H * 4) as usize);
        for row in 0..CAPTURE_H as usize {
            let start = row * padded_row as usize;
            let row_bytes = &mapped[start..start + unpadded_row as usize];
            for px in row_bytes.as_chunks::<4>().0 {
                rgba.extend_from_slice(&[px[0], px[1], px[2], 255]);
            }
        }
        drop(mapped);
        staging.unmap();

        RgbaImage::from_raw(CAPTURE_W, CAPTURE_H, rgba)
            .ok_or_else(|| "failed to build RgbaImage from readback".to_string())
    }
}

fn default_sample_paths() -> (Option<PathBuf>, Option<PathBuf>) {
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

/// Capture a comprehensive Dark + Light theme UI screenshot gallery into `out_dir`.
pub fn run_ui_capture(
    out_dir: &Path,
    board_path: Option<&Path>,
    diff_new_path: Option<&Path>,
) -> Result<(), String> {
    let (def_board, def_diff) = default_sample_paths();
    let board_path: Option<PathBuf> = board_path.map(Path::to_path_buf).or(def_board);
    let diff_new_path: Option<PathBuf> = diff_new_path.map(Path::to_path_buf).or(def_diff);

    let mut ctx = HeadlessUiContext::new()?;

    for (theme, theme_dir_name) in [(ThemeMode::Dark, "dark"), (ThemeMode::Light, "light")] {
        let dir = out_dir.join(theme_dir_name);
        std::fs::create_dir_all(&dir).map_err(|e| format!("create_dir_all failed: {e}"))?;

        let mut cfg = UserConfig::default();
        cfg.appearance.theme = theme;
        cfg.show_welcome_on_startup = false;
        let mut app = GerberKitApp::new_headless(&ctx.egui_ctx, Some(ctx.gpu_info.clone()), cfg);
        app.set_capture_theme(&ctx.egui_ctx, theme);

        let save = |ctx: &mut HeadlessUiContext,
                    app: &mut GerberKitApp,
                    name: &str,
                    frames: usize|
         -> Result<(), String> {
            let img = ctx.render_and_capture(app, frames)?;
            let path = dir.join(name);
            img.save(&path)
                .map_err(|e| format!("failed saving {}: {e}", path.display()))?;
            println!("Saved {}", path.display());
            Ok(())
        };

        // 1. Empty workspace (no board loaded)
        app.capture_close_all_modals();
        save(&mut ctx, &mut app, "01_empty.png", 4)?;

        // 2. Welcome & Disclaimer modal
        app.capture_set_welcome(true);
        save(&mut ctx, &mut app, "02_welcome_modal.png", 3)?;
        app.capture_set_welcome(false);

        // 3. Unified Import dialog — Empty state
        app.capture_open_import_empty();
        save(&mut ctx, &mut app, "03_import_empty.png", 3)?;
        app.capture_close_all_modals();

        // 4. Settings dialog — General & Appearance
        app.capture_open_settings(SettingsCategory::General);
        save(&mut ctx, &mut app, "10_settings_general.png", 3)?;
        app.capture_open_settings(SettingsCategory::Appearance);
        save(&mut ctx, &mut app, "11_settings_appearance.png", 3)?;
        app.capture_close_all_modals();

        // 5. About modal
        app.capture_set_about(true);
        save(&mut ctx, &mut app, "12_about_modal.png", 3)?;
        app.capture_close_all_modals();

        // Board-loaded scenes
        if let Some(bp) = &board_path {
            // 4b. Unified Import dialog — Staged with real files, Layer Info, and Advisor
            app.capture_open_import_staged(std::slice::from_ref(bp));
            save(&mut ctx, &mut app, "04_import_staged.png", 3)?;
            app.capture_open_import_layer_info();
            save(&mut ctx, &mut app, "04b_import_layer_info.png", 3)?;
            app.capture_open_import_advisor();
            save(&mut ctx, &mut app, "04c_import_advisor.png", 3)?;
            app.capture_close_all_modals();

            // Load board synchronously
            app.load_board_sync(std::slice::from_ref(bp))?;
            app.capture_set_render_mode(RenderMode::CamXRay);
            app.capture_set_left_tab(LeftTab::Layers);
            app.capture_select_sample_feature();
            // Warm up 5 frames so initial fit_board_to_view + GPU sync + MSAA settle
            save(&mut ctx, &mut app, "05_board_xray_inspector.png", 5)?;

            // Realistic 2D PCB Preview
            app.capture_set_render_mode(RenderMode::Realistic2D);
            save(&mut ctx, &mut app, "06_board_realistic.png", 4)?;

            // Back to CAM X-Ray for Drills & Nets tabs
            app.capture_set_render_mode(RenderMode::CamXRay);
            app.capture_set_left_tab(LeftTab::Drills);
            save(&mut ctx, &mut app, "07_panels_drills.png", 3)?;

            app.capture_set_left_tab(LeftTab::Nets);
            app.capture_select_first_named_net();
            save(&mut ctx, &mut app, "08_panels_nets.png", 4)?;

            // Command Palette with board loaded
            app.capture_set_left_tab(LeftTab::Layers);
            app.capture_set_palette(true, "");
            save(&mut ctx, &mut app, "13_command_palette.png", 3)?;
            app.capture_close_all_modals();

            // CAM Intake Pre-Flight Audit (banner + status pill + bottom drawer)
            app.capture_set_render_mode(RenderMode::CamXRay);
            app.capture_set_left_tab(LeftTab::Layers);
            app.capture_show_sample_preflight();
            save(&mut ctx, &mut app, "14_preflight_audit.png", 3)?;
            app.capture_restore_preflight();

            // Revision Diff Mode (if New revision path exists)
            if let Some(np) = &diff_new_path {
                app.start_diff_sync(std::slice::from_ref(np), &ctx.egui_ctx)?;
                let deadline = Instant::now() + Duration::from_secs(12);
                while app.capture_diff_worker_running() && Instant::now() < deadline {
                    let _ = ctx.render_and_capture(&mut app, 1)?;
                    std::thread::sleep(Duration::from_millis(50));
                }
                save(&mut ctx, &mut app, "09_diff_mode.png", 4)?;
                app.capture_exit_diff();
            }
        }
    }

    Ok(())
}
