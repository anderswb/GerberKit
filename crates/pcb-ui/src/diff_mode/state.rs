//! Revision Diff session state, layer pair matching, and background `rayon` XOR worker.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use pcb_diff::{
    AlignmentOffset, DiffConfig, DiffRegion, DiffRegionKind, DrillDiffSummary, LayerDiffResult,
    LayerPair, LayerPairKind, compute_drill_diff, diff_layer_pair, match_layers,
};
use pcb_geom::LayerSpatialIndex;
use pcb_ir::{BBoxNm, Board, LayerDisplay, PointNm};
use pcb_render::{DiffRenderItem, DiffStyle, DiffViewMode};
use rayon::prelude::*;

/// Per-pair UI state in the Diff Layers panel.
#[derive(Debug, Clone)]
pub struct PairUiState {
    pub visible: bool,
    /// `None` inherits `DiffSessionState::global_mode`; `Some(m)` overrides for this pair only.
    pub override_mode: Option<DiffViewMode>,
    pub expanded: bool,
}

/// Interactive 2-point snap alignment state machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SnapAlignState {
    #[default]
    Off,
    PickOld,
    PickNew {
        p_old: PointNm,
    },
}

/// Filter chips for the bottom `Changes` drawer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ChangesFilter {
    #[default]
    All,
    Added,
    Removed,
    Modified,
}

enum DiffWorkerMsg {
    DrillDiffReady(DrillDiffSummary),
    LayerResultReady(LayerDiffResult),
    AllComplete,
}

/// Actions emitted by Diff UI controls back to `GerberKitApp`.
#[derive(Debug, Clone)]
pub enum DiffUiAction {
    JumpToBBox {
        bbox: BBoxNm,
        pair_id: Option<usize>,
    },
    JumpToPoint {
        point: PointNm,
    },
    SwapRevisions,
    ExitDiff,
    StartSnapAlign,
    CancelSnapAlign,
    SetAlignment(AlignmentOffset),
    RelinkPair {
        rev_b: usize,
        new_rev_a: Option<usize>,
    },
    StepRegion(isize),
}

/// Active Gerber Revision Diff session owned by `GerberKitApp`.
pub struct DiffSessionState {
    pub board_new: Arc<Board>,
    pub board_new_gen: u64,
    pub layer_displays_new: Vec<LayerDisplay>,
    pub spatial_indices_new: Vec<LayerSpatialIndex>,
    pub source_paths_new: Vec<PathBuf>,

    pub pairs: Vec<LayerPair>,
    pub pair_states: Vec<PairUiState>,
    pub manual_overrides: HashMap<usize, Option<usize>>,
    pub solo_pair: Option<usize>,
    pub pre_solo_visibility: Vec<bool>,

    pub global_mode: DiffViewMode,
    pub style: DiffStyle,
    pub alignment: AlignmentOffset,
    pub config: DiffConfig,

    // Auto-blink timer state
    pub auto_blink_hz: Option<f32>,
    pub last_blink_toggle: Instant,
    pub blink_show_new: bool,

    // Interactive 2-point snap alignment
    pub snap_align: SnapAlignState,

    // Background XOR results
    pub layer_results: HashMap<usize, LayerDiffResult>,
    pub drill_diff: Option<DrillDiffSummary>,
    worker_rx: Option<Receiver<DiffWorkerMsg>>,
    worker_cancel: Arc<AtomicBool>,
    pub worker_running: bool,

    // Changes drawer & active highlight
    pub changes_drawer_open: bool,
    pub changes_filter: ChangesFilter,
    pub changes_current_layer_only: bool,
    pub selected_region: Option<(usize, usize)>,
    pub selected_drill: Option<usize>,
    pub highlight_bbox: Option<BBoxNm>,
    pub highlight_point: Option<PointNm>,
}

