//! Scripted headless demo clip recorder (`--capture-demos`) streaming raw RGBA frames
//! directly into `ffmpeg` to produce H.264 `.mp4` and palette-optimized `.gif` clips.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::time::Duration;

use egui::{Event, Modifiers, PointerButton, Pos2, pos2};
use pcb_render::{RenderMode, SolderMaskColor};

use crate::app::{GerberKitApp, LeftTab};
use crate::config::UserConfig;
use crate::import_dialog::FormatPopoverKind;

use super::DemoCaptureOptions;
use super::harness::{
    HeadlessUiContext, default_sample_paths, load_board_and_warm_up, wait_for_diff_worker,
    wait_for_netlist_worker,
};

const DEMO_LOGICAL_W: f32 = 1280.0;
const DEMO_LOGICAL_H: f32 = 800.0;
const DEMO_PPP: f32 = 1.0;

#[derive(Clone, Copy)]
struct CamPose {
    cx: f64,
    cy: f64,
    nm_per_px: f64,
}

impl CamPose {
    fn from_tuple(t: (f64, f64, f64)) -> Self {
        Self {
            cx: t.0,
            cy: t.1,
            nm_per_px: t.2,
        }
    }

    fn lerp(self, other: Self, t: f32) -> Self {
        let u = ease_in_out_cubic(t) as f64;
        let log_z = self.nm_per_px.ln() * (1.0 - u) + other.nm_per_px.ln() * u;
        Self {
            cx: self.cx + (other.cx - self.cx) * u,
            cy: self.cy + (other.cy - self.cy) * u,
            nm_per_px: log_z.exp(),
        }
    }
}

fn ease_in_out_cubic(t: f32) -> f32 {
    let x = t.clamp(0.0, 1.0);
    if x < 0.5 {
        4.0 * x * x * x
    } else {
        1.0 - (-2.0 * x + 2.0).powi(3) / 2.0
    }
}

fn lerp_pos(a: Pos2, b: Pos2, t: f32) -> Pos2 {
    let u = ease_in_out_cubic(t);
    pos2(a.x + (b.x - a.x) * u, a.y + (b.y - a.y) * u)
}

/// Locate `ffmpeg` on `PATH` or in common Windows WinGet / Program Files install locations.
fn find_ffmpeg() -> Result<PathBuf, String> {
    if Command::new("ffmpeg")
        .arg("-version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
    {
        return Ok(PathBuf::from("ffmpeg"));
    }

    #[cfg(target_os = "windows")]
    {
        if let Ok(local_app_data) = std::env::var("LOCALAPPDATA") {
            let link = PathBuf::from(&local_app_data)
                .join("Microsoft")
                .join("WinGet")
                .join("Links")
                .join("ffmpeg.exe");
            if link.is_file() {
                return Ok(link);
            }
            let pkgs = PathBuf::from(&local_app_data)
                .join("Microsoft")
                .join("WinGet")
                .join("Packages");
            if let Ok(entries) = std::fs::read_dir(&pkgs) {
                for entry in entries.flatten() {
                    let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
                    if !name.contains("ffmpeg") {
                        continue;
                    }
                    if let Some(found) = find_file_recursive(&entry.path(), "ffmpeg.exe", 4) {
                        return Ok(found);
                    }
                }
            }
        }
        for candidate in [
            r"C:\Program Files\ffmpeg\bin\ffmpeg.exe",
            r"C:\ffmpeg\bin\ffmpeg.exe",
        ] {
            let p = PathBuf::from(candidate);
            if p.is_file() {
                return Ok(p);
            }
        }
    }

    Err(
        "ffmpeg not found in PATH or standard install locations. Install ffmpeg (e.g. `winget install Gyan.FFmpeg`) and retry."
            .to_string(),
    )
}

#[cfg(target_os = "windows")]
fn find_file_recursive(dir: &Path, filename: &str, max_depth: usize) -> Option<PathBuf> {
    if max_depth == 0 {
        return None;
    }
    let entries = std::fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file()
            && path
                .file_name()
                .is_some_and(|n| n.eq_ignore_ascii_case(filename))
        {
            return Some(path);
        }
        if path.is_dir()
            && let Some(found) = find_file_recursive(&path, filename, max_depth - 1)
        {
            return Some(found);
        }
    }
    None
}

