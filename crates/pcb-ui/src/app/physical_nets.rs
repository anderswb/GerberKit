//! Physical netlist state on [`GerberKitApp`]: on-demand extraction, net highlighting,
//! canvas picking (`Ctrl + Left-Click`) and the short right-click canvas context menu.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError};

use pcb_ir::{LayerRole, PhysicalNetId, PhysicalNetlist, PointNm};

use super::GerberKitApp;
use crate::panels::{ActiveSelection, PhysicalNetsInput, PhysicalNetsPanelState};

/// `(board_gen, layer_revs)` snapshot a physical netlist was extracted from.
type BoardKey = (u64, Vec<u64>);

type PendingExtraction = (
    Receiver<Result<PhysicalNetlist, String>>,
    Arc<AtomicBool>,
    BoardKey,
);

#[derive(Default)]
pub(crate) struct PhysicalNetState {
    pub(crate) netlist: Option<Arc<PhysicalNetlist>>,
    /// Bumped whenever `netlist` is replaced so the GPU highlight is rebuilt.
    pub(crate) netlist_gen: u64,
    pub(crate) highlighted: Option<PhysicalNetId>,
    key: Option<BoardKey>,
    pending: Option<PendingExtraction>,
    /// Board key auto-extraction was last attempted for (avoids retry loops on failure).
    auto_attempted: Option<BoardKey>,
    /// Physical net under the pointer when the canvas context menu was opened.
    context_menu_net: Option<PhysicalNetId>,
    pub(crate) panel: PhysicalNetsPanelState,
}

impl PhysicalNetState {
    pub(crate) fn panel_input(&self) -> PhysicalNetsInput<'_> {
        PhysicalNetsInput {
            netlist: self.netlist.as_deref(),
            highlighted: self.highlighted,
            extracting: self.pending.is_some(),
        }
    }

    pub(crate) fn is_extracting(&self) -> bool {
        self.pending.is_some()
    }

    fn cancel_pending(&mut self) {
        if let Some((_, cancel, _)) = self.pending.take() {
            cancel.store(true, Ordering::Relaxed);
        }
    }
}

/// Display label for a physical net (`resolved_name` or `Net #N`).
pub(crate) fn physical_net_label(netlist: &PhysicalNetlist, id: PhysicalNetId) -> String {
    netlist
        .nets
        .get(id.0 as usize)
        .and_then(|n| n.resolved_name.clone())
        .unwrap_or_else(|| format!("Net #{}", id.0 + 1))
}

impl GerberKitApp {
    fn board_key(&self) -> Option<BoardKey> {
        self.board
            .as_ref()
            .map(|_| (self.board_gen, self.layer_revs.clone()))
    }

    /// Valid physical netlist for the current board revision, if extracted.
    pub(crate) fn physical_netlist(&self) -> Option<&PhysicalNetlist> {
        self.physical_nets.netlist.as_deref()
    }

    /// Drop stale results, receive finished extractions, and auto-extract on load if enabled.
    pub(super) fn poll_physical_nets(&mut self, ctx: &egui::Context) {
        let key = self.board_key();
        let st = &mut self.physical_nets;
        if st.key.is_some() && st.key != key {
            st.netlist = None;
            st.key = None;
            st.highlighted = None;
            st.netlist_gen = st.netlist_gen.wrapping_add(1);
            if matches!(self.active_selection, ActiveSelection::PhysicalNet(_)) {
                self.active_selection = ActiveSelection::None;
            }
        }
        if st
            .pending
            .as_ref()
            .is_some_and(|(_, _, k)| Some(k) != key.as_ref())
        {
            st.cancel_pending();
        }

        if let Some((rx, _, job_key)) = &st.pending {
            match rx.try_recv() {
                Ok(result) => {
                    let job_key = job_key.clone();
                    st.pending = None;
                    match result {
                        Ok(nl) => {
                            let count = nl.nets.len();
                            st.netlist = Some(Arc::new(nl));
                            st.key = Some(job_key);
                            st.netlist_gen = st.netlist_gen.wrapping_add(1);
                            self.show_toast(format!("Extracted {count} physical nets"));
                        }
                        Err(e) => self.show_toast(format!("Net extraction failed: {e}")),
                    }
                }
                Err(TryRecvError::Disconnected) => st.pending = None,
                Err(TryRecvError::Empty) => {}
            }
        }

        let st = &self.physical_nets;
        if self.config.netlist.auto_extract_on_load
            && key.is_some()
            && st.netlist.is_none()
            && st.pending.is_none()
            && st.auto_attempted != key
            && self.diff_session.is_none()
        {
            self.physical_nets.auto_attempted = key;
            self.start_physical_net_extraction(ctx);
        }
    }

