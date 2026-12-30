//! Export modal dialog (`File -> Export Image (PNG)...` / `Export Vector (SVG)...`).

use egui::{Color32, CornerRadius, CursorIcon, Margin, Stroke, Ui, Vec2};
use pcb_ir::{BBoxNm, Board, INCH_NM, LayerDisplay, MM_NM};
use pcb_render::{
    ExportBackground, ExportRegion, MAX_EXPORT_DIM, PngExportOptions, PngSizing, RealisticStyle,
    RenderMode, SvgExportOptions, compute_png_export_layout,
};

use crate::config::{DisplayUnit, UnitsConfig};
use crate::widgets::{app_modal, primary_button, secondary_text_color, warning_amber};

const DPI_PRESETS: [u32; 4] = [150, 300, 600, 1200];
const MIN_DPI: u32 = 72;
const MAX_DPI: u32 = 2400;
const HIGH_MEM_PIXEL_THRESHOLD: u64 = 64_000_000;
const DEFAULT_MARGIN_MM: f64 = 2.0;
const DEFAULT_HAIRLINE_MM: f64 = 0.10;
const MM_PER_INCH: f64 = INCH_NM as f64 / MM_NM as f64;
const MM_PER_MIL: f64 = MM_PER_INCH / 1000.0;

/// Active tab in the Export dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ExportFormat {
    #[default]
    Png,
    Svg,
}

/// Region mode selected in the Export dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ExportRegionKind {
    #[default]
    FullBoard,
    CurrentViewport,
}

/// Raster sizing mode for PNG export.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PngSizingMode {
    #[default]
    Dpi,
    Pixels,
}

/// Background preset selectable in the Export dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ExportBgChoice {
    #[default]
    CanvasTheme,
    Transparent,
    White,
    Black,
    Custom,
}

impl ExportBgChoice {
    const PNG_ALL: [Self; 5] = [
        Self::CanvasTheme,
        Self::Transparent,
        Self::White,
        Self::Black,
        Self::Custom,
    ];
    const SVG_ALL: [Self; 4] = [
        Self::Transparent,
        Self::CanvasTheme,
        Self::White,
        Self::Black,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::CanvasTheme => "Canvas Theme",
            Self::Transparent => "Transparent",
            Self::White => "White",
            Self::Black => "Black",
            Self::Custom => "Custom",
        }
    }

    fn resolve(self, canvas_theme_rgb: [u8; 3], custom_rgb: [u8; 3]) -> ExportBackground {
        match self {
            Self::CanvasTheme => ExportBackground::Solid(canvas_theme_rgb),
            Self::Transparent => ExportBackground::Transparent,
            Self::White => ExportBackground::Solid([255, 255, 255]),
            Self::Black => ExportBackground::Solid([0, 0, 0]),
            Self::Custom => ExportBackground::Solid(custom_rgb),
        }
    }
}

/// Persistent UI state for the Export dialog modal.
#[derive(Debug, Clone)]
pub struct ExportDialogState {
    pub open: bool,
    pub format: ExportFormat,
    pub region: ExportRegionKind,
    pub margin_mm: f64,
    pub png_render_mode: RenderMode,
    pub png_sizing_mode: PngSizingMode,
    pub dpi: u32,
    pub pixel_width: u32,
    pub pixel_height: u32,
    pub lock_aspect: bool,
    pub png_bg: ExportBgChoice,
    pub custom_bg_rgb: [u8; 3],
    pub svg_bg: ExportBgChoice,
    pub svg_flatten_polarity: bool,
    pub svg_hairline_mm: f64,
    pub svg_include_hidden: bool,
    needs_pixel_seed: bool,
}

