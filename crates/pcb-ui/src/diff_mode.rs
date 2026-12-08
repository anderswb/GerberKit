//! Gerber Revision Diff session state, background `rayon` XOR worker, and Diff Mode UI panels.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use egui::Color32;
use pcb_diff::{
    AlignmentOffset, DiffConfig, DiffRegion, DiffRegionKind, DrillChangeKind, DrillDiffItem,
    DrillDiffSummary, LayerDiffResult, LayerDiffStatus, LayerPair, LayerPairKind,
    ProfileAlignAnchor, auto_align_profile, compute_drill_diff, diff_layer_pair, match_layers,
};
use pcb_geom::LayerSpatialIndex;
use pcb_ir::{BBoxNm, Board, LayerDisplay, PointNm};
use pcb_render::{DiffPalette, DiffRenderItem, DiffStyle, DiffViewMode};
use rayon::prelude::*;

use crate::config::{DisplayUnit, UnitsConfig};
use crate::icons::{Icon, tinted_icon_button};
use crate::import_dialog::role_short_label;
use crate::widgets::{wheel_cycle_index, wheel_cycle_slice};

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
    pub fn new(
        board_old: &Arc<Board>,
        board_new: Arc<Board>,
        board_new_gen: u64,
        spatial_indices_new: Vec<LayerSpatialIndex>,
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
            pairs,
            pair_states,
            manual_overrides,
            solo_pair: None,
            pre_solo_visibility: Vec::new(),
            global_mode: DiffViewMode::Overlay,
            style: DiffStyle::default(),
            alignment: AlignmentOffset::ZERO,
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

/// Slim contextual Diff Controls bar rendered directly above the viewport.
pub fn show_diff_controls_bar(
    ui: &mut egui::Ui,
    session: &mut DiffSessionState,
    board_old: &Board,
    units: &UnitsConfig,
) -> Vec<DiffUiAction> {
    let mut actions = Vec::new();

    ui.horizontal_wrapped(|ui| {
        ui.strong("DIFF:");

        // Global view mode segmented selector: Old | New | Overlay | Diff Only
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

        // Visibility channel chips (colored swatch dot + crisp foreground text so active blue fill stays legible)
        let dark = ui.visuals().dark_mode;
        let add_col = match session.style.palette {
            DiffPalette::ClassicRedGreen => Color32::from_rgb(0x22, 0xC5, 0x5E),
            DiffPalette::ColorblindBlueOrange => Color32::from_rgb(0x00, 0x72, 0xB2),
        };
        let rem_col = match session.style.palette {
            DiffPalette::ClassicRedGreen => Color32::from_rgb(0xEF, 0x44, 0x44),
            DiffPalette::ColorblindBlueOrange => Color32::from_rgb(0xD5, 0x5E, 0x00),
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
        )
        .clicked()
        {
            session.style.show_removed = !session.style.show_removed;
        }
        if ui
            .add_enabled(
                any_overlay_view,
                egui::Button::selectable(
                    any_overlay_view && session.style.show_unchanged,
                    "= Unchanged",
                ),
            )
            .on_hover_text("Toggle Unchanged overlap in Overlay mode (Key 3)")
            .clicked()
        {
            session.style.show_unchanged = !session.style.show_unchanged;
        }

        if any_overlay_view && session.style.show_unchanged {
            ui.add(
                egui::Slider::new(&mut session.style.unchanged_opacity, 0.05..=0.85)
                    .show_value(false)
                    .custom_formatter(|v, _| format!("{:.0}%", v * 100.0)),
            )
            .on_hover_text("Unchanged overlap opacity");
        }

        // Colorblind palette toggle
        let cb = session.style.palette == DiffPalette::ColorblindBlueOrange;
        if ui
            .add_enabled(any_diff_view, egui::Button::selectable(cb, "Colorblind"))
            .on_hover_text("Toggle Colorblind-safe Blue/Orange palette")
            .clicked()
        {
            session.style.palette = if cb {
                DiffPalette::ClassicRedGreen
            } else {
                DiffPalette::ColorblindBlueOrange
            };
        }
        let _ = dark;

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
                    egui::Button::new("Auto-Align Profile (Bottom-Left)"),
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
                    egui::Button::new("Auto-Align Profile (Center)"),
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
            ui.colored_label(Color32::from_rgb(245, 190, 60), prompt);
        });
    }

    actions
}

