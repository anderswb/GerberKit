//! Shared small UI interaction helpers (e.g., scroll-wheel cycling on hovered dropdowns).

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