impl Default for ExportDialogState {
    fn default() -> Self {
        Self {
            open: false,
            format: ExportFormat::Png,
            region: ExportRegionKind::FullBoard,
            margin_mm: DEFAULT_MARGIN_MM,
            png_render_mode: RenderMode::CamXRay,
            png_sizing_mode: PngSizingMode::Dpi,
            dpi: 300,
            pixel_width: 1920,
            pixel_height: 1080,
            lock_aspect: true,
            png_bg: ExportBgChoice::CanvasTheme,
            custom_bg_rgb: [32, 36, 44],
            svg_bg: ExportBgChoice::Transparent,
            svg_flatten_polarity: false,
            svg_hairline_mm: DEFAULT_HAIRLINE_MM,
            svg_include_hidden: false,
            needs_pixel_seed: true,
        }
    }
}

impl ExportDialogState {
    /// Open the dialog on `format`, syncing the PNG render mode from the active viewport.
    pub fn open_for(&mut self, format: ExportFormat, active_mode: RenderMode, in_diff_mode: bool) {
        self.open = true;
        self.format = format;
        self.png_render_mode = if in_diff_mode {
            RenderMode::Diff
        } else {
            match active_mode {
                RenderMode::Realistic2D => RenderMode::Realistic2D,
                RenderMode::CamXRay | RenderMode::Diff => RenderMode::CamXRay,
            }
        };
        self.needs_pixel_seed = true;
    }
}

/// Read-only board & viewport context passed into [`show_export_dialog`].
pub struct ExportDialogContext<'a> {
    pub board: &'a Board,
    pub layer_displays: &'a [LayerDisplay],
    pub full_board_bbox: Option<BBoxNm>,
    pub viewport_region: ExportRegion,
    pub canvas_theme_rgb: [u8; 3],
    pub realistic_style: RealisticStyle,
    pub flipped_x: bool,
    pub in_diff_mode: bool,
    pub units: &'a UnitsConfig,
}

/// Action returned when the user confirms an export in the dialog.
#[derive(Debug, Clone)]
pub enum ExportDialogAction {
    ExportPng(PngExportOptions),
    ExportSvg(SvgExportOptions),
}

