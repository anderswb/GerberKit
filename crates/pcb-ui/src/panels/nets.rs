//! Unified Nets panel: extracted physical nets plus imported IPC-D-356 / logical netlists.

use pcb_ir::{
    Board, LogicalNetlist, NetKind, NetlistSourceKind, PhysicalNetId, PhysicalNetlist, PointNm,
    ResolvedLayer,
};

use crate::config::UnitsConfig;

/// Filter chips for the left-drawer Nets & Test Points panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NetsPanelFilter {
    #[default]
    Named,
    Unnamed,
    All,
    Unconnected,
    Tooling,
}

/// Which net source the Nets panel lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NetsPanelView {
    #[default]
    Physical,
    Logical,
}

/// Filter chips for the physical net list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PhysicalNetsFilter {
    #[default]
    All,
    Named,
    Unnamed,
    MultiLayer,
}

/// Persistent UI state for the physical net list.
#[derive(Debug, Clone, Default)]
pub struct PhysicalNetsPanelState {
    pub view: NetsPanelView,
    pub search: String,
    pub filter: PhysicalNetsFilter,
}

/// Physical netlist inputs for [`show_nets_panel`].
#[derive(Clone, Copy)]
pub struct PhysicalNetsInput<'a> {
    pub netlist: Option<&'a PhysicalNetlist>,
    pub highlighted: Option<PhysicalNetId>,
    pub extracting: bool,
}

/// Returns `true` for auto-generated EDA net names (`N123`, `Net-(...)`, `NET_123`, `$123`).
pub fn is_auto_unnamed_net(name: &str) -> bool {
    let s = name.trim();
    if s.is_empty() {
        return true;
    }
    if let Some(rest) = s.strip_prefix('N')
        && !rest.is_empty()
        && rest.bytes().all(|b| b.is_ascii_digit())
    {
        return true;
    }
    if s.starts_with("Net-(") {
        return true;
    }
    if let Some(rest) = s.strip_prefix("NET_")
        && !rest.is_empty()
        && rest.bytes().all(|b| b.is_ascii_digit())
    {
        return true;
    }
    if let Some(rest) = s.strip_prefix('$')
        && !rest.is_empty()
        && rest.bytes().all(|b| b.is_ascii_digit())
    {
        return true;
    }
    false
}

/// Actions emitted by [`show_nets_panel`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetsPanelAction {
    SelectNet(u32),
    ClearNet,
    FitNet(u32),
    JumpToPoint(PointNm),
    ImportNetlist,
    HighlightPhysicalNet(PhysicalNetId),
    FitPhysicalNet(PhysicalNetId),
    ClearPhysicalNet,
    ExtractPhysicalNets,
}

/// Draw the left-drawer Nets panel (physical nets and/or IPC-D-356 logical netlist).
#[allow(clippy::too_many_arguments)]
pub fn show_nets_panel(
    ui: &mut egui::Ui,
    board: &Board,
    selected_net: Option<u32>,
    search_query: &mut String,
    filter: &mut NetsPanelFilter,
    units: &UnitsConfig,
    physical: PhysicalNetsInput<'_>,
    physical_state: &mut PhysicalNetsPanelState,
) -> Option<NetsPanelAction> {
    let has_logical = board.netlist.is_some();
    if has_logical {
        ui.horizontal(|ui| {
            ui.selectable_value(
                &mut physical_state.view,
                NetsPanelView::Physical,
                "Physical Nets",
            );
            ui.selectable_value(
                &mut physical_state.view,
                NetsPanelView::Logical,
                "IPC-D-356",
            );
        });
        ui.add_space(2.0);
    }
    if !has_logical || physical_state.view == NetsPanelView::Physical {
        let mut action = show_physical_nets(ui, physical, physical_state);
        if !has_logical {
            ui.add_space(6.0);
            if ui.small_button("+ Import IPC-D-356 Netlist...").clicked() {
                action = Some(NetsPanelAction::ImportNetlist);
            }
        }
        return action;
    }
    if let Some(nl) = &board.netlist {
        show_logical_nets(ui, board, nl, selected_net, search_query, filter, units)
    } else {
        None
    }
}