impl DiffSessionState {
    #[allow(clippy::too_many_arguments)]
    pub fn new_with_options(
        board_old: &Arc<Board>,
        board_new: Arc<Board>,
        board_new_gen: u64,
        spatial_indices_new: Vec<LayerSpatialIndex>,
        source_paths_new: Vec<PathBuf>,
        alignment: AlignmentOffset,
        manual_overrides: HashMap<usize, Option<usize>>,
        ctx: egui::Context,
    ) -> Self {
        let layer_displays_new: Vec<LayerDisplay> =
            board_new.layers.iter().map(|l| l.display).collect();
        let pairs = match_layers(board_old, &board_new, &manual_overrides);
        // Keep linked pairs AND unlinked Old layers visible by default as reference context.
        let pair_states: Vec<PairUiState> = pairs
            .iter()
            .map(|_| PairUiState {
                visible: true,
                override_mode: None,
                expanded: false,
            })
            .collect();

        let mut session = Self {
            board_new,
            board_new_gen,
            layer_displays_new,
            spatial_indices_new,
            source_paths_new,
            pairs,
            pair_states,
            manual_overrides,
            solo_pair: None,
            pre_solo_visibility: Vec::new(),
            global_mode: DiffViewMode::Overlay,
            style: DiffStyle::default(),
            alignment,
            config: DiffConfig::default(),
            auto_blink_hz: None,
            last_blink_toggle: Instant::now(),
            blink_show_new: false,
            snap_align: SnapAlignState::Off,
            layer_results: HashMap::new(),
            drill_diff: None,
            worker_rx: None,
            worker_cancel: Arc::new(AtomicBool::new(false)),
            worker_running: false,
            changes_drawer_open: false,
            changes_filter: ChangesFilter::All,
            changes_current_layer_only: false,
            selected_region: None,
            selected_drill: None,
            highlight_bbox: None,
            highlight_point: None,
        };
        session.restart_worker(board_old, ctx);
        session
    }

    /// Cancel any in-flight XOR worker cleanly.
    pub fn cancel_worker(&mut self) {
        self.worker_cancel.store(true, Ordering::Relaxed);
        self.worker_rx = None;
        self.worker_running = false;
    }

    /// Restart background `rayon` XOR + drill diff worker.
    pub fn restart_worker(&mut self, board_old: &Arc<Board>, ctx: egui::Context) {
        self.cancel_worker();
        self.layer_results.clear();
        self.drill_diff = None;
        self.selected_region = None;
        self.highlight_bbox = None;

        let cancel = Arc::new(AtomicBool::new(false));
        self.worker_cancel = Arc::clone(&cancel);
        let (tx, rx) = mpsc::channel();
        self.worker_rx = Some(rx);
        self.worker_running = true;

        let ba = Arc::clone(board_old);
        let bb = Arc::clone(&self.board_new);
        let pairs = self.pairs.clone();
        let alignment = self.alignment;
        let config = self.config;

        std::thread::spawn(move || {
            if !cancel.load(Ordering::Relaxed) {
                let drill = compute_drill_diff(&ba, &bb, alignment, &config);
                let _ = tx.send(DiffWorkerMsg::DrillDiffReady(drill));
                ctx.request_repaint();
            }

            pairs.par_iter().for_each(|pair| {
                if cancel.load(Ordering::Relaxed) {
                    return;
                }
                let res = diff_layer_pair(&ba, &bb, pair, alignment, &config, &cancel);
                if !cancel.load(Ordering::Relaxed) {
                    let _ = tx.send(DiffWorkerMsg::LayerResultReady(res));
                    ctx.request_repaint();
                }
            });

            if !cancel.load(Ordering::Relaxed) {
                let _ = tx.send(DiffWorkerMsg::AllComplete);
                ctx.request_repaint();
            }
        });
    }