/// Render the compact (`440 px` wide) in-window Export dialog modal.
pub fn show_export_dialog(
    ctx: &egui::Context,
    state: &mut ExportDialogState,
    dctx: &ExportDialogContext<'_>,
) -> Option<ExportDialogAction> {
    if !state.open {
        return None;
    }

    let mut action: Option<ExportDialogAction> = None;
    let mut cancel_clicked = false;
    let mut export_clicked = false;

    let modal = app_modal(ctx, egui::Id::unique("export_dialog_modal")).show(ctx, |ui| {
        ui.set_width(448.0);
        let dark = ui.visuals().dark_mode;
        let sec = secondary_text_color(dark);

        // Header
        ui.horizontal(|ui| {
            ui.heading("Export");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add(egui::Button::new("×").frame(false))
                    .on_hover_cursor(CursorIcon::PointingHand)
                    .on_hover_text("Close (Esc)")
                    .clicked()
                {
                    cancel_clicked = true;
                }
                ui.add_space(4.0);
                ui.colored_label(sec, &dctx.board.name);
            });
        });
        ui.add_space(6.0);

        // Format switcher (segmented toggle)
        segmented_toggle(
            ui,
            &mut state.format,
            &[
                (ExportFormat::Png, "PNG (Raster)"),
                (ExportFormat::Svg, "SVG (Vector)"),
            ],
        );
        ui.add_space(10.0);

        let region = resolve_export_region(state, dctx.viewport_region);
        let region_dims_nm = resolve_region_dims_nm(region, dctx.full_board_bbox);
        let can_export = match state.format {
            ExportFormat::Png => region_dims_nm.is_some(),
            ExportFormat::Svg => {
                !dctx.in_diff_mode
                    && match state.region {
                        ExportRegionKind::FullBoard => svg_has_exportable_bounds(
                            dctx.board,
                            dctx.layer_displays,
                            state.svg_include_hidden,
                        ),
                        ExportRegionKind::CurrentViewport => region_dims_nm.is_some(),
                    }
            }
        };

        if state.format == ExportFormat::Svg && dctx.in_diff_mode {
            let amber = warning_amber(dark);
            let bg = if dark {
                Color32::from_rgba_unmultiplied(255, 195, 80, 26)
            } else {
                Color32::from_rgba_unmultiplied(217, 119, 6, 24)
            };
            egui::Frame::NONE
                .fill(bg)
                .stroke(Stroke::new(1.0, amber.gamma_multiply(0.55)))
                .corner_radius(CornerRadius::same(4))
                .inner_margin(Margin::symmetric(10, 8))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.colored_label(
                        amber,
                        "SVG export is available for single boards; exit Diff Mode or use PNG export for Revision Diff.",
                    );
                });
            ui.add_space(8.0);
        }

        // Unified 2-column left-label form grid shared by Region + PNG/SVG options
        egui::Grid::new("export_form_grid")
            .num_columns(2)
            .min_col_width(104.0)
            .spacing([14.0, 8.0])
            .show(ui, |ui| {
                ui.colored_label(sec, "Region");
                ui.horizontal(|ui| {
                    ui.radio_value(&mut state.region, ExportRegionKind::FullBoard, "Full Board");
                    ui.add_space(8.0);
                    ui.radio_value(
                        &mut state.region,
                        ExportRegionKind::CurrentViewport,
                        "Current Viewport",
                    );
                });
                ui.end_row();

                if state.region == ExportRegionKind::FullBoard {
                    ui.colored_label(sec, "Margin");
                    let mut margin_disp = mm_to_unit(state.margin_mm, dctx.units.primary);
                    let (max_val, step, decimals) = match dctx.units.primary {
                        DisplayUnit::Mm => (100.0, 0.5, 2),
                        DisplayUnit::Mil => (4000.0, 10.0, 1),
                        DisplayUnit::Inch => (4.0, 0.05, 3),
                    };
                    if ui
                        .add(
                            egui::DragValue::new(&mut margin_disp)
                                .range(0.0..=max_val)
                                .speed(step)
                                .fixed_decimals(decimals)
                                .suffix(format!(" {}", dctx.units.suffix())),
                        )
                        .changed()
                    {
                        state.margin_mm =
                            unit_to_mm(margin_disp, dctx.units.primary).clamp(0.0, 100.0);
                    }
                    ui.end_row();
                }

                match state.format {
                    ExportFormat::Png => {
                        if state.needs_pixel_seed {
                            let seed_opts = PngExportOptions {
                                region,
                                sizing: PngSizing::Dpi(state.dpi.clamp(MIN_DPI, MAX_DPI)),
                                background: state
                                    .png_bg
                                    .resolve(dctx.canvas_theme_rgb, state.custom_bg_rgb),
                                render_mode: state.png_render_mode,
                                realistic_style: dctx.realistic_style,
                                flipped_x: dctx.flipped_x,
                            };
                            if let Ok(layout) =
                                compute_png_export_layout(dctx.full_board_bbox, &seed_opts)
                            {
                                state.pixel_width = layout.width.clamp(1, MAX_EXPORT_DIM);
                                state.pixel_height = layout.height.clamp(1, MAX_EXPORT_DIM);
                                state.needs_pixel_seed = false;
                            }
                        }
                        show_png_grid_rows(ui, state, dctx, region, region_dims_nm, sec);
                    }
                    ExportFormat::Svg => {
                        show_svg_grid_rows(ui, state, dctx, sec);
                    }
                }
            });

        ui.add_space(10.0);
        match state.format {
            ExportFormat::Png => {
                show_png_summary_bar(ui, state, dctx, region, region_dims_nm, dark);
            }
            ExportFormat::Svg => {
                show_svg_summary_bar(ui, state, dctx, region_dims_nm, can_export, dark);
            }
        }

        ui.add_space(10.0);
        ui.separator();
        ui.add_space(6.0);

        // Action row
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let btn_resp = ui.add_enabled_ui(can_export, |ui| primary_button(ui, "Export..."));
                if btn_resp.inner.clicked() {
                    export_clicked = true;
                }
                if ui.button("Cancel").clicked() {
                    cancel_clicked = true;
                }
            });
        });

        if export_clicked && can_export {
            action = Some(match state.format {
                ExportFormat::Png => {
                    let sizing = match state.png_sizing_mode {
                        PngSizingMode::Dpi => PngSizing::Dpi(state.dpi.clamp(MIN_DPI, MAX_DPI)),
                        PngSizingMode::Pixels => PngSizing::ExactPixels {
                            width: state.pixel_width.clamp(1, MAX_EXPORT_DIM),
                            height: state.pixel_height.clamp(1, MAX_EXPORT_DIM),
                        },
                    };
                    let render_mode = if dctx.in_diff_mode {
                        RenderMode::Diff
                    } else {
                        state.png_render_mode
                    };
                    ExportDialogAction::ExportPng(PngExportOptions {
                        region,
                        sizing,
                        background: state
                            .png_bg
                            .resolve(dctx.canvas_theme_rgb, state.custom_bg_rgb),
                        render_mode,
                        realistic_style: dctx.realistic_style,
                        flipped_x: dctx.flipped_x,
                    })
                }
                ExportFormat::Svg => ExportDialogAction::ExportSvg(SvgExportOptions {
                    region,
                    background: state
                        .svg_bg
                        .resolve(dctx.canvas_theme_rgb, state.custom_bg_rgb),
                    flipped_x: dctx.flipped_x,
                    hairline_width_mm: state.svg_hairline_mm.clamp(0.0, 5.0),
                    flatten_polarity: state.svg_flatten_polarity,
                    arc_tolerance_nm: 1_000,
                    include_hidden_layers: state.svg_include_hidden,
                }),
            });
        }
    });

    if cancel_clicked || modal.should_close() {
        state.open = false;
        return None;
    }
    action
}

