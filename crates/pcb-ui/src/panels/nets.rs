//! Nets & Test Points browser panel for imported IPC-D-356 / logical netlists.

use pcb_ir::{Board, NetKind, NetlistSourceKind, PointNm, ResolvedLayer};

use crate::config::UnitsConfig;

/// Filter chips for the left-drawer Nets & Test Points panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NetsPanelFilter {
    #[default]
    Named,
    All,
    Unconnected,
    Tooling,
}

/// Actions emitted by [`show_nets_panel`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetsPanelAction {
    SelectNet(u32),
    ClearNet,
    FitNet(u32),
    JumpToPoint(PointNm),
    ImportNetlist,
}

/// Draw the left-drawer Nets & Test Points browser for an imported IPC-D-356 / logical netlist.
pub fn show_nets_panel(
    ui: &mut egui::Ui,
    board: &Board,
    selected_net: Option<u32>,
    search_query: &mut String,
    filter: &mut NetsPanelFilter,
    units: &UnitsConfig,
) -> Option<NetsPanelAction> {
    let mut action = None;

    ui.horizontal(|ui| {
        ui.strong("Nets & Test Points");
        if selected_net.is_some() {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("Clear").clicked() {
                    action = Some(NetsPanelAction::ClearNet);
                }
            });
        }
    });
    ui.separator();

    let Some(nl) = &board.netlist else {
        ui.weak("No logical netlist loaded.");
        ui.small(
            "Import an IPC-D-356 / 356A / 356B (.ipc, .356, .d356) file alongside your Gerbers.",
        );
        ui.add_space(6.0);
        if ui.button("+ Add IPC-356 Netlist...").clicked() {
            action = Some(NetsPanelAction::ImportNetlist);
        }
        return action;
    };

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
        .filter(|n| n.kind != NetKind::Unconnected)
        .count();
    ui.small(format!(
        "{rev_str} · {writer} · {named_count} nets · {} nodes",
        nl.padstacks.len()
    ));

    // Search + filter chips
    ui.add(
        egui::TextEdit::singleline(search_query)
            .hint_text("Filter nets or RefDes...")
            .desired_width(f32::INFINITY),
    );
    ui.horizontal_wrapped(|ui| {
        ui.selectable_value(filter, NetsPanelFilter::Named, "Named");
        ui.selectable_value(filter, NetsPanelFilter::All, "All");
        ui.selectable_value(filter, NetsPanelFilter::Unconnected, "N/C");
        ui.selectable_value(filter, NetsPanelFilter::Tooling, "Tooling");
    });
    ui.separator();

    let q_low = search_query.trim().to_ascii_lowercase();
    let matching_nets: Vec<u32> = nl
        .nets
        .iter()
        .enumerate()
        .filter_map(|(i, net)| {
            let pass_filter = match *filter {
                NetsPanelFilter::Named => net.kind != NetKind::Unconnected,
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

    egui::ScrollArea::vertical().show(ui, |ui| {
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
                let label = format!("{name}  ({pins}p/{vias}v)");
                if ui.selectable_label(is_sel, label).clicked() {
                    action = Some(if is_sel {
                        NetsPanelAction::ClearNet
                    } else {
                        NetsPanelAction::SelectNet(net_idx)
                    });
                }
                if is_sel
                    && ui
                        .add_enabled(
                            !net.padstack_indices.is_empty(),
                            egui::Button::new("Fit").small(),
                        )
                        .on_hover_text("Zoom viewport to fit all nodes on this net")
                        .clicked()
                {
                    action = Some(NetsPanelAction::FitNet(net_idx));
                }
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
                        if ui
                            .small_button(format!(
                                "{node_label} [{layer_tag}] {}",
                                units.format_point(pos)
                            ))
                            .clicked()
                        {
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
