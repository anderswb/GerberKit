//! Shared small UI interaction helpers (scroll-wheel cycling, buttons, scrollbars, modals, menu rows).

use egui::epaint::{Mesh, Vertex};
use egui::{
    Color32, CornerRadius, CursorIcon, Pos2, Rect, Response, RichText, Shape, Stroke, Ui, Vec2,
    WidgetText,
};

use crate::icons::Icon;

/// Inspector hero card titles and tool window headings.
pub const FONT_SIZE_HERO: f32 = 14.5;
/// Tier 2 — Panel headers, primary prose, and Inspector key-value rows (unified with [`FONT_SIZE_BODY`] in the 3-tier scale).
pub const FONT_SIZE_HEADER: f32 = 12.0;
/// Tier 2 — Primary body prose, compact sidebar rows, rule-group headers, filter segments, and status-bar controls.
pub const FONT_SIZE_BODY: f32 = 12.0;
/// Tier 3 — Uppercase section eyebrows, secondary row metadata/measurements, counts, and compact pills.
pub const FONT_SIZE_META: f32 = 10.5;

/// Tier 3 bold uppercase section eyebrow (`10.5 pt`, strong).
#[inline]
pub fn text_eyebrow(text: impl Into<String>, color: Color32) -> RichText {
    RichText::new(text.into())
        .size(FONT_SIZE_META)
        .strong()
        .color(color)
}

/// Toggleable severity/category filter chip with zero hover/active size jump (`GUI_STYLE_GUIDE.md` §4).
///
/// `active_colors` is `(fill, border, text)` used when `active == true`.
pub fn filter_chip(
    ui: &mut Ui,
    active: bool,
    label: impl Into<String>,
    active_colors: (Color32, Color32, Color32),
    tooltip: &str,
) -> Response {
    let dark = ui.visuals().dark_mode;
    let sec_col = secondary_text_color(dark);

    let (base_fill, hover_fill, active_fill, base_stroke, hover_stroke, txt_col) = if active {
        let (fill, border, text) = active_colors;
        let brighten = |c: Color32, delta: i16| -> Color32 {
            Color32::from_rgba_unmultiplied(
                (i16::from(c.r()) + delta).clamp(0, 255) as u8,
                (i16::from(c.g()) + delta).clamp(0, 255) as u8,
                (i16::from(c.b()) + delta).clamp(0, 255) as u8,
                c.a(),
            )
        };
        let d = if dark { 14 } else { -10 };
        let d_active = if dark { 22 } else { -18 };
        (
            fill,
            brighten(fill, d),
            brighten(fill, d_active),
            Stroke::new(1.0, border),
            Stroke::new(1.0, brighten(border, d)),
            text,
        )
    } else {
        let hover_bg = if dark {
            Color32::from_rgba_unmultiplied(255, 255, 255, 16)
        } else {
            Color32::from_rgba_unmultiplied(0, 0, 0, 12)
        };
        let active_bg = if dark {
            Color32::from_rgba_unmultiplied(255, 255, 255, 26)
        } else {
            Color32::from_rgba_unmultiplied(0, 0, 0, 20)
        };
        let border = ui.visuals().widgets.noninteractive.bg_stroke;
        let hover_border = Stroke::new(1.0, sec_col.gamma_multiply(0.75));
        (
            Color32::TRANSPARENT,
            hover_bg,
            active_bg,
            border,
            hover_border,
            sec_col,
        )
    };

    ui.scope(|ui| {
        let w = &mut ui.style_mut().visuals.widgets;
        w.inactive.weak_bg_fill = base_fill;
        w.inactive.bg_fill = base_fill;
        w.inactive.bg_stroke = base_stroke;
        w.inactive.fg_stroke = Stroke::new(1.0, txt_col);
        w.hovered.weak_bg_fill = hover_fill;
        w.hovered.bg_fill = hover_fill;
        w.hovered.bg_stroke = hover_stroke;
        w.hovered.fg_stroke = Stroke::new(1.0, txt_col);
        w.hovered.expansion = 0.0;
        w.active.weak_bg_fill = active_fill;
        w.active.bg_fill = active_fill;
        w.active.bg_stroke = hover_stroke;
        w.active.fg_stroke = Stroke::new(1.0, txt_col);
        w.active.expansion = 0.0;

        ui.add(
            egui::Button::new(
                RichText::new(label.into())
                    .size(FONT_SIZE_BODY)
                    .color(txt_col),
            )
            .corner_radius(CornerRadius::same(4)),
        )
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(tooltip)
    })
    .inner
}