/// Diff-aware Layers panel with global Old/New/Overlay/Diff Only switcher, per-pair overrides,
/// live XOR status pills, and expandable Old/New filenames + post-import re-linking.
pub fn show_diff_layers_panel(
    ui: &mut egui::Ui,
    session: &mut DiffSessionState,
    board_old: &Board,
) -> Vec<DiffUiAction> {
    let mut actions = Vec::new();

    ui.strong("Diff Layers");

    // Quick visibility presets
    let has_linked = session
        .pairs
        .iter()
        .any(|p| matches!(p.kind, LayerPairKind::Matched { .. }));
    let has_changed = session.pairs.iter().any(|p| {
        matches!(
            session.layer_results.get(&p.id).map(|r| &r.status),
            Some(LayerDiffStatus::Changed { .. })
        )
    });
    let has_any_hidden = session.pair_states.iter().any(|s| !s.visible);
    let has_any_visible = session.pair_states.iter().any(|s| s.visible);
    let has_any_override = session
        .pair_states
        .iter()
        .any(|s| s.override_mode.is_some());

    ui.horizontal_wrapped(|ui| {
        if ui
            .add_enabled(has_linked, egui::Button::new("Linked").small())
            .on_hover_text("Show linked layer pairs only")
            .clicked()
        {
            session.solo_pair = None;
            for (i, p) in session.pairs.iter().enumerate() {
                session.pair_states[i].visible = matches!(p.kind, LayerPairKind::Matched { .. });
            }
        }
        if ui
            .add_enabled(has_changed, egui::Button::new("Changed").small())
            .on_hover_text("Show only layer pairs with detected changes")
            .clicked()
        {
            session.solo_pair = None;
            for (i, p) in session.pairs.iter().enumerate() {
                let changed = matches!(
                    session.layer_results.get(&p.id).map(|r| &r.status),
                    Some(LayerDiffStatus::Changed { .. })
                );
                session.pair_states[i].visible = changed;
            }
        }
        if ui
            .add_enabled(has_any_hidden, egui::Button::new("All").small())
            .clicked()
        {
            session.solo_pair = None;
            for st in &mut session.pair_states {
                st.visible = true;
            }
        }
        if ui
            .add_enabled(has_any_visible, egui::Button::new("Off").small())
            .clicked()
        {
            session.solo_pair = None;
            for st in &mut session.pair_states {
                st.visible = false;
            }
        }
        if ui
            .add_enabled(has_any_override, egui::Button::new("Reset Modes").small())
            .on_hover_text("Clear per-layer Old/New/Diff Only overrides")
            .clicked()
        {
            for st in &mut session.pair_states {
                st.override_mode = None;
            }
        }
    });

    ui.separator();

    let pair_count = session.pairs.len();
    egui::ScrollArea::vertical().show(ui, |ui| {
        for idx in 0..pair_count {
            let pair = session.pairs[idx].clone();
            let is_solo = session.solo_pair == Some(idx);
            let is_matched = matches!(pair.kind, LayerPairKind::Matched { .. });

            ui.horizontal(|ui| {
                // Expand chevron
                let chev = if session.pair_states[idx].expanded {
                    Icon::ChevronDown
                } else {
                    Icon::ChevronRight
                };
                if tinted_icon_button(ui, chev, 13.0, ui.visuals().weak_text_color(), false)
                    .on_hover_text("Expand Old/New filenames & re-link")
                    .clicked()
                {
                    session.pair_states[idx].expanded = !session.pair_states[idx].expanded;
                }

                // Eye toggle
                let vis = session.pair_states[idx].visible;
                let (vis_icon, vis_tint) = if vis {
                    (Icon::Eye, ui.visuals().text_color())
                } else {
                    (
                        Icon::EyeOff,
                        ui.visuals().weak_text_color().gamma_multiply(0.85),
                    )
                };
                if tinted_icon_button(ui, vis_icon, 14.0, vis_tint, false).clicked() {
                    session.pair_states[idx].visible = !vis;
                }

                // Solo toggle
                if ui
                    .add_enabled(
                        pair_count > 1 || is_solo,
                        egui::Button::selectable(is_solo, "S"),
                    )
                    .on_hover_text("Solo this layer pair")
                    .clicked()
                {
                    session.toggle_solo(idx);
                }

                // Pair label (aligned cleanly across Matched, Only Old, and Only New rows)
                let label_resp = ui.add(
                    egui::Label::new(&pair.label)
                        .truncate()
                        .sense(egui::Sense::click()),
                );
                if label_resp.clicked() {
                    if ui.input(|i| i.modifiers.alt) {
                        session.toggle_solo(idx);
                    } else {
                        session.pair_states[idx].expanded = !session.pair_states[idx].expanded;
                    }
                }

                // Status pill + per-pair mode override right-aligned
                let dark = ui.visuals().dark_mode;
                let sem = DiffSemanticColors::for_theme(dark);
                let muted_badge_col = ui.visuals().text_color().gamma_multiply(0.65);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    match pair.kind {
                        LayerPairKind::OnlyInA { .. } => {
                            ui.colored_label(muted_badge_col, "Only Old");
                        }
                        LayerPairKind::OnlyInB { .. } => {
                            ui.colored_label(muted_badge_col, "Only New");
                        }
                        LayerPairKind::Matched { .. } => {
                            match session.layer_results.get(&pair.id).map(|r| &r.status) {
                                None => {
                                    ui.weak("…");
                                }
                                Some(LayerDiffStatus::Identical) => {
                                    ui.colored_label(sem.added, "Identical");
                                }
                                Some(LayerDiffStatus::Changed { region_count, .. }) => {
                                    ui.label(
                                        egui::RichText::new(format!("{region_count}Δ"))
                                            .strong()
                                            .color(sem.modified),
                                    );
                                }
                                Some(LayerDiffStatus::Error(err)) => {
                                    ui.colored_label(sem.removed, "Err").on_hover_text(err);
                                }
                                _ => {}
                            }
                        }
                    }

                    // Per-pair mode override pill (for matched pairs)
                    if is_matched {
                        let cur_override = session.pair_states[idx].override_mode;
                        let pill_text = match cur_override {
                            None => "Auto".to_string(),
                            Some(m) => m.short_label().to_string(),
                        };
                        let mode_resp = egui::ComboBox::from_id_salt(("pair_mode", pair.id))
                            .selected_text(pill_text)
                            .width(56.0)
                            .show_ui(ui, |ui| {
                                ui.selectable_value(
                                    &mut session.pair_states[idx].override_mode,
                                    None,
                                    "Auto (Global)",
                                );
                                for &m in DiffViewMode::ALL {
                                    ui.selectable_value(
                                        &mut session.pair_states[idx].override_mode,
                                        Some(m),
                                        m.label(),
                                    );
                                }
                            });
                        const PAIR_MODE_OPTS: [Option<DiffViewMode>; 5] = [
                            None,
                            Some(DiffViewMode::Old),
                            Some(DiffViewMode::New),
                            Some(DiffViewMode::Overlay),
                            Some(DiffViewMode::DiffOnly),
                        ];
                        wheel_cycle_slice(
                            ui,
                            &mode_resp.response,
                            &mut session.pair_states[idx].override_mode,
                            &PAIR_MODE_OPTS,
                        );
                    }
                });
            });

            if session.pair_states[idx].expanded {
                ui.indent(("pair_details", pair.id), |ui| match pair.kind {
                    LayerPairKind::Matched { rev_a, rev_b } => {
                        let la = &board_old.layers[rev_a];
                        let lb = &session.board_new.layers[rev_b];
                        ui.small(format!("Old: {}", basename(&la.source_filename)));
                        ui.small(format!("New: {}", basename(&lb.source_filename)));
                        if pair.polarity_changed {
                            ui.colored_label(
                                Color32::from_rgb(245, 158, 11),
                                "⚠ Polarity differs between Old and New",
                            );
                        }
                        show_relink_combo(ui, pair.id, rev_b, Some(rev_a), board_old, &mut actions);
                    }
                    LayerPairKind::OnlyInA { rev_a } => {
                        let la = &board_old.layers[rev_a];
                        ui.small(format!("Old: {}", basename(&la.source_filename)));
                        ui.weak("Unlinked Old layer (shown as reference context)");
                    }
                    LayerPairKind::OnlyInB { rev_b } => {
                        let lb = &session.board_new.layers[rev_b];
                        ui.small(format!("New: {}", basename(&lb.source_filename)));
                        show_relink_combo(ui, pair.id, rev_b, None, board_old, &mut actions);
                    }
                });
            }
        }
    });

    actions
}