    /// Poll background worker messages; returns `true` if any new results arrived.
    pub fn poll_worker(&mut self) -> bool {
        let Some(rx) = &self.worker_rx else {
            return false;
        };
        let mut changed = false;
        loop {
            match rx.try_recv() {
                Ok(DiffWorkerMsg::DrillDiffReady(summary)) => {
                    self.drill_diff = Some(summary);
                    changed = true;
                }
                Ok(DiffWorkerMsg::LayerResultReady(res)) => {
                    self.layer_results.insert(res.pair_id, res);
                    changed = true;
                }
                Ok(DiffWorkerMsg::AllComplete) => {
                    self.worker_running = false;
                    self.worker_rx = None;
                    changed = true;
                    break;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.worker_running = false;
                    self.worker_rx = None;
                    break;
                }
            }
        }
        changed
    }

    /// Advance auto-blink timer if enabled; returns `true` if blink state flipped.
    pub fn tick_auto_blink(&mut self, ctx: &egui::Context) -> bool {
        let Some(hz) = self.auto_blink_hz else {
            return false;
        };
        let period = Duration::from_secs_f32((0.5 / hz).max(0.1));
        let elapsed = self.last_blink_toggle.elapsed();
        if elapsed >= period {
            self.blink_show_new = !self.blink_show_new;
            self.style.blink_override = Some(self.blink_show_new);
            self.last_blink_toggle = Instant::now();
            ctx.request_repaint_after(period);
            true
        } else {
            ctx.request_repaint_after(period - elapsed);
            false
        }
    }

    /// Effective view mode for `pair_idx`.
    pub fn effective_mode_for(&self, pair_idx: usize) -> DiffViewMode {
        self.pair_states
            .get(pair_idx)
            .and_then(|s| s.override_mode)
            .unwrap_or(self.global_mode)
    }

    /// Build the ordered list of visible [`DiffRenderItem`]s for `BoardRenderer::prepare_diff_frame`.
    pub fn build_render_items(&self, old_displays: &[LayerDisplay]) -> Vec<DiffRenderItem> {
        let mut out = Vec::new();
        for (idx, pair) in self.pairs.iter().enumerate() {
            if !self.pair_states.get(idx).is_some_and(|s| s.visible) {
                continue;
            }
            let (old_layer, new_layer) = match pair.kind {
                LayerPairKind::Matched { rev_a, rev_b } => (Some(rev_a), Some(rev_b)),
                LayerPairKind::OnlyInA { rev_a } => (Some(rev_a), None),
                LayerPairKind::OnlyInB { rev_b } => (None, Some(rev_b)),
            };
            let display_old = old_layer
                .and_then(|i| old_displays.get(i).copied())
                .unwrap_or_default();
            let display_new = new_layer
                .and_then(|i| self.layer_displays_new.get(i).copied())
                .unwrap_or_default();
            let effective_mode = match pair.kind {
                LayerPairKind::Matched { .. } => self.effective_mode_for(idx),
                LayerPairKind::OnlyInA { .. } => DiffViewMode::Old,
                LayerPairKind::OnlyInB { .. } => DiffViewMode::New,
            };
            out.push(DiffRenderItem {
                old_layer,
                new_layer,
                effective_mode,
                display_old,
                display_new,
            });
        }
        out
    }

    /// Update manual link for `rev_b` -> `new_rev_a`, rebuild pairs, and restart XOR worker.
    pub fn relink_pair(
        &mut self,
        board_old: &Arc<Board>,
        rev_b: usize,
        new_rev_a: Option<usize>,
        ctx: egui::Context,
    ) {
        // Ensure 1-to-1 linking: if another rev_b claimed `new_rev_a`, unassign it.
        if let Some(target_a) = new_rev_a {
            self.manual_overrides
                .retain(|&b, a| b == rev_b || *a != Some(target_a));
        }
        self.manual_overrides.insert(rev_b, new_rev_a);
        self.pairs = match_layers(board_old, &self.board_new, &self.manual_overrides);
        self.pair_states = self
            .pairs
            .iter()
            .map(|_| PairUiState {
                visible: true,
                override_mode: None,
                expanded: false,
            })
            .collect();
        self.solo_pair = None;
        self.pre_solo_visibility.clear();
        self.restart_worker(board_old, ctx);
    }