/// Build an OS tool window [`egui::ViewportBuilder`] centered on the parent viewport
/// with at least a `48 px` inset from screen edges.
pub fn centered_tool_viewport_builder(
    ctx: &egui::Context,
    title: &str,
    size: [f32; 2],
    min_size: Option<[f32; 2]>,
    resizable: bool,
) -> egui::ViewportBuilder {
    let mut builder = egui::ViewportBuilder::default()
        .with_title(title)
        .with_inner_size(size)
        .with_resizable(resizable);
    if let Some(min_sz) = min_size {
        builder = builder.with_min_inner_size(min_sz);
    }
    if !resizable {
        builder = builder
            .with_maximize_button(false)
            .with_minimize_button(false);
    }
    let center = ctx
        .input(|i| i.viewport().outer_rect)
        .unwrap_or_else(|| ctx.content_rect())
        .center();
    let mut x = (center.x - size[0] * 0.5).max(48.0);
    let mut y = (center.y - size[1] * 0.5).max(48.0);
    if let Some(monitor) = ctx.input(|i| i.viewport().monitor_size) {
        x = x.min((monitor.x - size[0] - 48.0).max(48.0));
        y = y.min((monitor.y - size[1] - 48.0).max(48.0));
    }
    builder.with_position(egui::pos2(x, y))
}

/// Build an in-window [`egui::Modal`] with a theme-aware dimmed backdrop scrim
/// (`alpha = 205` Dark / `alpha = 145` Light, compensating for linear sRGB blending)
/// and crisp elevated frame border/shadow so modals separate cleanly from dense PCB traces.
pub fn app_modal(ctx: &egui::Context, id: egui::Id) -> egui::Modal {
    let style = ctx.global_style();
    let dark = style.visuals.dark_mode;
    let scrim = if dark {
        Color32::from_black_alpha(205)
    } else {
        Color32::from_black_alpha(145)
    };
    let border = if dark {
        Color32::from_rgb(76, 82, 94)
    } else {
        Color32::from_rgb(184, 190, 202)
    };
    let shadow = egui::Shadow {
        offset: [0, 8],
        blur: 24,
        spread: 2,
        color: Color32::from_black_alpha(if dark { 145 } else { 55 }),
    };
    let frame = egui::Frame::window(&style)
        .inner_margin(egui::Margin::same(14))
        .corner_radius(CornerRadius::same(8))
        .stroke(Stroke::new(1.0, border))
        .shadow(shadow);
    egui::Modal::new(id).backdrop_color(scrim).frame(frame)
}

/// Apply Dark, Light, or System theme visuals with calibrated dark-mode contrast for
/// disabled widgets/labels/icons and keyboard shortcut hints, plus thin persistent scrollbars.
pub fn apply_theme(ctx: &egui::Context, theme: crate::config::ThemeMode) {
    let dark = match theme {
        crate::config::ThemeMode::Dark => true,
        crate::config::ThemeMode::Light => false,
        crate::config::ThemeMode::System => !matches!(ctx.system_theme(), Some(egui::Theme::Light)),
    };
    let mut visuals = if dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };
    if dark {
        // Keep disabled controls/labels clearly muted (~3:1) without vanishing on dark surfaces,
        // and keep keyboard shortcut hints easily scannable.
        visuals.disabled_alpha = 0.62;
        visuals.weak_text_color = Some(Color32::from_rgb(154, 162, 174));
        visuals.widgets.noninteractive.fg_stroke.color = Color32::from_rgb(192, 198, 208);
        visuals.widgets.inactive.fg_stroke.color = Color32::from_rgb(212, 218, 226);
        // Subtle 1 px border so unchecked checkboxes & inactive controls stay crisp on dark surfaces.
        visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, Color32::from_rgb(82, 88, 100));
    } else {
        visuals.disabled_alpha = 0.56;
        visuals.weak_text_color = Some(Color32::from_rgb(104, 110, 120));
        visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, Color32::from_rgb(176, 182, 192));
    }
    ctx.set_visuals(visuals);
    configure_scroll_style(ctx);
}