fn show_relink_combo(
    ui: &mut egui::Ui,
    pair_id: usize,
    rev_b: usize,
    current_rev_a: Option<usize>,
    board_old: &Board,
    actions: &mut Vec<DiffUiAction>,
) {
    let mut selected = current_rev_a;
    let cur_text = match selected {
        Some(oi) => board_old
            .layers
            .get(oi)
            .map(|l| {
                format!(
                    "{} — {}",
                    role_short_label(l.role),
                    basename(&l.source_filename)
                )
            })
            .unwrap_or_else(|| "(New Only)".into()),
        None => "(New Only)".into(),
    };
    ui.horizontal(|ui| {
        ui.small("Link Old:");
        let resp = egui::ComboBox::from_id_salt(("relink_old", pair_id))
            .selected_text(cur_text)
            .width(170.0)
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut selected, None, "(New Only / Unlinked)");
                for (oi, ol) in board_old.layers.iter().enumerate() {
                    let lbl = format!(
                        "{} — {}",
                        role_short_label(ol.role),
                        basename(&ol.source_filename)
                    );
                    ui.selectable_value(&mut selected, Some(oi), lbl);
                }
            });
        // Options layout: index 0 = None, index (oi + 1) = Some(oi)
        let cur_slot = selected.map_or(0, |oi| oi + 1);
        if let Some(next_slot) =
            wheel_cycle_index(ui, &resp.response, cur_slot, board_old.layers.len() + 1)
        {
            selected = if next_slot == 0 {
                None
            } else {
                Some(next_slot - 1)
            };
        }
    });
    if selected != current_rev_a {
        actions.push(DiffUiAction::RelinkPair {
            rev_b,
            new_rev_a: selected,
        });
    }
}

