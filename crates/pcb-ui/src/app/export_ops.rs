//! Background PNG & SVG export orchestration for [`GerberKitApp`].

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, TryRecvError};

use pcb_geom::arc_centerline_bbox;
use pcb_ir::{BBoxNm, Board, Contour, ContourSegment, LayerDisplay, PointNm};
use pcb_render::{
    DiffRenderItem, DiffStyle, ExportRegion, HeadlessRenderer, PngExportOptions, SvgExportOptions,
    diff_export_bbox, export_board_svg, save_png_with_dpi,
};

use crate::config::{CanvasBackgroundMode, CanvasBgPreset};
use crate::panels::{ExportDialogAction, ExportDialogContext, ExportFormat, show_export_dialog};

use super::GerberKitApp;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ExportKind {
    Png,
    Svg,
}

pub(super) enum ExportWorkerMsg {
    Progress {
        done: u32,
        total: u32,
    },
    Finished {
        kind: ExportKind,
        path: PathBuf,
        dimensions: Option<(u32, u32)>,
        result: Result<(), String>,
    },
}

pub(super) struct PendingExport {
    rx: Receiver<ExportWorkerMsg>,
    kind: ExportKind,
    progress: Option<(u32, u32)>,
}

enum ExportJobPayload {
    SinglePng {
        board: Arc<Board>,
        layer_displays: Vec<LayerDisplay>,
        options: PngExportOptions,
    },
    DiffPng {
        board_old: Arc<Board>,
        board_new: Arc<Board>,
        alignment_nm: PointNm,
        items: Vec<DiffRenderItem>,
        style: DiffStyle,
        options: PngExportOptions,
    },
    Svg {
        board: Arc<Board>,
        layer_displays: Vec<LayerDisplay>,
        options: SvgExportOptions,
    },
}

impl GerberKitApp {
    /// Open the Export modal dialog on the requested format tab.
    pub(super) fn open_export_dialog(&mut self, format: ExportFormat) {
        if self.board.is_none() {
            return;
        }
        self.export_dialog
            .open_for(format, self.render_mode, self.diff_session.is_some());
    }

    /// Render the Export dialog modal (when open) and dispatch any confirmed export job.
    pub(super) fn show_export_modal(&mut self, ctx: &egui::Context, ui_dark_mode: bool) {
        if !self.export_dialog.open {
            return;
        }
        let Some(board) = self.board.clone() else {
            self.export_dialog.open = false;
            return;
        };
        let full_board_bbox = if let Some(session) = &self.diff_session {
            let align = PointNm::new(session.alignment.dx_nm, session.alignment.dy_nm);
            diff_export_bbox(&board, &session.board_new, align)
        } else {
            board_export_bbox_with_displays(&board, &self.layer_displays)
        };
        let dctx = ExportDialogContext {
            board: &board,
            layer_displays: &self.layer_displays,
            full_board_bbox,
            viewport_region: self.current_viewport_export_region(),
            canvas_theme_rgb: self.export_canvas_theme_rgb(ui_dark_mode),
            realistic_style: self.realistic_style,
            flipped_x: self.camera.flipped_x,
            in_diff_mode: self.diff_session.is_some(),
            units: &self.config.units,
        };
        let act = show_export_dialog(ctx, &mut self.export_dialog, &dctx);
        if let Some(act) = act {
            match act {
                ExportDialogAction::ExportPng(opts) => self.start_png_export(opts, ctx),
                ExportDialogAction::ExportSvg(opts) => self.start_svg_export(opts, ctx),
            }
        }
    }

    /// Resolve the active canvas theme background into a solid sRGB color for export.
    fn export_canvas_theme_rgb(&self, ui_dark_mode: bool) -> [u8; 3] {
        let app = &self.config.appearance;
        match app.canvas_bg_preset {
            CanvasBgPreset::AutoTheme => {
                if ui_dark_mode {
                    [12, 19, 31]
                } else {
                    [237, 239, 243]
                }
            }
            CanvasBgPreset::Custom => match app.canvas_bg_mode {
                CanvasBackgroundMode::Solid => app.canvas_bg_solid,
                CanvasBackgroundMode::VerticalGradient => [
                    ((u16::from(app.canvas_bg_top[0]) + u16::from(app.canvas_bg_bottom[0])) / 2)
                        as u8,
                    ((u16::from(app.canvas_bg_top[1]) + u16::from(app.canvas_bg_bottom[1])) / 2)
                        as u8,
                    ((u16::from(app.canvas_bg_top[2]) + u16::from(app.canvas_bg_bottom[2])) / 2)
                        as u8,
                ],
            },
        }
    }

    fn current_viewport_export_region(&self) -> ExportRegion {
        let w_px = (self.last_viewport_rect.width() * self.last_ppp).max(1.0) as f64;
        let h_px = (self.last_viewport_rect.height() * self.last_ppp).max(1.0) as f64;
        ExportRegion::CurrentViewport {
            center_x_nm: self.camera.center_x_nm,
            center_y_nm: self.camera.center_y_nm,
            width_nm: (w_px * self.camera.nm_per_pixel).max(1.0),
            height_nm: (h_px * self.camera.nm_per_pixel).max(1.0),
        }
    }

