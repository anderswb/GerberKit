//! Contextual top Diff Controls toolbar (view mode, blink, channels, alignment, navigation).

use std::time::Instant;

use egui::Color32;
use pcb_diff::{AlignmentOffset, ProfileAlignAnchor, auto_align_profile};
use pcb_ir::Board;
use pcb_render::{DiffPalette, DiffViewMode};

use crate::config::{DisplayUnit, UnitsConfig};
use crate::widgets::{secondary_text_color, wheel_cycle_slice};

use super::state::{DiffSessionState, DiffUiAction, SnapAlignState};

/// Slim contextual Diff Controls bar rendered in place of the standard top toolbar while Diff Mode is active.
pub fn show_diff_controls_bar(
    ui: &mut egui::Ui,
    session: &mut DiffSessionState,
    board_old: &Board,
    units: &UnitsConfig,
    seen_coach_mark: &mut bool,
    coach_mark_dismissed: &mut bool,
) -> Vec<DiffUiAction> {
    let mut actions = Vec::new();
    let dark = ui.visuals().dark_mode;
    let sec_col = secondary_text_color(dark);

    ui.horizontal_wrapped(|ui| {
        // Boards: Old: <old_name> <> New: <new_name>
        ui.strong(format!("Old: {}", board_old.name));
        ui.colored_label(sec_col, "<>");
        ui.strong(format!("New: {}", session.board_new.name));
        ui.separator();

        // View: Old | New | Overlay | Diff Only | Blink
        for &mode in DiffViewMode::ALL {
            let active = session.style.blink_override.is_none() && session.global_mode == mode;
            if ui
                .selectable_label(active, mode.label())
                .on_hover_text(match mode {
                    DiffViewMode::Old => "Show Old revision only",
                    DiffViewMode::New => "Show New revision only",
                    DiffViewMode::Overlay => "Show Added + Removed + dimmed Unchanged",
                    DiffViewMode::DiffOnly => "Show ONLY Added + Removed (hide Unchanged)",
                })
                .clicked()
            {
                session.global_mode = mode;
                session.auto_blink_hz = None;
                session.style.blink_override = None;
            }
        }

        ui.separator();

        // Auto-blink selector
        let blink_label = match session.auto_blink_hz {
            None => "Blink: Off".to_string(),
            Some(hz) => format!(
                "Blink: {hz:.0}Hz ({})",
                if session.blink_show_new { "New" } else { "Old" }
            ),
        };
        let blink_resp = egui::ComboBox::from_id_salt("diff_auto_blink")
            .selected_text(blink_label)
            .width(128.0)
            .truncate()
            .show_ui(ui, |ui| {
                if ui
                    .selectable_label(session.auto_blink_hz.is_none(), "Off")
                    .clicked()
                {
                    session.auto_blink_hz = None;
                    session.style.blink_override = None;
                }
                for hz in [1.0f32, 2.0f32] {
                    if ui
                        .selectable_label(session.auto_blink_hz == Some(hz), format!("{hz:.0} Hz"))
                        .clicked()
                    {
                        session.auto_blink_hz = Some(hz);
                        session.last_blink_toggle = Instant::now();
                        session.style.blink_override = Some(session.blink_show_new);
                    }
                }
            });
        let blink_opts: [Option<f32>; 3] = [None, Some(1.0), Some(2.0)];
        if wheel_cycle_slice(
            ui,
            &blink_resp.response,
            &mut session.auto_blink_hz,
            &blink_opts,
        ) {
            if session.auto_blink_hz.is_some() {
                session.last_blink_toggle = Instant::now();
                session.style.blink_override = Some(session.blink_show_new);
            } else {
                session.style.blink_override = None;
            }
        }

        ui.separator();

        // Visibility channel pills (neutral surface + semantic colored dot & border)
        let add_col = match session.style.palette {
            DiffPalette::ClassicRedGreen => Color32::from_rgb(0x22, 0xC5, 0x5E),
            DiffPalette::ColorblindBlueOrange => Color32::from_rgb(0x00, 0x72, 0xB2),
        };
        let rem_col = match session.style.palette {
            DiffPalette::ClassicRedGreen => Color32::from_rgb(0xEF, 0x44, 0x44),
            DiffPalette::ColorblindBlueOrange => Color32::from_rgb(0xD5, 0x5E, 0x00),
        };
        let unchanged_col = if dark {
            Color32::from_rgb(148, 163, 184)
        } else {
            Color32::from_rgb(100, 116, 139)
        };

        let any_diff_view = session.has_any_diff_view();
        let any_overlay_view = session.has_any_overlay_view();

        if diff_channel_chip(
            ui,
            any_diff_view,
            any_diff_view && session.style.show_added,
            add_col,
            "+ Added",
            "Toggle Added material (Key 1)",
            "Switch to Overlay or Diff Only to filter Added/Removed channels",
        )
        .clicked()
        {
            session.style.show_added = !session.style.show_added;
        }
        if diff_channel_chip(
            ui,
            any_diff_view,
            any_diff_view && session.style.show_removed,
            rem_col,
            "- Removed",
            "Toggle Removed material (Key 2)",
            "Switch to Overlay or Diff Only to filter Added/Removed channels",
        )
        .clicked()
        {
            session.style.show_removed = !session.style.show_removed;
        }
        if diff_channel_chip(
            ui,
            any_overlay_view,
            any_overlay_view && session.style.show_unchanged,
            unchanged_col,
            "= Unchanged",
            "Toggle Unchanged overlap in Overlay mode (Key 3)",
            "Switch to Overlay mode to toggle Unchanged overlap",
        )
        .clicked()
        {
            session.style.show_unchanged = !session.style.show_unchanged;
        }

        if any_overlay_view && session.style.show_unchanged {
            ui.colored_label(sec_col, "Opacity");
            ui.scope(|ui| {
                ui.spacing_mut().slider_width = 72.0;
                ui.add(
                    egui::Slider::new(&mut session.style.unchanged_opacity, 0.05..=0.85)
                        .show_value(false),
                )
                .on_hover_text("Unchanged overlap opacity");
            });
            ui.label(format!("{:.0}%", session.style.unchanged_opacity * 100.0));
        }

        // Colorblind palette toggle
        let cb = session.style.palette == DiffPalette::ColorblindBlueOrange;
        if ui
            .add_enabled(any_diff_view, egui::Button::selectable(cb, "Colorblind"))
            .on_hover_text("Toggle Colorblind-safe Blue/Orange palette")
            .on_disabled_hover_text("Switch to Overlay or Diff Only to use diff color palettes")
            .clicked()
        {
            session.style.palette = if cb {
                DiffPalette::ClassicRedGreen
            } else {
                DiffPalette::ColorblindBlueOrange
            };
        }

        ui.separator();

        // Alignment popover
        let align_text = format!(
            "Align: ({}, {})",
            units.format_len(session.alignment.dx_nm),
            units.format_len(session.alignment.dy_nm),
        );
        ui.menu_button(align_text, |ui| {
            let bl_off = auto_align_profile(
                board_old,
                &session.board_new,
                ProfileAlignAnchor::BottomLeft,
            );
            let ctr_off =
                auto_align_profile(board_old, &session.board_new, ProfileAlignAnchor::Center);
            if ui
                .add_enabled(
                    session.alignment != AlignmentOffset::ZERO,
                    egui::Button::new("Reset Origin (0, 0)"),
                )
                .clicked()
            {
                actions.push(DiffUiAction::SetAlignment(AlignmentOffset::ZERO));
                ui.close();
            }
            if ui
                .add_enabled(
                    bl_off.is_some_and(|o| o != session.alignment),
                    egui::Button::new("Auto-Align Board Outline (Bottom-Left)"),
                )
                .clicked()
            {
                if let Some(off) = bl_off {
                    actions.push(DiffUiAction::SetAlignment(off));
                }
                ui.close();
            }
            if ui
                .add_enabled(
                    ctr_off.is_some_and(|o| o != session.alignment),
                    egui::Button::new("Auto-Align Board Outline (Center)"),
                )
                .clicked()
            {
                if let Some(off) = ctr_off {
                    actions.push(DiffUiAction::SetAlignment(off));
                }
                ui.close();
            }
            ui.separator();
            if session.snap_align == SnapAlignState::Off {
                if ui.button("2-Point Snap Align…").clicked() {
                    actions.push(DiffUiAction::StartSnapAlign);
                    ui.close();
                }
            } else if ui.button("Cancel 2-Point Snap Align").clicked() {
                actions.push(DiffUiAction::CancelSnapAlign);
                ui.close();
            }
            ui.separator();
            let mut dx_val = units.nm_to_display(session.alignment.dx_nm);
            let mut dy_val = units.nm_to_display(session.alignment.dy_nm);
            let u_suffix = units.suffix();
            let u_decimals = units.decimals();
            let step_speed = match units.primary {
                DisplayUnit::Mm => 0.05,
                DisplayUnit::Mil => 1.0,
                DisplayUnit::Inch => 0.002,
            };
            let mut changed = false;
            ui.horizontal(|ui| {
                ui.label(format!("ΔX ({u_suffix}):"));
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut dx_val)
                            .speed(step_speed)
                            .fixed_decimals(u_decimals),
                    )
                    .changed();
            });
            ui.horizontal(|ui| {
                ui.label(format!("ΔY ({u_suffix}):"));
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut dy_val)
                            .speed(step_speed)
                            .fixed_decimals(u_decimals),
                    )
                    .changed();
            });
            if changed {
                actions.push(DiffUiAction::SetAlignment(AlignmentOffset {
                    dx_nm: units.display_to_nm(dx_val),
                    dy_nm: units.display_to_nm(dy_val),
                }));
            }
        });

        ui.separator();

        // Change navigation
        let total = session.total_region_count();
        let has_filtered_regions = !session.filtered_regions().is_empty();
        if ui
            .add_enabled(has_filtered_regions, egui::Button::new("< P").small())
            .on_hover_text("Previous change (P)")
            .on_disabled_hover_text("No change regions match the current filter")
            .clicked()
        {
            actions.push(DiffUiAction::StepRegion(-1));
        }
        let nav_label = if session.worker_running {
            format!("{total}Δ…")
        } else {
            format!("{total}Δ")
        };
        let nav_text = if session.changes_drawer_open {
            egui::RichText::new(nav_label)
                .strong()
                .color(ui.visuals().selection.stroke.color)
        } else {
            egui::RichText::new(nav_label).strong()
        };
        if ui
            .add(
                egui::Button::selectable(session.changes_drawer_open, nav_text)
                    .wrap_mode(egui::TextWrapMode::Extend),
            )
            .on_hover_text("Toggle Changes list drawer")
            .clicked()
        {
            session.changes_drawer_open = !session.changes_drawer_open;
        }
        if ui
            .add_enabled(has_filtered_regions, egui::Button::new("N >").small())
            .on_hover_text("Next change (N)")
            .on_disabled_hover_text("No change regions match the current filter")
            .clicked()
        {
            actions.push(DiffUiAction::StepRegion(1));
        }

        ui.separator();

        if ui
            .small_button("Swap")
            .on_hover_text("Swap Old and New revisions")
            .clicked()
        {
            actions.push(DiffUiAction::SwapRevisions);
        }
        if ui
            .small_button("Exit Diff")
            .on_hover_text("Return to single-board view")
            .clicked()
        {
            actions.push(DiffUiAction::ExitDiff);
        }
    });

    if !*seen_coach_mark {
        let tip_bg = if dark {
            Color32::from_rgb(24, 34, 48)
        } else {
            Color32::from_rgb(235, 243, 252)
        };
        let tip_fg = if dark {
            Color32::from_rgb(165, 215, 255)
        } else {
            Color32::from_rgb(16, 76, 145)
        };
        egui::Frame::NONE
            .fill(tip_bg)
            .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
            .corner_radius(egui::CornerRadius::same(4))
            .inner_margin(egui::Margin::symmetric(8, 3))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.colored_label(tip_fg, egui::RichText::new("Diff Tip:").strong());
                    ui.label(
                        "Overlay superimposes Old and New revisions; Diff Only isolates exact vector XOR changes. Press N / P to step through change regions.",
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.add(egui::Button::new("Got it").small()).clicked() {
                            *seen_coach_mark = true;
                            *coach_mark_dismissed = true;
                        }
                    });
                });
            });
    }

    if session.snap_align != SnapAlignState::Off {
        ui.horizontal(|ui| {
            let prompt = match session.snap_align {
                SnapAlignState::PickOld => {
                    "2-Point Snap Align (1/2): Click a reference feature on the OLD board (Esc to cancel)"
                }
                SnapAlignState::PickNew { .. } => {
                    "2-Point Snap Align (2/2): Click the matching feature on the NEW board (Esc to cancel)"
                }
                SnapAlignState::Off => "",
            };
            ui.colored_label(crate::widgets::warning_amber(ui.visuals().dark_mode), prompt);
        });
    }

    actions
}