/// Configure visible thin scrollbars across the application (`UX-03`).
pub fn configure_scroll_style(ctx: &egui::Context) {
    ctx.all_styles_mut(|style| {
        style.spacing.scroll.floating = true;
        style.spacing.scroll.bar_width = 7.0;
        style.spacing.scroll.floating_allocated_width = 8.0;
        style.spacing.scroll.dormant_handle_opacity = 0.45;
        style.spacing.scroll.dormant_background_opacity = 0.15;
    });
}

/// Paint a subtle `12 px` bottom alpha-fade gradient over the bottom edge of an overflowing `ScrollArea`.
pub fn paint_scroll_bottom_fade<R>(
    ui: &egui::Ui,
    output: &egui::scroll_area::ScrollAreaOutput<R>,
    bg_color: Color32,
) {
    let viewport_h = output.inner_rect.height();
    let content_h = output.content_size.y;
    if output.state.clamped_offset().y + viewport_h >= content_h - 1.0 {
        return;
    }
    let fade_h = 12.0_f32.min(viewport_h * 0.25);
    if fade_h <= 1.0 {
        return;
    }
    let rect = Rect::from_min_max(
        Pos2::new(
            output.inner_rect.left(),
            output.inner_rect.bottom() - fade_h,
        ),
        output.inner_rect.right_bottom(),
    );
    let top_col = Color32::from_rgba_unmultiplied(bg_color.r(), bg_color.g(), bg_color.b(), 0);
    let bot_col = Color32::from_rgba_unmultiplied(bg_color.r(), bg_color.g(), bg_color.b(), 230);
    let mut mesh = Mesh::default();
    let uv = Pos2::ZERO;
    mesh.vertices.push(Vertex {
        pos: rect.left_top(),
        uv,
        color: top_col,
    });
    mesh.vertices.push(Vertex {
        pos: rect.right_top(),
        uv,
        color: top_col,
    });
    mesh.vertices.push(Vertex {
        pos: rect.right_bottom(),
        uv,
        color: bot_col,
    });
    mesh.vertices.push(Vertex {
        pos: rect.left_bottom(),
        uv,
        color: bot_col,
    });
    mesh.indices.extend_from_slice(&[0, 1, 2, 0, 2, 3]);
    ui.painter().add(Shape::mesh(mesh));
}

/// Primary CTA button with accent fill, contrasting bold text, and zero hover/active expansion (`UX-04`).
pub fn primary_button(ui: &mut Ui, label: impl Into<String>) -> Response {
    primary_button_sized(ui, label, egui::vec2(88.0, 26.0))
}

/// Primary CTA button with custom minimum size and zero hover/active expansion (`UX-04`).
pub fn primary_button_sized(ui: &mut Ui, label: impl Into<String>, min_size: Vec2) -> Response {
    let dark = ui.visuals().dark_mode;
    let base_fill = if dark {
        Color32::from_rgb(38, 108, 200)
    } else {
        Color32::from_rgb(24, 100, 198)
    };
    let hover_fill = if dark {
        Color32::from_rgb(52, 124, 218)
    } else {
        Color32::from_rgb(18, 86, 178)
    };
    let active_fill = if dark {
        Color32::from_rgb(30, 92, 176)
    } else {
        Color32::from_rgb(14, 72, 152)
    };
    let stroke_col = if dark {
        Color32::from_rgb(90, 155, 240)
    } else {
        Color32::from_rgb(16, 78, 160)
    };
    let text_col = Color32::WHITE;

    ui.scope(|ui| {
        let w = &mut ui.style_mut().visuals.widgets;
        w.inactive.weak_bg_fill = base_fill;
        w.inactive.bg_fill = base_fill;
        w.inactive.bg_stroke = Stroke::new(1.0, stroke_col);
        w.inactive.fg_stroke = Stroke::new(1.0, text_col);
        w.hovered.weak_bg_fill = hover_fill;
        w.hovered.bg_fill = hover_fill;
        w.hovered.bg_stroke = Stroke::new(1.0, stroke_col);
        w.hovered.fg_stroke = Stroke::new(1.0, text_col);
        w.hovered.expansion = 0.0;
        w.active.weak_bg_fill = active_fill;
        w.active.bg_fill = active_fill;
        w.active.bg_stroke = Stroke::new(1.0, stroke_col);
        w.active.fg_stroke = Stroke::new(1.0, text_col);
        w.active.expansion = 0.0;

        let text = egui::RichText::new(label.into()).strong().color(text_col);
        ui.add(
            egui::Button::new(text)
                .min_size(min_size)
                .corner_radius(CornerRadius::same(4)),
        )
    })
    .inner
}