    /// Prompt for a destination path and spawn a background PNG export worker.
    pub(super) fn start_png_export(&mut self, options: PngExportOptions, ctx: &egui::Context) {
        let Some(board) = self.board.clone() else {
            return;
        };
        if self.pending_export.is_some() {
            self.show_toast("An export is already in progress");
            return;
        }
        let default_name = format!("{}.png", sanitize_filename(&board.name));
        let Some(mut path) = rfd::FileDialog::new()
            .set_title("Export Image (PNG)")
            .set_file_name(&default_name)
            .add_filter("PNG Image", &["png"])
            .save_file()
        else {
            return;
        };
        if path.extension().is_none() {
            path.set_extension("png");
        }

        self.export_dialog.open = false;

        let payload = if let Some(session) = &self.diff_session {
            ExportJobPayload::DiffPng {
                board_old: board,
                board_new: session.board_new.clone(),
                alignment_nm: PointNm::new(session.alignment.dx_nm, session.alignment.dy_nm),
                items: session.build_render_items(&self.layer_displays),
                style: session.style,
                options,
            }
        } else {
            ExportJobPayload::SinglePng {
                board,
                layer_displays: self.layer_displays.clone(),
                options,
            }
        };
        self.spawn_export_worker(ExportKind::Png, path, payload, ctx.clone());
    }

    /// Prompt for a destination path and spawn a background SVG export worker.
    pub(super) fn start_svg_export(&mut self, options: SvgExportOptions, ctx: &egui::Context) {
        let Some(board) = self.board.clone() else {
            return;
        };
        if self.diff_session.is_some() {
            self.show_toast("SVG export is only available in single-board mode");
            return;
        }
        if self.pending_export.is_some() {
            self.show_toast("An export is already in progress");
            return;
        }
        let default_name = format!("{}.svg", sanitize_filename(&board.name));
        let Some(mut path) = rfd::FileDialog::new()
            .set_title("Export Vector (SVG)")
            .set_file_name(&default_name)
            .add_filter("SVG Vector", &["svg"])
            .save_file()
        else {
            return;
        };
        if path.extension().is_none() {
            path.set_extension("svg");
        }

        self.export_dialog.open = false;

        let payload = ExportJobPayload::Svg {
            board,
            layer_displays: self.layer_displays.clone(),
            options,
        };
        self.spawn_export_worker(ExportKind::Svg, path, payload, ctx.clone());
    }

    fn spawn_export_worker(
        &mut self,
        kind: ExportKind,
        path: PathBuf,
        payload: ExportJobPayload,
        ctx: egui::Context,
    ) {
        let (tx, rx) = mpsc::channel();
        self.pending_export = Some(PendingExport {
            rx,
            kind,
            progress: None,
        });
        ctx.request_repaint();

        std::thread::spawn(move || {
            let (dimensions, result) = match payload {
                ExportJobPayload::SinglePng {
                    board,
                    layer_displays,
                    options,
                } => run_single_png_export(&board, &layer_displays, &options, &path, &tx, &ctx),
                ExportJobPayload::DiffPng {
                    board_old,
                    board_new,
                    alignment_nm,
                    items,
                    style,
                    options,
                } => run_diff_png_export(
                    &board_old,
                    &board_new,
                    alignment_nm,
                    &items,
                    style,
                    &options,
                    &path,
                    &tx,
                    &ctx,
                ),
                ExportJobPayload::Svg {
                    board,
                    layer_displays,
                    options,
                } => {
                    let res = File::create(&path)
                        .map_err(|e| e.to_string())
                        .and_then(|file| {
                            let mut writer = BufWriter::new(file);
                            export_board_svg(&board, &layer_displays, &options, &mut writer)
                                .map_err(|e| e.to_string())?;
                            writer.flush().map_err(|e| e.to_string())
                        });
                    (None, res)
                }
            };

            let _ = tx.send(ExportWorkerMsg::Finished {
                kind,
                path,
                dimensions,
                result,
            });
            ctx.request_repaint();
        });
    }