/// Left-rail `Drill Diff` tab showing tool histogram delta and clickable drill changes.
pub fn show_drill_diff_panel(
    ui: &mut egui::Ui,
    session: &mut DiffSessionState,
    units: &UnitsConfig,
) -> Vec<DiffUiAction> {
    let mut actions = Vec::new();
    ui.strong("Drill & Rout Diff");

    let Some(summary) = &session.drill_diff else {
        ui.weak("Computing drill diff…");
        return actions;
    };

    ui.horizontal_wrapped(|ui| {
        ui.colored_label(
            Color32::from_rgb(34, 197, 94),
            format!("+{} Added", summary.added_count),
        );
        ui.colored_label(
            Color32::from_rgb(239, 68, 68),
            format!("-{} Removed", summary.removed_count),
        );
        ui.colored_label(
            Color32::from_rgb(245, 158, 11),
            format!("{} Resized", summary.resized_count),
        );
        if summary.attribute_changed_count > 0 {
            ui.colored_label(
                Color32::from_rgb(168, 85, 247),
                format!("{} Attr", summary.attribute_changed_count),
            );
        }
    });
    ui.separator();

    egui::ScrollArea::vertical().show(ui, |ui| {
        if !summary.tool_deltas.is_empty() {
            ui.small("Tool Histogram");
            egui::Grid::new("drill_diff_tool_grid")
                .striped(true)
                .spacing([8.0, 2.0])
                .show(ui, |ui| {
                    ui.strong("Diam");
                    ui.strong("PTH");
                    ui.strong("Old");
                    ui.strong("New");
                    ui.strong("Δ");
                    ui.end_row();
                    for td in &summary.tool_deltas {
                        let delta = td.count_b as isize - td.count_a as isize;
                        ui.monospace(units.format_len(td.diameter_nm));
                        ui.label(if td.plated { "PTH" } else { "NPTH" });
                        ui.monospace(td.count_a.to_string());
                        ui.monospace(td.count_b.to_string());
                        let delta_text = if delta > 0 {
                            format!("+{delta}")
                        } else {
                            delta.to_string()
                        };
                        let col = if delta > 0 {
                            Color32::from_rgb(34, 197, 94)
                        } else if delta < 0 {
                            Color32::from_rgb(239, 68, 68)
                        } else {
                            ui.visuals().weak_text_color()
                        };
                        ui.colored_label(col, delta_text);
                        ui.end_row();
                    }
                });
            ui.separator();
        }

        if summary.items.is_empty() {
            ui.colored_label(Color32::from_rgb(34, 197, 94), "All drills identical");
        } else {
            ui.small(format!("Changes ({})", summary.items.len()));
            for (idx, item) in summary.items.iter().enumerate() {
                let selected = session.selected_drill == Some(idx);
                let label = format_drill_item(item, units);
                if ui.selectable_label(selected, label).clicked() {
                    session.selected_drill = Some(idx);
                    session.highlight_point = Some(item.location_nm);
                    session.highlight_bbox = None;
                    actions.push(DiffUiAction::JumpToPoint {
                        point: item.location_nm,
                    });
                }
            }
        }
    });

    actions
}

