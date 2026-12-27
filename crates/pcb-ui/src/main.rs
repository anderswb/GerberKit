#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! Native desktop PCB CAM viewer entry point (`gerberkit`).

mod app;
mod capture;
mod capture_gallery;
mod component;
mod config;
mod diff_mode;
mod drc_dialog;
mod hash;
mod icons;
mod import_dialog;
mod netlist_worker;
mod outline_tool;
mod panels;
mod project;
mod session;
mod settings_dialog;
mod viewport;
mod widgets;

use std::backtrace::Backtrace;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use tracing_subscriber::EnvFilter;

use crate::config::UserConfig;

/// Structured crash report formatter (designed to be reused by a future "Report Issue" button).
fn format_crash_report(info: &std::panic::PanicHookInfo<'_>, backtrace: &Backtrace) -> String {
    let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = info.payload().downcast_ref::<String>() {
        s.clone()
    } else {
        "Unknown panic payload".to_string()
    };
    let location = info
        .location()
        .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
        .unwrap_or_else(|| "unknown location".to_string());
    let thread_name = std::thread::current()
        .name()
        .unwrap_or("unnamed")
        .to_string();

    format!(
        "GerberKit Crash Report\n\
         ======================\n\
         Version:  {}\n\
         OS/Arch:  {} / {}\n\
         Thread:   {}\n\
         Location: {}\n\
         Message:  {}\n\n\
         Backtrace:\n{}\n",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        thread_name,
        location,
        payload,
        backtrace,
    )
}

fn crash_log_path() -> PathBuf {
    UserConfig::config_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("crash.log")
}

fn install_panic_hook() {
    static IN_PANIC: AtomicBool = AtomicBool::new(false);
    let default_hook = std::panic::take_hook();

    std::panic::set_hook(Box::new(move |info| {
        default_hook(info);

        // Guard against recursive panics inside the hook
        if IN_PANIC.swap(true, Ordering::SeqCst) {
            return;
        }

        let backtrace = Backtrace::force_capture();
        let report = format_crash_report(info, &backtrace);

        let log_path = crash_log_path();
        let saved_note = if let Some(parent) = log_path.parent()
            && std::fs::create_dir_all(parent).is_ok()
            && std::fs::write(&log_path, &report).is_ok()
        {
            format!(
                "A full crash log has been saved to:\n{}",
                log_path.display()
            )
        } else {
            "Could not write crash.log to disk.".to_string()
        };

        let summary = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_string()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "An unexpected error occurred.".to_string()
        };

        let _ = rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Error)
            .set_title("GerberKit — Unexpected Error")
            .set_description(format!(
                "GerberKit encountered a fatal error and needs to close.\n\n\
                 {summary}\n\n\
                 {saved_note}"
            ))
            .set_buttons(rfd::MessageButtons::Ok)
            .show();
    }));
}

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
    // Headless UI screenshot gallery capture mode:
    //   gerberkit --capture-ui <out_dir> [--board <path>] [--diff-new <path>]
    //             [--theme dark|light] [--filter <csv>]
    let args: Vec<String> = std::env::args().collect();
    if let Some(idx) = args.iter().position(|a| a == "--capture-ui") {
        let out_dir = args
            .get(idx + 1)
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("ui_screenshots"));
        let board_path = args
            .iter()
            .position(|a| a == "--board")
            .and_then(|i| args.get(i + 1))
            .map(PathBuf::from);
        let diff_new_path = args
            .iter()
            .position(|a| a == "--diff-new")
            .and_then(|i| args.get(i + 1))
            .map(PathBuf::from);
        let theme = args
            .iter()
            .position(|a| a == "--theme")
            .and_then(|i| args.get(i + 1))
            .and_then(|v| match v.to_ascii_lowercase().as_str() {
                "dark" => Some(crate::config::ThemeMode::Dark),
                "light" => Some(crate::config::ThemeMode::Light),
                _ => None,
            });
        let filters = args
            .iter()
            .position(|a| a == "--filter")
            .and_then(|i| args.get(i + 1))
            .map(|v| {
                v.split(',')
                    .map(|s| s.trim().to_ascii_lowercase())
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        let options = capture::CaptureOptions {
            board_path,
            diff_new_path,
            theme,
            filters,
        };
        if let Err(err) = capture::run_ui_capture(&out_dir, &options) {
            eprintln!("UI capture failed: {err}");
            std::process::exit(1);
        }
        return Ok(());
    }

    install_panic_hook();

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
