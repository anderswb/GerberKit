//! Headless cropped PNG thumbnail generation for `pcb-cli check` and `pcb-cli diff`.
//!
//! Uses [`pcb_render::HeadlessRenderer`] when a hardware or software `wgpu` adapter is available,
//! and degrades gracefully with a `stderr` warning in GPU-less CI containers.

use std::fs;
use std::io::{self, Write};
use std::path::Path;

use image::{Rgba, RgbaImage};
use pcb_diff::{AlignmentOffset, BoardDiffSummary, DiffRegion, LayerPairKind};
use pcb_drc::{DrcReport, DrcSeverity, PreflightReport, PreflightSeverity};
use pcb_ir::{BBoxNm, Board, LayerDisplay, MM_NM, PointNm};
use pcb_render::{
    DiffRenderItem, DiffStyle, DiffViewMode, ExportBackground, ExportRegion, HeadlessRenderError,
    HeadlessRenderer, MAX_EXPORT_DIM, PngExportOptions, PngSizing, RealisticStyle, RenderMode,
    board_export_bbox, diff_export_bbox, save_png_with_dpi,
};
use serde::{Deserialize, Serialize};

use crate::CliError;

const MAX_THUMBNAILS: usize = 16;
const THUMB_PX: u32 = 512;
const OVERVIEW_WIDTH_PX: u32 = 1024;
const MIN_CROP_SPAN_NM: f64 = 2.0 * (MM_NM as f64);

/// Metadata for a generated PNG thumbnail written to `--thumbnails-dir`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThumbnailArtifact {
    pub id: String,
    pub label: String,
    pub path: String,
    pub width: u32,
    pub height: u32,
}

struct CheckCropCandidate {
    code: &'static str,
    label: String,
    rank: u8,
    bbox: BBoxNm,
    marker_rgba: [u8; 4],
}

/// Render up to 16 cropped `512×512` PNG thumbnails for top active findings in `pcb-cli check`.
pub fn render_check_thumbnails(
    board: &Board,
    drc: Option<&DrcReport>,
    preflight: Option<&PreflightReport>,
    out_dir: &Path,
) -> Result<Vec<ThumbnailArtifact>, CliError> {
    let mut candidates: Vec<CheckCropCandidate> = Vec::new();

    if let Some(report) = drc {
        for v in &report.violations {
            if v.waived {
                continue;
            }
            let bbox = match v.witness_segment_nm {
                Some((a, b)) => BBoxNm::from_point(a)
                    .expand_point(b)
                    .expand_point(v.location_nm),
                None => BBoxNm::from_point(v.location_nm),
            };
            let (rank, marker_rgba) = match v.severity {
                DrcSeverity::Error => (0, [248, 81, 73, 255]),
                DrcSeverity::Warning => (1, [245, 158, 11, 255]),
                DrcSeverity::Info => (2, [56, 189, 248, 255]),
            };
            candidates.push(CheckCropCandidate {
                code: v.rule_id.code(),
                label: format!("{}: {}", v.rule_id.code(), v.title),
                rank,
                bbox,
                marker_rgba,
            });
        }
    }

    if let Some(pf) = preflight {
        for f in &pf.findings {
            let Some(loc) = f.location_nm else {
                continue;
            };
            let (rank, marker_rgba) = match f.severity {
                PreflightSeverity::Error => (0, [248, 81, 73, 255]),
                PreflightSeverity::Warning => (1, [245, 158, 11, 255]),
                PreflightSeverity::Info => (2, [56, 189, 248, 255]),
            };
            candidates.push(CheckCropCandidate {
                code: f.rule_id.code(),
                label: format!("{}: {}", f.rule_id.code(), f.title),
                rank,
                bbox: BBoxNm::from_point(loc),
                marker_rgba,
            });
        }
    }

    candidates.sort_by_key(|c| c.rank);
    candidates.truncate(MAX_THUMBNAILS);

    if candidates.is_empty() {
        return Ok(Vec::new());
    }

    let Some(mut renderer) = try_init_headless_renderer() else {
        return Ok(Vec::new());
    };

    fs::create_dir_all(out_dir)?;
    let max_crop_span = board_export_bbox(board)
        .map(|b| (b.width().max(b.height()) as f64) + 2.0 * (MM_NM as f64));
    let mut artifacts = Vec::with_capacity(candidates.len());

    for (idx, cand) in candidates.iter().enumerate() {
        let num = idx + 1;
        let id = format!("violation_{num:03}_{}", cand.code.to_ascii_lowercase());
        let filename = format!("{id}.png");
        let file_path = out_dir.join(&filename);

        let region = crop_region_for_bbox(cand.bbox, max_crop_span);
        let opts = PngExportOptions {
            region,
            sizing: PngSizing::ExactPixels {
                width: THUMB_PX,
                height: THUMB_PX,
            },
            background: ExportBackground::Solid([15, 18, 24]),
            render_mode: RenderMode::CamXRay,
            realistic_style: RealisticStyle::default(),
            flipped_x: false,
        };

        let mut out = renderer.export_board_png(board, &opts, None)?;
        draw_center_reticle(&mut out.image, cand.marker_rgba);
        save_png_with_dpi(&file_path, &out.image, out.dpi)?;

        artifacts.push(ThumbnailArtifact {
            id,
            label: cand.label.clone(),
            path: file_path.to_string_lossy().into_owned(),
            width: out.image.width(),
            height: out.image.height(),
        });
    }

    Ok(artifacts)
}