    /// Spawn a background physical net extraction for the current board (cancelling any prior job).
    pub(crate) fn start_physical_net_extraction(&mut self, ctx: &egui::Context) {
        let (Some(board), Some(key)) = (self.board.clone(), self.board_key()) else {
            return;
        };
        self.physical_nets.cancel_pending();
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = std::sync::mpsc::channel();
        let config = pcb_drc::ExtractionConfig {
            touch_tolerance_nm: self.config.netlist.touch_tolerance_nm(),
            ..pcb_drc::ExtractionConfig::default()
        };
        let cancel_job = Arc::clone(&cancel);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let result = pcb_drc::extract_physical_netlist(&board, config, &cancel_job, |_| {});
            if !matches!(result, Err(pcb_drc::ExtractionError::Cancelled)) {
                let _ = tx.send(result.map_err(|e| e.to_string()));
                ctx.request_repaint();
            }
        });
        self.physical_nets.pending = Some((rx, cancel, key));
    }

    /// Highlight `id` on the canvas and select it in the Inspector / Nets panel.
    pub(crate) fn highlight_physical_net(&mut self, id: PhysicalNetId) {
        self.physical_nets.highlighted = Some(id);
        self.overlap_stack.clear();
        self.overlap_index = 0;
        self.multi_selection.clear();
        self.active_selection = ActiveSelection::PhysicalNet(id);
    }

    pub(crate) fn clear_physical_net_highlight(&mut self) {
        self.physical_nets.highlighted = None;
        if matches!(self.active_selection, ActiveSelection::PhysicalNet(_)) {
            self.active_selection = ActiveSelection::None;
        }
    }

    pub(crate) fn fit_physical_net_to_view(&mut self, id: PhysicalNetId) {
        if let Some(bbox) = self
            .physical_netlist()
            .and_then(|nl| nl.nets.get(id.0 as usize))
            .and_then(|n| n.bbox)
        {
            self.fit_bbox_to_view(bbox);
        }
    }

    /// Physical net of the topmost visible copper / drill feature at `world_pt`.
    pub(crate) fn physical_net_at(&self, world_pt: PointNm) -> Option<PhysicalNetId> {
        let (board, nl) = (self.board.as_ref()?, self.physical_netlist()?);
        self.hit_test_all_visible(world_pt)
            .into_iter()
            .filter(|&(li, _)| {
                matches!(
                    board.layers[li].role,
                    LayerRole::Copper { .. } | LayerRole::Drill { .. }
                )
            })
            .find_map(|(li, pi)| {
                nl.net_for_primitive(li, pi as u32)
                    .or_else(|| nl.net_at_point(li, world_pt))
            })
    }

    /// `Ctrl + Left-Click`: highlight the net under the pointer, or clear on empty canvas.
    pub(super) fn handle_ctrl_click_net(&mut self, world_pt: PointNm) {
        match self.physical_net_at(world_pt) {
            Some(id) => self.highlight_physical_net(id),
            None => self.clear_physical_net_highlight(),
        }
    }

    /// Payload for [`crate::viewport::BoardViewportCallback::highlighted_physical_net`].
    pub(super) fn viewport_net_highlight(
        &self,
    ) -> Option<(Arc<PhysicalNetlist>, u64, PhysicalNetId)> {
        let id = self.physical_nets.highlighted?;
        let nl = self.physical_nets.netlist.as_ref()?;
        Some((Arc::clone(nl), self.physical_nets.netlist_gen, id))
    }

    /// Short right-click canvas context menu (does not open after a right-drag pan).
    pub(super) fn show_canvas_context_menu(
        &mut self,
        ctx: &egui::Context,
        response: &egui::Response,
        world_pt: Option<PointNm>,
    ) {
        if response.secondary_clicked() {
            self.physical_nets.context_menu_net = world_pt.and_then(|p| self.physical_net_at(p));
        }
        let hovered_net = self.physical_nets.context_menu_net;
        let label = hovered_net
            .zip(self.physical_netlist())
            .map(|(id, nl)| physical_net_label(nl, id));
        let highlighted = self.physical_nets.highlighted.is_some();
        let can_extract = self.board.is_some()
            && self.physical_netlist().is_none()
            && !self.physical_nets.is_extracting();
        if label.is_none() && !highlighted && !can_extract {
            return;
        }

        let mut action = None;
        response.context_menu(|ui| {
            if let (Some(id), Some(label)) = (hovered_net, &label)
                && ui.button(format!("Highlight Net ({label})")).clicked()
            {
                action = Some(ContextAction::Highlight(id));
                ui.close();
            }
            if highlighted && ui.button("Clear Net Highlight").clicked() {
                action = Some(ContextAction::Clear);
                ui.close();
            }
            if can_extract && ui.button("Extract Physical Nets").clicked() {
                action = Some(ContextAction::Extract);
                ui.close();
            }
        });
        match action {
            Some(ContextAction::Highlight(id)) => self.highlight_physical_net(id),
            Some(ContextAction::Clear) => self.clear_physical_net_highlight(),
            Some(ContextAction::Extract) => self.start_physical_net_extraction(ctx),
            None => {}
        }
    }
}

enum ContextAction {
    Highlight(PhysicalNetId),
    Clear,
    Extract,
}