fn show_png_grid_rows(
    ui: &mut Ui,
    state: &mut ExportDialogState,
    dctx: &ExportDialogContext<'_>,
    region: ExportRegion,
    region_dims_nm: Option<(f64, f64)>,
    sec: Color32,
) {
    ui.colored_label(sec, "Render Mode");
    if dctx.in_diff_mode {
        ui.strong("Revision Diff");
    } else {
        ui.horizontal(|ui| {
            ui.radio_value(&mut state.png_render_mode, RenderMode::CamXRay, "CAM X-Ray");
            ui.radio_value(
                &mut state.png_render_mode,
                RenderMode::Realistic2D,
                "Realistic 2D",
            );
        });
    }
    ui.end_row();

    ui.colored_label(sec, "Resolution");
    let prev_mode = state.png_sizing_mode;
    ui.horizontal(|ui| {
        ui.radio_value(&mut state.png_sizing_mode, PngSizingMode::Dpi, "DPI");
        ui.radio_value(&mut state.png_sizing_mode, PngSizingMode::Pixels, "Pixels");
    });
    if prev_mode != state.png_sizing_mode && state.png_sizing_mode == PngSizingMode::Pixels {
        let seed_opts = PngExportOptions {
            region,
            sizing: PngSizing::Dpi(state.dpi.clamp(MIN_DPI, MAX_DPI)),
            background: state
                .png_bg
                .resolve(dctx.canvas_theme_rgb, state.custom_bg_rgb),
            render_mode: state.png_render_mode,
            realistic_style: dctx.realistic_style,
            flipped_x: dctx.flipped_x,
        };
        if let Ok(layout) = compute_png_export_layout(dctx.full_board_bbox, &seed_opts) {
            state.pixel_width = layout.width.clamp(1, MAX_EXPORT_DIM);
            state.pixel_height = layout.height.clamp(1, MAX_EXPORT_DIM);
        }
    }
    ui.end_row();

    // Sizing detail row
    ui.label("");
    match state.png_sizing_mode {
        PngSizingMode::Dpi => {
            ui.vertical(|ui| {
                ui.horizontal(|ui| {
                    for preset in DPI_PRESETS {
                        let selected = state.dpi == preset;
                        if ui
                            .add(egui::Button::selectable(selected, format!("{preset}")))
                            .on_hover_cursor(CursorIcon::PointingHand)
                            .clicked()
                        {
                            state.dpi = preset;
                        }
                    }
                });
                ui.horizontal(|ui| {
                    ui.add(
                        egui::DragValue::new(&mut state.dpi)
                            .range(MIN_DPI..=MAX_DPI)
                            .speed(10.0)
                            .suffix(" DPI"),
                    );
                    state.dpi = state.dpi.clamp(MIN_DPI, MAX_DPI);
                });
            });
        }
        PngSizingMode::Pixels => {
            let aspect = region_dims_nm
                .map(|(w, h)| (w / h.max(1.0)).max(1e-6))
                .unwrap_or_else(|| {
                    f64::from(state.pixel_width.max(1)) / f64::from(state.pixel_height.max(1))
                });
            ui.vertical(|ui| {
                ui.horizontal(|ui| {
                    let w_resp = ui.add(
                        egui::DragValue::new(&mut state.pixel_width)
                            .range(1..=MAX_EXPORT_DIM)
                            .speed(16.0)
                            .suffix(" px"),
                    );
                    ui.colored_label(sec, "×");
                    let h_resp = ui.add(
                        egui::DragValue::new(&mut state.pixel_height)
                            .range(1..=MAX_EXPORT_DIM)
                            .speed(16.0)
                            .suffix(" px"),
                    );
                    if w_resp.changed() && state.lock_aspect {
                        state.pixel_height = ((f64::from(state.pixel_width) / aspect)
                            .round()
                            .clamp(1.0, f64::from(MAX_EXPORT_DIM)))
                            as u32;
                    } else if h_resp.changed() && state.lock_aspect {
                        state.pixel_width = ((f64::from(state.pixel_height) * aspect)
                            .round()
                            .clamp(1.0, f64::from(MAX_EXPORT_DIM)))
                            as u32;
                    }
                });
                ui.checkbox(&mut state.lock_aspect, "Lock aspect ratio");
            });
        }
    }
    ui.end_row();

    ui.colored_label(sec, "Background");
    ui.horizontal(|ui| {
        egui::ComboBox::from_id_salt("export_png_bg")
            .selected_text(state.png_bg.label())
            .width(140.0)
            .show_ui(ui, |ui| {
                for choice in ExportBgChoice::PNG_ALL {
                    ui.selectable_value(&mut state.png_bg, choice, choice.label());
                }
            });
        if state.png_bg == ExportBgChoice::Custom {
            ui.color_edit_button_srgb(&mut state.custom_bg_rgb);
        }
    });
    ui.end_row();
}

