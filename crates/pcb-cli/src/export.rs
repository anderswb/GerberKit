//! `pcb-cli export` subcommand: headless PNG (`HeadlessRenderer`) and 1:1 SVG (`export_board_svg`).

use std::fs;
use std::io::{self, Write};
use std::path::Path;

use pcb_ir::{Board, CopperSide, LayerDisplay, LayerRole, LayerSpan, MM_NM, Side};
use pcb_render::{
    ExportBackground, ExportRegion, HeadlessRenderer, MAX_EXPORT_DIM, PngExportOptions, PngSizing,
    RealisticStyle, RenderMode, SvgExportOptions, board_export_bbox, export_board_svg,
    save_png_with_dpi,
};

use crate::cli::{ExportArgs, ExportBg, ExportFormat, ExportMode, ExportSide};
use crate::{CliError, EXIT_PASS, apply_profile_override, load_board, write_output};

const DEFAULT_EXPORT_DPI: u32 = 300;
const DEFAULT_MARGIN_MM: f64 = 1.0;

/// Execute `pcb-cli export <INPUT>...` and write the resulting SVG or PNG.
pub fn run_export(args: &ExportArgs) -> Result<u8, CliError> {
    let format = resolve_export_format(args.format, args.output.as_deref())?;

    if format == ExportFormat::Png && args.output.is_none() {
        return Err(CliError::InvalidArgs(String::from(
            "--output <path.png> is required when exporting binary PNG images",
        )));
    }

    let mut board = load_board(&args.input)?;
    if let Some(ref profile_path) = args.profile_from {
        apply_profile_override(&mut board, profile_path)?;
    }
    let background = map_background(args.bg);
    let flipped_x = args.side == ExportSide::Bottom;
    let layer_displays = displays_for_side(&board, args.side, args.mode);

    match format {
        ExportFormat::Svg => {
            if args.mode == ExportMode::Realistic {
                let _ = writeln!(
                    io::stderr(),
                    "note: --mode realistic applies to raster PNG export; exporting layered CAM vector SVG"
                );
            }
            let svg_opts = SvgExportOptions {
                region: ExportRegion::FullBoard {
                    margin_mm: DEFAULT_MARGIN_MM,
                },
                background,
                flipped_x,
                ..SvgExportOptions::default()
            };
            let mut buf: Vec<u8> = Vec::with_capacity(16 * 1024);
            export_board_svg(&board, &layer_displays, &svg_opts, &mut buf)?;
            let svg_text = String::from_utf8(buf).map_err(|e| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("invalid UTF-8 SVG: {e}"),
                )
            })?;
            write_output(args.output.as_deref(), &svg_text)?;
        }
        ExportFormat::Png => {
            let output_path = args.output.as_deref().expect("checked Some above");
            let mut view_board = board;
            for (idx, disp) in layer_displays.into_iter().enumerate() {
                if let Some(layer) = view_board.layers.get_mut(idx) {
                    layer.display = disp;
                }
            }

            let sizing = resolve_png_sizing(&view_board, args.dpi, args.width)?;
            let render_mode = match args.mode {
                ExportMode::Cam => RenderMode::CamXRay,
                ExportMode::Realistic => RenderMode::Realistic2D,
            };
            let png_opts = PngExportOptions {
                region: ExportRegion::FullBoard {
                    margin_mm: DEFAULT_MARGIN_MM,
                },
                sizing,
                background,
                render_mode,
                realistic_style: RealisticStyle::default(),
                flipped_x,
            };

            let mut renderer = HeadlessRenderer::new()?;
            let rendered = renderer.export_board_png(&view_board, &png_opts, None)?;

            if let Some(parent) = output_path.parent()
                && !parent.as_os_str().is_empty()
            {
                fs::create_dir_all(parent)?;
            }
            save_png_with_dpi(output_path, &rendered.image, rendered.dpi)?;
        }
    }

    Ok(EXIT_PASS)
}

fn resolve_export_format(
    explicit: Option<ExportFormat>,
    output_path: Option<&Path>,
) -> Result<ExportFormat, CliError> {
    if let Some(fmt) = explicit {
        return Ok(fmt);
    }
    if let Some(ext) = output_path
        .and_then(Path::extension)
        .and_then(|s| s.to_str())
    {
        if ext.eq_ignore_ascii_case("png") {
            return Ok(ExportFormat::Png);
        }
        if ext.eq_ignore_ascii_case("svg") {
            return Ok(ExportFormat::Svg);
        }
    }
    Err(CliError::InvalidArgs(String::from(
        "could not infer export format; pass --format <png|svg> or an --output path ending in .png / .svg",
    )))
}

