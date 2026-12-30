//! Headless `egui` + `wgpu` UI screenshot gallery capture for visual QA across Dark and Light themes.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use egui::{Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, pos2, vec2};
use image::RgbaImage;
use pcb_render::{BoardRenderer, RenderMode};

use crate::app::{GerberKitApp, LeftTab};
use crate::config::{ThemeMode, UserConfig};
use crate::drc_dialog::DrcDialogCategory;
use crate::import_dialog::FormatPopoverKind;
use crate::panels::{CodeReportTab, ExportFormat, NetsPanelView};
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
            synced_net_highlight: None,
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

    /// Run a single frame with optional synthetic input events (e.g. clicking a menu button).
    fn step_frame(&mut self, app: &mut GerberKitApp, events: Vec<Event>) {
        let screen_desc = egui_wgpu::ScreenDescriptor {
            size_in_pixels: [CAPTURE_W, CAPTURE_H],
            pixels_per_point: PIXELS_PER_POINT,
        };
        self.sim_time_sec += 0.5;
        let raw_input = RawInput {
            screen_rect: Some(Rect::from_min_size(
                pos2(0.0, 0.0),
                vec2(LOGICAL_W, LOGICAL_H),
            )),
            time: Some(self.sim_time_sec),
            events,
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

    /// Click at `pos` across two frames (press + release) so `egui` menu popups open cleanly.
    fn click_at(&mut self, app: &mut GerberKitApp, pos: Pos2) {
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
    fn press_escape(&mut self, app: &mut GerberKitApp) {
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

    /// Run `frames` layout/render ticks and read back the final opaque RGBA PNG image.
    fn render_and_capture(
        &mut self,
        app: &mut GerberKitApp,
        frames: usize,
    ) -> Result<RgbaImage, String> {
        for _ in 0..frames.max(1) {
            self.step_frame(app, Vec::new());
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

pub(crate) struct CaptureEntry {
    pub(crate) filename: &'static str,
    pub(crate) section: &'static str,
    pub(crate) title: &'static str,
    pub(crate) description: &'static str,
}

/// Options controlling headless UI screenshot capture.
#[derive(Default, Debug, Clone)]
pub struct CaptureOptions {
    pub board_path: Option<PathBuf>,
    pub diff_new_path: Option<PathBuf>,
    /// Optional theme filter (`Dark` or `Light`); `None` captures both themes.
    pub theme: Option<ThemeMode>,
    /// Optional case-insensitive substring filters matched against filename or title.
    pub filters: Vec<String>,
}

impl CaptureOptions {
    fn matches(&self, entry: &CaptureEntry) -> bool {
        if self.filters.is_empty() {
            return true;
        }
        let fname = entry.filename.to_ascii_lowercase();
        let title = entry.title.to_ascii_lowercase();
        self.filters
            .iter()
            .any(|f| fname.contains(f.as_str()) || title.contains(f.as_str()))
    }
}

/// Capture a headless UI screenshot gallery into `out_dir`,
/// along with generated `README.md` and offline `index.html` viewers.
pub fn run_ui_capture(out_dir: &Path, options: &CaptureOptions) -> Result<(), String> {
    let (def_board, def_diff) = default_sample_paths();
    let board_path: Option<PathBuf> = options.board_path.clone().or(def_board);
    let diff_new_path: Option<PathBuf> = options.diff_new_path.clone().or(def_diff);

    let mut ctx = HeadlessUiContext::new()?;
    let mut manifest: Vec<CaptureEntry> = Vec::new();

    let themes: Vec<(ThemeMode, &'static str)> = match options.theme {
        Some(ThemeMode::Dark) => vec![(ThemeMode::Dark, "dark")],
        Some(ThemeMode::Light) => vec![(ThemeMode::Light, "light")],
        _ => vec![(ThemeMode::Dark, "dark"), (ThemeMode::Light, "light")],
    };

    for (theme_idx, (theme, theme_dir_name)) in themes.iter().copied().enumerate() {
        let dir = out_dir.join(theme_dir_name);
        std::fs::create_dir_all(&dir).map_err(|e| format!("create_dir_all failed: {e}"))?;

        let mut cfg = UserConfig::default();
        cfg.appearance.theme = theme;
        let mut app = GerberKitApp::new_headless(&ctx.egui_ctx, Some(ctx.gpu_info.clone()), cfg);
        app.set_capture_theme(&ctx.egui_ctx, theme);

        let record_manifest = theme_idx == 0;
        let mut save = |ctx: &mut HeadlessUiContext,
                        app: &mut GerberKitApp,
                        entry: CaptureEntry,
                        frames: usize|
         -> Result<(), String> {
            if !options.matches(&entry) {
                ctx.step_frame(app, Vec::new());
                return Ok(());
            }
            let img = ctx.render_and_capture(app, frames)?;
            let path = dir.join(entry.filename);
            img.save(&path)
                .map_err(|e| format!("failed saving {}: {e}", path.display()))?;
            println!("Saved {}", path.display());
            if record_manifest {
                manifest.push(entry);
            }
            Ok(())
        };

        // ── Workspace & Modals ────────────────────────────────────────────────────
        app.capture_close_all_modals();
        save(
            &mut ctx,
            &mut app,
            CaptureEntry {
                filename: "01_empty.png",
                section: "Workspace & Modals",
                title: "Empty Workspace",
                description: "Initial application shell with no board loaded: top menu bar, toolbar, empty canvas drop zone, Inspector placeholder, and status bar.",
            },
            4,
        )?;

        app.capture_set_welcome(true);
        save(
            &mut ctx,
            &mut app,
            CaptureEntry {
                filename: "02_welcome_modal.png",
                section: "Workspace & Modals",
                title: "Welcome & Disclaimer Modal",
                description: "First-run welcome dialog showing quick-start guidance, AGPL-3.0 open-source notice, and manufacturing disclaimer.",
            },
            3,
        )?;
        app.capture_set_welcome(false);

        app.capture_set_about(true);
        save(
            &mut ctx,
            &mut app,
            CaptureEntry {
                filename: "03_about_modal.png",
                section: "Workspace & Modals",
                title: "About GerberKit Modal",
                description: "About dialog displaying application version, AGPL-3.0 license, and Lucide icon attribution.",
            },
            3,
        )?;
        app.capture_set_about(false);

        app.capture_set_shortcuts(true);
        save(
            &mut ctx,
            &mut app,
            CaptureEntry {
                filename: "04_shortcuts_modal.png",
                section: "Workspace & Modals",
                title: "Keyboard Shortcuts Reference",
                description: "Modal window listing all active keyboard and mouse/trackpad navigation shortcuts.",
            },
            3,
        )?;
        app.capture_close_all_modals();

        // ── Settings Dialog (All 7 Categories) ────────────────────────────────────
        let settings_pages: [(&'static str, SettingsCategory, &'static str, &'static str); 7] = [
            (
                "05_settings_general.png",
                SettingsCategory::General,
                "Settings — General",
                "General settings page: display units (mm/mil/in), startup options, and fit/import behavior.",
            ),
            (
                "06_settings_navigation.png",
                SettingsCategory::Navigation,
                "Settings — Navigation",
                "Navigation settings page: mouse/trackpad input device mode, pan mode (Camera Roam vs. Canvas Drag), and right-drag pan.",
            ),
            (
                "07_settings_appearance.png",
                SettingsCategory::Appearance,
                "Settings — Appearance",
                "Appearance settings page: theme mode, canvas background, default render mode, Realistic 2D material defaults, and Diff palette.",
            ),
            (
                "08_settings_layer_colors.png",
                SettingsCategory::LayerColors,
                "Settings — Layer Colors",
                "Layer Colors settings page: customizable default color palette per PCB layer role.",
            ),
            (
                "09_settings_netlist.png",
                SettingsCategory::Netlist,
                "Settings — Netlist",
                "Netlist settings page: automatic physical net extraction, touch tolerance, and multi-netlist verification policy.",
            ),
            (
                "10_settings_sessions.png",
                SettingsCategory::Sessions,
                "Settings — Sessions",
                "Sessions settings page: automatic session persistence, retention controls, and clear auto-saves action.",
            ),
            (
                "11_settings_keybindings.png",
                SettingsCategory::Keybindings,
                "Settings — Keybindings",
                "Keybindings settings page: interactive shortcut editor and reset-to-defaults controls.",
            ),
        ];
        for (filename, cat, title, description) in settings_pages {
            app.capture_open_settings(cat);
            save(
                &mut ctx,
                &mut app,
                CaptureEntry {
                    filename,
                    section: "Settings",
                    title,
                    description,
                },
                3,
            )?;
        }
        app.capture_close_all_modals();

        // ── Import Dialog (Empty & Staged States) ─────────────────────────────────
        app.capture_open_import_empty();
        save(
            &mut ctx,
            &mut app,
            CaptureEntry {
                filename: "12_import_empty.png",
                section: "Import & Stackup Editor",
                title: "Import Dialog — Empty",
                description: "Unified File -> Import dialog before any files or archives are added, showing the drag-and-drop zone and Add Files / Add Folder actions.",
            },
            3,
        )?;
        app.capture_close_all_modals();

        // ── Board-Loaded Scenes ───────────────────────────────────────────────────
        if let Some(bp) = &board_path {
            app.capture_open_import_staged(std::slice::from_ref(bp));
            save(
                &mut ctx,
                &mut app,
                CaptureEntry {
                    filename: "13_import_staged.png",
                    section: "Import & Stackup Editor",
                    title: "Import Dialog — Staged Package",
                    description: "Staged manufacturing package showing detected EDA summary, stackup order, layer roles, polarity, coordinate format, Format Source, Role Source, and Live Mini-Preview.",
                },
                3,
            )?;

            app.capture_open_import_layer_info();
            save(
                &mut ctx,
                &mut app,
                CaptureEntry {
                    filename: "14_import_layer_info.png",
                    section: "Import & Stackup Editor",
                    title: "Import Dialog — Layer Info Drawer",
                    description: "Layer Info side pane for the selected filename, showing exact role, polarity, format origin, and collapsible package metadata.",
                },
                3,
            )?;

            app.capture_open_import_advisor();
            save(
                &mut ctx,
                &mut app,
                CaptureEntry {
                    filename: "15_import_advisor.png",
                    section: "Import & Stackup Editor",
                    title: "Import Dialog — Import Advisor Drawer",
                    description: "Import Advisor side pane listing detected quirks, heuristics, and workarounds applied to the package (e.g. Auto-fit drill format, mask polarity inversion, filename classification).",
                },
                3,
            )?;

            app.capture_open_import_format_popover(FormatPopoverKind::Gerber);
            save(
                &mut ctx,
                &mut app,
                CaptureEntry {
                    filename: "16_import_gerber_format.png",
                    section: "Import & Stackup Editor",
                    title: "Import Dialog — Gerber Format Override",
                    description: "Gerber Coordinate Format override card showing scope selector, units, integer:decimal digits, zero suppression, and quick presets.",
                },
                3,
            )?;

            app.capture_open_import_format_popover(FormatPopoverKind::Drill);
            save(
                &mut ctx,
                &mut app,
                CaptureEntry {
                    filename: "17_import_drill_format.png",
                    section: "Import & Stackup Editor",
                    title: "Import Dialog — Drill Format Override",
                    description: "Drill / Rout Coordinate Format override card for configuring Excellon / XNC units, digit precision, and zero suppression.",
                },
                3,
            )?;
            app.capture_close_all_modals();

            // Load board synchronously
            app.load_board_sync(std::slice::from_ref(bp))?;
            // Warm up one frame so camera fits board, then move pointer over canvas so status bar
            // displays real world coordinates instead of X 0.000 Y 0.000 (§8.3).
            ctx.step_frame(&mut app, Vec::new());
            ctx.step_frame(
                &mut app,
                vec![egui::Event::PointerMoved(egui::pos2(
                    LOGICAL_W * 0.52,
                    LOGICAL_H * 0.48,
                ))],
            );

            // Edit Stackup & Formats (re-opened on loaded board)
            app.capture_open_edit_stackup();
            save(
                &mut ctx,
                &mut app,
                CaptureEntry {
                    filename: "18_import_edit_stackup.png",
                    section: "Import & Stackup Editor",
                    title: "Edit Stackup & Formats (Loaded Board)",
                    description: "Import dialog re-opened in Edit Stackup & Formats mode for the currently loaded board, showing Apply Changes and parse-time resolved formats.",
                },
                3,
            )?;
            app.capture_close_all_modals();

            // Main Workbench: CAM X-Ray + Layers + Inspector
            app.capture_set_render_mode(RenderMode::CamXRay);
            app.capture_set_flipped(false);
            app.capture_set_left_tab(LeftTab::Layers);
            app.capture_select_sample_feature();
            save(
                &mut ctx,
                &mut app,
                CaptureEntry {
                    filename: "19_board_xray_inspector.png",
                    section: "Workbench & Render Modes",
                    title: "CAM X-Ray View + Layers & Inspector",
                    description: "Primary CAM X-Ray translucent multi-layer view with the Layers stackup panel on the left and a selected feature's geometry/netlist details in the right Inspector.",
                },
                5,
            )?;

            // Realistic 2D PCB Preview — Top & Bottom
            app.capture_set_render_mode(RenderMode::Realistic2D);
            app.capture_set_flipped(false);
            save(
                &mut ctx,
                &mut app,
                CaptureEntry {
                    filename: "20_board_realistic_top.png",
                    section: "Workbench & Render Modes",
                    title: "Realistic 2D PCB Preview — Top Side",
                    description: "Realistic 2D shaded PCB render of the top side showing FR-4 substrate, solder mask resist, copper/surface finish, silkscreen, and punched drills.",
                },
                4,
            )?;

            app.capture_set_flipped(true);
            save(
                &mut ctx,
                &mut app,
                CaptureEntry {
                    filename: "21_board_realistic_bottom.png",
                    section: "Workbench & Render Modes",
                    title: "Realistic 2D PCB Preview — Bottom Side (Flipped)",
                    description: "Realistic 2D shaded PCB render mirrored to inspect the bottom side copper, solder mask, and silkscreen.",
                },
                4,
            )?;
            app.capture_set_flipped(false);

            // Left Drawer Panels: Drills, Apertures, Nets (Logical & Physical)
            app.capture_set_render_mode(RenderMode::CamXRay);
            app.capture_set_left_tab(LeftTab::Drills);
            save(
                &mut ctx,
                &mut app,
                CaptureEntry {
                    filename: "22_panel_drills.png",
                    section: "Side & Bottom Panels",
                    title: "Drills Panel",
                    description: "Left drawer Drills tab listing drill tool diameters, PTH/NPTH plating, span stackup bar, aspect ratios, hit counts, and interactive tool highlighting.",
                },
                3,
            )?;

            app.capture_set_left_tab(LeftTab::Apertures);
            save(
                &mut ctx,
                &mut app,
                CaptureEntry {
                    filename: "23_panel_apertures.png",
                    section: "Side & Bottom Panels",
                    title: "Apertures Panel",
                    description: "Left drawer Apertures tab listing Gerber D-codes, aperture shapes/dimensions, and flash/stroke usage counts.",
                },
                3,
            )?;

            app.capture_set_left_tab(LeftTab::Nets);
            app.capture_set_nets_view(NetsPanelView::Logical);
            app.capture_select_first_named_net();
            save(
                &mut ctx,
                &mut app,
                CaptureEntry {
                    filename: "24_panel_nets_logical.png",
                    section: "Side & Bottom Panels",
                    title: "Nets Panel — IPC-D-356 Logical Netlist",
                    description: "Left drawer Nets tab in Logical mode showing IPC-D-356 netlist search, net list, Inspector net details, and canvas highlighting.",
                },
                4,
            )?;

            app.capture_set_left_tab(LeftTab::Nets);
            app.capture_extract_and_select_physical_net();
            save(
                &mut ctx,
                &mut app,
                CaptureEntry {
                    filename: "25_panel_nets_physical.png",
                    section: "Side & Bottom Panels",
                    title: "Nets Panel — Physical Nets",
                    description: "Left drawer Nets tab in Physical mode showing extracted copper connectivity nets, layer stackup connectivity, and highlighted physical net on canvas.",
                },
                4,
            )?;

            // Bottom Drawers: Pre-Flight Audit, Pre-Flight Checklist, Geometric DRC, Parse Log
            app.capture_set_left_tab(LeftTab::Layers);
            app.capture_show_sample_preflight();
            save(
                &mut ctx,
                &mut app,
                CaptureEntry {
                    filename: "26_drawer_preflight.png",
                    section: "Side & Bottom Panels",
                    title: "Pre-Flight Audit Drawer & Banner",
                    description: "CAM Intake Pre-Flight Audit showing the top summary banner, status-bar pill, severity filters, and bottom findings drawer.",
                },
                3,
            )?;

            app.capture_set_preflight_checklist(true);
            save(
                &mut ctx,
                &mut app,
                CaptureEntry {
                    filename: "27_drawer_preflight_checklist.png",
                    section: "Side & Bottom Panels",
                    title: "Pre-Flight Audit Checklist",
                    description: "Expanded Pre-Flight Audit pass/fail checklist displaying all 24 CAM intake checks.",
                },
                3,
            )?;
            app.capture_set_preflight_checklist(false);
            app.capture_restore_preflight();

            app.capture_run_and_show_drc();
            save(
                &mut ctx,
                &mut app,
                CaptureEntry {
                    filename: "28_drawer_drc.png",
                    section: "Side & Bottom Panels",
                    title: "Geometric DRC Drawer & Violation Inspector",
                    description: "Bottom Diagnostics drawer switched to the DRC tab with preset indicator, severity/category filters, violation list, canvas markers, and DRC violation Inspector.",
                },
                4,
            )?;

            app.capture_set_diagnostics_open(true);
            save(
                &mut ctx,
                &mut app,
                CaptureEntry {
                    filename: "29_drawer_diagnostics.png",
                    section: "Side & Bottom Panels",
                    title: "Diagnostics / Parse Log Drawer",
                    description: "Bottom Parse Log drawer showing importer syntax and classification messages.",
                },
                3,
            )?;
            app.capture_clear_drc_and_reset_selection();
            app.capture_set_diagnostics_open(false);

            // Inline Drill Format Fix Side Card
            app.capture_open_inline_drill_fix();
            save(
                &mut ctx,
                &mut app,
                CaptureEntry {
                    filename: "30_inline_drill_fix.png",
                    section: "Side & Bottom Panels",
                    title: "Inline Drill Format Fix Card",
                    description: "Right-docked inline Drill Units & Format fix card triggered from Pre-Flight drill registration warnings with live sample coordinate preview.",
                },
                3,
            )?;
            app.capture_close_all_modals();

            // ── Tool Windows & Dialogs ────────────────────────────────────────────
            let drc_pages: [(&'static str, DrcDialogCategory, &'static str, &'static str); 6] = [
                (
                    "31_drc_rules_copper.png",
                    DrcDialogCategory::Copper,
                    "DRC Rules & Presets — Copper",
                    "DRC Rules & Presets tool window on the Copper category: clearance, trace width, copper-to-outline, and keepout rules.",
                ),
                (
                    "32_drc_rules_drills.png",
                    DrcDialogCategory::Drills,
                    "DRC Rules & Presets — Drills",
                    "DRC Rules & Presets tool window on the Drills category: min hole size, annular ring, drill-to-drill, drill-to-copper, and aspect ratio rules.",
                ),
                (
                    "33_drc_rules_mask.png",
                    DrcDialogCategory::SolderMask,
                    "DRC Rules & Presets — Solder Mask",
                    "DRC Rules & Presets tool window on the Solder Mask category: mask bridge, expansion, and SMD/PTH opening rules.",
                ),
                (
                    "34_drc_rules_silk.png",
                    DrcDialogCategory::Silkscreen,
                    "DRC Rules & Presets — Silkscreen",
                    "DRC Rules & Presets tool window on the Silkscreen category: min line width and clearance to pads, mask openings, and board outline.",
                ),
                (
                    "35_drc_rules_board.png",
                    DrcDialogCategory::Board,
                    "DRC Rules & Presets — Board",
                    "DRC Rules & Presets tool window on the Board category: board outline, cutout, and dimensional constraints.",
                ),
                (
                    "36_drc_rules_options.png",
                    DrcDialogCategory::Options,
                    "DRC Rules & Presets — Options",
                    "DRC Rules & Presets tool window on the Options category: same-net filtering, waiver handling, and evaluation options.",
                ),
            ];
            for (filename, cat, title, description) in drc_pages {
                app.capture_open_drc_rules(cat);
                save(
                    &mut ctx,
                    &mut app,
                    CaptureEntry {
                        filename,
                        section: "Tool Windows & Dialogs",
                        title,
                        description,
                    },
                    3,
                )?;
            }
            app.capture_close_all_modals();

            app.capture_open_export(ExportFormat::Png);
            save(
                &mut ctx,
                &mut app,
                CaptureEntry {
                    filename: "37_export_png.png",
                    section: "Tool Windows & Dialogs",
                    title: "Export Dialog — Image (PNG)",
                    description: "Export modal configured for high-DPI raster PNG export showing region, render mode, DPI/pixel sizing, and background options.",
                },
                3,
            )?;

            app.capture_open_export(ExportFormat::Svg);
            save(
                &mut ctx,
                &mut app,
                CaptureEntry {
                    filename: "38_export_svg.png",
                    section: "Tool Windows & Dialogs",
                    title: "Export Dialog — Vector (SVG)",
                    description: "Export modal configured for vector SVG export showing region, background, polarity flattening, hairline width, and hidden-layer options.",
                },
                3,
            )?;
            app.capture_close_all_modals();

            app.capture_open_code_report(CodeReportTab::Gerber);
            save(
                &mut ctx,
                &mut app,
                CaptureEntry {
                    filename: "39_code_report_gerber.png",
                    section: "Tool Windows & Dialogs",
                    title: "Code Statistics Report — Gerber Layers",
                    description: "Gerber & Drill Code Statistics Report window on the Gerber Layers tab showing G/D/M code histograms, aperture usage, and comment logs.",
                },
                3,
            )?;

            app.capture_open_code_report(CodeReportTab::Drill);
            save(
                &mut ctx,
                &mut app,
                CaptureEntry {
                    filename: "40_code_report_drill.png",
                    section: "Tool Windows & Dialogs",
                    title: "Code Statistics Report — Drill & Rout Layers",
                    description: "Gerber & Drill Code Statistics Report window on the Drill & Rout Layers tab showing tool statistics, hit/slot counts, and machine notes.",
                },
                3,
            )?;
            app.capture_close_all_modals();

            app.capture_open_layer_transform();
            save(
                &mut ctx,
                &mut app,
                CaptureEntry {
                    filename: "41_layer_transform.png",
                    section: "Tool Windows & Dialogs",
                    title: "Per-Layer Transform Modal",
                    description: "Per-Layer Transform dialog for translating, rotating, mirroring, and scaling the active layer or all visible layers with live preview.",
                },
                3,
            )?;
            app.capture_close_all_modals();

            // ── Confirmation & Verification Modals ────────────────────────────────
            app.capture_open_netlist_verify_modal();
            save(
                &mut ctx,
                &mut app,
                CaptureEntry {
                    filename: "42_modal_netlist_verify.png",
                    section: "Confirmation & Verification Modals",
                    title: "Multi-Netlist Verification Modal",
                    description: "Modal prompt shown when multiple logical netlists (IPC-D-356 and Gerber X2) are detected, letting the user choose which source to verify against.",
                },
                3,
            )?;
            app.capture_close_all_modals();

            app.capture_open_unsaved_changes_modal();
            save(
                &mut ctx,
                &mut app,
                CaptureEntry {
                    filename: "43_modal_unsaved_changes.png",
                    section: "Confirmation & Verification Modals",
                    title: "Unsaved Changes Modal",
                    description: "Dirty-project guard confirmation modal prompting Save, Discard, or Cancel before closing or replacing a modified project.",
                },
                3,
            )?;
            app.capture_close_all_modals();

            app.capture_open_unload_layer_modal();
            save(
                &mut ctx,
                &mut app,
                CaptureEntry {
                    filename: "44_modal_unload_layer.png",
                    section: "Confirmation & Verification Modals",
                    title: "Unload Layer Confirmation Modal",
                    description: "Confirmation modal asking to remove a layer from the active board when unsaved project changes exist.",
                },
                3,
            )?;
            app.capture_close_all_modals();

            // ── Overlays & Interactive Modes ──────────────────────────────────────
            app.capture_set_left_tab(LeftTab::Layers);
            app.capture_set_palette(true, "");
            save(
                &mut ctx,
                &mut app,
                CaptureEntry {
                    filename: "45_command_palette.png",
                    section: "Overlays & Modes",
                    title: "Command & Jump Palette",
                    description: "Quick-access Command / Jump Palette (Ctrl+K) open over a loaded board for jumping to nets, components, layers, or actions.",
                },
                3,
            )?;
            app.capture_close_all_modals();

            app.capture_open_two_object_align();
            save(
                &mut ctx,
                &mut app,
                CaptureEntry {
                    filename: "46_two_object_align.png",
                    section: "Overlays & Modes",
                    title: "Two-Object Per-Layer Alignment Bar",
                    description: "Floating top contextual alignment bar showing locked target/source delta (dX/dY) and Apply to Source / Apply to All Visible actions.",
                },
                3,
            )?;
            app.capture_close_all_modals();

            app.capture_show_sample_ruler();
            save(
                &mut ctx,
                &mut app,
                CaptureEntry {
                    filename: "47_ruler_measure.png",
                    section: "Overlays & Modes",
                    title: "Measurement Ruler Overlay",
                    description: "Point-to-point measurement ruler active on the canvas displaying distance, dX/dY components, and angle HUD.",
                },
                3,
            )?;
            app.capture_close_all_modals();

            app.capture_show_overlap_hits_popup();
            save(
                &mut ctx,
                &mut app,
                CaptureEntry {
                    filename: "48_overlap_hits_popup.png",
                    section: "Overlays & Modes",
                    title: "Overlapping Hits Popup",
                    description: "Cursor-anchored Overlapping Hits selection popup listing stacked primitives across multiple layers under a double-click.",
                },
                3,
            )?;
            app.capture_close_all_modals();

            for (mode, filename, title, description) in [
                (
                    crate::outline_tool::OutlineSubMode::PickLoop,
                    "57_define_outline_pick_loop.png",
                    "Define Board Outline — Pick Loop",
                    "Board Profile overlay and interactive Pick Loop toolbar with hovered closed-loop highlight.",
                ),
                (
                    crate::outline_tool::OutlineSubMode::FromLines,
                    "58_define_outline_from_lines.png",
                    "Define Board Outline — From Lines",
                    "From Lines mode with Chain Connected, snap tolerance, and live closed/gap preview.",
                ),
                (
                    crate::outline_tool::OutlineSubMode::DrawRect,
                    "59_define_outline_draw_rect.png",
                    "Define Board Outline — Draw Rect",
                    "2-click Draw Rect mode showing live dashed rectangle preview and W×H readout.",
                ),
            ] {
                app.capture_open_define_outline(mode);
                save(
                    &mut ctx,
                    &mut app,
                    CaptureEntry {
                        filename,
                        section: "Overlays & Modes",
                        title,
                        description,
                    },
                    3,
                )?;
            }
            app.capture_close_all_modals();

            // Top Menu Bar — Every Dropdown Menu Open
            // Render one warm-up frame so menu button rects are recorded cleanly.
            ctx.step_frame(&mut app, Vec::new());
            let menus: [(&'static str, &'static str, &'static str, &'static str); 6] = [
                (
                    "File",
                    "49_menu_file.png",
                    "Menu — File",
                    "Top File menu open: Import..., Open/Save Project, Export PNG/SVG, Open Recent, Reload Board, Close Board, and Exit.",
                ),
                (
                    "Edit",
                    "50_menu_edit.png",
                    "Menu — Edit",
                    "Top Edit menu open: Find / Jump to..., Command Palette..., Copy actions, Clear Selection, and Settings...",
                ),
                (
                    "View",
                    "51_menu_view.png",
                    "Menu — View",
                    "Top View menu open: Fit/Zoom/Flip, Units, Input Device, Theme, Render Mode, Board Appearance, Grid, and panel toggles.",
                ),
                (
                    "Layers",
                    "52_menu_layers.png",
                    "Menu — Layers",
                    "Top Layers menu open: Edit Stackup & Formats..., Transform/Align, quick visibility presets, Show/Hide All, and Expand/Collapse All.",
                ),
                (
                    "Tools",
                    "53_menu_tools.png",
                    "Menu — Tools",
                    "Top Tools menu open: Measure Ruler modes, Compare / Diff..., Run DRC / DRC Rules..., Extract Physical Nets, Pre-Flight Audit, Code Statistics, and Diagnostics.",
                ),
                (
                    "Help",
                    "54_menu_help.png",
                    "Menu — Help",
                    "Top Help menu open: Keyboard Shortcuts, Diagnostics, Open Config Folder, Welcome Screen, and About GerberKit.",
                ),
            ];
            for (menu_name, filename, title, description) in menus {
                if let Some(pos) = app.capture_menu_button_center(menu_name) {
                    ctx.click_at(&mut app, pos);
                    save(
                        &mut ctx,
                        &mut app,
                        CaptureEntry {
                            filename,
                            section: "Top Menus",
                            title,
                            description,
                        },
                        2,
                    )?;
                    ctx.press_escape(&mut app);
                }
            }
            // Nested submenus (hover to expand each submenu chain)
            let submenus: [(&str, &[&str], bool, &str, &str); 10] = [
                (
                    "File",
                    &["File/Export"],
                    false,
                    "60_menu_file_export.png",
                    "Submenu — File > Export",
                ),
                (
                    "File",
                    &["File/Open Recent"],
                    false,
                    "61_menu_file_open_recent.png",
                    "Submenu — File > Open Recent",
                ),
                (
                    "View",
                    &["View/Units"],
                    false,
                    "62_menu_view_units.png",
                    "Submenu — View > Units",
                ),
                (
                    "View",
                    &["View/Input Device"],
                    false,
                    "63_menu_view_input_device.png",
                    "Submenu — View > Input Device",
                ),
                (
                    "View",
                    &["View/Theme"],
                    false,
                    "64_menu_view_theme.png",
                    "Submenu — View > Theme",
                ),
                (
                    "View",
                    &["View/Render Mode"],
                    false,
                    "65_menu_view_render_mode.png",
                    "Submenu — View > Render Mode",
                ),
                (
                    "View",
                    &["View/Board Appearance"],
                    true,
                    "66_menu_view_board_appearance.png",
                    "Submenu — View > Board Appearance",
                ),
                (
                    "View",
                    &["View/Board Appearance", "View/Solder Mask"],
                    true,
                    "67_menu_view_solder_mask.png",
                    "Submenu — View > Board Appearance > Solder Mask",
                ),
                (
                    "View",
                    &["View/Board Appearance", "View/Surface Finish"],
                    true,
                    "68_menu_view_surface_finish.png",
                    "Submenu — View > Board Appearance > Surface Finish",
                ),
                (
                    "View",
                    &["View/Board Appearance", "View/Silkscreen Ink"],
                    true,
                    "69_menu_view_silkscreen_ink.png",
                    "Submenu — View > Board Appearance > Silkscreen Ink",
                ),
            ];
            for (root, chain, realistic, filename, title) in submenus {
                if realistic {
                    app.capture_set_render_mode(pcb_render::RenderMode::Realistic2D);
                }
                if let Some(pos) = app.capture_menu_button_center(root) {
                    ctx.click_at(&mut app, pos);
                    let mut ok = true;
                    for key in chain {
                        if let Some(sub_pos) = app.capture_menu_button_center(key) {
                            ctx.step_frame(&mut app, vec![egui::Event::PointerMoved(sub_pos)]);
                            ctx.step_frame(&mut app, vec![]);
                        } else {
                            ok = false;
                            break;
                        }
                    }
                    if ok {
                        save(
                            &mut ctx,
                            &mut app,
                            CaptureEntry {
                                filename,
                                section: "Top Menus",
                                title,
                                description: title,
                            },
                            2,
                        )?;
                    }
                    ctx.press_escape(&mut app);
                }
                if realistic {
                    app.capture_set_render_mode(pcb_render::RenderMode::CamXRay);
                }
            }
            // Move simulated pointer off the menu bar so "Help" is never stuck highlighted in
            // subsequent captures or the next theme pass (§8.3).
            ctx.step_frame(
                &mut app,
                vec![egui::Event::PointerMoved(egui::pos2(0.0, 0.0))],
            );

            // Revision Diff Mode (if New revision path exists)
            if let Some(np) = &diff_new_path {
                app.start_diff_sync(std::slice::from_ref(np), &ctx.egui_ctx)?;
                let deadline = Instant::now() + Duration::from_secs(12);
                while app.capture_diff_worker_running() && Instant::now() < deadline {
                    let _ = ctx.render_and_capture(&mut app, 1)?;
                    std::thread::sleep(Duration::from_millis(50));
                }
                app.capture_set_left_tab(LeftTab::Layers);
                save(
                    &mut ctx,
                    &mut app,
                    CaptureEntry {
                        filename: "55_diff_mode_layers.png",
                        section: "Revision Diff Mode",
                        title: "Revision Diff Mode — Diff Layers & Changes",
                        description: "Visual revision comparison (Old vs. New board) showing the replacement Diff toolbar, added/removed copper overlay, linked layer pairs, and bottom Changes drawer.",
                    },
                    4,
                )?;

                app.capture_set_left_tab(LeftTab::Drills);
                save(
                    &mut ctx,
                    &mut app,
                    CaptureEntry {
                        filename: "56_diff_mode_drills.png",
                        section: "Revision Diff Mode",
                        title: "Revision Diff Mode — Drill & Rout Diff",
                        description: "Revision Diff Mode with the left drawer switched to the Drill & Rout Diff panel comparing drill tool diameters, hit counts, and added/removed holes.",
                    },
                    3,
                )?;
                if let Some(pos) = app.capture_menu_button_center("View") {
                    ctx.click_at(&mut app, pos);
                    if let Some(sub_pos) = app.capture_menu_button_center("View/Revision Diff") {
                        ctx.step_frame(&mut app, vec![egui::Event::PointerMoved(sub_pos)]);
                        ctx.step_frame(&mut app, vec![]);
                        save(
                            &mut ctx,
                            &mut app,
                            CaptureEntry {
                                filename: "70_menu_view_revision_diff.png",
                                section: "Top Menus",
                                title: "Submenu — View > Revision Diff",
                                description: "Submenu — View > Revision Diff",
                            },
                            2,
                        )?;
                    }
                    ctx.press_escape(&mut app);
                }
                app.capture_exit_diff();
            }
        }
    }

    let theme_dirs: Vec<&str> = themes.iter().map(|(_, name)| *name).collect();
    let meta = crate::capture_gallery::GalleryMeta {
        capture_w: CAPTURE_W,
        capture_h: CAPTURE_H,
        logical_w: LOGICAL_W,
        logical_h: LOGICAL_H,
        pixels_per_point: PIXELS_PER_POINT,
        gpu_name: &ctx.gpu_info.name,
        gpu_backend: format!("{:?}", ctx.gpu_info.backend),
        board_path: board_path.as_deref(),
        diff_new_path: diff_new_path.as_deref(),
        theme_dirs: &theme_dirs,
    };
    crate::capture_gallery::write_gallery_outputs(out_dir, &meta, &manifest)?;

    Ok(())
}