fn show_png_summary_bar(
    ui: &mut Ui,
    state: &ExportDialogState,
    dctx: &ExportDialogContext<'_>,
    region: ExportRegion,
    region_dims_nm: Option<(f64, f64)>,
    dark: bool,
) {
    let preview_opts = PngExportOptions {
        region,
        sizing: match state.png_sizing_mode {
            PngSizingMode::Dpi => PngSizing::Dpi(state.dpi.clamp(MIN_DPI, MAX_DPI)),
            PngSizingMode::Pixels => PngSizing::ExactPixels {
                width: state.pixel_width.clamp(1, MAX_EXPORT_DIM),
                height: state.pixel_height.clamp(1, MAX_EXPORT_DIM),
            },
        },
        background: state
            .png_bg
            .resolve(dctx.canvas_theme_rgb, state.custom_bg_rgb),
        render_mode: if dctx.in_diff_mode {
            RenderMode::Diff
        } else {
            state.png_render_mode
        },
        realistic_style: dctx.realistic_style,
        flipped_x: dctx.flipped_x,
    };

    let pill_bg = if dark {
        ui.visuals().extreme_bg_color
    } else {
        Color32::from_rgb(242, 244, 247)
    };
    let pill_stroke = ui.visuals().widgets.noninteractive.bg_stroke;

    egui::Frame::NONE
        .fill(pill_bg)
        .stroke(pill_stroke)
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::symmetric(10, 6))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            match (
                compute_png_export_layout(dctx.full_board_bbox, &preview_opts),
                region_dims_nm,
            ) {
                (Ok(layout), Some((w_nm, h_nm))) => {
                    let pixels = u64::from(layout.width) * u64::from(layout.height);
                    let mb = (pixels * 4) as f64 / (1024.0 * 1024.0);
                    let w_u = mm_to_unit(w_nm / MM_NM as f64, dctx.units.primary);
                    let h_u = mm_to_unit(h_nm / MM_NM as f64, dctx.units.primary);
                    let dim_dec = match dctx.units.primary {
                        DisplayUnit::Mm => 1,
                        DisplayUnit::Mil => 1,
                        DisplayUnit::Inch => 3,
                    };
                    let summary = format!(
                        "{} × {} px  ·  {:.dim_dec$} × {:.dim_dec$} {}  ·  ~{:.1} MB RGBA",
                        fmt_commas(u64::from(layout.width)),
                        fmt_commas(u64::from(layout.height)),
                        w_u,
                        h_u,
                        dctx.units.suffix(),
                        mb,
                    );
                    ui.monospace(summary);

                    if pixels > HIGH_MEM_PIXEL_THRESHOLD {
                        ui.add_space(4.0);
                        let amber = warning_amber(dark);
                        let badge_bg = if dark {
                            Color32::from_rgba_unmultiplied(255, 195, 80, 28)
                        } else {
                            Color32::from_rgba_unmultiplied(217, 119, 6, 26)
                        };
                        egui::Frame::NONE
                            .fill(badge_bg)
                            .stroke(Stroke::new(1.0, amber.gamma_multiply(0.55)))
                            .corner_radius(CornerRadius::same(3))
                            .inner_margin(Margin::symmetric(6, 2))
                            .show(ui, |ui| {
                                ui.colored_label(
                                    amber,
                                    "Large export (> 64 MP): rendering will be tiled and may use significant memory.",
                                );
                            });
                    }
                }
                _ => {
                    ui.colored_label(
                        warning_amber(dark),
                        "No visible board bounds available for this region.",
                    );
                }
            }
        });
}

