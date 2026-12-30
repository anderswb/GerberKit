//! Multi-Netlist Verification modal.

use pcb_drc::netlist::{DetectedNetlistSource, LogicalNetlistSource, NetlistVerifyTarget};

use crate::widgets::{app_modal, primary_button, secondary_text_color};

/// Open-modal state: detected logical sources plus the "remember" checkbox.
#[derive(Debug, Clone)]
pub(crate) struct NetlistModalState {
    pub(crate) sources: Vec<DetectedNetlistSource>,
    pub(crate) remember: bool,
}

impl NetlistModalState {
    pub(crate) fn new(sources: Vec<DetectedNetlistSource>) -> Self {
        Self {
            sources,
            remember: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NetlistModalAction {
    Verify {
        target: NetlistVerifyTarget,
        remember: bool,
    },
    Skip,
}

fn source_label(s: &DetectedNetlistSource) -> String {
    match s.source {
        LogicalNetlistSource::Ipc356 => format!("IPC-D-356 ({} nets)", s.net_count),
        LogicalNetlistSource::GerberX2 => format!("Gerber X2 %TO.N ({} nets)", s.net_count),
    }
}

/// Show the modal; returns the user's choice once a button is clicked (or `Skip` on close).
pub(crate) fn show_netlist_modal(
    ctx: &egui::Context,
    state: &mut NetlistModalState,
) -> Option<NetlistModalAction> {
    let has = |src| state.sources.iter().any(|s| s.source == src);
    let (has_ipc, has_x2) = (
        has(LogicalNetlistSource::Ipc356),
        has(LogicalNetlistSource::GerberX2),
    );
    let mut target = None;
    let mut skip = false;

    let modal =
        app_modal(ctx, egui::Id::unique("gerberkit_netlist_verify_modal")).show(ctx, |ui| {
            ui.set_min_width(420.0);
            let sec_col = secondary_text_color(ui.visuals().dark_mode);
            ui.label(
                egui::RichText::new("Multiple Netlists Detected")
                    .size(17.0)
                    .strong(),
            );
            ui.add_space(4.0);
            ui.colored_label(
                sec_col,
                "This board carries more than one logical netlist. Choose which to verify the \
             extracted physical connectivity against.",
            );
            ui.add_space(8.0);
            for s in &state.sources {
                ui.label(format!("•  {}", source_label(s)));
            }
            ui.add_space(8.0);
            ui.checkbox(&mut state.remember, "Remember my choice in Settings");
            ui.add_space(10.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if primary_button(ui, "Verify All").clicked() {
                    target = Some(NetlistVerifyTarget::All);
                }
                if has_x2 && ui.button("Verify Gerber X2").clicked() {
                    target = Some(NetlistVerifyTarget::GerberX2Only);
                }
                if has_ipc && ui.button("Verify IPC-D-356").clicked() {
                    target = Some(NetlistVerifyTarget::Ipc356Only);
                }
                if ui.button("Skip").clicked() {
                    skip = true;
                }
            });
        });

    if let Some(target) = target {
        return Some(NetlistModalAction::Verify {
            target,
            remember: state.remember,
        });
    }
    (skip || modal.should_close()).then_some(NetlistModalAction::Skip)
}