    /// Toggle solo on `pair_idx`.
    pub fn toggle_solo(&mut self, pair_idx: usize) {
        if self.solo_pair == Some(pair_idx) {
            if self.pre_solo_visibility.len() == self.pair_states.len() {
                for (st, &vis) in self.pair_states.iter_mut().zip(&self.pre_solo_visibility) {
                    st.visible = vis;
                }
            }
            self.solo_pair = None;
            self.pre_solo_visibility.clear();
        } else {
            if self.solo_pair.is_none() {
                self.pre_solo_visibility = self.pair_states.iter().map(|s| s.visible).collect();
            }
            for (i, st) in self.pair_states.iter_mut().enumerate() {
                st.visible = i == pair_idx;
            }
            self.solo_pair = Some(pair_idx);
        }
    }

    /// Total detected XOR change regions across all completed layers.
    pub fn total_region_count(&self) -> usize {
        self.layer_results.values().map(|r| r.regions.len()).sum()
    }

    /// All filtered regions ordered by pair stackup order then region reading order.
    pub fn filtered_regions(&self) -> Vec<(usize, &DiffRegion)> {
        let mut out = Vec::new();
        for (idx, pair) in self.pairs.iter().enumerate() {
            if self.changes_current_layer_only
                && !self.pair_states.get(idx).is_some_and(|s| s.visible)
            {
                continue;
            }
            if let Some(res) = self.layer_results.get(&pair.id) {
                for reg in &res.regions {
                    let pass = match self.changes_filter {
                        ChangesFilter::All => true,
                        ChangesFilter::Added => reg.kind == DiffRegionKind::Added,
                        ChangesFilter::Removed => reg.kind == DiffRegionKind::Removed,
                        ChangesFilter::Modified => reg.kind == DiffRegionKind::Modified,
                    };
                    if pass {
                        out.push((pair.id, reg));
                    }
                }
            }
        }
        out
    }

    /// Step selection to next/previous filtered region and return its `(pair_id, bbox)`.
    pub fn step_region(&mut self, delta: isize) -> Option<(usize, BBoxNm)> {
        let list: Vec<(usize, usize, BBoxNm)> = self
            .filtered_regions()
            .into_iter()
            .map(|(pid, r)| (pid, r.id, r.bbox))
            .collect();
        if list.is_empty() {
            return None;
        }
        let cur_idx = self
            .selected_region
            .and_then(|sel| list.iter().position(|&(p, r, _)| (p, r) == sel));
        let next_idx = match cur_idx {
            Some(i) => (i as isize + delta).rem_euclid(list.len() as isize) as usize,
            None => {
                if delta >= 0 {
                    0
                } else {
                    list.len() - 1
                }
            }
        };
        let (pid, rid, bbox) = list[next_idx];
        self.selected_region = Some((pid, rid));
        self.highlight_bbox = Some(bbox);
        self.highlight_point = None;
        Some((pid, bbox))
    }

    /// Return `true` if any layer pair is currently rendered in `Overlay` or `DiffOnly` mode
    /// (and blink override is not active).
    pub fn has_any_diff_view(&self) -> bool {
        self.style.blink_override.is_none()
            && (matches!(
                self.global_mode,
                DiffViewMode::Overlay | DiffViewMode::DiffOnly
            ) || self.pair_states.iter().any(|s| {
                matches!(
                    s.override_mode,
                    Some(DiffViewMode::Overlay | DiffViewMode::DiffOnly)
                )
            }))
    }

    /// Return `true` if any layer pair is currently rendered in `Overlay` mode
    /// (and blink override is not active).
    pub fn has_any_overlay_view(&self) -> bool {
        self.style.blink_override.is_none()
            && (self.global_mode == DiffViewMode::Overlay
                || self
                    .pair_states
                    .iter()
                    .any(|s| s.override_mode == Some(DiffViewMode::Overlay)))
    }
}