fn show_svg_grid_rows(
    ui: &mut Ui,
    state: &mut ExportDialogState,
    dctx: &ExportDialogContext<'_>,
    sec: Color32,
) {
    let enabled = !dctx.in_diff_mode;

    ui.add_enabled_ui(enabled, |ui| {
        ui.colored_label(sec, "Background");
    });
    ui.add_enabled_ui(enabled, |ui| {
        egui::ComboBox::from_id_salt("export_svg_bg")
            .selected_text(state.svg_bg.label())
            .width(140.0)
            .show_ui(ui, |ui| {
                for choice in ExportBgChoice::SVG_ALL {
                    ui.selectable_value(&mut state.svg_bg, choice, choice.label());
                }
            })
            .response
            .on_hover_text(
                "Choose Transparent for editable vector layers, or a preset solid fill; custom solid backgrounds are available in PNG export",
            );
    });
    ui.end_row();

    ui.add_enabled_ui(enabled, |ui| {
        ui.vertical(|ui| {
            ui.add_space(2.0);
            ui.colored_label(sec, "Vector Output");
        });
    });
    ui.add_enabled_ui(enabled, |ui| {
        ui.vertical(|ui| {
            ui.radio_value(
                &mut state.svg_flatten_polarity,
                false,
                "Native SVG + Masks (smaller, editable)",
            );
            ui.radio_value(
                &mut state.svg_flatten_polarity,
                true,
                "Flatten Polygons (CAD / laser compatible)",
            );
        });
    });
    ui.end_row();

    ui.add_enabled_ui(enabled, |ui| {
        ui.colored_label(sec, "Hairline Width");
    });
    ui.add_enabled_ui(enabled, |ui| {
        let mut hw_disp = mm_to_unit(state.svg_hairline_mm, dctx.units.primary);
        let (max_val, step, decimals) = match dctx.units.primary {
            DisplayUnit::Mm => (5.0, 0.01, 2),
            DisplayUnit::Mil => (200.0, 0.5, 2),
            DisplayUnit::Inch => (0.2, 0.001, 4),
        };
        if ui
            .add(
                egui::DragValue::new(&mut hw_disp)
                    .range(0.0..=max_val)
                    .speed(step)
                    .fixed_decimals(decimals)
                    .suffix(format!(" {}", dctx.units.suffix())),
            )
            .changed()
        {
            state.svg_hairline_mm = unit_to_mm(hw_disp, dctx.units.primary).clamp(0.0, 5.0);
        }
    });
    ui.end_row();

    ui.label("");
    ui.add_enabled_ui(enabled, |ui| {
        ui.checkbox(&mut state.svg_include_hidden, "Include hidden layers");
    });
    ui.end_row();
}