/// Bottom collapsible `Changes` drawer listing navigable `DiffRegion`s.
pub fn show_changes_drawer(
    ui: &mut egui::Ui,
    session: &mut DiffSessionState,
    units: &UnitsConfig,
) -> Vec<DiffUiAction> {
    let mut actions = Vec::new();

    ui.horizontal_wrapped(|ui| {
        ui.strong(format!("Changes ({})", session.total_region_count()));
        ui.separator();
        for (filter, label) in [
            (ChangesFilter::All, "All"),
            (ChangesFilter::Added, "Added"),
            (ChangesFilter::Removed, "Removed"),
            (ChangesFilter::Modified, "Modified"),
        ] {
            ui.selectable_value(&mut session.changes_filter, filter, label);
        }
        ui.separator();
        ui.checkbox(
            &mut session.changes_current_layer_only,
            "Visible layers only",
        );
    });

    ui.separator();

    let rows: Vec<(usize, usize, String, DiffRegionKind, PointNm, BBoxNm, u128)> = session
        .filtered_regions()
        .into_iter()
        .map(|(pid, r)| {
            let pair_label = session
                .pairs
                .get(pid)
                .map(|p| p.label.clone())
                .unwrap_or_default();
            (
                pid,
                r.id,
                pair_label,
                r.kind,
                r.center,
                r.bbox,
                r.added_area_nm2.saturating_add(r.removed_area_nm2),
            )
        })
        .collect();

    let dark = ui.visuals().dark_mode;
    let sem = DiffSemanticColors::for_theme(dark);
    if rows.is_empty() {
        if session.worker_running {
            ui.weak("Computing exact vector XOR diff…");
        } else {
            ui.colored_label(sem.added, "No changes matching filter");
        }
        return actions;
    }

    // Aligned column header
    let muted_hdr = ui.visuals().text_color().gamma_multiply(0.75);
    let col_delta = 52.0;
    let col_layer = 210.0;
    let col_loc = 190.0;
    {
        let (hdr_rect, _) =
            ui.allocate_exact_size(egui::vec2(ui.available_width(), 18.0), egui::Sense::hover());
        let x0 = hdr_rect.left() + 6.0;
        let cy = hdr_rect.center().y;
        let paint_hdr = |x: f32, text: &str| {
            let g = ui.painter().layout_no_wrap(
                text.to_owned(),
                egui::FontId::proportional(11.0),
                muted_hdr,
            );
            ui.painter()
                .galley(egui::pos2(x, cy - g.size().y * 0.5), g, muted_hdr);
        };
        paint_hdr(x0, "Delta");
        paint_hdr(x0 + col_delta, "Layer");
        paint_hdr(x0 + col_delta + col_layer, "Location");
        paint_hdr(x0 + col_delta + col_layer + col_loc, "Area");
    }

    egui::ScrollArea::vertical()
        .id_salt(egui::IdSalt::new("diff_changes_scroll"))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            for (pid, rid, pair_label, kind, center, bbox, area_nm2) in rows {
                let selected = session.selected_region == Some((pid, rid));
                let (badge, p_fill, p_stroke, p_text) = match (kind, dark) {
                    (DiffRegionKind::Added, true) => (
                        "ADD",
                        Color32::from_rgb(20, 66, 36),
                        Color32::from_rgb(46, 160, 86),
                        Color32::from_rgb(134, 239, 172),
                    ),
                    (DiffRegionKind::Added, false) => (
                        "ADD",
                        Color32::from_rgb(220, 252, 231),
                        Color32::from_rgb(34, 197, 94),
                        Color32::from_rgb(21, 128, 61),
                    ),
                    (DiffRegionKind::Removed, true) => (
                        "DEL",
                        Color32::from_rgb(82, 26, 30),
                        Color32::from_rgb(175, 58, 66),
                        Color32::from_rgb(255, 150, 150),
                    ),
                    (DiffRegionKind::Removed, false) => (
                        "DEL",
                        Color32::from_rgb(254, 226, 226),
                        Color32::from_rgb(239, 68, 68),
                        Color32::from_rgb(153, 27, 27),
                    ),
                    (DiffRegionKind::Modified, true) => (
                        "MOD",
                        Color32::from_rgb(78, 56, 18),
                        Color32::from_rgb(180, 132, 36),
                        Color32::from_rgb(255, 214, 110),
                    ),
                    (DiffRegionKind::Modified, false) => (
                        "MOD",
                        Color32::from_rgb(254, 243, 199),
                        Color32::from_rgb(217, 119, 6),
                        Color32::from_rgb(146, 64, 14),
                    ),
                };
                let area_str = match units.primary {
                    DisplayUnit::Mm => format!("{:.4} mm²", (area_nm2 as f64) / 1.0e12),
                    DisplayUnit::Mil => {
                        format!("{:.2} mil²", (area_nm2 as f64) / (25_400.0 * 25_400.0))
                    }
                };
                let loc_str = units.format_point(center);

                let (rect, resp) = ui.allocate_exact_size(
                    egui::vec2(ui.available_width(), 24.0),
                    egui::Sense::click(),
                );
                if ui.is_rect_visible(rect) {
                    if selected {
                        ui.painter().rect_filled(
                            rect,
                            egui::CornerRadius::same(4),
                            ui.visuals().selection.bg_fill,
                        );
                    } else if resp.hovered() {
                        ui.painter().rect_filled(
                            rect,
                            egui::CornerRadius::same(4),
                            ui.visuals().widgets.hovered.weak_bg_fill,
                        );
                    }
                    let x0 = rect.left() + 6.0;
                    let cy = rect.center().y;
                    let fg = if selected {
                        ui.visuals().selection.stroke.color
                    } else {
                        ui.visuals().strong_text_color()
                    };
                    let fg_sub = if selected {
                        ui.visuals().selection.stroke.color.gamma_multiply(0.85)
                    } else {
                        ui.visuals().text_color()
                    };

                    // Rounded Delta pill
                    let pill_rect =
                        egui::Rect::from_min_size(egui::pos2(x0, cy - 8.0), egui::vec2(40.0, 16.0));
                    ui.painter().rect(
                        pill_rect,
                        egui::CornerRadius::same(4),
                        p_fill,
                        egui::Stroke::new(1.0, p_stroke),
                        egui::StrokeKind::Inside,
                    );
                    let pg = ui.painter().layout_no_wrap(
                        badge.to_owned(),
                        egui::FontId::proportional(10.5),
                        p_text,
                    );
                    ui.painter().galley(
                        egui::pos2(
                            pill_rect.center().x - pg.size().x * 0.5,
                            pill_rect.center().y - pg.size().y * 0.5,
                        ),
                        pg,
                        p_text,
                    );

                    // Layer column
                    let mut ljob = egui::text::LayoutJob::simple_singleline(
                        pair_label,
                        egui::FontId::proportional(12.0),
                        fg,
                    );
                    ljob.wrap.max_width = col_layer - 10.0;
                    ljob.wrap.max_rows = 1;
                    ljob.wrap.break_anywhere = true;
                    let lg = ui.painter().layout_job(ljob);
                    ui.painter()
                        .galley(egui::pos2(x0 + col_delta, cy - lg.size().y * 0.5), lg, fg);

                    // Location column
                    let loc_g =
                        ui.painter()
                            .layout_no_wrap(loc_str, egui::FontId::monospace(11.5), fg_sub);
                    ui.painter().galley(
                        egui::pos2(x0 + col_delta + col_layer, cy - loc_g.size().y * 0.5),
                        loc_g,
                        fg_sub,
                    );

                    // Area column
                    let area_g = ui.painter().layout_no_wrap(
                        area_str,
                        egui::FontId::monospace(11.5),
                        fg_sub,
                    );
                    ui.painter().galley(
                        egui::pos2(
                            x0 + col_delta + col_layer + col_loc,
                            cy - area_g.size().y * 0.5,
                        ),
                        area_g,
                        fg_sub,
                    );
                }

                if resp.clicked() {
                    session.selected_region = Some((pid, rid));
                    session.highlight_bbox = Some(bbox);
                    session.highlight_point = None;
                    actions.push(DiffUiAction::JumpToBBox {
                        bbox,
                        pair_id: Some(pid),
                    });
                }
            }
        });

    actions
}