fn map_background(bg: ExportBg) -> ExportBackground {
    match bg {
        ExportBg::Dark => ExportBackground::Solid([15, 18, 24]),
        ExportBg::Light => ExportBackground::Solid([248, 250, 252]),
        ExportBg::Transparent => ExportBackground::Transparent,
    }
}

fn resolve_png_sizing(
    board: &Board,
    dpi: Option<f32>,
    width: Option<u32>,
) -> Result<PngSizing, CliError> {
    if let Some(w) = width {
        if w == 0 || w > MAX_EXPORT_DIM {
            return Err(CliError::InvalidArgs(format!(
                "--width must be between 1 and {MAX_EXPORT_DIM} pixels (got {w})"
            )));
        }
        let bbox = board_export_bbox(board).ok_or_else(|| {
            CliError::InvalidArgs(String::from("board has no geometry bounds to export"))
        })?;
        let margin_nm = DEFAULT_MARGIN_MM * MM_NM as f64;
        let world_w = (bbox.width() as f64).max(1.0) + 2.0 * margin_nm;
        let world_h = (bbox.height() as f64).max(1.0) + 2.0 * margin_nm;
        let aspect = (world_h / world_w).clamp(1e-3, 1e3);
        let h = ((f64::from(w) * aspect).round() as u32).clamp(1, MAX_EXPORT_DIM);
        return Ok(PngSizing::ExactPixels {
            width: w,
            height: h,
        });
    }

    if let Some(d) = dpi {
        if !d.is_finite() || !(72.0..=2400.0).contains(&d) {
            return Err(CliError::InvalidArgs(format!(
                "--dpi must be finite and between 72 and 2400 (got {d})"
            )));
        }
        return Ok(PngSizing::Dpi(d.round() as u32));
    }

    Ok(PngSizing::Dpi(DEFAULT_EXPORT_DPI))
}

fn displays_for_side(board: &Board, side: ExportSide, mode: ExportMode) -> Vec<LayerDisplay> {
    let max_copper = board
        .layers
        .iter()
        .filter_map(|l| match l.role {
            LayerRole::Copper { index, .. } => Some(index),
            _ => None,
        })
        .max()
        .or_else(|| board.specs.as_ref().and_then(|s| s.copper_layer_count))
        .unwrap_or(2);

    board
        .layers
        .iter()
        .map(|layer| {
            let mut disp = layer.display;
            // In Realistic2D mode, `prepare_realistic_frame` automatically selects outer layers
            // for the viewed side based on `flipped_x`, so keep layers enabled.
            if mode == ExportMode::Realistic || side == ExportSide::All {
                return disp;
            }
            let target_side = match side {
                ExportSide::Top => Side::Top,
                ExportSide::Bottom => Side::Bottom,
                ExportSide::All => unreachable!(),
            };
            let target_copper = match target_side {
                Side::Top => CopperSide::Top,
                Side::Bottom => CopperSide::Bottom,
            };

            let keep = match layer.role {
                LayerRole::Copper { side: cs, .. } => cs == target_copper,
                LayerRole::SolderMask { side: s, .. }
                | LayerRole::Silkscreen { side: s, .. }
                | LayerRole::Paste { side: s }
                | LayerRole::Component { side: s, .. } => s == target_side,
                LayerRole::Outline { .. } | LayerRole::Cutout | LayerRole::KeepOut => true,
                LayerRole::VScore { side: vs } => vs.is_none_or(|s| s == target_side),
                LayerRole::Drill { span, .. } => drill_touches_side(span, target_side, max_copper),
                LayerRole::Drawing(_) | LayerRole::Unknown => false,
            };
            if !keep {
                disp.visible = false;
            }
            disp
        })
        .collect()
}

fn drill_touches_side(span: LayerSpan, side: Side, max_copper: u16) -> bool {
    match span {
        LayerSpan::ThroughHole => true,
        LayerSpan::Blind { from, to } | LayerSpan::Backdrill { from, to } => {
            let lo = from.min(to);
            let hi = from.max(to);
            match side {
                Side::Top => lo <= 1,
                Side::Bottom => hi >= max_copper,
            }
        }
        LayerSpan::Buried { .. } => false,
    }
}
