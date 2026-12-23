//! Pure-Rust SVG 1.1 vector exporter for PCB boards (`pcb-render`).
//!
//! Exports a [`Board`] at exact 1:1 millimeter physical scale using either:
//! - **Native primitive mode** (`flatten_polarity == false`): emits reusable `<defs>` apertures,
//!   `<use>` flashes, lossless `<line>`/`<path>`/`<circle>` primitives, and SVG `<mask>` layers
//!   for mixed `Dark`/`Clear` polarity, `inverted`, and negative plane / solder mask film layers.
//! - **Flattened polygon mode** (`flatten_polarity == true`): boolean-resolves each layer via
//!   `pcb_geom::flatten_layer` into flat `fill-rule="evenodd"` `<path>` polygons for maximum
//!   compatibility with CAD/laser tools that ignore SVG `<mask>`.

use std::fmt::Write as _;
use std::io::{self, Write};

use pcb_ir::{
    BBoxNm, Board, FilePolarity, Layer, LayerDisplay, LayerRole, MM_NM, PointNm, Polarity,
};

use crate::headless::{ExportBackground, ExportRegion, board_export_bbox};

/// Maximum `%AB%` / `%SR%` recursion depth to guard against cyclic inputs.
mod apertures;
mod layers;
mod path_fmt;
mod primitives;
#[cfg(test)]
mod tests;

use layers::{emit_flattened_layer, emit_native_layer};
use path_fmt::{escape_xml, push_hex_color, push_num, role_label, slugify};

const MAX_BLOCK_DEPTH: usize = 16;

/// Configuration for pure-Rust vector SVG export.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SvgExportOptions {
    pub region: ExportRegion,
    pub background: ExportBackground,
    /// Mirror horizontally (matches `Flip View (V)`).
    pub flipped_x: bool,
    /// Stroke width in mm for cosmetic 0-width features (`Outline`, `Cutout`, `KeepOut`,
    /// `Component`, `VScore`). Default: `0.1` mm.
    pub hairline_width_mm: f64,
    /// When `false` (default), emit native SVG primitives and use SVG `<mask>` for
    /// mixed `Dark`/`Clear` polarity, `inverted`, and `render_mask_film` layers.
    /// When `true`, boolean-resolve each layer via `pcb_geom::flatten_layer` into flat
    /// `fill-rule="evenodd"` polygons (maximum compatibility with CAD/laser tools that
    /// ignore SVG `<mask>`).
    pub flatten_polarity: bool,
    /// Arc chord tolerance in nanometers when `flatten_polarity == true` (default: `1_000` nm = 1 µm).
    pub arc_tolerance_nm: i64,
    /// Whether to include hidden layers (exported with `display="none"`). Default: `false`.
    pub include_hidden_layers: bool,
}

impl Default for SvgExportOptions {
    fn default() -> Self {
        Self {
            region: ExportRegion::FullBoard { margin_mm: 1.0 },
            background: ExportBackground::Transparent,
            flipped_x: false,
            hairline_width_mm: 0.1,
            flatten_polarity: false,
            arc_tolerance_nm: 1_000,
            include_hidden_layers: false,
        }
    }
}

/// World-to-SVG coordinate mapper in exact 1:1 millimeters.
#[derive(Debug, Clone, Copy)]
struct SvgViewport {
    min_x: f64,
    min_y: f64,
    max_x: f64,
    max_y: f64,
    width_mm: f64,
    height_mm: f64,
    flipped_x: bool,
}

