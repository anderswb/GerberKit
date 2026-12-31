//! Physical netlist state on [`GerberKitApp`]: on-demand extraction, net highlighting,
//! canvas picking (`Ctrl + Left-Click`) and the short right-click canvas context menu.

use std::sync::Arc;

use pcb_drc::PreflightFinding;
use pcb_drc::netlist::{NetlistVerifyTarget, detect_logical_sources};
use pcb_ir::{LayerRole, PhysicalNetId, PhysicalNetlist, PointNm};

use super::GerberKitApp;
use crate::netlist_worker::{
    JobKind, NetlistWorker, WorkerOutcome, is_netlist_rule, merge_netlist_findings, policy_target,
    target_policy,
};
use crate::panels::{
    ActiveSelection, NetlistModalAction, NetlistModalState, PhysicalNetsInput,
    PhysicalNetsPanelState, show_netlist_modal,
};

/// `(board_gen, layer_revs)` snapshot a physical netlist was extracted from.
type BoardKey = (u64, Vec<u64>);

#[derive(Default)]
pub(crate) struct PhysicalNetState {
    pub(crate) netlist: Option<Arc<PhysicalNetlist>>,
    /// Bumped whenever `netlist` is replaced so the GPU highlight is rebuilt.
    pub(crate) netlist_gen: u64,
    pub(crate) highlighted: Option<PhysicalNetId>,
    pub(crate) key: Option<BoardKey>,
    worker: Option<(NetlistWorker, BoardKey)>,
    /// Board key auto-extraction was last attempted for (avoids retry loops on failure).
    auto_attempted: Option<BoardKey>,
    /// Latest `PF021`–`PF023` findings, re-merged if the Pre-Flight report is regenerated.
    verify_findings: Vec<PreflightFinding>,
    pub(crate) modal: Option<NetlistModalState>,
    /// Physical net under the pointer when the canvas context menu was opened.
    context_menu_net: Option<PhysicalNetId>,
    pub(crate) panel: PhysicalNetsPanelState,
}

