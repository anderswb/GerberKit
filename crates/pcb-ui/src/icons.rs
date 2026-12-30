//! Embedded Lucide SVG icons (ISC License — see `crates/pcb-ui/assets/icons/LICENSE`).
//!
//! All SVGs are bundled at compile time via `include_bytes!`, rasterized on demand
//! via `egui_extras::image::load_svg_bytes_with_size`, and cached as persistent
//! [`egui::TextureHandle`]s in `egui::Context` data so icons are 100% deterministic,
//! crisp at any DPI scale, and never evicted across `show_viewport_immediate` windows.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use egui::{Color32, Image, ImageSource, Response, TextureHandle, Ui, WidgetText, vec2};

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
    Focus,
    Ruler,
    FlipHorizontal2,
    Grid3x3,
    CircuitBoard,
    Contrast,
    Search,
    TriangleAlert,
    X,
    SlidersHorizontal,
    MousePointer2,
    Palette,
    Layers,
    SwatchBook,
    Waypoints,
    Save,
    Keyboard,
    Copy,
    Route,
    CircleDot,
    PaintRoller,
    Type,
    Frame,
    ClipboardCheck,
    ShieldCheck,
    ArrowDownToLine,
    ArrowLeftRight,
    ArrowUpToLine,
    Clock,
    Crosshair,
    Diff,
    FileCode,
    FileOutput,
    FilePlus,
    FolderOpen,
    Image,
    Import,
    Info,
    Magnet,
    Move,
    PenTool,
    RefreshCw,
    Sparkles,
    Trash,
    ZoomIn,
    ZoomOut,
}

