//! Viewport screen-to-world and world-to-screen coordinate projection helpers.

use egui::{Pos2, Rect};
use pcb_ir::{BBoxNm, PointNm};
use pcb_render::Camera2D;

/// Convert an `egui` screen position inside `rect` to world [`PointNm`].
#[inline]
pub fn screen_to_world(pos: Pos2, camera: &Camera2D, rect: Rect, ppp: f32) -> PointNm {
    let sx = ((pos.x - rect.left()) * ppp) as f64;
    let sy = ((pos.y - rect.top()) * ppp) as f64;
    let w_px = (rect.width() * ppp).max(1.0) as f64;
    let h_px = (rect.height() * ppp).max(1.0) as f64;
    camera.screen_to_world(sx, sy, w_px, h_px)
}

/// Convert a world [`PointNm`] to an `egui` screen position inside `rect`.
#[inline]
pub fn world_to_screen(pt: PointNm, camera: &Camera2D, rect: Rect, ppp: f32) -> Pos2 {
    let w_px = (rect.width() * ppp).max(1.0) as f64;
    let h_px = (rect.height() * ppp).max(1.0) as f64;
    let mut dx_px = (pt.x as f64 - camera.center_x_nm) / camera.nm_per_pixel;
    if camera.flipped_x {
        dx_px = -dx_px;
    }
    let dy_px = (pt.y as f64 - camera.center_y_nm) / camera.nm_per_pixel;
    let sx = (w_px * 0.5 + dx_px) / (ppp as f64);
    let sy = (h_px * 0.5 - dy_px) / (ppp as f64);
    Pos2::new(rect.left() + sx as f32, rect.top() + sy as f32)
}

/// Convert a world [`BBoxNm`] to an `egui::Rect` in screen points.
pub fn world_bbox_to_screen_rect(bbox: BBoxNm, camera: &Camera2D, rect: Rect, ppp: f32) -> Rect {
    let a = world_to_screen(bbox.min, camera, rect, ppp);
    let b = world_to_screen(bbox.max, camera, rect, ppp);
    Rect::from_two_pos(a, b)
}
