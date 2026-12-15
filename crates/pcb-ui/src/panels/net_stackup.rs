//! Inspector physical net views and the Net Stackup cross-section widget.

use std::collections::BTreeMap;

use egui::{Color32, CornerRadius, RichText, Stroke};
use pcb_ir::{Board, Layer, LayerDisplay, LayerRole, PhysicalNet, PhysicalNetId, PhysicalNetlist};

use super::inspector::{
    InspectorAction, badge_pill, inspector_card, kv_dim_row, kv_grid, kv_point_row, kv_text_row,
    section_eyebrow,
};
use crate::config::UnitsConfig;
use crate::widgets::secondary_text_color;

const VIA_ACCENT: Color32 = Color32::from_rgb(255, 244, 158);
const MAX_SPAN_BARS: usize = 12;

fn net_label(net: &PhysicalNet) -> String {
    net.resolved_name
        .clone()
        .unwrap_or_else(|| format!("Net #{}", net.id.0 + 1))
}

/// "PHYSICAL NET" card for a selected copper / drill primitive.
pub(super) fn show_primitive_physical_net_card(
    ui: &mut egui::Ui,
    netlist: &PhysicalNetlist,
    layer: &Layer,
    layer_idx: usize,
    prim_idx: usize,
    action: &mut Option<InspectorAction>,
) {
    if !matches!(
        layer.role,
        LayerRole::Copper { .. } | LayerRole::Drill { .. }
    ) {
        return;
    }
    section_eyebrow(ui, "PHYSICAL NET");
    inspector_card(ui, |ui| {
        let net = netlist
            .net_for_primitive(layer_idx, prim_idx as u32)
            .and_then(|id| netlist.nets.get(id.0 as usize));
        match net {
            Some(net) => {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(net_label(net)).strong());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .small_button("Highlight Net")
                            .on_hover_text("Highlight this copper net on the canvas (Ctrl+Click)")
                            .clicked()
                        {
                            *action = Some(InspectorAction::HighlightPhysicalNet(net.id));
                        }
                    });
                });
            }
            None => {
                ui.colored_label(
                    secondary_text_color(ui.visuals().dark_mode),
                    "Not part of an extracted physical net.",
                );
            }
        }
    });
}

/// Full Inspector view for an active [`PhysicalNet`] selection.
pub(super) fn show_physical_net_inspector(
    ui: &mut egui::Ui,
    board: &Board,
    netlist: &PhysicalNetlist,
    id: PhysicalNetId,
    layer_displays: &[LayerDisplay],
    units: &UnitsConfig,
    action: &mut Option<InspectorAction>,
) {
    let Some(net) = netlist.nets.get(id.0 as usize) else {
        return;
    };
    let name = net_label(net);
    let islands = net.island_indices.len();
    let bridges = net.bridge_indices.len();
    let layers_str = net
        .copper_layers
        .iter()
        .map(|l| format!("L{l}"))
        .collect::<Vec<_>>()
        .join(", ");

    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
        .show(ui, |ui| {
            inspector_card(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(&name).size(15.0).strong());
                    badge_pill(ui, "Physical Net");
                });
                ui.add_space(2.0);
                ui.horizontal(|ui| {
                    ui.label(format!(
                        "{islands} {} · {bridges} {}",
                        if islands == 1 { "island" } else { "islands" },
                        if bridges == 1 {
                            "via/drill"
                        } else {
                            "vias/drills"
                        },
                    ));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add_enabled(net.bbox.is_some(), egui::Button::new("Fit").small())
                            .on_hover_text("Zoom viewport to this net")
                            .clicked()
                        {
                            *action = Some(InspectorAction::FitPhysicalNet(id));
                        }
                    });
                });
            });

            section_eyebrow(ui, "NET SUMMARY");
            inspector_card(ui, |ui| {
                kv_grid(ui, "inspector_physical_net_grid", |ui| {
                    kv_text_row(ui, "Name", &name, action);
                    kv_text_row(ui, "Islands", &islands.to_string(), action);
                    kv_text_row(ui, "Vias/Drills", &bridges.to_string(), action);
                    if !layers_str.is_empty() {
                        kv_text_row(ui, "Layers", &layers_str, action);
                    }
                    if let Some(bb) = net.bbox {
                        kv_point_row(ui, "BBox Min", bb.min, units, action);
                        kv_point_row(ui, "BBox Max", bb.max, units, action);
                        kv_dim_row(ui, "Width", bb.width() as i64, units, action);
                        kv_dim_row(ui, "Height", bb.height() as i64, units, action);
                    }
                });
            });

            section_eyebrow(ui, "STACKUP CROSS-SECTION");
            inspector_card(ui, |ui| {
                paint_net_stackup(ui, board, netlist, net, layer_displays);
            });
        });
}