impl Icon {
    /// Embedded SVG bytes for this icon.
    fn svg_bytes(self) -> &'static [u8] {
        match self {
            Self::Settings => include_bytes!("../assets/icons/settings.svg"),
            Self::PanelLeftClose => include_bytes!("../assets/icons/panel-left-close.svg"),
            Self::PanelLeftOpen => include_bytes!("../assets/icons/panel-left-open.svg"),
            Self::ChevronDown => include_bytes!("../assets/icons/chevron-down.svg"),
            Self::ChevronRight => include_bytes!("../assets/icons/chevron-right.svg"),
            Self::ChevronLeft => include_bytes!("../assets/icons/chevron-left.svg"),
            Self::Eye => include_bytes!("../assets/icons/eye.svg"),
            Self::EyeOff => include_bytes!("../assets/icons/eye-off.svg"),
            Self::Focus => include_bytes!("../assets/icons/focus.svg"),
            Self::Ruler => include_bytes!("../assets/icons/ruler.svg"),
            Self::FlipHorizontal2 => include_bytes!("../assets/icons/flip-horizontal-2.svg"),
            Self::Grid3x3 => include_bytes!("../assets/icons/grid-3x3.svg"),
            Self::CircuitBoard => include_bytes!("../assets/icons/circuit-board.svg"),
            Self::Contrast => include_bytes!("../assets/icons/contrast.svg"),
            Self::Search => include_bytes!("../assets/icons/search.svg"),
            Self::TriangleAlert => include_bytes!("../assets/icons/triangle-alert.svg"),
            Self::X => include_bytes!("../assets/icons/x.svg"),
            Self::SlidersHorizontal => include_bytes!("../assets/icons/sliders-horizontal.svg"),
            Self::MousePointer2 => include_bytes!("../assets/icons/mouse-pointer-2.svg"),
            Self::Palette => include_bytes!("../assets/icons/palette.svg"),
            Self::Layers => include_bytes!("../assets/icons/layers.svg"),
            Self::SwatchBook => include_bytes!("../assets/icons/swatch-book.svg"),
            Self::Waypoints => include_bytes!("../assets/icons/waypoints.svg"),
            Self::Save => include_bytes!("../assets/icons/save.svg"),
            Self::Keyboard => include_bytes!("../assets/icons/keyboard.svg"),
            Self::Copy => include_bytes!("../assets/icons/copy.svg"),
            Self::Route => include_bytes!("../assets/icons/route.svg"),
            Self::CircleDot => include_bytes!("../assets/icons/circle-dot.svg"),
            Self::PaintRoller => include_bytes!("../assets/icons/paint-roller.svg"),
            Self::Type => include_bytes!("../assets/icons/type.svg"),
            Self::Frame => include_bytes!("../assets/icons/frame.svg"),
            Self::ClipboardCheck => include_bytes!("../assets/icons/clipboard-check.svg"),
            Self::ShieldCheck => include_bytes!("../assets/icons/shield-check.svg"),
            Self::ArrowDownToLine => include_bytes!("../assets/icons/arrow-down-to-line.svg"),
            Self::ArrowLeftRight => include_bytes!("../assets/icons/arrow-left-right.svg"),
            Self::ArrowUpToLine => include_bytes!("../assets/icons/arrow-up-to-line.svg"),
            Self::Clock => include_bytes!("../assets/icons/clock.svg"),
            Self::Crosshair => include_bytes!("../assets/icons/crosshair.svg"),
            Self::Diff => include_bytes!("../assets/icons/diff.svg"),
            Self::FileCode => include_bytes!("../assets/icons/file-code.svg"),
            Self::FileOutput => include_bytes!("../assets/icons/file-output.svg"),
            Self::FilePlus => include_bytes!("../assets/icons/file-plus.svg"),
            Self::FolderOpen => include_bytes!("../assets/icons/folder-open.svg"),
            Self::Image => include_bytes!("../assets/icons/image.svg"),
            Self::Import => include_bytes!("../assets/icons/import.svg"),
            Self::Info => include_bytes!("../assets/icons/info.svg"),
            Self::Magnet => include_bytes!("../assets/icons/magnet.svg"),
            Self::Move => include_bytes!("../assets/icons/move.svg"),
            Self::PenTool => include_bytes!("../assets/icons/pen-tool.svg"),
            Self::RefreshCw => include_bytes!("../assets/icons/refresh-cw.svg"),
            Self::Sparkles => include_bytes!("../assets/icons/sparkles.svg"),
            Self::Trash => include_bytes!("../assets/icons/trash.svg"),
            Self::ZoomIn => include_bytes!("../assets/icons/zoom-in.svg"),
            Self::ZoomOut => include_bytes!("../assets/icons/zoom-out.svg"),
        }
    }

    fn texture_handle(self, ctx: &egui::Context, size: f32) -> TextureHandle {
        let px = (size * ctx.pixels_per_point()).round().max(1.0) as u32;
        let cache = icon_cache(ctx);
        let mut map = cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(handle) = map.get(&(self, px)) {
            return handle.clone();
        }
        let color_image = rasterize_svg(self.svg_bytes(), px).unwrap_or_else(|err| {
            tracing::warn!("Failed to rasterize icon {self:?} at {px}px: {err}");
            egui::ColorImage::filled([px as usize, px as usize], Color32::TRANSPARENT)
        });
        let handle = ctx.load_texture(
            format!("gerberkit_icon_{self:?}_{px}"),
            color_image,
            egui::TextureOptions::LINEAR,
        );
        map.insert((self, px), handle.clone());
        handle
    }

    /// Build a tinted, exact-size [`Image`] widget for this icon.
    pub fn image(self, ctx: &egui::Context, size: f32, tint: Color32) -> Image<'static> {
        let handle = self.texture_handle(ctx, size);
        Image::from_texture(egui::load::SizedTexture::new(handle.id(), vec2(size, size)))
            .fit_to_exact_size(vec2(size, size))
            .tint(tint)
    }
}

type IconCache = Arc<Mutex<HashMap<(Icon, u32), TextureHandle>>>;

fn icon_cache(ctx: &egui::Context) -> IconCache {
    ctx.data_mut(|data| {
        data.get_temp_mut_or_insert_with(egui::Id::unique("gerberkit_icon_cache"), || {
            Arc::new(Mutex::new(HashMap::new()))
        })
        .clone()
    })
}

fn rasterize_svg(bytes: &[u8], px: u32) -> Result<egui::ColorImage, String> {
    egui_extras::image::load_svg_bytes_with_size(
        bytes,
        egui::SizeHint::Size {
            width: px,
            height: px,
            maintain_aspect_ratio: true,
        },
        &Default::default(),
    )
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
        egui::Button::image(icon.image(ui.ctx(), size, tint))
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
        egui::Button::image(icon.image(ui.ctx(), size, tint))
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
        egui::Button::image_and_text(icon.image(ui.ctx(), size, tint), label)
            .selected(selected)
            .frame_when_inactive(selected),
    )
}