fn format_drill_item(item: &DrillDiffItem, units: &UnitsConfig) -> String {
    let tag = match item.kind {
        DrillChangeKind::Added => "[ADD]",
        DrillChangeKind::Removed => "[DEL]",
        DrillChangeKind::Resized { .. } => "[RESIZE]",
        DrillChangeKind::PlatingOrSpanChanged => "[ATTR]",
    };
    let kind_s = if item.is_slot { "Slot" } else { "Hole" };
    match item.kind {
        DrillChangeKind::Resized {
            old_diam_nm,
            new_diam_nm,
        } => format!(
            "{tag} {kind_s} {} → {} @ {}",
            units.format_len(old_diam_nm),
            units.format_len(new_diam_nm),
            units.format_point(item.location_nm),
        ),
        _ => format!(
            "{tag} {kind_s} {} @ {}",
            units.format_len(item.diameter_nm),
            units.format_point(item.location_nm),
        ),
    }
}

struct DiffSemanticColors {
    added: Color32,
    removed: Color32,
    modified: Color32,
}

impl DiffSemanticColors {
    fn for_theme(dark_mode: bool) -> Self {
        if dark_mode {
            Self {
                added: Color32::from_rgb(0x4A, 0xDE, 0x80),
                removed: Color32::from_rgb(0xFF, 0x6B, 0x6B),
                modified: Color32::from_rgb(0xFB, 0xBF, 0x24),
            }
        } else {
            Self {
                added: Color32::from_rgb(21, 128, 61),
                removed: Color32::from_rgb(185, 28, 28),
                modified: Color32::from_rgb(180, 83, 9),
            }
        }
    }
}