/// Destructive outline button (theme-aware red border and red text, zero hover/active expansion) (`UX-04`).
///
/// When `!ui.is_enabled()`, renders with clean neutral muted styling instead of muddy dark red.
pub fn danger_outline_button(ui: &mut Ui, label: impl Into<String>) -> Response {
    let dark = ui.visuals().dark_mode;
    if !ui.is_enabled() {
        let muted_fg = secondary_text_color(dark);
        let muted_stroke = ui.visuals().widgets.noninteractive.bg_stroke;
        return ui
            .scope(|ui| {
                let w = &mut ui.style_mut().visuals.widgets;
                w.inactive.weak_bg_fill = Color32::TRANSPARENT;
                w.inactive.bg_fill = Color32::TRANSPARENT;
                w.inactive.bg_stroke = muted_stroke;
                w.inactive.fg_stroke = Stroke::new(1.0, muted_fg);
                w.hovered.expansion = 0.0;
                w.active.expansion = 0.0;

                let text = egui::RichText::new(label.into()).color(muted_fg);
                ui.add(egui::Button::new(text).corner_radius(CornerRadius::same(4)))
            })
            .inner;
    }

    let red_fg = if dark {
        Color32::from_rgb(248, 113, 113)
    } else {
        Color32::from_rgb(185, 28, 28)
    };
    let red_border = if dark {
        Color32::from_rgb(239, 88, 88)
    } else {
        Color32::from_rgb(185, 28, 28)
    };
    let base_bg = if dark {
        Color32::from_rgba_unmultiplied(239, 68, 68, 28)
    } else {
        Color32::from_rgba_unmultiplied(220, 38, 38, 12)
    };
    let hover_bg = if dark {
        Color32::from_rgba_unmultiplied(239, 68, 68, 52)
    } else {
        Color32::from_rgba_unmultiplied(220, 38, 38, 28)
    };
    let active_bg = if dark {
        Color32::from_rgba_unmultiplied(239, 68, 68, 76)
    } else {
        Color32::from_rgba_unmultiplied(220, 38, 38, 44)
    };

    ui.scope(|ui| {
        let w = &mut ui.style_mut().visuals.widgets;
        w.inactive.weak_bg_fill = base_bg;
        w.inactive.bg_fill = base_bg;
        w.inactive.bg_stroke = Stroke::new(1.0, red_border);
        w.inactive.fg_stroke = Stroke::new(1.0, red_fg);
        w.hovered.weak_bg_fill = hover_bg;
        w.hovered.bg_fill = hover_bg;
        w.hovered.bg_stroke = Stroke::new(1.0, red_fg);
        w.hovered.fg_stroke = Stroke::new(1.0, red_fg);
        w.hovered.expansion = 0.0;
        w.active.weak_bg_fill = active_bg;
        w.active.bg_fill = active_bg;
        w.active.bg_stroke = Stroke::new(1.0, red_fg);
        w.active.fg_stroke = Stroke::new(1.0, red_fg);
        w.active.expansion = 0.0;

        let text = egui::RichText::new(label.into()).color(red_fg);
        ui.add(egui::Button::new(text).corner_radius(CornerRadius::same(4)))
    })
    .inner
}

