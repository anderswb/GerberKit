//! Headless `egui` + `wgpu` UI screenshot gallery (`--capture-ui`) and
//! scripted demo clip recorder (`--capture-demos`).

mod demos;
mod harness;
mod screenshots;

use std::path::PathBuf;

use crate::config::ThemeMode;

pub use demos::run_demo_capture;
pub use screenshots::run_ui_capture;

pub(crate) struct CaptureEntry {
    pub(crate) filename: &'static str,
    pub(crate) section: &'static str,
    pub(crate) title: &'static str,
    pub(crate) description: &'static str,
}

/// Options controlling headless UI screenshot capture (`--capture-ui`).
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
    pub(crate) fn matches(&self, entry: &CaptureEntry) -> bool {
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

/// Options controlling headless demo video/GIF capture (`--capture-demos`).
#[derive(Debug, Clone)]
pub struct DemoCaptureOptions {
    pub board_path: Option<PathBuf>,
    pub diff_new_path: Option<PathBuf>,
    pub theme: ThemeMode,
    /// Optional case-insensitive substring filters matched against clip name.
    pub filters: Vec<String>,
    pub fps: u32,
    pub mp4_dir: Option<PathBuf>,
    pub gif_dir: Option<PathBuf>,
}

impl Default for DemoCaptureOptions {
    fn default() -> Self {
        Self {
            board_path: None,
            diff_new_path: None,
            theme: ThemeMode::Dark,
            filters: Vec::new(),
            fps: 24,
            mp4_dir: None,
            gif_dir: None,
        }
    }
}

impl DemoCaptureOptions {
    pub(crate) fn matches_clip(&self, clip_name: &str) -> bool {
        if self.filters.is_empty() {
            return true;
        }
        let lower = clip_name.to_ascii_lowercase();
        self.filters.iter().any(|f| lower.contains(f.as_str()))
    }
}