struct VideoClipRecorder {
    name: String,
    fps: u32,
    dt_sec: f64,
    mp4_path: PathBuf,
    gif_path: PathBuf,
    ffmpeg: PathBuf,
    child: Child,
    stdin: Option<ChildStdin>,
    frame_buf: Vec<u8>,
    frame_count: usize,
}

impl VideoClipRecorder {
    fn start(
        name: &str,
        width: u32,
        height: u32,
        fps: u32,
        mp4_path: PathBuf,
        gif_path: PathBuf,
        ffmpeg: PathBuf,
    ) -> Result<Self, String> {
        let mut child = Command::new(&ffmpeg)
            .args([
                "-y",
                "-f",
                "rawvideo",
                "-pix_fmt",
                "rgba",
                "-s",
                &format!("{width}x{height}"),
                "-r",
                &fps.to_string(),
                "-i",
                "-",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
                "-crf",
                "20",
                "-preset",
                "medium",
                "-movflags",
                "+faststart",
            ])
            .arg(&mp4_path)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("failed to spawn ffmpeg for {name}: {e}"))?;

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| format!("failed to open ffmpeg stdin for {name}"))?;

        Ok(Self {
            name: name.to_string(),
            fps,
            dt_sec: 1.0 / fps.max(1) as f64,
            mp4_path,
            gif_path,
            ffmpeg,
            child,
            stdin: Some(stdin),
            frame_buf: Vec::with_capacity((width * height * 4) as usize),
            frame_count: 0,
        })
    }

    fn push_frame(
        &mut self,
        ctx: &mut HeadlessUiContext,
        app: &mut GerberKitApp,
        events: Vec<Event>,
    ) -> Result<(), String> {
        ctx.step_frame_dt(app, events, self.dt_sec);
        ctx.readback_rgba_into(&mut self.frame_buf)?;
        if let Some(stdin) = &mut self.stdin {
            stdin.write_all(&self.frame_buf).map_err(|e| {
                format!(
                    "ffmpeg write failed on {} frame {}: {e}",
                    self.name, self.frame_count
                )
            })?;
        }
        self.frame_count += 1;
        Ok(())
    }

    fn hold(
        &mut self,
        ctx: &mut HeadlessUiContext,
        app: &mut GerberKitApp,
        seconds: f32,
    ) -> Result<(), String> {
        let frames = (seconds * self.fps as f32).round().max(1.0) as usize;
        for _ in 0..frames {
            self.push_frame(ctx, app, Vec::new())?;
        }
        Ok(())
    }

    fn animate_camera(
        &mut self,
        ctx: &mut HeadlessUiContext,
        app: &mut GerberKitApp,
        from: CamPose,
        to: CamPose,
        seconds: f32,
    ) -> Result<(), String> {
        let frames = (seconds * self.fps as f32).round().max(2.0) as usize;
        for i in 1..=frames {
            let t = i as f32 / frames as f32;
            let pose = from.lerp(to, t);
            app.capture_set_camera_state(pose.cx, pose.cy, pose.nm_per_px);
            self.push_frame(ctx, app, Vec::new())?;
        }
        Ok(())
    }

    fn move_cursor(
        &mut self,
        ctx: &mut HeadlessUiContext,
        app: &mut GerberKitApp,
        from: Pos2,
        to: Pos2,
        seconds: f32,
    ) -> Result<(), String> {
        let frames = (seconds * self.fps as f32).round().max(2.0) as usize;
        for i in 1..=frames {
            let t = i as f32 / frames as f32;
            let p = lerp_pos(from, to, t);
            ctx.cursor_pos = Some(p);
            ctx.cursor_pressed = false;
            self.push_frame(ctx, app, vec![Event::PointerMoved(p)])?;
        }
        Ok(())
    }

    fn click_cursor(
        &mut self,
        ctx: &mut HeadlessUiContext,
        app: &mut GerberKitApp,
        pos: Pos2,
    ) -> Result<(), String> {
        ctx.cursor_pos = Some(pos);
        ctx.cursor_pressed = true;
        self.push_frame(
            ctx,
            app,
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
            ],
        )?;
        self.push_frame(ctx, app, vec![Event::PointerMoved(pos)])?;
        ctx.cursor_pressed = false;
        self.push_frame(
            ctx,
            app,
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: false,
                    modifiers: Modifiers::NONE,
                },
            ],
        )?;
        Ok(())
    }

    fn finish(mut self) -> Result<(u64, u64, usize), String> {
        // Close stdin so ffmpeg flushes and exits cleanly
        drop(self.stdin.take());
        let output = self
            .child
            .wait_with_output()
            .map_err(|e| format!("ffmpeg wait failed for {}: {e}", self.name))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(format!(
                "ffmpeg MP4 encode failed for {}:\n{stderr}",
                self.name
            ));
        }

        let gif_filter = "fps=15,scale=1200:-1:flags=lanczos,split[s0][s1];[s0]palettegen=max_colors=128[p];[s1][p]paletteuse=dither=bayer:bayer_scale=3";
        let gif_out = Command::new(&self.ffmpeg)
            .args(["-y", "-i"])
            .arg(&self.mp4_path)
            .args(["-vf", gif_filter])
            .arg(&self.gif_path)
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .output()
            .map_err(|e| format!("ffmpeg GIF encode spawn failed for {}: {e}", self.name))?;
        if !gif_out.status.success() {
            let stderr = String::from_utf8_lossy(&gif_out.stderr);
            return Err(format!(
                "ffmpeg GIF encode failed for {}:\n{stderr}",
                self.name
            ));
        }

        let mp4_bytes = std::fs::metadata(&self.mp4_path)
            .map(|m| m.len())
            .unwrap_or(0);
        let gif_bytes = std::fs::metadata(&self.gif_path)
            .map(|m| m.len())
            .unwrap_or(0);
        let dur_sec = self.frame_count as f64 / self.fps.max(1) as f64;
        println!(
            "Recorded {:<22} {:>3} frames ({:.1}s) | MP4: {:>5.1} KB -> {} | GIF: {:>6.1} KB -> {}",
            self.name,
            self.frame_count,
            dur_sec,
            mp4_bytes as f64 / 1024.0,
            self.mp4_path.display(),
            gif_bytes as f64 / 1024.0,
            self.gif_path.display(),
        );
        Ok((mp4_bytes, gif_bytes, self.frame_count))
    }
}