fn search_box(ui: &mut egui::Ui, query: &mut String, hint: &str) {
    // Explicit high-contrast border in both Dark and Light themes
    let search_stroke = if ui.visuals().dark_mode {
        ui.visuals().widgets.inactive.bg_stroke
    } else {
        egui::Stroke::new(1.0, egui::Color32::from_gray(175))
    };
    let search_frame = egui::Frame::NONE
        .fill(ui.visuals().extreme_bg_color)
        .stroke(search_stroke)
        .corner_radius(egui::CornerRadius::same(4))
        .inner_margin(egui::Margin::symmetric(6, 3));
    ui.add(
        egui::TextEdit::singleline(query)
            .frame(search_frame)
            .hint_text(hint)
            .desired_width(f32::INFINITY),
    );
}

fn physical_net_name(nl: &PhysicalNetlist, idx: usize) -> String {
    nl.nets[idx]
        .resolved_name
        .clone()
        .unwrap_or_else(|| format!("Net #{}", idx + 1))
}

/// Physical (extracted copper connectivity) net list with search + filter chips.
fn show_physical_nets(
    ui: &mut egui::Ui,
    input: PhysicalNetsInput<'_>,
    state: &mut PhysicalNetsPanelState,
) -> Option<NetsPanelAction> {
    let mut action = None;
    ui.horizontal(|ui| {
        ui.strong("Physical Nets");
        if input.highlighted.is_some() {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("Clear").clicked() {
                    action = Some(NetsPanelAction::ClearPhysicalNet);
                }
            });
        }
    });
    ui.separator();

    let Some(nl) = input.netlist else {
        if input.extracting {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.weak("Extracting physical nets…");
            });
        } else {
            ui.weak("Physical nets have not been extracted yet.");
            ui.add_space(4.0);
            if ui.button("Extract Physical Nets").clicked() {
                action = Some(NetsPanelAction::ExtractPhysicalNets);
            }
        }
        return action;
    };

    let named = nl.nets.iter().filter(|n| n.resolved_name.is_some()).count();
    ui.small(format!(
        "{} nets · {named} named · {} islands · {} vias/drills",
        nl.nets.len(),
        nl.islands.len(),
        nl.bridges.len()
    ));
    search_box(ui, &mut state.search, "Filter physical nets...");
    ui.add_space(3.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        let opts = [
            (PhysicalNetsFilter::All, "All", None),
            (PhysicalNetsFilter::Named, "Named", None),
            (
                PhysicalNetsFilter::Unnamed,
                "Unnamed",
                Some("Show copper nets without a resolved net name (Net #1, Net #2, ...)"),
            ),
            (PhysicalNetsFilter::MultiLayer, "Multi-Layer", None),
        ];
        for (val, lbl, tip) in opts {
            let active = state.filter == val;
            let resp = ui.selectable_label(
                active,
                egui::RichText::new(lbl).size(crate::widgets::FONT_SIZE_BODY),
            );
            let resp = if let Some(t) = tip {
                resp.on_hover_text(t)
            } else {
                resp
            };
            if resp.clicked() {
                state.filter = val;
            }
        }
    });
    ui.separator();

    let q_low = state.search.trim().to_ascii_lowercase();
    let matching: Vec<usize> = nl
        .nets
        .iter()
        .enumerate()
        .filter(|(i, n)| {
            let pass = match state.filter {
                PhysicalNetsFilter::All => true,
                PhysicalNetsFilter::Named => n.resolved_name.is_some(),
                PhysicalNetsFilter::Unnamed => n.resolved_name.is_none(),
                PhysicalNetsFilter::MultiLayer => {
                    if n.routed_layers.is_empty() {
                        n.copper_layers.len() >= 2
                    } else {
                        n.routed_layers.len() >= 2
                    }
                }
            };
            pass && (q_low.is_empty()
                || physical_net_name(nl, *i)
                    .to_ascii_lowercase()
                    .contains(&q_low))
        })
        .map(|(i, _)| i)
        .collect();

    let row_height = ui.spacing().interact_size.y;
    egui::ScrollArea::vertical()
        .id_salt("physical_nets_scroll")
        .auto_shrink([false, false])
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
        .show_rows(ui, row_height, matching.len(), |ui, range| {
            let badge_col = crate::widgets::secondary_text_color(ui.visuals().dark_mode);
            for &idx in &matching[range] {
                let net = &nl.nets[idx];
                let id = net.id;
                let is_sel = input.highlighted == Some(id);
                let routed_count = if net.routed_layers.is_empty() {
                    net.copper_layers.len()
                } else {
                    net.routed_layers.len()
                };
                let via_pad_only = net.copper_layers.len().saturating_sub(routed_count);
                let tip = if via_pad_only > 0 {
                    format!(
                        "{routed_count} routed layers (+{via_pad_only} via-pad only), {} islands, {} vias/drills",
                        net.island_indices.len(),
                        net.bridge_indices.len()
                    )
                } else {
                    format!(
                        "{routed_count} copper layers, {} islands, {} vias/drills",
                        net.island_indices.len(),
                        net.bridge_indices.len()
                    )
                };
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if is_sel
                            && ui
                                .add_enabled(
                                    net.bbox.is_some(),
                                    egui::Button::new(
                                        egui::RichText::new("Fit")
                                            .size(crate::widgets::FONT_SIZE_META),
                                    )
                                    .small(),
                                )
                                .on_hover_text("Zoom viewport to fit this net")
                                .clicked()
                        {
                            action = Some(NetsPanelAction::FitPhysicalNet(id));
                        }
                        ui.label(
                            egui::RichText::new(format!(
                                "{routed_count}L/{}v",
                                net.bridge_indices.len()
                            ))
                            .size(crate::widgets::FONT_SIZE_META)
                            .color(badge_col),
                        )
                        .on_hover_text(tip);
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            let resp = ui
                                .add(
                                    egui::Button::selectable(
                                        is_sel,
                                        egui::RichText::new(physical_net_name(nl, idx))
                                            .size(crate::widgets::FONT_SIZE_BODY),
                                    )
                                    .truncate(),
                                )
                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                .on_hover_text("Click to highlight · double-click to zoom");
                            if resp.double_clicked() {
                                action = Some(NetsPanelAction::FitPhysicalNet(id));
                            } else if resp.clicked() {
                                action = Some(if is_sel {
                                    NetsPanelAction::ClearPhysicalNet
                                } else {
                                    NetsPanelAction::HighlightPhysicalNet(id)
                                });
                            }
                        });
                    });
                });
            }
        });
    action
}