fn show_svg_summary_bar(
    ui: &mut Ui,
    state: &ExportDialogState,
    dctx: &ExportDialogContext<'_>,
    region_dims_nm: Option<(f64, f64)>,
    can_export: bool,
    dark: bool,
) {
    let pill_bg = if dark {
        ui.visuals().extreme_bg_color
    } else {
        Color32::from_rgb(242, 244, 247)
    };
    let pill_stroke = ui.visuals().widgets.noninteractive.bg_stroke;

    let layer_count = if state.svg_include_hidden {
        dctx.board.layers.len()
    } else {
        dctx.board
            .layers
            .iter()
            .enumerate()
            .filter(|(i, l)| {
                dctx.layer_displays
                    .get(*i)
                    .map_or(l.display.visible, |d| d.visible)
            })
            .count()
    };
    let layer_word = if layer_count == 1 { "layer" } else { "layers" };
    let layer_scope = if state.svg_include_hidden {
        "total"
    } else {
        "visible"
    };

    egui::Frame::NONE
        .fill(pill_bg)
        .stroke(pill_stroke)
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::symmetric(10, 6))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            if let Some((w_nm, h_nm)) = region_dims_nm
                && (can_export || dctx.in_diff_mode)
            {
                let w_u = mm_to_unit(w_nm / MM_NM as f64, dctx.units.primary);
                let h_u = mm_to_unit(h_nm / MM_NM as f64, dctx.units.primary);
                let dim_dec = match dctx.units.primary {
                    DisplayUnit::Mm => 1,
                    DisplayUnit::Mil => 1,
                    DisplayUnit::Inch => 3,
                };
                let summary = format!(
                    "{:.dim_dec$} × {:.dim_dec$} {}  ·  {} {} {}",
                    w_u,
                    h_u,
                    dctx.units.suffix(),
                    layer_count,
                    layer_scope,
                    layer_word,
                );
                ui.monospace(summary);
            } else {
                ui.colored_label(
                    warning_amber(dark),
                    "No visible board bounds available for this region.",
                );
            }
        });
}