/// Stateful toolbar toggle button with a subtle sunken/pressed border + tinted fill when active,
/// distinguishing it from solid primary CTA buttons (`UX-06`).
pub fn toolbar_toggle_button(
    ui: &mut Ui,
    icon: Icon,
    size: f32,
    label: impl Into<WidgetText>,
    active: bool,
) -> Response {
    let dark = ui.visuals().dark_mode;
    let tint = if active {
        if dark {
            Color32::from_rgb(130, 195, 255)
        } else {
            Color32::from_rgb(18, 86, 178)
        }
    } else {
        ui.visuals().text_color()
    };

    if !active {
        return ui.add(
            egui::Button::image_and_text(icon.image(ui.ctx(), size, tint), label)
                .frame_when_inactive(false),
        );
    }

    let fill = if dark {
        Color32::from_rgba_unmultiplied(64, 132, 224, 48)
    } else {
        Color32::from_rgba_unmultiplied(24, 100, 198, 28)
    };
    let hover_fill = if dark {
        Color32::from_rgba_unmultiplied(64, 132, 224, 66)
    } else {
        Color32::from_rgba_unmultiplied(24, 100, 198, 42)
    };
    let border = if dark {
        Color32::from_rgb(82, 146, 232)
    } else {
        Color32::from_rgb(45, 112, 204)
    };

    ui.scope(|ui| {
        let w = &mut ui.style_mut().visuals.widgets;
        w.inactive.weak_bg_fill = fill;
        w.inactive.bg_fill = fill;
        w.inactive.bg_stroke = Stroke::new(1.0, border);
        w.hovered.weak_bg_fill = hover_fill;
        w.hovered.bg_fill = hover_fill;
        w.hovered.bg_stroke = Stroke::new(1.0, border);
        w.hovered.expansion = 0.0;
        w.active.weak_bg_fill = hover_fill;
        w.active.bg_fill = hover_fill;
        w.active.bg_stroke = Stroke::new(1.0, border);
        w.active.expansion = 0.0;

        ui.add(egui::Button::image_and_text(
            icon.image(ui.ctx(), size, tint),
            label,
        ))
    })
    .inner
}

/// Leading indicator gutter width for menus that mix toggle items (checkbox/radio) with plain items.
const MENU_GUTTER_W: f32 = 16.0;

/// Build a leading invisible gutter spacer atom matching [`menu_checkbox_with_shortcut`] and [`menu_radio_with_shortcut`].
#[inline]
pub fn menu_gutter_spacer() -> egui::Atom<'static> {
    egui::Atom::custom(
        egui::IdSalt::new("menu_gutter"),
        egui::vec2(MENU_GUTTER_W, 12.0),
    )
}

/// Plain menu button aligned with the left toggle gutter used by [`menu_checkbox_with_shortcut`] / [`menu_radio_with_shortcut`].
pub fn menu_gutter_button<'a>(label: &'a str) -> egui::Button<'a> {
    egui::Button::new((menu_gutter_spacer(), label))
}

/// Paint a `13.5 px` tinted Lucide icon centered inside the left [`MENU_GUTTER_W`] gutter of a menu row.
pub fn paint_menu_gutter_icon(ui: &Ui, rect: Rect, icon: Icon) {
    if !ui.is_rect_visible(rect) {
        return;
    }
    let pad_x = ui.spacing().button_padding.x;
    let center = egui::pos2(rect.left() + pad_x + MENU_GUTTER_W * 0.5, rect.center().y);
    let icon_size = 13.5;
    let icon_rect = Rect::from_center_size(center, Vec2::splat(icon_size));
    let alpha_mul = if ui.is_enabled() {
        1.0
    } else {
        ui.visuals().disabled_alpha
    };
    let tint = ui.visuals().text_color().gamma_multiply(alpha_mul);
    icon.image(ui.ctx(), icon_size, tint)
        .paint_at(ui, icon_rect);
}

/// Menu button with a `13.5 px` Lucide icon painted in the left [`MENU_GUTTER_W`] gutter and optional right-aligned shortcut text.
pub fn menu_icon_button(ui: &mut Ui, icon: Icon, label: &str, shortcut: &str) -> Response {
    let mut btn = menu_gutter_button(label);
    if !shortcut.is_empty() {
        btn = btn.shortcut_text(shortcut);
    }
    let resp = ui.add(btn);
    paint_menu_gutter_icon(ui, resp.rect, icon);
    resp
}

/// Conditionally enabled [`menu_icon_button`] so disabled state applies consistently to both button chrome and gutter icon.
pub fn menu_icon_button_enabled(
    ui: &mut Ui,
    enabled: bool,
    icon: Icon,
    label: &str,
    shortcut: &str,
) -> Response {
    ui.add_enabled_ui(enabled, |ui| menu_icon_button(ui, icon, label, shortcut))
        .inner
}

/// Submenu parent row aligned with the left [`MENU_GUTTER_W`] gutter, with a `13.5 px` Lucide icon painted in the gutter.
pub fn menu_icon_submenu<R>(
    ui: &mut Ui,
    icon: Icon,
    label: &str,
    add_contents: impl FnOnce(&mut Ui) -> R,
) -> egui::InnerResponse<Option<R>> {
    let inner = ui.menu_button((menu_gutter_spacer(), label), add_contents);
    paint_menu_gutter_icon(ui, inner.response.rect, icon);
    inner
}