impl SvgViewport {
    fn from_region(
        board: &Board,
        layer_displays: &[LayerDisplay],
        options: &SvgExportOptions,
    ) -> io::Result<Self> {
        let (min_x, min_y, max_x, max_y) = match options.region {
            ExportRegion::FullBoard { margin_mm } => {
                let bbox =
                    resolve_svg_export_bbox(board, layer_displays, options.include_hidden_layers)
                        .ok_or_else(|| {
                        io::Error::new(
                            io::ErrorKind::InvalidInput,
                            "export region is empty: no board profile or layer bounds",
                        )
                    })?;
                let margin_nm = if margin_mm.is_finite() {
                    margin_mm.max(0.0) * MM_NM as f64
                } else {
                    0.0
                };
                let cx = (bbox.min.x as f64 + bbox.max.x as f64) * 0.5;
                let cy = (bbox.min.y as f64 + bbox.max.y as f64) * 0.5;
                let w = (bbox.max.x as f64 - bbox.min.x as f64).max(1.0) + 2.0 * margin_nm;
                let h = (bbox.max.y as f64 - bbox.min.y as f64).max(1.0) + 2.0 * margin_nm;
                (cx - w * 0.5, cy - h * 0.5, cx + w * 0.5, cy + h * 0.5)
            }
            ExportRegion::CurrentViewport {
                center_x_nm,
                center_y_nm,
                width_nm,
                height_nm,
            } => {
                if !center_x_nm.is_finite()
                    || !center_y_nm.is_finite()
                    || !width_nm.is_finite()
                    || !height_nm.is_finite()
                    || width_nm <= 0.0
                    || height_nm <= 0.0
                {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "viewport dimensions must be finite and positive",
                    ));
                }
                (
                    center_x_nm - width_nm * 0.5,
                    center_y_nm - height_nm * 0.5,
                    center_x_nm + width_nm * 0.5,
                    center_y_nm + height_nm * 0.5,
                )
            }
        };

        Ok(Self {
            min_x,
            min_y,
            max_x,
            max_y,
            width_mm: (max_x - min_x) * 1e-6,
            height_mm: (max_y - min_y) * 1e-6,
            flipped_x: options.flipped_x,
        })
    }

    #[inline]
    fn x_mm(&self, x_nm: f64) -> f64 {
        if self.flipped_x {
            (self.max_x - x_nm) * 1e-6
        } else {
            (x_nm - self.min_x) * 1e-6
        }
    }

    #[inline]
    fn y_mm(&self, y_nm: f64) -> f64 {
        (self.max_y - y_nm) * 1e-6
    }

    #[inline]
    fn region_bbox_nm(&self) -> BBoxNm {
        BBoxNm::new(
            PointNm::new(self.min_x.floor() as i64, self.min_y.floor() as i64),
            PointNm::new(self.max_x.ceil() as i64, self.max_y.ceil() as i64),
        )
    }
}