/// Render an overview diff PNG and up to 16 cropped `512×512` change-region PNGs for `pcb-cli diff`.
pub fn render_diff_thumbnails(
    board_old: &Board,
    board_new: &Board,
    summary: &BoardDiffSummary,
    alignment: AlignmentOffset,
    out_dir: &Path,
) -> Result<Vec<ThumbnailArtifact>, CliError> {
    let alignment_pt = PointNm::new(alignment.dx_nm, alignment.dy_nm);
    let Some(full_bbox) = diff_export_bbox(board_old, board_new, alignment_pt) else {
        return Ok(Vec::new());
    };

    let Some(mut renderer) = try_init_headless_renderer() else {
        return Ok(Vec::new());
    };

    fs::create_dir_all(out_dir)?;
    let items = build_diff_render_items(board_old, board_new, summary);
    let style = DiffStyle::default();
    let mut artifacts = Vec::new();

    // 1. Full-board diff overview PNG
    let margin_nm = MM_NM as f64;
    let world_w = (full_bbox.width() as f64).max(1.0) + 2.0 * margin_nm;
    let world_h = (full_bbox.height() as f64).max(1.0) + 2.0 * margin_nm;
    let max_crop_span = Some(world_w.max(world_h));
    let aspect = (world_h / world_w).clamp(1e-3, 1e3);
    let overview_h =
        ((f64::from(OVERVIEW_WIDTH_PX) * aspect).round() as u32).clamp(1, MAX_EXPORT_DIM);

    let overview_opts = PngExportOptions {
        region: ExportRegion::FullBoard { margin_mm: 1.0 },
        sizing: PngSizing::ExactPixels {
            width: OVERVIEW_WIDTH_PX,
            height: overview_h,
        },
        background: ExportBackground::Solid([15, 18, 24]),
        render_mode: RenderMode::Diff,
        realistic_style: RealisticStyle::default(),
        flipped_x: false,
    };

    let overview_path = out_dir.join("diff_overview.png");
    let overview_out = renderer.export_diff_png(
        board_old,
        board_new,
        alignment_pt,
        &items,
        style,
        &overview_opts,
        None,
    )?;
    save_png_with_dpi(&overview_path, &overview_out.image, overview_out.dpi)?;
    artifacts.push(ThumbnailArtifact {
        id: String::from("diff_overview"),
        label: String::from("Full Board Revision Diff Overview"),
        path: overview_path.to_string_lossy().into_owned(),
        width: overview_out.image.width(),
        height: overview_out.image.height(),
    });

    // 2. Top XOR change regions sorted by changed area descending
    let mut regions: Vec<(&str, &DiffRegion)> = Vec::new();
    for lr in &summary.layer_results {
        let pair_label = summary
            .pairs
            .iter()
            .find(|p| p.id == lr.pair_id)
            .map_or("Layer", |p| p.label.as_str());
        for reg in &lr.regions {
            regions.push((pair_label, reg));
        }
    }
    regions.sort_by(|a, b| {
        let area_a = a.1.added_area_nm2.saturating_add(a.1.removed_area_nm2);
        let area_b = b.1.added_area_nm2.saturating_add(b.1.removed_area_nm2);
        area_b.cmp(&area_a)
    });
    regions.truncate(MAX_THUMBNAILS);

    for (idx, (pair_label, reg)) in regions.iter().enumerate() {
        let num = idx + 1;
        let id = format!("diff_region_{num:03}");
        let file_path = out_dir.join(format!("{id}.png"));
        let crop_opts = PngExportOptions {
            region: crop_region_for_bbox(reg.bbox, max_crop_span),
            sizing: PngSizing::ExactPixels {
                width: THUMB_PX,
                height: THUMB_PX,
            },
            background: ExportBackground::Solid([15, 18, 24]),
            render_mode: RenderMode::Diff,
            realistic_style: RealisticStyle::default(),
            flipped_x: false,
        };
        let mut crop_out = renderer.export_diff_png(
            board_old,
            board_new,
            alignment_pt,
            &items,
            style,
            &crop_opts,
            None,
        )?;
        draw_center_reticle(&mut crop_out.image, [56, 189, 248, 255]);
        save_png_with_dpi(&file_path, &crop_out.image, crop_out.dpi)?;

        artifacts.push(ThumbnailArtifact {
            id,
            label: format!("{pair_label} — {:?} region #{num}", reg.kind),
            path: file_path.to_string_lossy().into_owned(),
            width: crop_out.image.width(),
            height: crop_out.image.height(),
        });
    }

    Ok(artifacts)
}