impl PhysicalNetState {
    pub(crate) fn panel_input(&self) -> PhysicalNetsInput<'_> {
        PhysicalNetsInput {
            netlist: self.netlist.as_deref(),
            highlighted: self.highlighted,
            extracting: self.is_extracting(),
        }
    }

    pub(crate) fn is_extracting(&self) -> bool {
        self.worker
            .as_ref()
            .is_some_and(|(w, _)| w.kind() == JobKind::Extract)
    }

    pub(crate) fn is_busy(&self) -> bool {
        self.worker.is_some()
    }

    /// Compact progress text while a worker is running (e.g. `"Extracting nets… (3/6)"`).
    pub(crate) fn status_label(&self) -> Option<String> {
        self.worker.as_ref().map(|(w, _)| w.status_label())
    }

    fn cancel_worker(&mut self) {
        if let Some((w, _)) = self.worker.take() {
            w.cancel();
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

    /// Drop stale results (board load / layer transform / reload / unload), receive finished
    /// jobs, keep `PF021`–`PF023` merged into Pre-Flight, and auto-extract on load if enabled.
    pub(super) fn poll_physical_nets(&mut self, ctx: &egui::Context) {
        let key = self.board_key();
        let st = &mut self.physical_nets;
        if st.key.is_some() && st.key != key {
            st.netlist = None;
            st.key = None;
            st.highlighted = None;
            st.context_menu_net = None;
            st.netlist_gen = st.netlist_gen.wrapping_add(1);
            st.verify_findings.clear();
            st.modal = None;
            if let Some(report) = &mut self.preflight_report {
                merge_netlist_findings(report, &[]);
            }
            if matches!(self.active_selection, ActiveSelection::PhysicalNet(_)) {
                self.active_selection = ActiveSelection::None;
            }
        }
        if st
            .worker
            .as_ref()
            .is_some_and(|(_, k)| Some(k) != key.as_ref())
        {
            st.cancel_worker();
        }

        let outcome = st
            .worker
            .as_mut()
            .and_then(|(w, k)| Some((w.poll()?, k.clone())));
        if let Some((outcome, job_key)) = outcome {
            self.physical_nets.worker = None;
            match outcome {
                Ok(WorkerOutcome::Extracted(Ok(nl))) => {
                    let st = &mut self.physical_nets;
                    let count = nl.nets.len();
                    st.netlist = Some(Arc::new(nl));
                    st.key = Some(job_key);
                    st.netlist_gen = st.netlist_gen.wrapping_add(1);
                    self.show_toast(format!("Extracted {count} physical nets"));
                    self.begin_netlist_verification(ctx);
                }
                Ok(WorkerOutcome::Extracted(Err(e))) => {
                    self.show_toast(format!("Net extraction failed: {e}"));
                }
                Ok(WorkerOutcome::Verified(findings)) => {
                    let n = findings.len();
                    self.physical_nets.verify_findings = findings;
                    if let Some(report) = &mut self.preflight_report {
                        merge_netlist_findings(report, &self.physical_nets.verify_findings);
                    }
                    self.show_toast(if n == 0 {
                        "Netlist verification: OK".to_owned()
                    } else {
                        format!("Netlist verification: {n} finding(s)")
                    });
                }
                Err(()) => {
                    // Worker channel closed without a result (e.g. thread panic).
                    // Keep `auto_attempted` set so auto-extract does not spin in a crash loop;
                    // the user can still retry manually via Tools → Extract Physical Nets.
                    self.show_toast(
                        "Netlist worker stopped unexpectedly — retry via Tools → Extract Physical Nets"
                            .to_owned(),
                    );
                }
            }
        }

        // Re-merge if the Pre-Flight report was regenerated (e.g. Tools → Pre-Flight Audit).
        if !self.physical_nets.verify_findings.is_empty()
            && let Some(report) = &mut self.preflight_report
            && !report.findings.iter().any(|f| is_netlist_rule(f.rule_id))
        {
            merge_netlist_findings(report, &self.physical_nets.verify_findings);
        }

        let st = &self.physical_nets;
        if self.config.netlist.auto_extract_on_load
            && key.is_some()
            && st.netlist.is_none()
            && st.worker.is_none()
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
        self.physical_nets.cancel_worker();
        self.physical_nets.modal = None;
        let worker =
            NetlistWorker::spawn_extract(ctx, board, self.config.netlist.touch_tolerance_nm());
        self.physical_nets.worker = Some((worker, key));
    }

    /// Discard the current physical netlist and extract again (manual trigger / tolerance change).
    pub(crate) fn reextract_physical_nets(&mut self, ctx: &egui::Context) {
        let st = &mut self.physical_nets;
        st.netlist = None;
        st.key = None;
        st.highlighted = None;
        st.netlist_gen = st.netlist_gen.wrapping_add(1);
        st.verify_findings.clear();
        if let Some(report) = &mut self.preflight_report {
            merge_netlist_findings(report, &[]);
        }
        if matches!(self.active_selection, ActiveSelection::PhysicalNet(_)) {
            self.active_selection = ActiveSelection::None;
        }
        self.start_physical_net_extraction(ctx);
    }

    /// After extraction: verify against 1 source directly, or ask / apply policy for ≥ 2.
    fn begin_netlist_verification(&mut self, ctx: &egui::Context) {
        let Some(board) = &self.board else {
            return;
        };
        let sources = detect_logical_sources(board);
        match sources.len() {
            0 => {}
            1 => self.start_netlist_verification(ctx, NetlistVerifyTarget::Auto),
            _ => match policy_target(self.config.netlist.multi_netlist_policy) {
                Some(target) => self.start_netlist_verification(ctx, target),
                None => self.physical_nets.modal = Some(NetlistModalState::new(sources)),
            },
        }
    }

    fn start_netlist_verification(&mut self, ctx: &egui::Context, target: NetlistVerifyTarget) {
        let (Some(board), Some(physical), Some(key)) = (
            self.board.clone(),
            self.physical_nets.netlist.clone(),
            self.board_key(),
        ) else {
            return;
        };
        let misaligned = self.preflight_report.as_ref().is_some_and(|r| {
            r.findings
                .iter()
                .any(|f| f.rule_id == pcb_drc::PreflightRuleId::PF020MisalignedNetlist)
        });
        self.physical_nets.cancel_worker();
        let worker = NetlistWorker::spawn_verify(ctx, board, physical, target, misaligned);
        self.physical_nets.worker = Some((worker, key));
    }

    /// Multi-Netlist Verification modal (shown when ≥ 2 sources and policy is `Ask`).
    pub(super) fn show_netlist_verify_modal(&mut self, ctx: &egui::Context) {
        let Some(state) = &mut self.physical_nets.modal else {
            return;
        };
        let Some(action) = show_netlist_modal(ctx, state) else {
            return;
        };
        self.physical_nets.modal = None;
        if let NetlistModalAction::Verify { target, remember } = action {
            if remember {
                self.config.netlist.multi_netlist_policy = target_policy(target);
                if let Err(err) = self.config.save() {
                    self.show_toast(format!("Could not save config.toml: {err}"));
                }
            }
            self.start_netlist_verification(ctx, target);
        }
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
            Some(ContextAction::Extract) => self.reextract_physical_nets(ctx),
            None => {}
        }
    }
}

enum ContextAction {
    Highlight(PhysicalNetId),
    Clear,
    Extract,
}
