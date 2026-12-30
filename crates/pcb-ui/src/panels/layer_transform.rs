//! Per-Layer Transform modal (§6.2) and Two-Object Per-Layer Alignment overlay bar (§6.4).

use egui::{Color32, CornerRadius, Margin, RichText};
use pcb_ir::{Board, LayerTransform, MirrorMode, PointNm};

use crate::config::{DisplayUnit, UnitsConfig};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TransformScope {
    #[default]
    ActiveLayer,
    AllVisibleLayers,
}

#[derive(Debug, Clone)]
pub struct LayerTransformDialogState {
    pub open: bool,
    pub target_layer_idx: usize,
    pub scope: TransformScope,
    pub draft: LayerTransform,
    pub lock_xy_scale: bool,
    /// Snapshot of transforms before editing so Cancel restores cleanly.
    pub initial_transforms: Vec<(usize, LayerTransform)>,
}

impl Default for LayerTransformDialogState {
    fn default() -> Self {
        Self {
            open: false,
            target_layer_idx: 0,
            scope: TransformScope::ActiveLayer,
            draft: LayerTransform::default(),
            lock_xy_scale: true,
            initial_transforms: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayerTransformAction {
    LivePreview,
    Apply,
    Cancel,
    Reset,
}

/// Render the Per-Layer Transform modal dialog (§6.2).
pub fn show_layer_transform_dialog(
    ctx: &egui::Context,
    state: &mut LayerTransformDialogState,
    board: &Board,
    units: &UnitsConfig,
) -> Option<LayerTransformAction> {
    if !state.open {
        return None;
    }

    let mut action: Option<LayerTransformAction> = None;
    let layer_name = board
        .layers
        .get(state.target_layer_idx)
        .map(|l| l.name.as_str())
        .unwrap_or("Layer");

    let modal =
        crate::widgets::app_modal(ctx, egui::Id::unique("layer_transform_modal")).show(ctx, |ui| {
            ui.set_min_width(380.0);
            ui.set_max_width(440.0);

            ui.horizontal(|ui| {
                ui.strong(RichText::new("Layer Transform").size(15.0));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add(egui::Button::new("×").frame(false)).clicked() {
                        action = Some(LayerTransformAction::Cancel);
                    }
                });
            });
            let secondary = if ui.visuals().dark_mode {
                Color32::from_rgb(195, 200, 210)
            } else {
                Color32::from_rgb(65, 70, 80)
            };
            ui.label(RichText::new(format!("Target: {layer_name}")).color(secondary));
            ui.separator();

            let prev_draft = state.draft;
            let prev_scope = state.scope;

            let u_suffix = units.suffix();
            let u_decimals = units.decimals();
            let step_speed = match units.primary {
                DisplayUnit::Mm => 0.05,
                DisplayUnit::Mil => 1.0,
                DisplayUnit::Inch => 0.002,
            };

            egui::Grid::new("layer_transform_grid")
                .num_columns(2)
                .min_col_width(115.0)
                .spacing([12.0, 8.0])
                .show(ui, |ui| {
                    // Scope
                    ui.label("Scope:");
                    ui.horizontal(|ui| {
                        ui.radio_value(
                            &mut state.scope,
                            TransformScope::ActiveLayer,
                            "Active Layer",
                        );
                        ui.radio_value(
                            &mut state.scope,
                            TransformScope::AllVisibleLayers,
                            "All Visible Layers",
                        );
                    });
                    ui.end_row();

                    // Translate X / Y
                    ui.label(format!("Translate ({u_suffix}):"));
                    ui.horizontal(|ui| {
                        let mut tx = units.nm_to_display(state.draft.translate_nm.x);
                        let mut ty = units.nm_to_display(state.draft.translate_nm.y);
                        ui.label("X");
                        if ui
                            .add(
                                egui::DragValue::new(&mut tx)
                                    .speed(step_speed)
                                    .fixed_decimals(u_decimals),
                            )
                            .changed()
                        {
                            state.draft.translate_nm.x = units.display_to_nm(tx);
                        }
                        ui.label("Y");
                        if ui
                            .add(
                                egui::DragValue::new(&mut ty)
                                    .speed(step_speed)
                                    .fixed_decimals(u_decimals),
                            )
                            .changed()
                        {
                            state.draft.translate_nm.y = units.display_to_nm(ty);
                        }
                    });
                    ui.end_row();

                    // Rotate presets + free angle
                    ui.label("Rotate (CCW):");
                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            for (lbl, udeg) in [
                                ("0°", 0),
                                ("90°", 90_000_000),
                                ("180°", 180_000_000),
                                ("270°", 270_000_000),
                            ] {
                                let selected =
                                    state.draft.rotation_udeg.rem_euclid(360_000_000) == udeg;
                                if ui
                                    .add(egui::Button::new(lbl).selected(selected).small())
                                    .clicked()
                                {
                                    state.draft.rotation_udeg = udeg;
                                }
                            }
                        });
                        ui.horizontal(|ui| {
                            let mut deg = (state.draft.rotation_udeg as f64) / 1_000_000.0;
                            if ui
                                .add(
                                    egui::DragValue::new(&mut deg)
                                        .speed(0.5)
                                        .range(-360.0..=360.0)
                                        .suffix("°")
                                        .fixed_decimals(2),
                                )
                                .changed()
                            {
                                state.draft.rotation_udeg = (deg * 1_000_000.0).round() as i32;
                            }
                        });
                    });
                    ui.end_row();

                    // Mirror toggles
                    ui.label("Mirror:");
                    ui.horizontal(|ui| {
                        let mut mx = matches!(state.draft.mirror, MirrorMode::X | MirrorMode::XY);
                        let mut my = matches!(state.draft.mirror, MirrorMode::Y | MirrorMode::XY);
                        if ui.checkbox(&mut mx, "Mirror X").changed()
                            | ui.checkbox(&mut my, "Mirror Y").changed()
                        {
                            state.draft.mirror = match (mx, my) {
                                (false, false) => MirrorMode::None,
                                (true, false) => MirrorMode::X,
                                (false, true) => MirrorMode::Y,
                                (true, true) => MirrorMode::XY,
                            };
                        }
                    });
                    ui.end_row();

                    // Scale X / Y + Lock X/Y
                    ui.label("Scale:");
                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            ui.label("X");
                            if ui
                                .add(
                                    egui::DragValue::new(&mut state.draft.scale_x)
                                        .speed(0.01)
                                        .range(0.001..=1000.0)
                                        .fixed_decimals(4),
                                )
                                .changed()
                                && state.lock_xy_scale
                            {
                                state.draft.scale_y = state.draft.scale_x;
                            }
                            ui.label("Y");
                            if ui
                                .add(
                                    egui::DragValue::new(&mut state.draft.scale_y)
                                        .speed(0.01)
                                        .range(0.001..=1000.0)
                                        .fixed_decimals(4),
                                )
                                .changed()
                                && state.lock_xy_scale
                            {
                                state.draft.scale_x = state.draft.scale_y;
                            }
                        });
                        if ui.checkbox(&mut state.lock_xy_scale, "Lock X/Y").changed()
                            && state.lock_xy_scale
                        {
                            state.draft.scale_y = state.draft.scale_x;
                        }
                    });
                    ui.end_row();
                });

            if (state.draft != prev_draft || state.scope != prev_scope) && action.is_none() {
                action = Some(LayerTransformAction::LivePreview);
            }

            ui.add_space(6.0);
            ui.separator();
            ui.horizontal(|ui| {
                if ui.button("Reset").clicked() {
                    state.draft = LayerTransform::default();
                    action = Some(LayerTransformAction::Reset);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let apply_clicked = crate::widgets::primary_button(ui, "Apply").clicked();
                    if apply_clicked {
                        action = Some(LayerTransformAction::Apply);
                    }
                    if ui.button("Cancel").clicked() {
                        action = Some(LayerTransformAction::Cancel);
                    }
                });
            });
        });

    if modal.should_close() && action.is_none() {
        action = Some(LayerTransformAction::Cancel);
    }

    action
}