/// Horizontal bars per copper layer (`L1..LN`) joined by vertical via/PTH span bars.
pub(super) fn paint_net_stackup(
    ui: &mut egui::Ui,
    board: &Board,
    netlist: &PhysicalNetlist,
    net: &PhysicalNet,
    layer_displays: &[LayerDisplay],
) {
    let mut colors: BTreeMap<u16, Color32> = BTreeMap::new();
    for (li, layer) in board.layers.iter().enumerate() {
        if let LayerRole::Copper { index, .. } = layer.role {
            let [r, g, b] = layer_displays
                .get(li)
                .map_or(layer.display.color_rgb, |d| d.color_rgb);
            colors.entry(index).or_insert(Color32::from_rgb(r, g, b));
        }
    }
    let n_layers = colors.keys().copied().max().unwrap_or(0);
    if n_layers == 0 {
        ui.weak("No copper layers.");
        return;
    }

    let mut spans: BTreeMap<(u16, u16), usize> = BTreeMap::new();
    for b in net
        .bridge_indices
        .iter()
        .filter_map(|&i| netlist.bridges.get(i as usize))
    {
        let (a, z) = b.effective_span;
        *spans.entry((a.min(z), a.max(z))).or_default() += 1;
    }

    let row_h = 18.0;
    let label_w = 28.0;
    let width = ui.available_width().max(120.0);
    let (rect, resp) = ui.allocate_exact_size(
        egui::vec2(width, row_h * n_layers as f32 + 4.0),
        egui::Sense::hover(),
    );
    let painter = ui.painter_at(rect);
    let dark = ui.visuals().dark_mode;
    let muted = ui.visuals().widgets.inactive.bg_fill;
    let label_col = secondary_text_color(dark);
    let bar_left = rect.left() + label_w;
    let bar_right = rect.right() - 2.0;
    let row_center = |l: u16| rect.top() + 2.0 + row_h * (f32::from(l) - 0.5);

    for l in 1..=n_layers {
        let cy = row_center(l);
        painter.text(
            egui::pos2(rect.left() + 2.0, cy),
            egui::Align2::LEFT_CENTER,
            format!("L{l}"),
            egui::FontId::monospace(11.0),
            label_col,
        );
        let touched = net.copper_layers.contains(&l);
        let fill = if touched {
            colors.get(&l).copied().unwrap_or(VIA_ACCENT)
        } else {
            muted
        };
        let bar = egui::Rect::from_min_max(
            egui::pos2(bar_left, cy - 3.5),
            egui::pos2(bar_right, cy + 3.5),
        );
        painter.rect_filled(bar, CornerRadius::same(2), fill);
    }

    let shown: Vec<_> = spans.iter().take(MAX_SPAN_BARS).collect();
    let slots = shown.len() as f32 + 1.0;
    let mut tip = Vec::new();
    for (i, &(&(from, to), &count)) in shown.iter().enumerate() {
        let x = bar_left + (bar_right - bar_left) * (i as f32 + 1.0) / slots;
        let top = row_center(from.max(1)) - 6.0;
        let bot = row_center(to.min(n_layers)) + 6.0;
        let via = egui::Rect::from_min_max(egui::pos2(x - 2.5, top), egui::pos2(x + 2.5, bot));
        painter.rect_filled(via, CornerRadius::same(2), VIA_ACCENT);
        painter.rect_stroke(
            via,
            CornerRadius::same(2),
            Stroke::new(1.0, Color32::from_black_alpha(140)),
            egui::StrokeKind::Outside,
        );
        tip.push(format!("L{from}–L{to}: {count}"));
    }
    if spans.len() > MAX_SPAN_BARS {
        tip.push(format!("+{} more spans", spans.len() - MAX_SPAN_BARS));
    }
    if !tip.is_empty() {
        resp.on_hover_text(format!("Via / PTH spans\n{}", tip.join("\n")));
    }
}