/// Record scripted headless demo clips (`.mp4` + `.gif`) showcasing key GerberKit workflows.
pub fn run_demo_capture(out_dir: &Path, options: &DemoCaptureOptions) -> Result<(), String> {
    let ffmpeg = find_ffmpeg()?;
    let (def_board, def_diff) = default_sample_paths();
    let board_path = options
        .board_path
        .clone()
        .or(def_board)
        .ok_or_else(|| "no board sample found (pass --board <path>)".to_string())?;
    let diff_new_path = options.diff_new_path.clone().or(def_diff);

    let mp4_dir = options
        .mp4_dir
        .clone()
        .unwrap_or_else(|| out_dir.join("mp4"));
    let gif_dir = options
        .gif_dir
        .clone()
        .unwrap_or_else(|| out_dir.join("gif"));
    std::fs::create_dir_all(&mp4_dir)
        .map_err(|e| format!("failed creating {}: {e}", mp4_dir.display()))?;
    std::fs::create_dir_all(&gif_dir)
        .map_err(|e| format!("failed creating {}: {e}", gif_dir.display()))?;

    let fps = options.fps.clamp(12, 60);
    let mut ctx = HeadlessUiContext::new(DEMO_LOGICAL_W, DEMO_LOGICAL_H, DEMO_PPP)?;

    let mut cfg = UserConfig::default();
    cfg.appearance.theme = options.theme;
    let mut app = GerberKitApp::new_headless(&ctx.egui_ctx, Some(ctx.gpu_info.clone()), cfg);
    app.set_capture_theme(&ctx.egui_ctx, options.theme);
    app.capture_close_all_modals();

    load_board_and_warm_up(&mut ctx, &mut app, &board_path)?;
    // Settle layout and record the canonical full-board fitted camera pose
    for _ in 0..3 {
        ctx.step_frame(&mut app, Vec::new());
    }
    let overview_pose = CamPose::from_tuple(app.capture_camera_state());

    // ── Clip 1: 01_realistic_toggle ───────────────────────────────────────────
    if options.matches_clip("01_realistic_toggle") {
        ctx.cursor_pos = None;
        ctx.cursor_pressed = false;
        app.capture_close_all_modals();
        app.capture_clear_selection();
        app.capture_set_left_tab(LeftTab::Layers);
        app.capture_set_render_mode(RenderMode::CamXRay);
        app.capture_set_flipped(false);
        app.capture_set_solder_mask_color(SolderMaskColor::Green);
        app.capture_set_camera_state(overview_pose.cx, overview_pose.cy, overview_pose.nm_per_px);
        ctx.step_frame(&mut app, Vec::new());

        let zoom_pose = app
            .capture_find_dense_copper_pair()
            .map(|(_, _, bb)| {
                let mut pose = CamPose::from_tuple(app.capture_fit_bbox_camera(bb));
                // Slightly wider frame than ruler close-up so surrounding traces/pads shine
                pose.nm_per_px *= 2.2;
                pose
            })
            .unwrap_or(CamPose {
                cx: overview_pose.cx,
                cy: overview_pose.cy,
                nm_per_px: overview_pose.nm_per_px * 0.28,
            });

        let mut rec = VideoClipRecorder::start(
            "01_realistic_toggle",
            ctx.capture_w,
            ctx.capture_h,
            fps,
            mp4_dir.join("01_realistic_toggle.mp4"),
            gif_dir.join("01_realistic_toggle.gif"),
            ffmpeg.clone(),
        )?;

        rec.hold(&mut ctx, &mut app, 0.5)?;
        rec.animate_camera(&mut ctx, &mut app, overview_pose, zoom_pose, 1.0)?;
        rec.hold(&mut ctx, &mut app, 0.35)?;

        // Toggle Realistic 2D (Green ENIG)
        app.capture_set_render_mode(RenderMode::Realistic2D);
        rec.hold(&mut ctx, &mut app, 1.2)?;

        // Cycle solder mask color to Blue, then Matte Black
        app.capture_set_solder_mask_color(SolderMaskColor::Blue);
        rec.hold(&mut ctx, &mut app, 0.9)?;
        app.capture_set_solder_mask_color(SolderMaskColor::MatteBlack);
        rec.hold(&mut ctx, &mut app, 0.9)?;

        // Smoothly zoom back out to overview in Realistic 2D
        app.capture_set_solder_mask_color(SolderMaskColor::Green);
        rec.animate_camera(&mut ctx, &mut app, zoom_pose, overview_pose, 0.9)?;
        rec.hold(&mut ctx, &mut app, 0.45)?;
        rec.finish()?;
    }

    // ── Clip 2: 02_inspect_measure ────────────────────────────────────────────
    if options.matches_clip("02_inspect_measure") {
        ctx.cursor_pos = None;
        ctx.cursor_pressed = false;
        app.capture_close_all_modals();
        app.capture_clear_selection();
        app.capture_set_left_tab(LeftTab::Layers);
        app.capture_set_render_mode(RenderMode::CamXRay);
        app.capture_set_flipped(false);
        app.capture_set_camera_state(overview_pose.cx, overview_pose.cy, overview_pose.nm_per_px);
        ctx.step_frame(&mut app, Vec::new());

        if let Some((pad_a, pad_b, focus_bb)) = app.capture_find_dense_copper_pair() {
            let zoom_pose = CamPose::from_tuple(app.capture_fit_bbox_camera(focus_bb));

            let mut rec = VideoClipRecorder::start(
                "02_inspect_measure",
                ctx.capture_w,
                ctx.capture_h,
                fps,
                mp4_dir.join("02_inspect_measure.mp4"),
                gif_dir.join("02_inspect_measure.gif"),
                ffmpeg.clone(),
            )?;

            // Smoothly zoom into dense copper pad/trace area
            rec.hold(&mut ctx, &mut app, 0.35)?;
            rec.animate_camera(&mut ctx, &mut app, overview_pose, zoom_pose, 0.85)?;

            let vp = app.capture_viewport_rect();
            let start_cursor = pos2(vp.left() + vp.width() * 0.28, vp.top() + vp.height() * 0.28);
            let screen_a = app.capture_world_to_screen(pad_a);
            let screen_b = app.capture_world_to_screen(pad_b);

            // Move synthetic cursor to Pad A and click to select (highlight + Inspector)
            rec.move_cursor(&mut ctx, &mut app, start_cursor, screen_a, 0.5)?;
            rec.click_cursor(&mut ctx, &mut app, screen_a)?;
            rec.hold(&mut ctx, &mut app, 0.75)?;

            // Activate Point-to-Point Ruler (M) with magnetic snapping, sweep Pad A -> Pad B
            app.capture_set_ruler_p2p();
            rec.click_cursor(&mut ctx, &mut app, screen_a)?;
            rec.move_cursor(&mut ctx, &mut app, screen_a, screen_b, 0.85)?;
            rec.click_cursor(&mut ctx, &mut app, screen_b)?;
            rec.hold(&mut ctx, &mut app, 0.8)?;

            // Switch to Min Edge Gap mode and measure edge-to-edge copper clearance
            app.capture_set_ruler_min_edge_gap();
            rec.move_cursor(&mut ctx, &mut app, screen_b, screen_a, 0.35)?;
            rec.click_cursor(&mut ctx, &mut app, screen_a)?;
            rec.move_cursor(&mut ctx, &mut app, screen_a, screen_b, 0.4)?;
            rec.click_cursor(&mut ctx, &mut app, screen_b)?;
            rec.hold(&mut ctx, &mut app, 1.4)?;

            ctx.cursor_pos = None;
            ctx.cursor_pressed = false;
            app.capture_close_all_modals();
            rec.finish()?;
        }
    }

    // ── Clip 3: 03_revision_diff ──────────────────────────────────────────────
    if options.matches_clip("03_revision_diff")
        && let Some(np) = &diff_new_path
    {
        ctx.cursor_pos = None;
        ctx.cursor_pressed = false;
        app.capture_close_all_modals();
        app.capture_clear_selection();
        app.capture_set_flipped(false);
        app.start_diff_sync(std::slice::from_ref(np), &ctx.egui_ctx)?;
        wait_for_diff_worker(&mut ctx, &mut app, Duration::from_secs(60))?;
        app.capture_set_left_tab(LeftTab::Layers);

        let regions = app.capture_demo_diff_regions(3);
        println!(
            "03_revision_diff: stepping through {} changed region(s)",
            regions.len()
        );
        app.capture_set_camera_state(overview_pose.cx, overview_pose.cy, overview_pose.nm_per_px);
        app.capture_set_diff_blink(false, false);
        ctx.step_frame(&mut app, Vec::new());

        let mut rec = VideoClipRecorder::start(
            "03_revision_diff",
            ctx.capture_w,
            ctx.capture_h,
            fps,
            mp4_dir.join("03_revision_diff.mp4"),
            gif_dir.join("03_revision_diff.gif"),
            ffmpeg.clone(),
        )?;

        // Overview in Overlay mode
        rec.hold(&mut ctx, &mut app, 0.55)?;

        let mut cur_pose = overview_pose;
        for (pid, r_idx, bbox) in &regions {
            app.capture_select_diff_region(*pid, *r_idx, *bbox);
            let c = bbox.center();
            let half_x = (bbox.width() as i64 / 2).clamp(2_800_000, 5_200_000);
            let half_y = (bbox.height() as i64 / 2).clamp(2_200_000, 4_200_000);
            let focus = pcb_ir::BBoxNm::new(
                pcb_ir::PointNm::new(c.x.saturating_sub(half_x), c.y.saturating_sub(half_y)),
                pcb_ir::PointNm::new(c.x.saturating_add(half_x), c.y.saturating_add(half_y)),
            );
            let next_pose = CamPose::from_tuple(app.capture_fit_bbox_camera(focus));
            rec.animate_camera(&mut ctx, &mut app, cur_pose, next_pose, 0.55)?;
            rec.hold(&mut ctx, &mut app, 0.65)?;
            cur_pose = next_pose;
        }

        // Toggle A/B Blink mode for ~2.1s with crisp deterministic pulsing
        let blink_cycles = 6;
        let half_period_sec = 0.35;
        for step in 0..blink_cycles {
            let show_new = step % 2 == 1;
            app.capture_set_diff_blink(true, show_new);
            rec.hold(&mut ctx, &mut app, half_period_sec)?;
        }
        app.capture_set_diff_blink(false, false);
        rec.hold(&mut ctx, &mut app, 0.35)?;

        rec.finish()?;
        app.capture_exit_diff();
    }

    // ── Clip 4: 04_drc_checks ─────────────────────────────────────────────────
    if options.matches_clip("04_drc_checks") {
        ctx.cursor_pos = None;
        ctx.cursor_pressed = false;
        app.capture_close_all_modals();
        app.capture_clear_drc_and_reset_selection();
        app.capture_set_render_mode(RenderMode::CamXRay);
        app.capture_set_flipped(false);
        app.capture_run_and_show_drc();

        let findings = app.capture_demo_drc_findings(3);
        app.capture_set_camera_state(overview_pose.cx, overview_pose.cy, overview_pose.nm_per_px);
        ctx.step_frame(&mut app, Vec::new());

        let mut rec = VideoClipRecorder::start(
            "04_drc_checks",
            ctx.capture_w,
            ctx.capture_h,
            fps,
            mp4_dir.join("04_drc_checks.mp4"),
            gif_dir.join("04_drc_checks.gif"),
            ffmpeg.clone(),
        )?;

        rec.hold(&mut ctx, &mut app, 0.55)?;

        let mut cur_pose = overview_pose;
        for (idx, rule_id, focus_bb) in findings {
            app.capture_select_drc_finding(idx, rule_id);
            let next_pose = CamPose::from_tuple(app.capture_fit_bbox_camera(focus_bb));
            rec.animate_camera(&mut ctx, &mut app, cur_pose, next_pose, 0.55)?;
            rec.hold(&mut ctx, &mut app, 1.2)?;
            cur_pose = next_pose;
        }

        rec.finish()?;
        app.capture_clear_drc_and_reset_selection();
    }

    // ── Clip 5: 05_staged_import ──────────────────────────────────────────────
    if options.matches_clip("05_staged_import") {
        ctx.cursor_pos = None;
        ctx.cursor_pressed = false;
        app.capture_close_all_modals();
        app.capture_clear_board();
        app.capture_open_import_staged(std::slice::from_ref(&board_path));
        // Warm up layout & mini-preview cache so frame 0 is crisp and complete
        for _ in 0..2 {
            ctx.step_frame(&mut app, Vec::new());
        }

        let mut rec = VideoClipRecorder::start(
            "05_staged_import",
            ctx.capture_w,
            ctx.capture_h,
            fps,
            mp4_dir.join("05_staged_import.mp4"),
            gif_dir.join("05_staged_import.gif"),
            ffmpeg.clone(),
        )?;

        // 1. Staged package overview: auto-classified layers, drills, PnP, IPC-D-356 + Live Mini-Preview
        rec.hold(&mut ctx, &mut app, 1.35)?;

        // 2. Select Top Copper layer -> Layer Info side pane updates
        app.capture_focus_import_copper();
        rec.hold(&mut ctx, &mut app, 1.05)?;

        // 3. Select NC Drill file -> Layer Info updates dynamically
        app.capture_focus_import_drill();
        rec.hold(&mut ctx, &mut app, 1.05)?;

        // 4. Open Drill / Rout Coordinate Format override card with live preview
        app.capture_open_import_format_popover(FormatPopoverKind::Drill);
        rec.hold(&mut ctx, &mut app, 1.05)?;

        // 5. Confirm import -> dialog closes and full board loads fitted in the main viewport
        app.capture_close_all_modals();
        load_board_and_warm_up(&mut ctx, &mut app, &board_path)?;
        app.capture_set_left_tab(LeftTab::Layers);
        app.capture_set_render_mode(RenderMode::CamXRay);
        app.capture_set_flipped(false);
        app.capture_set_camera_state(overview_pose.cx, overview_pose.cy, overview_pose.nm_per_px);
        ctx.step_frame(&mut app, Vec::new());
        rec.hold(&mut ctx, &mut app, 1.7)?;

        rec.finish()?;
    }

    // ── Clip 6: 06_netlist_highlight ──────────────────────────────────────────
    if options.matches_clip("06_netlist_highlight") {
        ctx.cursor_pos = None;
        ctx.cursor_pressed = false;
        app.capture_close_all_modals();
        app.capture_clear_selection();
        app.capture_set_render_mode(RenderMode::CamXRay);
        app.capture_set_flipped(false);
        app.capture_set_camera_state(overview_pose.cx, overview_pose.cy, overview_pose.nm_per_px);

        wait_for_netlist_worker(&mut ctx, &mut app, Duration::from_secs(60))?;
        app.capture_prepare_nets_panel();
        ctx.step_frame(&mut app, Vec::new());

        let demo_nets = app.capture_demo_physical_nets(3);
        let net_labels: Vec<String> = demo_nets
            .iter()
            .map(|(_, n, _, is_pour)| {
                let kind = if *is_pour { "pour" } else { "trace-only" };
                format!("{n} [{kind}]")
            })
            .collect();
        println!(
            "06_netlist_highlight: highlighting {} net(s): {}",
            demo_nets.len(),
            net_labels.join(", ")
        );

        let mut rec = VideoClipRecorder::start(
            "06_netlist_highlight",
            ctx.capture_w,
            ctx.capture_h,
            fps,
            mp4_dir.join("06_netlist_highlight.mp4"),
            gif_dir.join("06_netlist_highlight.gif"),
            ffmpeg,
        )?;

        // 1. Show full board + Nets panel & IPC-D-356 verification status
        rec.hold(&mut ctx, &mut app, 0.9)?;

        // 2. Step through 1 polygon/pour net (~1.3s), then 2 trace-only signal nets (~1.4s each),
        //    finishing with a smooth zoom-in on the 2nd trace-only net's trace/via routing (~1.4s)
        for (idx, (net_id, _, net_bbox, is_pour)) in demo_nets.iter().enumerate() {
            app.capture_highlight_physical_net(*net_id);
            let is_last = idx + 1 == demo_nets.len();
            if is_last {
                rec.hold(&mut ctx, &mut app, 1.4)?;
                // Smoothly zoom in on the 2nd trace-only net so individual traces & vias shine
                let mut zoom_pose = CamPose::from_tuple(app.capture_fit_bbox_camera(*net_bbox));
                // Keep a tasteful zoom floor so very wide nets still zoom noticeably
                let max_zoom_nm_per_px = overview_pose.nm_per_px * 0.42;
                if zoom_pose.nm_per_px > max_zoom_nm_per_px {
                    zoom_pose.nm_per_px = max_zoom_nm_per_px;
                }
                rec.animate_camera(&mut ctx, &mut app, overview_pose, zoom_pose, 0.7)?;
                rec.hold(&mut ctx, &mut app, 1.4)?;
            } else if *is_pour {
                rec.hold(&mut ctx, &mut app, 1.3)?;
            } else {
                rec.hold(&mut ctx, &mut app, 1.4)?;
            }
        }

        rec.finish()?;
        app.capture_clear_physical_net_highlight();
    }

    Ok(())
}