/// Theme-aware neutral toggle pill with a semantic colored dot and border for diff channels.
fn diff_channel_chip(
    ui: &mut egui::Ui,
    enabled: bool,
    selected: bool,
    accent_color: Color32,
    label: &str,
    tooltip: &str,
    disabled_tooltip: &str,
) -> egui::Response {
    ui.add_enabled_ui(enabled, |ui| {
        let dark = ui.visuals().dark_mode;
        let alpha_mul = if enabled {
            1.0
        } else {
            ui.visuals().disabled_alpha
        };
        let font = egui::TextStyle::Button.resolve(ui.style());
        let text_col = if selected {
            ui.visuals().strong_text_color()
        } else {
            secondary_text_color(dark)
        }
        .gamma_multiply(alpha_mul);
        let galley = ui
            .painter()
            .layout_no_wrap(label.to_owned(), font, text_col);
        let pad_x = 7.0;
        let dot_d = 8.0;
        let gap = 5.0;
        let desired = egui::vec2(
            pad_x * 2.0 + dot_d + gap + galley.size().x,
            ui.spacing().interact_size.y,
        );
        let (rect, resp) = ui.allocate_exact_size(desired, egui::Sense::click());
        if ui.is_rect_visible(rect) {
            let corner = egui::CornerRadius::same(4);
            let (bg_fill, border_stroke) = if selected {
                let neutral_bg = if dark {
                    if resp.hovered() {
                        Color32::from_rgb(46, 51, 61)
                    } else {
                        Color32::from_rgb(36, 40, 48)
                    }
                } else if resp.hovered() {
                    Color32::from_rgb(235, 239, 246)
                } else {
                    Color32::from_rgb(245, 247, 250)
                };
                (
                    neutral_bg.gamma_multiply(alpha_mul),
                    egui::Stroke::new(1.25, accent_color.gamma_multiply(alpha_mul)),
                )
            } else {
                let bg = if resp.hovered() {
                    ui.visuals().widgets.hovered.weak_bg_fill
                } else {
                    Color32::TRANSPARENT
                };
                (bg, ui.visuals().widgets.noninteractive.bg_stroke)
            };
            ui.painter().rect(
                rect,
                corner,
                bg_fill,
                border_stroke,
                egui::StrokeKind::Inside,
            );

            let dot_center = egui::pos2(rect.left() + pad_x + dot_d * 0.5, rect.center().y);
            let dot_fill = if selected {
                accent_color.gamma_multiply(alpha_mul)
            } else {
                accent_color.gamma_multiply(0.45 * alpha_mul)
            };
            ui.painter()
                .circle_filled(dot_center, dot_d * 0.5, dot_fill);
            ui.painter().circle_stroke(
                dot_center,
                dot_d * 0.5,
                egui::Stroke::new(
                    0.75,
                    Color32::from_black_alpha(if dark { 110 } else { 70 })
                        .gamma_multiply(alpha_mul),
                ),
            );
            let text_pos = egui::pos2(
                rect.left() + pad_x + dot_d + gap,
                rect.center().y - galley.size().y * 0.5,
            );
            ui.painter().galley(text_pos, galley, text_col);
        }
        let resp = if enabled {
            resp.on_hover_cursor(egui::CursorIcon::PointingHand)
        } else {
            resp
        };
        resp.on_hover_text(tooltip)
            .on_disabled_hover_text(disabled_tooltip)
    })
    .inner
}