fn try_init_headless_renderer() -> Option<HeadlessRenderer> {
    match HeadlessRenderer::new() {
        Ok(r) => Some(r),
        Err(
            err @ (HeadlessRenderError::NoAdapter
            | HeadlessRenderError::Device(_)
            | HeadlessRenderError::Readback(_)),
        ) => {
            let _ = writeln!(
                io::stderr(),
                "warning: skipping PNG thumbnails (headless GPU adapter unavailable): {err}"
            );
            None
        }
        Err(err) => {
            let _ = writeln!(io::stderr(), "warning: skipping PNG thumbnails: {err}");
            None
        }
    }
}

fn crop_region_for_bbox(bbox: BBoxNm, max_span_nm: Option<f64>) -> ExportRegion {
    let center = bbox.center();
    let raw_w = bbox.width() as f64;
    let raw_h = bbox.height() as f64;
    let mut span = (raw_w.max(raw_h) * 3.0).max(MIN_CROP_SPAN_NM);
    if let Some(max_span) = max_span_nm {
        span = span.min(max_span.max(MIN_CROP_SPAN_NM));
    }
    ExportRegion::CurrentViewport {
        center_x_nm: center.x as f64,
        center_y_nm: center.y as f64,
        width_nm: span,
        height_nm: span,
    }
}