fn segmented_toggle<T: Copy + PartialEq>(ui: &mut Ui, current: &mut T, items: &[(T, &str)]) {
    let dark = ui.visuals().dark_mode;
    let total_w = ui.available_width();
    let count = items.len().max(1) as f32;
    let spacing = 4.0;
    let btn_w = ((total_w - spacing * (count - 1.0)) / count).max(60.0);

    let active_fill = if dark {
        Color32::from_rgba_unmultiplied(64, 132, 224, 56)
    } else {
        Color32::from_rgba_unmultiplied(24, 100, 198, 28)
    };
    let active_stroke = if dark {
        Color32::from_rgb(90, 155, 240)
    } else {
        Color32::from_rgb(24, 100, 198)
    };

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = spacing;
        for &(val, label) in items {
            let selected = *current == val;
            let resp = ui
                .scope(|ui| {
                    let w = &mut ui.style_mut().visuals.widgets;
                    w.hovered.expansion = 0.0;
                    w.active.expansion = 0.0;
                    if selected {
                        w.inactive.weak_bg_fill = active_fill;
                        w.inactive.bg_fill = active_fill;
                        w.inactive.bg_stroke = Stroke::new(1.0, active_stroke);
                        w.hovered.weak_bg_fill = active_fill;
                        w.hovered.bg_fill = active_fill;
                        w.hovered.bg_stroke = Stroke::new(1.0, active_stroke);
                        w.active.weak_bg_fill = active_fill;
                        w.active.bg_fill = active_fill;
                        w.active.bg_stroke = Stroke::new(1.0, active_stroke);
                    }
                    let text = if selected {
                        egui::RichText::new(label).strong()
                    } else {
                        egui::RichText::new(label)
                    };
                    ui.add(egui::Button::new(text).min_size(Vec2::new(btn_w, 26.0)))
                })
                .inner
                .on_hover_cursor(CursorIcon::PointingHand);
            if resp.clicked() {
                *current = val;
            }
        }
    });
}

fn resolve_export_region(state: &ExportDialogState, viewport_region: ExportRegion) -> ExportRegion {
    match state.region {
        ExportRegionKind::FullBoard => ExportRegion::FullBoard {
            margin_mm: state.margin_mm.max(0.0),
        },
        ExportRegionKind::CurrentViewport => viewport_region,
    }
}

fn resolve_region_dims_nm(region: ExportRegion, board_bbox: Option<BBoxNm>) -> Option<(f64, f64)> {
    match region {
        ExportRegion::FullBoard { margin_mm } => {
            let bbox = board_bbox?;
            let margin_nm = if margin_mm.is_finite() {
                margin_mm.max(0.0) * MM_NM as f64
            } else {
                0.0
            };
            let w = (bbox.max.x as f64 - bbox.min.x as f64).max(1.0) + 2.0 * margin_nm;
            let h = (bbox.max.y as f64 - bbox.min.y as f64).max(1.0) + 2.0 * margin_nm;
            Some((w, h))
        }
        ExportRegion::CurrentViewport {
            width_nm,
            height_nm,
            ..
        } => {
            if width_nm.is_finite() && height_nm.is_finite() && width_nm > 0.0 && height_nm > 0.0 {
                Some((width_nm, height_nm))
            } else {
                None
            }
        }
    }
}

fn svg_has_exportable_bounds(
    board: &Board,
    layer_displays: &[LayerDisplay],
    include_hidden: bool,
) -> bool {
    if board
        .profile
        .as_ref()
        .is_some_and(|p| !p.outer.segments.is_empty())
    {
        return true;
    }
    board.layers.iter().enumerate().any(|(i, layer)| {
        let vis = layer_displays
            .get(i)
            .map_or(layer.display.visible, |d| d.visible);
        (include_hidden || vis) && layer.bbox.is_some()
    })
}

fn mm_to_unit(mm: f64, unit: DisplayUnit) -> f64 {
    match unit {
        DisplayUnit::Mm => mm,
        DisplayUnit::Mil => mm / MM_PER_MIL,
        DisplayUnit::Inch => mm / MM_PER_INCH,
    }
}

fn unit_to_mm(val: f64, unit: DisplayUnit) -> f64 {
    match unit {
        DisplayUnit::Mm => val,
        DisplayUnit::Mil => val * MM_PER_MIL,
        DisplayUnit::Inch => val * MM_PER_INCH,
    }
}

fn fmt_commas(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}
