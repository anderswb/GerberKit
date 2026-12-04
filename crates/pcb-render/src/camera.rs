//! High-precision `f64` 2D CAD camera with board-origin rebasing and bottom-view flip.

use pcb_ir::{BBoxNm, PointNm};

/// 2D orthographic CAD camera operating in `f64` world nanometers.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Camera2D {
    /// World center point in nanometers (`f64` for sub-micron zoom stability).
    pub center_x_nm: f64,
    pub center_y_nm: f64,
    /// Scale factor: nanometers per physical pixel.
    pub nm_per_pixel: f64,
    /// Horizontal mirror for bottom-side inspection (`V` key).
    pub flipped_x: bool,
}

impl Default for Camera2D {
    fn default() -> Self {
        Self {
            center_x_nm: 0.0,
            center_y_nm: 0.0,
            nm_per_pixel: 100_000.0, // 0.1 mm / px
            flipped_x: false,
        }
    }
}

impl Camera2D {
    /// Fit a board bounding box into a viewport `(width_px, height_px)` with a padding ratio (e.g. `0.05`).
    pub fn fit_bbox(&mut self, bbox: BBoxNm, width_px: f64, height_px: f64, margin_fraction: f64) {
        let w = (bbox.width().max(1)) as f64;
        let h = (bbox.height().max(1)) as f64;
        let center = bbox.center();
        self.center_x_nm = center.x as f64;
        self.center_y_nm = center.y as f64;

        let usable_w = (width_px * (1.0 - 2.0 * margin_fraction)).max(1.0);
        let usable_h = (height_px * (1.0 - 2.0 * margin_fraction)).max(1.0);
        self.nm_per_pixel = (w / usable_w).max(h / usable_h).max(1.0);
    }

    /// Convert a screen pixel offset `(sx, sy)` inside a `(width_px, height_px)` viewport to world `PointNm`.
    pub fn screen_to_world(&self, sx: f64, sy: f64, width_px: f64, height_px: f64) -> PointNm {
        let mut dx_px = sx - width_px * 0.5;
        if self.flipped_x {
            dx_px = -dx_px;
        }
        let dy_px = (height_px * 0.5) - sy; // Y-up in Gerber world space
        let wx = self.center_x_nm + dx_px * self.nm_per_pixel;
        let wy = self.center_y_nm + dy_px * self.nm_per_pixel;
        PointNm::new(wx.round() as i64, wy.round() as i64)
    }

    /// Cursor-centered zoom by `factor` (`> 1.0` zooms in, `< 1.0` zooms out).
    pub fn zoom_at(
        &mut self,
        factor: f64,
        cursor_x: f64,
        cursor_y: f64,
        width_px: f64,
        height_px: f64,
    ) {
        let before = self.screen_to_world(cursor_x, cursor_y, width_px, height_px);
        self.nm_per_pixel = (self.nm_per_pixel / factor).clamp(10.0, 50_000_000.0);
        let after = self.screen_to_world(cursor_x, cursor_y, width_px, height_px);
        self.center_x_nm += (before.x - after.x) as f64;
        self.center_y_nm += (before.y - after.y) as f64;
    }

    /// Compute camera center rebased relative to `board_origin_nm` in `f32` for GPU uniforms.
    #[inline]
    pub fn rebased_center_f32(&self, board_origin_nm: PointNm) -> [f32; 2] {
        [
            (self.center_x_nm - board_origin_nm.x as f64) as f32,
            (self.center_y_nm - board_origin_nm.y as f64) as f32,
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screen_to_world_preserves_center_and_flip() {
        let cam = Camera2D {
            center_x_nm: 1_000_000_000.0,
            center_y_nm: -500_000_000.0,
            nm_per_pixel: 1000.0,
            flipped_x: false,
        };
        assert_eq!(
            cam.screen_to_world(400.0, 300.0, 800.0, 600.0),
            PointNm::new(1_000_000_000, -500_000_000)
        );
    }
}