fn build_diff_render_items(
    board_old: &Board,
    board_new: &Board,
    summary: &BoardDiffSummary,
) -> Vec<DiffRenderItem> {
    summary
        .pairs
        .iter()
        .map(|pair| match pair.kind {
            LayerPairKind::Matched { rev_a, rev_b } => DiffRenderItem {
                old_layer: Some(rev_a),
                new_layer: Some(rev_b),
                effective_mode: DiffViewMode::Overlay,
                display_old: board_old
                    .layers
                    .get(rev_a)
                    .map_or_else(LayerDisplay::default, |l| l.display),
                display_new: board_new
                    .layers
                    .get(rev_b)
                    .map_or_else(LayerDisplay::default, |l| l.display),
            },
            LayerPairKind::OnlyInA { rev_a } => DiffRenderItem {
                old_layer: Some(rev_a),
                new_layer: None,
                effective_mode: DiffViewMode::Old,
                display_old: board_old
                    .layers
                    .get(rev_a)
                    .map_or_else(LayerDisplay::default, |l| l.display),
                display_new: LayerDisplay::default(),
            },
            LayerPairKind::OnlyInB { rev_b } => DiffRenderItem {
                old_layer: None,
                new_layer: Some(rev_b),
                effective_mode: DiffViewMode::New,
                display_old: LayerDisplay::default(),
                display_new: board_new
                    .layers
                    .get(rev_b)
                    .map_or_else(LayerDisplay::default, |l| l.display),
            },
        })
        .collect()
}

/// Stamp a subtle 1–2 px target reticle around the image center so engineers reviewing PR
/// thumbnails can immediately locate the finding without obscuring underlying pads/traces.
fn draw_center_reticle(img: &mut RgbaImage, rgba: [u8; 4]) {
    let w = img.width() as i32;
    let h = img.height() as i32;
    if w < 32 || h < 32 {
        return;
    }
    let cx = w / 2;
    let cy = h / 2;
    let radius = 18_i32;
    let px = Rgba(rgba);

    let mut put = |x: i32, y: i32| {
        if x >= 0 && x < w && y >= 0 && y < h {
            img.put_pixel(x as u32, y as u32, px);
        }
    };

    // Circle ring (r = 18 px, thickness 2 px)
    let r_lo = (radius - 1) * (radius - 1);
    let r_hi = (radius + 1) * (radius + 1);
    for dy in -(radius + 1)..=(radius + 1) {
        for dx in -(radius + 1)..=(radius + 1) {
            let d2 = dx * dx + dy * dy;
            if d2 >= r_lo && d2 <= r_hi {
                put(cx + dx, cy + dy);
            }
        }
    }

    // Four outside tick hairs leaving the center 12 px completely unobstructed
    for offset in (radius + 3)..=(radius + 11) {
        put(cx + offset, cy);
        put(cx - offset, cy);
        put(cx, cy + offset);
        put(cx, cy - offset);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crop_region_clamps_huge_bbox_to_board_span_and_handles_far_origin() {
        let base = 5_000 * MM_NM;
        let huge = BBoxNm::new(
            PointNm::new(base, base),
            PointNm::new(base + 100 * MM_NM, base + 50 * MM_NM),
        );
        let max_span = 102.0 * (MM_NM as f64);
        let ExportRegion::CurrentViewport {
            center_x_nm,
            center_y_nm,
            width_nm,
            height_nm,
        } = crop_region_for_bbox(huge, Some(max_span))
        else {
            panic!("expected CurrentViewport");
        };
        assert_eq!(center_x_nm, (base + 50 * MM_NM) as f64);
        assert_eq!(center_y_nm, (base + 25 * MM_NM) as f64);
        assert_eq!(width_nm, max_span);
        assert_eq!(height_nm, max_span);

        // Point bbox expands to MIN_CROP_SPAN_NM.
        let pt = BBoxNm::from_point(PointNm::new(10 * MM_NM, 20 * MM_NM));
        let ExportRegion::CurrentViewport {
            width_nm,
            height_nm,
            ..
        } = crop_region_for_bbox(pt, Some(max_span))
        else {
            panic!("expected CurrentViewport");
        };
        assert_eq!(width_nm, MIN_CROP_SPAN_NM);
        assert_eq!(height_nm, MIN_CROP_SPAN_NM);
    }
}