/// Toggle chip for `+ Added` / `- Removed` with a painted colored swatch dot and standard text.
fn diff_channel_chip(
    ui: &mut egui::Ui,
    enabled: bool,
    selected: bool,
    dot_color: Color32,
    label: &str,
    tooltip: &str,
) -> egui::Response {
    ui.add_enabled_ui(enabled, |ui| {
        let font = egui::TextStyle::Button.resolve(ui.style());
        let text_col = if selected {
            ui.visuals().strong_text_color()
        } else {
            ui.visuals().text_color()
        };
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
            let visuals = ui.style().interact_selectable(&resp, selected);
            if selected || resp.hovered() {
                ui.painter().rect(
                    rect,
                    visuals.corner_radius,
                    visuals.bg_fill,
                    visuals.bg_stroke,
                    egui::StrokeKind::Inside,
                );
            }
            let dot_center = egui::pos2(rect.left() + pad_x + dot_d * 0.5, rect.center().y);
            ui.painter()
                .circle_filled(dot_center, dot_d * 0.5, dot_color);
            ui.painter().circle_stroke(
                dot_center,
                dot_d * 0.5,
                egui::Stroke::new(0.75, Color32::from_black_alpha(100)),
            );
            let text_pos = egui::pos2(
                rect.left() + pad_x + dot_d + gap,
                rect.center().y - galley.size().y * 0.5,
            );
            ui.painter().galley(text_pos, galley, text_col);
        }
        resp.on_hover_text(tooltip)
    })
    .inner
}

fn basename(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}