/// Full-width left-aligned selectable sidebar navigation row with leading icon and active accent bar.
pub fn sidebar_icon_button(
    ui: &mut Ui,
    width: f32,
    height: f32,
    icon: Icon,
    label: impl Into<WidgetText>,
    selected: bool,
) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(width, height), egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let visuals = ui.visuals();
        if selected {
            ui.painter().rect_filled(
                rect,
                egui::CornerRadius::same(5),
                visuals.selection.bg_fill.gamma_multiply(0.35),
            );
            let bar = egui::Rect::from_min_size(
                egui::pos2(rect.left() + 2.0, rect.top() + 5.0),
                vec2(3.0, (rect.height() - 10.0).max(4.0)),
            );
            ui.painter().rect_filled(
                bar,
                egui::CornerRadius::same(2),
                visuals.selection.stroke.color,
            );
        } else if response.hovered() {
            ui.painter().rect_filled(
                rect,
                egui::CornerRadius::same(5),
                visuals.widgets.hovered.weak_bg_fill,
            );
        }

        let tint = if selected {
            visuals.strong_text_color()
        } else {
            visuals.text_color()
        };
        let icon_size = 15.0;
        let icon_rect = egui::Rect::from_center_size(
            egui::pos2(rect.left() + 14.0 + icon_size * 0.5, rect.center().y),
            vec2(icon_size, icon_size),
        );
        icon.image(ui.ctx(), icon_size, tint)
            .paint_at(ui, icon_rect);

        let galley = label.into().into_galley(
            ui,
            Some(egui::TextWrapMode::Truncate),
            rect.width() - 44.0,
            egui::TextStyle::Button,
        );
        let text_pos = egui::pos2(
            icon_rect.right() + 9.0,
            rect.center().y - galley.size().y * 0.5,
        );
        ui.painter().galley(text_pos, galley, tint);
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL_ICONS: &[Icon] = &[
        Icon::Settings,
        Icon::PanelLeftClose,
        Icon::PanelLeftOpen,
        Icon::ChevronDown,
        Icon::ChevronRight,
        Icon::ChevronLeft,
        Icon::Eye,
        Icon::EyeOff,
        Icon::Focus,
        Icon::Ruler,
        Icon::FlipHorizontal2,
        Icon::Grid3x3,
        Icon::CircuitBoard,
        Icon::Contrast,
        Icon::Search,
        Icon::TriangleAlert,
        Icon::X,
        Icon::SlidersHorizontal,
        Icon::MousePointer2,
        Icon::Palette,
        Icon::Layers,
        Icon::SwatchBook,
        Icon::Waypoints,
        Icon::Save,
        Icon::Keyboard,
        Icon::Copy,
        Icon::Route,
        Icon::CircleDot,
        Icon::PaintRoller,
        Icon::Type,
        Icon::Frame,
        Icon::ClipboardCheck,
        Icon::ShieldCheck,
        Icon::ArrowDownToLine,
        Icon::ArrowLeftRight,
        Icon::ArrowUpToLine,
        Icon::Clock,
        Icon::Crosshair,
        Icon::Diff,
        Icon::FileCode,
        Icon::FileOutput,
        Icon::FilePlus,
        Icon::FolderOpen,
        Icon::Image,
        Icon::Import,
        Icon::Info,
        Icon::Magnet,
        Icon::Move,
        Icon::PenTool,
        Icon::RefreshCw,
        Icon::Sparkles,
        Icon::Trash,
        Icon::ZoomIn,
        Icon::ZoomOut,
    ];

    #[test]
    fn all_embedded_svgs_rasterize_cleanly() {
        for &icon in ALL_ICONS {
            let img = rasterize_svg(icon.svg_bytes(), 24)
                .unwrap_or_else(|err| panic!("Icon::{icon:?} SVG failed to rasterize: {err}"));
            assert_eq!(img.resolution(), [24, 24], "Icon::{icon:?} unexpected size");
        }
    }
}
