//! Embedded Lucide SVG icons (ISC License — see `crates/pcb-ui/assets/icons/LICENSE`).
//!
//! All SVGs are bundled at compile time via `egui::include_image!` and rendered
//! through `egui_extras`'s SVG loader (`resvg`), so icons are 100% deterministic
//! across operating systems and crisp at any DPI scale.

use egui::{Color32, Image, ImageSource, Response, Ui, WidgetText, vec2};

/// Curated monochrome icons from the Lucide icon set.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Icon {
    Settings,
    PanelLeftClose,
    PanelLeftOpen,
    ChevronDown,
    ChevronRight,
    ChevronLeft,
    Eye,
    EyeOff,
    Maximize2,
    Ruler,
    FlipHorizontal2,
    Grid3x3,
    CircuitBoard,
    Search,
    TriangleAlert,
    X,
    SlidersHorizontal,
    MousePointer2,
    Palette,
    Layers,
    Keyboard,
}

impl Icon {
    /// Embedded SVG [`ImageSource`] for this icon.
    pub fn source(self) -> ImageSource<'static> {
        match self {
            Self::Settings => egui::include_image!("../assets/icons/settings.svg"),
            Self::PanelLeftClose => egui::include_image!("../assets/icons/panel-left-close.svg"),
            Self::PanelLeftOpen => egui::include_image!("../assets/icons/panel-left-open.svg"),
            Self::ChevronDown => egui::include_image!("../assets/icons/chevron-down.svg"),
            Self::ChevronRight => egui::include_image!("../assets/icons/chevron-right.svg"),
            Self::ChevronLeft => egui::include_image!("../assets/icons/chevron-left.svg"),
            Self::Eye => egui::include_image!("../assets/icons/eye.svg"),
            Self::EyeOff => egui::include_image!("../assets/icons/eye-off.svg"),
            Self::Maximize2 => egui::include_image!("../assets/icons/maximize-2.svg"),
            Self::Ruler => egui::include_image!("../assets/icons/ruler.svg"),
            Self::FlipHorizontal2 => egui::include_image!("../assets/icons/flip-horizontal-2.svg"),
            Self::Grid3x3 => egui::include_image!("../assets/icons/grid-3x3.svg"),
            Self::CircuitBoard => egui::include_image!("../assets/icons/circuit-board.svg"),
            Self::Search => egui::include_image!("../assets/icons/search.svg"),
            Self::TriangleAlert => egui::include_image!("../assets/icons/triangle-alert.svg"),
            Self::X => egui::include_image!("../assets/icons/x.svg"),
            Self::SlidersHorizontal => {
                egui::include_image!("../assets/icons/sliders-horizontal.svg")
            }
            Self::MousePointer2 => egui::include_image!("../assets/icons/mouse-pointer-2.svg"),
            Self::Palette => egui::include_image!("../assets/icons/palette.svg"),
            Self::Layers => egui::include_image!("../assets/icons/layers.svg"),
            Self::Keyboard => egui::include_image!("../assets/icons/keyboard.svg"),
        }
    }

    /// Build a tinted, exact-size [`Image`] widget for this icon.
    pub fn image(self, size: f32, tint: Color32) -> Image<'static> {
        Image::new(self.source())
            .fit_to_exact_size(vec2(size, size))
            .tint(tint)
    }
}

/// Embedded full-color GerberKit SVG app logo.
pub fn app_logo_source() -> ImageSource<'static> {
    egui::include_image!("../assets/gerberkit-icon.svg")
}

/// Build an exact-size full-color GerberKit logo [`Image`] widget.
pub fn app_logo(size: f32) -> Image<'static> {
    Image::new(app_logo_source()).fit_to_exact_size(vec2(size, size))
}

/// Default icon tint for a button given its selection state.
pub fn button_tint(ui: &Ui, selected: bool) -> Color32 {
    if selected {
        ui.visuals().strong_text_color()
    } else {
        ui.visuals().text_color()
    }
}

/// Frameless-until-hovered icon-only button (for activity rail, compact toggles, etc.).
pub fn icon_button(ui: &mut Ui, icon: Icon, size: f32, selected: bool) -> Response {
    let tint = button_tint(ui, selected);
    ui.add(
        egui::Button::image(icon.image(size, tint))
            .selected(selected)
            .frame_when_inactive(selected),
    )
}

/// Compact icon-only button with an explicit tint (e.g. dimmed `EyeOff`, subtle disclosure chevron).
pub fn tinted_icon_button(
    ui: &mut Ui,
    icon: Icon,
    size: f32,
    tint: Color32,
    selected: bool,
) -> Response {
    ui.add(
        egui::Button::image(icon.image(size, tint))
            .selected(selected)
            .frame_when_inactive(selected)
            .min_size(vec2(size + 4.0, size + 4.0)),
    )
}

/// Toolbar / sidebar button combining a monochrome icon and text label.
pub fn icon_text_button(
    ui: &mut Ui,
    icon: Icon,
    size: f32,
    label: impl Into<WidgetText>,
    selected: bool,
) -> Response {
    let tint = button_tint(ui, selected);
    ui.add(
        egui::Button::image_and_text(icon.image(size, tint), label)
            .selected(selected)
            .frame_when_inactive(selected),
    )
}

/// Full-width selectable sidebar button with leading icon (used in Settings categories).
pub fn sidebar_icon_button(
    ui: &mut Ui,
    width: f32,
    height: f32,
    icon: Icon,
    label: impl Into<WidgetText>,
    selected: bool,
) -> Response {
    let tint = button_tint(ui, selected);
    ui.add_sized(
        [width, height],
        egui::Button::image_and_text(icon.image(14.0, tint), label)
            .selected(selected)
            .frame_when_inactive(selected),
    )
}
