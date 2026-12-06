//! Native desktop PCB CAM viewer entry point (`gerber-toolkit`).

mod app;
mod component;
mod config;
mod icons;
mod import_dialog;
mod panels;
mod settings_dialog;
mod viewport;

use tracing_subscriber::EnvFilter;

fn main() -> eframe::Result {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Gerber Toolkit")
            .with_inner_size([1440.0, 900.0])
            .with_min_inner_size([960.0, 600.0])
            .with_drag_and_drop(true),
        renderer: eframe::Renderer::Wgpu,
        ..Default::default()
    };

    eframe::run_native(
        "Gerber Toolkit",
        native_options,
        Box::new(|cc| Ok(Box::new(app::GerberToolkitApp::new(cc)))),
    )
}
