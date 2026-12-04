//! Persistent human-editable `config.toml` settings (`[keybindings]`, `[units]`, `[viewport]`, `[appearance]`).

use std::fs;
use std::path::PathBuf;

use directories::ProjectDirs;
use pcb_ir::{ParseWarning, WarningCategory, WarningSeverity};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DisplayUnit {
    #[default]
    Mm,
    Mil,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeMode {
    #[default]
    Dark,
    Light,
    System,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct KeybindingsConfig {
    pub fit_view: String,
    pub flip_view: String,
    pub toggle_grid: String,
    pub ruler_toggle: String,
    pub ruler_cycle_mode: String,
    pub cycle_overlap_next: String,
    pub cycle_overlap_prev: String,
    pub command_palette: String,
    pub search: String,
    pub cancel: String,
}

impl Default for KeybindingsConfig {
    fn default() -> Self {
        Self {
            fit_view: "F".into(),
            flip_view: "V".into(),
            toggle_grid: "G".into(),
            ruler_toggle: "M".into(),
            ruler_cycle_mode: "Shift+M".into(),
            cycle_overlap_next: "Tab".into(),
            cycle_overlap_prev: "Shift+Tab".into(),
            command_palette: "Ctrl+K".into(),
            search: "Ctrl+F".into(),
            cancel: "Escape".into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct UnitsConfig {
    pub primary: DisplayUnit,
    pub mm_decimals: u8,
    pub mil_decimals: u8,
}

impl Default for UnitsConfig {
    fn default() -> Self {
        Self {
            primary: DisplayUnit::Mm,
            mm_decimals: 3,
            mil_decimals: 2,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ViewportConfig {
    pub zoom_sensitivity: f32,
    pub invert_scroll_zoom: bool,
    pub show_grid: bool,
}

impl Default for ViewportConfig {
    fn default() -> Self {
        Self {
            zoom_sensitivity: 1.15,
            invert_scroll_zoom: false,
            show_grid: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppearanceConfig {
    pub theme: ThemeMode,
    pub default_layer_opacity: f32,
}

impl Default for AppearanceConfig {
    fn default() -> Self {
        Self {
            theme: ThemeMode::Dark,
            default_layer_opacity: 0.85,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct UserConfig {
    pub keybindings: KeybindingsConfig,
    pub units: UnitsConfig,
    pub viewport: ViewportConfig,
    pub appearance: AppearanceConfig,
}

impl UserConfig {
    /// OS-standard config file path (`%APPDATA%\gerber-toolkit\config.toml`, etc.).
    pub fn config_path() -> Option<PathBuf> {
        ProjectDirs::from("", "", "gerber-toolkit")
            .map(|dirs| dirs.config_dir().join("config.toml"))
    }

    /// Load `config.toml`, falling back cleanly to defaults and returning a non-fatal warning on syntax errors.
    pub fn load() -> (Self, Option<ParseWarning>) {
        let Some(path) = Self::config_path() else {
            return (Self::default(), None);
        };
        if !path.exists() {
            return (Self::default(), None);
        }
        match fs::read_to_string(&path) {
            Ok(text) => match toml::from_str::<Self>(&text) {
                Ok(cfg) => (cfg, None),
                Err(err) => (
                    Self::default(),
                    Some(ParseWarning {
                        file: path.display().to_string(),
                        line: None,
                        severity: WarningSeverity::Warning,
                        category: WarningCategory::Config,
                        message: format!("Failed to parse config.toml (using defaults): {err}"),
                        location_nm: None,
                    }),
                ),
            },
            Err(err) => (
                Self::default(),
                Some(ParseWarning {
                    file: path.display().to_string(),
                    line: None,
                    severity: WarningSeverity::Warning,
                    category: WarningCategory::Config,
                    message: format!("Could not read config.toml (using defaults): {err}"),
                    location_nm: None,
                }),
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_roundtrips_toml() {
        let cfg = UserConfig::default();
        let encoded = toml::to_string_pretty(&cfg).expect("serialize config");
        let decoded: UserConfig = toml::from_str(&encoded).expect("deserialize config");
        assert_eq!(decoded.keybindings.fit_view, "F");
        assert_eq!(decoded.units.primary, DisplayUnit::Mm);
    }
}