/// Menu checkbox item with a consistent left gutter and right-aligned shortcut text matching `Button::shortcut_text` (`UX-08`).
pub fn menu_checkbox_with_shortcut(
    ui: &mut Ui,
    checked: &mut bool,
    label: &str,
    shortcut: &str,
) -> Response {
    let mut btn = egui::Button::new((menu_gutter_spacer(), label));
    if !shortcut.is_empty() {
        btn = btn.shortcut_text(shortcut);
    }
    let mut resp = ui.add(btn);
    if resp.clicked() {
        *checked = !*checked;
        resp.mark_changed();
    }
    if ui.is_rect_visible(resp.rect) {
        let pad_x = ui.spacing().button_padding.x;
        let box_size = 11.0;
        let center = egui::pos2(
            resp.rect.left() + pad_x + MENU_GUTTER_W * 0.5,
            resp.rect.center().y,
        );
        let box_rect = Rect::from_center_size(center, Vec2::splat(box_size));
        let enabled = ui.is_enabled();
        let dark = ui.visuals().dark_mode;
        let alpha_mul = if enabled {
            1.0
        } else {
            ui.visuals().disabled_alpha
        };
        if *checked {
            let fill = if dark {
                Color32::from_rgb(56, 132, 230)
            } else {
                Color32::from_rgb(24, 100, 198)
            }
            .gamma_multiply(alpha_mul);
            ui.painter()
                .rect_filled(box_rect, CornerRadius::same(2), fill);
            let check_col = Color32::WHITE.gamma_multiply(alpha_mul);
            let p1 = egui::pos2(box_rect.left() + 2.5, box_rect.center().y + 0.3);
            let p2 = egui::pos2(box_rect.center().x - 0.8, box_rect.bottom() - 2.6);
            let p3 = egui::pos2(box_rect.right() - 2.3, box_rect.top() + 2.7);
            ui.painter()
                .line_segment([p1, p2], Stroke::new(1.6, check_col));
            ui.painter()
                .line_segment([p2, p3], Stroke::new(1.6, check_col));
        } else {
            let border = tertiary_text_color(dark).gamma_multiply(alpha_mul);
            ui.painter().rect_stroke(
                box_rect,
                CornerRadius::same(2),
                Stroke::new(1.0, border),
                egui::StrokeKind::Inside,
            );
        }
    }
    if resp.hovered() {
        resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    }
    resp
}

/// Paint a crisp vector crosshair icon used for Solo buttons in Layers and Diff drawers.
pub fn paint_crosshair_icon(painter: &egui::Painter, center: egui::Pos2, r: f32, color: Color32) {
    let stroke = Stroke::new(1.25, color);
    painter.circle_stroke(center, r * 0.72, stroke);
    let inner = r * 0.4;
    let outer = r + 1.5;
    painter.line_segment(
        [
            egui::pos2(center.x - outer, center.y),
            egui::pos2(center.x - inner, center.y),
        ],
        stroke,
    );
    painter.line_segment(
        [
            egui::pos2(center.x + inner, center.y),
            egui::pos2(center.x + outer, center.y),
        ],
        stroke,
    );
    painter.line_segment(
        [
            egui::pos2(center.x, center.y - outer),
            egui::pos2(center.x, center.y - inner),
        ],
        stroke,
    );
    painter.line_segment(
        [
            egui::pos2(center.x, center.y + inner),
            egui::pos2(center.x, center.y + outer),
        ],
        stroke,
    );
}

/// Menu radio item with a consistent left gutter and right-aligned shortcut text matching `Button::shortcut_text` (`UX-08`).
pub fn menu_radio_with_shortcut(
    ui: &mut Ui,
    selected: bool,
    label: &str,
    shortcut: &str,
) -> Response {
    let mut btn = egui::Button::new((menu_gutter_spacer(), label));
    if !shortcut.is_empty() {
        btn = btn.shortcut_text(shortcut);
    }
    let mut resp = ui.add(btn);
    if ui.is_rect_visible(resp.rect) {
        let pad_x = ui.spacing().button_padding.x;
        let center = egui::pos2(
            resp.rect.left() + pad_x + MENU_GUTTER_W * 0.5,
            resp.rect.center().y,
        );
        let enabled = ui.is_enabled();
        let dark = ui.visuals().dark_mode;
        let alpha_mul = if enabled {
            1.0
        } else {
            ui.visuals().disabled_alpha
        };
        if selected {
            let accent = if dark {
                Color32::from_rgb(96, 165, 250)
            } else {
                Color32::from_rgb(24, 100, 198)
            }
            .gamma_multiply(alpha_mul);
            ui.painter()
                .circle_stroke(center, 5.0, Stroke::new(1.25, accent));
            ui.painter().circle_filled(center, 2.5, accent);
        } else {
            let border = tertiary_text_color(dark).gamma_multiply(alpha_mul);
            ui.painter()
                .circle_stroke(center, 5.0, Stroke::new(1.0, border));
        }
    }
    if resp.hovered() {
        resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    }
    resp
}

