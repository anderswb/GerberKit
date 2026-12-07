//! Native desktop PCB CAM viewer entry point (`gerberkit`).

mod app;
mod component;
mod config;
mod icons;
mod import_dialog;
mod panels;
mod settings_dialog;
mod viewport;

use std::sync::Arc;
use tracing_subscriber::EnvFilter;

fn load_app_icon() -> Option<egui::IconData> {
    let png_bytes = include_bytes!("../assets/gerberkit-icon-256.png");
    let img = image::load_from_memory(png_bytes).ok()?.into_rgba8();
    let (width, height) = img.dimensions();
    Some(egui::IconData {
        rgba: img.into_raw(),
        width,
        height,
    })
}

fn main() -> eframe::Result {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let window_title = format!("GerberKit v{}", env!("CARGO_PKG_VERSION"));
    let mut viewport = egui::ViewportBuilder::default()
        .with_title(&window_title)
        .with_inner_size([1440.0, 900.0])
        .with_min_inner_size([960.0, 600.0])
        .with_drag_and_drop(true);
    if let Some(icon) = load_app_icon() {
        viewport = viewport.with_icon(Arc::new(icon));
    }

    let native_options = eframe::NativeOptions {
        viewport,
        renderer: eframe::Renderer::Wgpu,
        wgpu_options: eframe::egui_wgpu::WgpuConfiguration {
            // BoardRenderer caches static frames via RenderKey and eframe repaints reactively
            // on input events (0% idle GPU), so AutoNoVsync + latency 1 eliminates Fifo VSync
            // stalls behind the hardware cursor while Windows DWM keeps windowed output tear-free.
            surface: eframe::egui_wgpu::SurfaceConfig {
                present_mode: wgpu::PresentMode::AutoNoVsync,
                desired_maximum_frame_latency: Some(1),
            },
            ..Default::default()
        },
        ..Default::default()
    };

    eframe::run_native(
        "GerberKit",
        native_options,
        Box::new(|cc| Ok(Box::new(app::GerberKitApp::new(cc)))),
    )
}