/// Interactive Two-Object Per-Layer Alignment state (§6.4).
#[derive(Debug, Clone, Default)]
pub struct TwoObjectAlignState {
    pub active: bool,
    /// Locked target feature on Layer B: `(layer_idx, prim_idx, center_nm)`.
    pub target: Option<(usize, usize, PointNm)>,
    /// Moving feature on Layer A: `(layer_idx, prim_idx, center_nm)`.
    pub source: Option<(usize, usize, PointNm)>,
    /// Computed `P_target - P_source` in exact `i64` nm.
    pub preview_delta: Option<PointNm>,
    /// Snapshot of Layer A's pre-preview transform so Cancel reverts cleanly.
    pub pre_preview_transform: Option<LayerTransform>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TwoObjectAlignAction {
    ApplyToSourceLayer,
    ApplyToAllVisible,
    Cancel,
}

/// Floating contextual top bar shown while Two-Object Layer Alignment is active (§6.4).
pub fn show_two_object_align_bar(
    ui: &mut egui::Ui,
    state: &TwoObjectAlignState,
    board: &Board,
    units: &UnitsConfig,
) -> Option<TwoObjectAlignAction> {
    if !state.active {
        return None;
    }

    let mut action = None;
    let dark = ui.visuals().dark_mode;
    let fill = if dark {
        ui.visuals().extreme_bg_color
    } else {
        Color32::from_rgb(242, 244, 247)
    };

    egui::Panel::top("two_object_align_bar")
        .frame(
            egui::Frame::NONE
                .fill(fill)
                .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
                .corner_radius(CornerRadius::ZERO)
                .inner_margin(Margin::symmetric(10, 6)),
        )
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.strong("Align Layer by Two Objects:");
                match (state.target, state.source, state.preview_delta) {
                    (None, _, _) => {
                        ui.label("Step 1: Click a reference feature on the locked target layer.");
                    }
                    (Some((tb_idx, _, _)), None, _) => {
                        let tb_name = board
                            .layers
                            .get(tb_idx)
                            .map(|l| l.name.as_str())
                            .unwrap_or("Layer B");
                        ui.label(format!(
                            "Target locked on '{tb_name}'. Step 2: Click the matching feature on the layer to align."
                        ));
                    }
                    (Some((tb_idx, _, _)), Some((sa_idx, _, _)), Some(delta)) => {
                        let sa_name = board
                            .layers
                            .get(sa_idx)
                            .map(|l| l.name.as_str())
                            .unwrap_or("Layer A");
                        let tb_name = board
                            .layers
                            .get(tb_idx)
                            .map(|l| l.name.as_str())
                            .unwrap_or("Layer B");
                        ui.monospace(format!(
                            "ΔX {}  ΔY {}",
                            units.format_len(delta.x),
                            units.format_len(delta.y)
                        ));
                        ui.label(format!("('{sa_name}' -> '{tb_name}')"));
                        ui.separator();
                        if ui.button(format!("Apply to {sa_name}")).clicked() {
                            action = Some(TwoObjectAlignAction::ApplyToSourceLayer);
                        }
                        if ui.button("Apply to All Visible Layers").clicked() {
                            action = Some(TwoObjectAlignAction::ApplyToAllVisible);
                        }
                    }
                    _ => {}
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Cancel").clicked() {
                        action = Some(TwoObjectAlignAction::Cancel);
                    }
                });
            });
        });

    action
}

/// Concise human-readable tooltip summarizing a non-identity [`LayerTransform`].
pub fn format_transform_tooltip(tf: &LayerTransform, units: &UnitsConfig) -> String {
    let mut parts = Vec::new();
    if tf.translate_nm != PointNm::ZERO {
        parts.push(format!(
            "Offset: ({}, {})",
            units.format_len(tf.translate_nm.x),
            units.format_len(tf.translate_nm.y)
        ));
    }
    if tf.rotation_udeg != 0 {
        parts.push(format!(
            "Rotate: {:.2}° CCW",
            (tf.rotation_udeg as f64) / 1_000_000.0
        ));
    }
    if tf.mirror != MirrorMode::None {
        parts.push(format!("Mirror: {:?}", tf.mirror));
    }
    if (tf.scale_x - 1.0).abs() >= 1e-6 || (tf.scale_y - 1.0).abs() >= 1e-6 {
        parts.push(format!("Scale: {:.4} × {:.4}", tf.scale_x, tf.scale_y));
    }
    if parts.is_empty() {
        "Identity transform".into()
    } else {
        parts.join("\n")
    }
}