/// Theme-aware high-contrast amber warning color meeting WCAG AA (>= 4.5:1) in both themes (`UX-09`).
#[inline]
pub fn warning_amber(dark_mode: bool) -> Color32 {
    if dark_mode {
        Color32::from_rgb(255, 195, 80)
    } else {
        Color32::from_rgb(146, 64, 14) // #92400E (~6.5:1 on white/light-grey)
    }
}

/// High-contrast secondary text color (replacement for dim `ui.weak` in readable prose).
#[inline]
pub fn secondary_text_color(dark_mode: bool) -> Color32 {
    if dark_mode {
        Color32::from_rgb(195, 200, 210)
    } else {
        Color32::from_rgb(65, 70, 80)
    }
}

/// Muted structural chrome color (`—`, `·`, `|` dividers, inactive metadata chrome, muted `500+` cap text).
///
/// Clearly softer than [`secondary_text_color`] while remaining WCAG-legible (never as faint as `ui.weak`).
#[inline]
pub fn tertiary_text_color(dark_mode: bool) -> Color32 {
    if dark_mode {
        Color32::from_rgb(142, 150, 162)
    } else {
        Color32::from_rgb(108, 114, 124)
    }
}

/// Check if the mouse wheel was scrolled while hovering `resp` (e.g. a `ComboBox` button).
///
/// Reads discrete [`egui::Event::MouseWheel`] events (one per physical wheel notch) instead of
/// `smooth_scroll_delta` (which animates over multiple frames and would skip multiple items).
/// Returns `+1` for scroll down (next option), `-1` for scroll up (previous option), or `0`.
pub fn wheel_step(ui: &egui::Ui, resp: &egui::Response) -> i32 {
    if !resp.hovered() {
        return 0;
    }
    let mut raw_dy = 0.0f32;
    ui.ctx().input_mut(|i| {
        for ev in &i.events {
            if let egui::Event::MouseWheel { delta, .. } = ev {
                raw_dy += delta.y;
            }
        }
        // Prevent parent ScrollArea from scrolling while hovering a dropdown
        i.smooth_scroll_delta.y = 0.0;
    });

    if raw_dy < -0.01 {
        1
    } else if raw_dy > 0.01 {
        -1
    } else {
        0
    }
}

/// Cycle `*current` through `options` using the mouse wheel while hovering `resp` (clamped at ends).
/// Returns `true` if `*current` changed.
pub fn wheel_cycle_slice<T: Copy + PartialEq>(
    ui: &egui::Ui,
    resp: &egui::Response,
    current: &mut T,
    options: &[T],
) -> bool {
    if options.len() < 2 {
        return false;
    }
    let step = wheel_step(ui, resp);
    if step == 0 {
        return false;
    }
    let cur_idx = options.iter().position(|x| x == current).unwrap_or(0);
    let next_idx =
        (cur_idx as isize + step as isize).clamp(0, (options.len() - 1) as isize) as usize;
    if next_idx != cur_idx {
        *current = options[next_idx];
        true
    } else {
        false
    }
}

/// Cycle a `0..len` index using the mouse wheel while hovering `resp` (clamped at ends).
/// Returns `Some(new_idx)` if the index changed.
pub fn wheel_cycle_index(
    ui: &egui::Ui,
    resp: &egui::Response,
    current: usize,
    len: usize,
) -> Option<usize> {
    if len < 2 {
        return None;
    }
    let step = wheel_step(ui, resp);
    if step == 0 {
        return None;
    }
    let clamped_cur = current.min(len - 1);
    let next = (clamped_cur as isize + step as isize).clamp(0, (len - 1) as isize) as usize;
    (next != clamped_cur).then_some(next)
}