/// Export a [`Board`] to a standards-compliant SVG 1.1 vector document at 1:1 millimeter scale.
pub fn export_board_svg<W: Write>(
    board: &Board,
    layer_displays: &[LayerDisplay],
    options: &SvgExportOptions,
    mut writer: W,
) -> io::Result<()> {
    let vp = SvgViewport::from_region(board, layer_displays, options)?;
    let hairline_mm = if options.hairline_width_mm.is_finite() {
        options.hairline_width_mm.max(0.0)
    } else {
        0.1
    };

    let mut w_str = String::new();
    let mut h_str = String::new();
    push_num(&mut w_str, vp.width_mm);
    push_num(&mut h_str, vp.height_mm);

    let mut defs = String::new();
    let mut body = String::new();

    let _ = writeln!(
        defs,
        "    <clipPath id=\"viewport-clip\"><rect x=\"0\" y=\"0\" width=\"{w_str}\" height=\"{h_str}\"/></clipPath>"
    );

    if let ExportBackground::Solid(rgb) = options.background {
        let mut hex = String::with_capacity(7);
        push_hex_color(&mut hex, rgb);
        let _ = writeln!(
            body,
            "    <rect width=\"{w_str}\" height=\"{h_str}\" fill=\"{hex}\"/>"
        );
    }

    // Back-to-front visual order matching `cam_pass.rs` (`board.layers.iter().enumerate().rev()`).
    for (idx, layer) in board.layers.iter().enumerate().rev() {
        let disp = layer_displays.get(idx).copied().unwrap_or(layer.display);
        if !disp.visible && !options.include_hidden_layers {
            continue;
        }

        let opacity = disp.opacity.clamp(0.0, 1.0);
        let mut op_str = String::new();
        push_num(&mut op_str, f64::from(opacity));

        let mut color_hex = String::with_capacity(7);
        push_hex_color(&mut color_hex, disp.color_rgb);

        let slug = slugify(&layer.name);
        let escaped_name = escape_xml(&layer.name);
        let role = role_label(layer.role);
        let display_attr = if disp.visible {
            ""
        } else {
            " display=\"none\""
        };

        let _ = writeln!(
            body,
            "    <g id=\"layer-{idx}-{slug}\" data-name=\"{escaped_name}\" data-role=\"{role}\" opacity=\"{op_str}\"{display_attr}>"
        );

        if options.flatten_polarity {
            emit_flattened_layer(
                &mut body,
                layer,
                disp,
                board.profile.as_ref(),
                &vp,
                &color_hex,
                options.arc_tolerance_nm,
            );
        } else {
            emit_native_layer(
                &mut defs,
                &mut body,
                idx,
                layer,
                disp,
                board.profile.as_ref(),
                &vp,
                &w_str,
                &h_str,
                &color_hex,
                hairline_mm,
            );
        }

        body.push_str("    </g>\n");
    }

    writeln!(
        writer,
        "<svg xmlns=\"http://www.w3.org/2000/svg\" xmlns:xlink=\"http://www.w3.org/1999/xlink\" width=\"{w_str}mm\" height=\"{h_str}mm\" viewBox=\"0 0 {w_str} {h_str}\">"
    )?;
    writeln!(writer, "  <defs>")?;
    writer.write_all(defs.as_bytes())?;
    writeln!(writer, "  </defs>")?;
    writeln!(writer, "  <g clip-path=\"url(#viewport-clip)\">")?;
    writer.write_all(body.as_bytes())?;
    writeln!(writer, "  </g>")?;
    writeln!(writer, "</svg>")?;
    Ok(())
}

/// Resolve the export bounding box, respecting `layer_displays` visibility overrides when the
/// board has no closed outer profile.
fn resolve_svg_export_bbox(
    board: &Board,
    layer_displays: &[LayerDisplay],
    include_hidden: bool,
) -> Option<BBoxNm> {
    if board.profile.is_some()
        && let Some(bbox) = board_export_bbox(board)
    {
        return Some(bbox);
    }
    if layer_displays.is_empty()
        && let Some(bbox) = board_export_bbox(board)
    {
        return Some(bbox);
    }

    let mut visible_union: Option<BBoxNm> = None;
    let mut all_union: Option<BBoxNm> = None;
    for (idx, layer) in board.layers.iter().enumerate() {
        let Some(lb) = layer.bbox else {
            continue;
        };
        all_union = Some(match all_union {
            Some(acc) => acc.union(lb),
            None => lb,
        });
        let visible = layer_displays
            .get(idx)
            .copied()
            .unwrap_or(layer.display)
            .visible;
        if visible {
            visible_union = Some(match visible_union {
                Some(acc) => acc.union(lb),
                None => lb,
            });
        }
    }
    visible_union.or(if include_hidden { all_union } else { None })
}

/// Compute polarity inversion state matching `cam_pass.rs` (`raw_invert ^ semantic_invert ^ user_invert`).
#[inline]
fn layer_invert_state(layer: &Layer, disp: LayerDisplay) -> (bool, bool) {
    let raw_invert = layer.image_polarity == Polarity::Clear;
    let semantic_invert = match layer.role {
        LayerRole::Copper { .. } => layer.file_polarity == FilePolarity::Negative,
        LayerRole::SolderMask { .. } => {
            layer.file_polarity == FilePolarity::Negative && disp.render_mask_film
        }
        _ => false,
    };
    let effective_invert = raw_invert ^ semantic_invert ^ disp.inverted;
    let clip_to_profile = semantic_invert || disp.inverted;
    (effective_invert, clip_to_profile)
}
