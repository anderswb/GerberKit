//! GPU visual diff styles, palettes, view modes, and uniform packing (`pcb-render`).

use bytemuck::{Pod, Zeroable};
use pcb_ir::LayerDisplay;

/// High-contrast color palette for Gerber Revision Diff overlays.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum DiffPalette {
    /// Green = Added (`#22C55E`), Red = Removed (`#EF4444`), Slate = Unchanged (`#64748B`).
    #[default]
    ClassicRedGreen,
    /// Colorblind-safe Okabe-Ito: Blue = Added (`#0072B2`), Vermilion = Removed (`#D55E00`), Gray = Unchanged (`#808080`).
    ColorblindBlueOrange,
}

impl DiffPalette {
    pub const fn label(self) -> &'static str {
        match self {
            Self::ClassicRedGreen => "Red / Green",
            Self::ColorblindBlueOrange => "Colorblind (Blue / Orange)",
        }
    }

    /// `(added_srgb, removed_srgb, unchanged_srgb)` in `[0.0..=1.0]`.
    pub const fn colors_srgb(self) -> ([f32; 3], [f32; 3], [f32; 3]) {
        match self {
            Self::ClassicRedGreen => (
                [
                    0x22 as f32 / 255.0,
                    0xC5 as f32 / 255.0,
                    0x5E as f32 / 255.0,
                ],
                [
                    0xEF as f32 / 255.0,
                    0x44 as f32 / 255.0,
                    0x44 as f32 / 255.0,
                ],
                [
                    0x64 as f32 / 255.0,
                    0x74 as f32 / 255.0,
                    0x8B as f32 / 255.0,
                ],
            ),
            Self::ColorblindBlueOrange => (
                [
                    0x00 as f32 / 255.0,
                    0x72 as f32 / 255.0,
                    0xB2 as f32 / 255.0,
                ],
                [
                    0xD5 as f32 / 255.0,
                    0x5E as f32 / 255.0,
                    0x00 as f32 / 255.0,
                ],
                [
                    0x80 as f32 / 255.0,
                    0x80 as f32 / 255.0,
                    0x80 as f32 / 255.0,
                ],
            ),
        }
    }
}

/// Visual presentation mode for a layer pair (or globally across all pairs) in Diff Mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum DiffViewMode {
    /// Show Old (Rev A) geometry only.
    Old,
    /// Show New (Rev B) geometry only.
    New,
    /// Show Added + Removed + dimmed Unchanged overlap.
    #[default]
    Overlay,
    /// Show strictly the geometric delta (Added + Removed only; Unchanged is hidden).
    DiffOnly,
}

impl DiffViewMode {
    pub const ALL: &[Self] = &[Self::Old, Self::New, Self::Overlay, Self::DiffOnly];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Old => "Old",
            Self::New => "New",
            Self::Overlay => "Overlay",
            Self::DiffOnly => "Diff Only",
        }
    }

    pub const fn short_label(self) -> &'static str {
        match self {
            Self::Old => "Old",
            Self::New => "New",
            Self::Overlay => "Diff",
            Self::DiffOnly => "Δ Only",
        }
    }
}

/// Interactive visual styling controls for GPU Diff rendering.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DiffStyle {
    pub palette: DiffPalette,
    pub show_added: bool,
    pub show_removed: bool,
    pub show_unchanged: bool,
    /// Opacity of unchanged geometry in `Overlay` mode (`0.0..=1.0`, default `0.35`).
    pub unchanged_opacity: f32,
    /// Optional instant blink override (`Some(false)` = Old, `Some(true)` = New).
    pub blink_override: Option<bool>,
}

impl Default for DiffStyle {
    fn default() -> Self {
        Self {
            palette: DiffPalette::ClassicRedGreen,
            show_added: true,
            show_removed: true,
            show_unchanged: true,
            unchanged_opacity: 0.35,
            blink_override: None,
        }
    }
}

/// Per-pair rendering descriptor passed from `pcb-ui` (or headless tests) into `BoardRenderer`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DiffRenderItem {
    /// Layer index in Old (`board_a`), if present.
    pub old_layer: Option<usize>,
    /// Layer index in New (`board_b`), if present.
    pub new_layer: Option<usize>,
    /// Resolved mode for this pair (combining global mode, per-pair override, and blink).
    pub effective_mode: DiffViewMode,
    /// Display color/opacity/mask-film settings when rendering Old as reference or Old-only.
    pub display_old: LayerDisplay,
    /// Display color/opacity/mask-film settings when rendering New as reference or New-only.
    pub display_new: LayerDisplay,
}

/// GPU uniform consumed by `shaders/diff.wgsl`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
pub struct DiffStyleUniform {
    pub added_color: [f32; 4],
    pub removed_color: [f32; 4],
    pub unchanged_color: [f32; 4],
    /// `x` = effective unchanged opacity (`0.0` in `DiffOnly` or when `!show_unchanged`),
    /// `y` = `show_added` (`1.0` / `0.0`),
    /// `z` = `show_removed` (`1.0` / `0.0`),
    /// `w` = mode code (`0.0` = Overlay/DiffOnly, `1.0` = Old only, `2.0` = New only).
    pub params: [f32; 4],
}

impl DiffStyleUniform {
    pub fn from_style(style: &DiffStyle, mode: DiffViewMode, target_is_srgb: bool) -> Self {
        let (add_srgb, rem_srgb, unc_srgb) = style.palette.colors_srgb();
        let conv = |c: [f32; 3]| -> [f32; 4] {
            if target_is_srgb {
                [
                    srgb_to_linear(c[0]),
                    srgb_to_linear(c[1]),
                    srgb_to_linear(c[2]),
                    1.0,
                ]
            } else {
                [c[0], c[1], c[2], 1.0]
            }
        };

        let eff_mode = match style.blink_override {
            Some(false) => DiffViewMode::Old,
            Some(true) => DiffViewMode::New,
            None => mode,
        };

        let mode_code = match eff_mode {
            DiffViewMode::Overlay | DiffViewMode::DiffOnly => 0.0,
            DiffViewMode::Old => 1.0,
            DiffViewMode::New => 2.0,
        };

        let unchanged_alpha = if eff_mode == DiffViewMode::DiffOnly || !style.show_unchanged {
            0.0
        } else {
            style.unchanged_opacity.clamp(0.0, 1.0)
        };

        Self {
            added_color: conv(add_srgb),
            removed_color: conv(rem_srgb),
            unchanged_color: conv(unc_srgb),
            params: [
                unchanged_alpha,
                if style.show_added { 1.0 } else { 0.0 },
                if style.show_removed { 1.0 } else { 0.0 },
                mode_code,
            ],
        }
    }
}

#[inline]
fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}