fn show_logical_nets(
    ui: &mut egui::Ui,
    board: &Board,
    nl: &LogicalNetlist,
    selected_net: Option<u32>,
    search_query: &mut String,
    filter: &mut NetsPanelFilter,
    units: &UnitsConfig,
) -> Option<NetsPanelAction> {
    let mut action = None;

    ui.horizontal(|ui| {
        ui.strong("IPC-D-356 Nets & Test Points");
        if selected_net.is_some() {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("Clear").clicked() {
                    action = Some(NetsPanelAction::ClearNet);
                }
            });
        }
    });
    ui.separator();

    // Compact summary header
    let rev_str = match nl.source_kind {
        Some(NetlistSourceKind::IpcD356) => "IPC-D-356",
        Some(NetlistSourceKind::IpcD356A) => "IPC-D-356A",
        Some(NetlistSourceKind::IpcD356B) => "IPC-D-356B",
        Some(NetlistSourceKind::OdbPP) => "ODB++",
        Some(NetlistSourceKind::Ipc2581) => "IPC-2581",
        Some(NetlistSourceKind::GerberX2) => "Gerber X2",
        None => "Netlist",
    };
    let writer = nl
        .ipc356_extras()
        .and_then(|e| e.writer.as_deref())
        .unwrap_or("Unknown writer");
    let named_count = nl
        .nets
        .iter()
        .filter(|n| {
            n.kind != NetKind::Unconnected
                && !is_auto_unnamed_net(board.interner.resolve(n.name).unwrap_or(""))
        })
        .count();
    ui.small(format!(
        "{rev_str} · {writer} · {named_count} nets · {} nodes",
        nl.padstacks.len()
    ));

    search_box(ui, search_query, "Filter nets or RefDes...");
    ui.add_space(3.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        let opts = [
            (NetsPanelFilter::All, "All", None),
            (NetsPanelFilter::Named, "Named", None),
            (
                NetsPanelFilter::Unnamed,
                "Unnamed",
                Some("Show auto-generated EDA net names (e.g. N123, Net-(...))"),
            ),
            (NetsPanelFilter::Unconnected, "N/C", None),
            (NetsPanelFilter::Tooling, "Tooling", None),
        ];
        for (val, lbl, tip) in opts {
            let active = *filter == val;
            let resp = ui.selectable_label(
                active,
                egui::RichText::new(lbl).size(crate::widgets::FONT_SIZE_BODY),
            );
            let resp = if let Some(t) = tip {
                resp.on_hover_text(t)
            } else {
                resp
            };
            if resp.clicked() {
                *filter = val;
            }
        }
    });
    ui.separator();

    let q_low = search_query.trim().to_ascii_lowercase();
    let matching_nets: Vec<u32> = nl
        .nets
        .iter()
        .enumerate()
        .filter_map(|(i, net)| {
            let net_name = board.interner.resolve(net.name).unwrap_or("");
            let is_auto = is_auto_unnamed_net(net_name);
            let pass_filter = match *filter {
                NetsPanelFilter::Named => net.kind != NetKind::Unconnected && !is_auto,
                NetsPanelFilter::Unnamed => net.kind != NetKind::Unconnected && is_auto,
                NetsPanelFilter::All => true,
                NetsPanelFilter::Unconnected => net.kind == NetKind::Unconnected,
                NetsPanelFilter::Tooling => net.padstack_indices.iter().any(|&pi| {
                    nl.padstacks
                        .get(pi as usize)
                        .is_some_and(|ps| ps.hole.is_some_and(|h| !h.plated))
                }),
            };
            if !pass_filter {
                return None;
            }
            if !q_low.is_empty() {
                let name = board.interner.resolve(net.name).unwrap_or("");
                let name_hit = name.to_ascii_lowercase().contains(&q_low);
                let comp_hit = !name_hit
                    && net.padstack_indices.iter().any(|&pi| {
                        nl.padstacks
                            .get(pi as usize)
                            .and_then(|ps| ps.component)
                            .and_then(|c| board.interner.resolve(c))
                            .is_some_and(|cs| cs.to_ascii_lowercase().contains(&q_low))
                    });
                if !name_hit && !comp_hit {
                    return None;
                }
            }
            Some(i as u32)
        })
        .collect();

    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
        .show(ui, |ui| {
            let badge_col = crate::widgets::secondary_text_color(ui.visuals().dark_mode);
            for &net_idx in matching_nets.iter().take(400) {
                let net = &nl.nets[net_idx as usize];
                let name = board.interner.resolve(net.name).unwrap_or("?");
                let is_sel = selected_net == Some(net_idx);
                let vias = net
                    .padstack_indices
                    .iter()
                    .filter(|&&pi| nl.padstacks.get(pi as usize).is_some_and(|p| p.is_via))
                    .count();
                let pins = net.padstack_indices.len().saturating_sub(vias);

                ui.horizontal(|ui| {
                    let count_tip = format!(
                        "{pins} {}, {vias} {}",
                        if pins == 1 { "pin" } else { "pins" },
                        if vias == 1 { "via" } else { "vias" },
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if is_sel
                            && ui
                                .add_enabled(
                                    !net.padstack_indices.is_empty(),
                                    egui::Button::new(
                                        egui::RichText::new("Fit")
                                            .size(crate::widgets::FONT_SIZE_META),
                                    )
                                    .small(),
                                )
                                .on_hover_text("Zoom viewport to fit all nodes on this net")
                                .clicked()
                        {
                            action = Some(NetsPanelAction::FitNet(net_idx));
                        }
                        if ui
                            .add(
                                egui::Label::new(
                                    egui::RichText::new(format!("{pins}p/{vias}v"))
                                        .size(crate::widgets::FONT_SIZE_META)
                                        .color(badge_col),
                                )
                                .sense(egui::Sense::click()),
                            )
                            .on_hover_text(count_tip)
                            .clicked()
                        {
                            action = Some(if is_sel {
                                NetsPanelAction::ClearNet
                            } else {
                                NetsPanelAction::SelectNet(net_idx)
                            });
                        }
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            if ui
                                .add(
                                    egui::Button::selectable(
                                        is_sel,
                                        egui::RichText::new(name)
                                            .size(crate::widgets::FONT_SIZE_BODY),
                                    )
                                    .truncate(),
                                )
                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                .clicked()
                            {
                                action = Some(if is_sel {
                                    NetsPanelAction::ClearNet
                                } else {
                                    NetsPanelAction::SelectNet(net_idx)
                                });
                            }
                        });
                    });
                });

                // Expand pins/vias for the selected net
                if is_sel {
                    ui.indent(("net_nodes", net_idx), |ui| {
                        for &pi in net.padstack_indices.iter().take(120) {
                            let Some(ps) = nl.padstacks.get(pi as usize) else {
                                continue;
                            };
                            let node_label = if ps.is_via {
                                "VIA".to_owned()
                            } else if let Some(cs) = ps.component {
                                let c = board.interner.resolve(cs).unwrap_or("?");
                                let p = ps
                                    .pin
                                    .and_then(|s| board.interner.resolve(s))
                                    .unwrap_or("—");
                                format!("{c}.{p}")
                            } else if ps.hole.is_some_and(|h| !h.plated) {
                                "NPTH Tooling".to_owned()
                            } else {
                                "Test Point".to_owned()
                            };
                            let layer_tag = ps
                                .points
                                .first()
                                .map(|pt| match pt.resolved_layer {
                                    ResolvedLayer::Top => "Top",
                                    ResolvedLayer::Bottom => "Bot",
                                    ResolvedLayer::Both => "Thru",
                                    ResolvedLayer::Inner(_) => "Inr",
                                    ResolvedLayer::Span { .. } => "Span",
                                    ResolvedLayer::Unknown => "?",
                                })
                                .unwrap_or("?");
                            let pos = nl.registered_position(ps);
                            let coords_str = units.format_point(pos);
                            let (row_rect, resp) = ui.allocate_exact_size(
                                egui::vec2(ui.available_width(), 22.0),
                                egui::Sense::click(),
                            );
                            if ui.is_rect_visible(row_rect) {
                                if resp.hovered() {
                                    ui.painter().rect_filled(
                                        row_rect,
                                        egui::CornerRadius::same(4),
                                        ui.visuals().widgets.hovered.weak_bg_fill,
                                    );
                                }
                                let inner = row_rect.shrink2(egui::vec2(4.0, 1.0));
                                let cy = inner.center().y;
                                let fg = ui.visuals().strong_text_color();
                                let muted = ui.visuals().text_color().gamma_multiply(0.75);

                                // Right-aligned coordinates in active display unit
                                let cg = ui.painter().layout_no_wrap(
                                    coords_str,
                                    egui::FontId::proportional(crate::widgets::FONT_SIZE_META),
                                    muted,
                                );
                                let cx = inner.right() - cg.size().x;
                                ui.painter().galley(
                                    egui::pos2(cx, cy - cg.size().y * 0.5),
                                    cg,
                                    muted,
                                );

                                // Left-aligned node label + subtle layer tag
                                let max_w = (cx - inner.left() - 6.0).max(40.0);
                                let left_text = format!("{node_label} · {layer_tag}");
                                let mut job = egui::text::LayoutJob::simple_singleline(
                                    left_text,
                                    egui::FontId::proportional(crate::widgets::FONT_SIZE_BODY),
                                    fg,
                                );
                                job.wrap.max_width = max_w;
                                job.wrap.max_rows = 1;
                                job.wrap.break_anywhere = true;
                                let lg = ui.painter().layout_job(job);
                                ui.painter().galley(
                                    egui::pos2(inner.left(), cy - lg.size().y * 0.5),
                                    lg,
                                    fg,
                                );
                            }
                            if resp.on_hover_text("Click to jump to node").clicked() {
                                action = Some(NetsPanelAction::JumpToPoint(pos));
                            }
                        }
                        if net.padstack_indices.len() > 120 {
                            ui.weak(format!(
                                "... +{} more nodes",
                                net.padstack_indices.len() - 120
                            ));
                        }
                    });
                }
            }
            if matching_nets.len() > 400 {
                ui.weak(format!(
                    "Showing 400 of {} matching nets — narrow search to see more.",
                    matching_nets.len()
                ));
            }
        });

    action
}

#[cfg(test)]
mod tests {
    use super::is_auto_unnamed_net;

    #[test]
    fn classifies_auto_generated_unnamed_nets() {
        assert!(is_auto_unnamed_net("N123"));
        assert!(is_auto_unnamed_net("Net-(R1-Pad1)"));
        assert!(is_auto_unnamed_net("NET_42"));
        assert!(is_auto_unnamed_net("$99"));
        assert!(!is_auto_unnamed_net("GND"));
        assert!(!is_auto_unnamed_net("VCC_3V3"));
        assert!(!is_auto_unnamed_net("N_RESET"));
        assert!(!is_auto_unnamed_net("NET_CLK"));
    }
}