    /// Poll any in-flight export worker and display progress or completion toast.
    pub(super) fn poll_pending_export(&mut self, ctx: &egui::Context) {
        let mut finished: Option<ExportWorkerMsg> = None;
        let mut disconnected = false;
        let mut kind_on_disconnect = ExportKind::Png;

        if let Some(pending) = &mut self.pending_export {
            kind_on_disconnect = pending.kind;
            loop {
                match pending.rx.try_recv() {
                    Ok(ExportWorkerMsg::Progress { done, total }) => {
                        pending.progress = Some((done, total));
                    }
                    Ok(msg @ ExportWorkerMsg::Finished { .. }) => {
                        finished = Some(msg);
                        break;
                    }
                    Err(TryRecvError::Empty) => {
                        ctx.request_repaint();
                        break;
                    }
                    Err(TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }
        }

        if let Some(ExportWorkerMsg::Finished {
            kind,
            path,
            dimensions,
            result,
        }) = finished
        {
            self.pending_export = None;
            let file_name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.display().to_string());
            match result {
                Ok(()) => match (kind, dimensions) {
                    (ExportKind::Png, Some((w, h))) => {
                        self.show_toast(format!("Exported {file_name} ({w}×{h})"));
                    }
                    _ => {
                        self.show_toast(format!("Exported {file_name}"));
                    }
                },
                Err(err) => {
                    self.show_toast(format!("Export failed: {err}"));
                }
            }
        } else if disconnected {
            self.pending_export = None;
            let label = match kind_on_disconnect {
                ExportKind::Png => "PNG",
                ExportKind::Svg => "SVG",
            };
            self.show_toast(format!("{label} export failed: worker terminated"));
        }
    }

    /// Status-bar progress pill text while an export is running.
    pub(super) fn export_status_pill(&self) -> Option<String> {
        let pending = self.pending_export.as_ref()?;
        Some(match (pending.kind, pending.progress) {
            (ExportKind::Png, Some((done, total))) => {
                format!("Exporting PNG… {done}/{total} tiles")
            }
            (ExportKind::Png, None) => "Exporting PNG…".to_owned(),
            (ExportKind::Svg, _) => "Exporting SVG…".to_owned(),
        })
    }
}

fn run_single_png_export(
    board: &Board,
    layer_displays: &[LayerDisplay],
    options: &PngExportOptions,
    path: &Path,
    tx: &mpsc::Sender<ExportWorkerMsg>,
    ctx: &egui::Context,
) -> (Option<(u32, u32)>, Result<(), String>) {
    // Apply current runtime layer display overrides onto the worker's board clone.
    let mut export_board = board.clone();
    for (layer, disp) in export_board.layers.iter_mut().zip(layer_displays.iter()) {
        layer.display = *disp;
    }

    let mut renderer = match HeadlessRenderer::new() {
        Ok(r) => r,
        Err(e) => return (None, Err(e.to_string())),
    };

    let mut on_progress = |done: u32, total: u32| {
        let _ = tx.send(ExportWorkerMsg::Progress { done, total });
        ctx.request_repaint();
    };

    match renderer.export_board_png(&export_board, options, Some(&mut on_progress)) {
        Ok(output) => {
            let dims = (output.image.width(), output.image.height());
            let res = save_png_with_dpi(path, &output.image, output.dpi).map_err(|e| e.to_string());
            (Some(dims), res)
        }
        Err(e) => (None, Err(e.to_string())),
    }
}

#[allow(clippy::too_many_arguments)]
fn run_diff_png_export(
    board_old: &Board,
    board_new: &Board,
    alignment_nm: PointNm,
    items: &[DiffRenderItem],
    style: DiffStyle,
    options: &PngExportOptions,
    path: &Path,
    tx: &mpsc::Sender<ExportWorkerMsg>,
    ctx: &egui::Context,
) -> (Option<(u32, u32)>, Result<(), String>) {
    let mut renderer = match HeadlessRenderer::new() {
        Ok(r) => r,
        Err(e) => return (None, Err(e.to_string())),
    };

    let mut on_progress = |done: u32, total: u32| {
        let _ = tx.send(ExportWorkerMsg::Progress { done, total });
        ctx.request_repaint();
    };

    match renderer.export_diff_png(
        board_old,
        board_new,
        alignment_nm,
        items,
        style,
        options,
        Some(&mut on_progress),
    ) {
        Ok(output) => {
            let dims = (output.image.width(), output.image.height());
            let res = save_png_with_dpi(path, &output.image, output.dpi).map_err(|e| e.to_string());
            (Some(dims), res)
        }
        Err(e) => (None, Err(e.to_string())),
    }
}

/// Compute board export bounding box using runtime `layer_displays` visibility when no profile exists.
fn board_export_bbox_with_displays(
    board: &Board,
    layer_displays: &[LayerDisplay],
) -> Option<BBoxNm> {
    if let Some(profile) = &board.profile
        && let Some(bbox) = contour_bbox(&profile.outer)
    {
        return Some(bbox);
    }

    let mut merged: Option<BBoxNm> = None;
    for (idx, layer) in board.layers.iter().enumerate() {
        let visible = layer_displays
            .get(idx)
            .map_or(layer.display.visible, |d| d.visible);
        if visible && let Some(lb) = layer.bbox {
            merged = Some(match merged {
                Some(acc) => acc.union(lb),
                None => lb,
            });
        }
    }
    merged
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

fn sanitize_filename(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            _ => c,
        })
        .collect();
    let trimmed = cleaned.trim().trim_matches('.');
    if trimmed.is_empty() {
        "board".to_owned()
    } else {
        trimmed.to_owned()
    }
}
