use pcb_geom::arc_centerline_bbox;
use pcb_ir::{BBoxNm, Board, Contour, ContourSegment, MM_NM, PointNm};

use crate::camera::Camera2D;

use super::{
    ExportRegion, HeadlessRenderError, MAX_EXPORT_DIM, NM_PER_INCH, PngExportLayout,
    PngExportOptions, PngSizing,
};

/// Compute the world-space export bounding box for a board, preferring `BoardProfile`'s outer
/// contour bbox and falling back to the union of visible layer bboxes.
pub fn board_export_bbox(board: &Board) -> Option<BBoxNm> {
    if let Some(profile) = &board.profile
        && let Some(bbox) = contour_bbox(&profile.outer)
    {
        return Some(bbox);
    }

    let mut merged: Option<BBoxNm> = None;
    for layer in &board.layers {
        if layer.display.visible
            && let Some(lb) = layer.bbox
        {
            merged = Some(match merged {
                Some(acc) => acc.union(lb),
                None => lb,
            });
        }
    }
    merged
}

/// Compute the combined world-space export bounding box for a Revision Diff export,
/// shifting `board_new` by `alignment_nm` into `board_old`'s coordinate frame.
pub fn diff_export_bbox(
    board_old: &Board,
    board_new: &Board,
    alignment_nm: PointNm,
) -> Option<BBoxNm> {
    let old_bbox = board_export_bbox(board_old);
    let new_bbox = board_export_bbox(board_new).map(|b| {
        BBoxNm::new(
            PointNm::new(
                b.min.x.saturating_add(alignment_nm.x),
                b.min.y.saturating_add(alignment_nm.y),
            ),
            PointNm::new(
                b.max.x.saturating_add(alignment_nm.x),
                b.max.y.saturating_add(alignment_nm.y),
            ),
        )
    });

    match (old_bbox, new_bbox) {
        (Some(a), Some(b)) => Some(a.union(b)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }
}

fn contour_bbox(contour: &Contour) -> Option<BBoxNm> {
    let mut merged: Option<BBoxNm> = None;
    for seg in &contour.segments {
        let seg_bbox = match *seg {
            ContourSegment::Line { start, end } => BBoxNm::from_point(start).expand_point(end),
            ContourSegment::Arc {
                start,
                end,
                center,
                clockwise,
                full_circle,
            } => arc_centerline_bbox(start, end, center, clockwise, full_circle),
        };
        merged = Some(match merged {
            Some(acc) => acc.union(seg_bbox),
            None => seg_bbox,
        });
    }
    merged
}

/// Resolve an [`ExportRegion`] and [`PngSizing`] into a concrete [`PngExportLayout`]
/// (camera, clamped pixel dimensions, and effective physical DPI for `pHYs`).
pub fn compute_png_export_layout(
    board_bbox: Option<BBoxNm>,
    options: &PngExportOptions,
) -> Result<PngExportLayout, HeadlessRenderError> {
    let (center_x_nm, center_y_nm, width_nm, height_nm) = match options.region {
        ExportRegion::FullBoard { margin_mm } => {
            let bbox = board_bbox.ok_or_else(|| {
                HeadlessRenderError::InvalidRegion(
                    "no board profile or visible layer bounds".to_string(),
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
            (cx, cy, w, h)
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
                return Err(HeadlessRenderError::InvalidRegion(
                    "viewport dimensions must be finite and positive".to_string(),
                ));
            }
            (center_x_nm, center_y_nm, width_nm, height_nm)
        }
    };

    let (width, height, nm_per_pixel, dpi) = match options.sizing {
        PngSizing::Dpi(dpi_u32) => {
            let dpi_clamped = dpi_u32.max(1);
            let dpi_f = f64::from(dpi_clamped);
            let raw_w = ((width_nm / NM_PER_INCH) * dpi_f).round();
            let raw_h = ((height_nm / NM_PER_INCH) * dpi_f).round();
            let max_dim = f64::from(MAX_EXPORT_DIM);
            let clamped = raw_w > max_dim || raw_h > max_dim;
            let width = raw_w.clamp(1.0, max_dim) as u32;
            let height = raw_h.clamp(1.0, max_dim) as u32;
            let nm_per_pixel = (width_nm / f64::from(width))
                .max(height_nm / f64::from(height))
                .max(1.0);
            let effective_dpi = if clamped {
                NM_PER_INCH / nm_per_pixel
            } else {
                dpi_f
            };
            (width, height, nm_per_pixel, effective_dpi)
        }
        PngSizing::ExactPixels { width, height } => {
            let width = width.clamp(1, MAX_EXPORT_DIM);
            let height = height.clamp(1, MAX_EXPORT_DIM);
            let nm_per_pixel = (width_nm / f64::from(width))
                .max(height_nm / f64::from(height))
                .max(1.0);
            let effective_dpi = NM_PER_INCH / nm_per_pixel;
            (width, height, nm_per_pixel, effective_dpi)
        }
    };

    Ok(PngExportLayout {
        camera: Camera2D {
            center_x_nm,
            center_y_nm,
            nm_per_pixel,
            flipped_x: options.flipped_x,
        },
        width,
        height,
        dpi,
    })
}
