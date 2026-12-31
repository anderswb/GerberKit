//! Headless sync loaders and UI visual-capture helpers for `GerberKitApp`.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use pcb_drc::netlist::{DetectedNetlistSource, LogicalNetlistSource};
use pcb_drc::{
    ExtractionConfig, PreflightReport, PreflightSeverity, extract_physical_netlist, run_drc,
};
use pcb_geom::{LayerSpatialIndex, NetlistSpatialIndex};
use pcb_ir::{
    CoordUnits, CoordinateFormat, LayerDisplay, LayerTransform, PointNm, ZeroSuppression,
};
use pcb_render::RenderMode;

use crate::config::ThemeMode;
use crate::diff_mode::DiffSessionState;
use crate::drc_dialog::DrcDialogCategory;
use crate::panels::{
    ActiveSelection, CodeReportTab, ExportFormat, InlineDrillFixState, NetlistModalState,
    NetsPanelView, PreflightFilterState, TwoObjectAlignState,
};
use crate::session::PendingBoardAction;
use crate::viewport::clear_viewport_overlay_caches;

use super::*;

impl GerberKitApp {
    /// Load a board synchronously (used by headless UI screenshot capture).
    pub(crate) fn load_board_sync(&mut self, paths: &[PathBuf]) -> Result<(), String> {
        let plan = pcb_import::stage_paths(paths).map_err(|e| e.to_string())?;
        let mut board = pcb_import::import_plan(&plan).map_err(|e| e.to_string())?;
        let default_opacity = self
            .config
            .appearance
            .default_layer_opacity
            .clamp(0.05, 1.0);
        for layer in &mut board.layers {
            layer.display.color_rgb = self.config.layer_colors.color_for_role(layer.role);
            layer.display.opacity = default_opacity;
        }
        let spatial_indices: Vec<LayerSpatialIndex> = board
            .layers
            .iter()
            .map(LayerSpatialIndex::from_layer)
            .collect();
        let netlist_index = board
            .netlist
            .as_ref()
            .map(NetlistSpatialIndex::from_netlist);
        let preflight_report = pcb_drc::run_preflight(&board, &spatial_indices);
        let mut layer_displays: Vec<LayerDisplay> =
            board.layers.iter().map(|l| l.display).collect();
        Self::apply_default_load_preset(
            &board,
            &mut layer_displays,
            self.config.appearance.default_load_preset,
        );
        let n = board.layers.len();

        self.board = Some(Arc::new(board));
        self.active_plan = Some(Arc::new(plan));
        clear_viewport_overlay_caches();
        self.board_gen = self.board_gen.wrapping_add(1);
        self.layer_revs = vec![1; n];
        self.layer_displays = layer_displays;
        self.spatial_indices = Arc::new(spatial_indices);
        self.netlist_index = netlist_index;
        self.preflight_report = Some(preflight_report);
        self.preflight_banner_dismissed_gen = None;
        self.preflight_banner_elapsed_secs = 0.0;
        self.preflight_filter = PreflightFilterState::default();
        self.inline_drill_fix = None;
        self.sync_component_refdes_defaults();
        self.collapsed_layer_groups.clear();
        self.expanded_layers = vec![false; n];
        self.solo_layer = None;
        self.pre_solo_visibility.clear();
        self.selected_net = None;
        self.clear_selection_and_tools();
        self.needs_fit_on_next_frame = true;
        self.last_import_paths = paths.to_vec();
        self.auto_load_board_waivers(None);
        Ok(())
    }

    /// Start a Revision Diff session synchronously against the loaded Old board (for capture).
    pub(crate) fn start_diff_sync(
        &mut self,
        new_paths: &[PathBuf],
        ctx: &egui::Context,
    ) -> Result<(), String> {
        let board_old = self
            .board
            .as_ref()
            .ok_or_else(|| "No Old board loaded".to_string())?;
        let plan = pcb_import::stage_paths(new_paths).map_err(|e| e.to_string())?;
        let board_new = pcb_import::import_plan(&plan).map_err(|e| e.to_string())?;
        let spatial_indices_new: Vec<LayerSpatialIndex> = board_new
            .layers
            .iter()
            .map(LayerSpatialIndex::from_layer)
            .collect();
        self.diff_board_gen = self.diff_board_gen.wrapping_add(1).max(1);
        let mut session = DiffSessionState::new_with_options(
            board_old,
            Arc::new(board_new),
            self.diff_board_gen,
            spatial_indices_new,
            new_paths.to_vec(),
            pcb_diff::AlignmentOffset::ZERO,
            std::collections::HashMap::new(),
            ctx.clone(),
        );
        session.style.palette = self.config.appearance.diff_palette.to_diff_palette();
        session.style.unchanged_opacity = self
            .config
            .appearance
            .diff_unchanged_opacity
            .clamp(0.05, 0.85);
        session.changes_drawer_open = true;
        self.diff_session = Some(session);
        self.render_mode = RenderMode::Diff;
        self.left_drawer_open = true;
        self.left_tab = LeftTab::Layers;
        self.clear_selection_and_tools();
        Ok(())
    }

    pub(crate) fn set_capture_theme(&mut self, ctx: &egui::Context, theme: ThemeMode) {
        self.config.appearance.theme = theme;
        crate::widgets::apply_theme(ctx, theme);
    }

    pub(crate) fn capture_close_all_modals(&mut self) {
        self.welcome_modal_open = false;
        self.theme_prompt_modal_open = false;
        self.about_modal_open = false;
        self.shortcuts_modal_open = false;
        self.palette_open = false;
        self.import_dialog.close();
        self.settings_dialog.cancel_and_close();
        self.drc_dialog.close();
        self.export_dialog.open = false;
        self.code_report.open = false;
        self.layer_transform_dialog.open = false;
        self.pending_unload_layer = None;
        self.session.pending_unsaved_action = None;
        self.physical_nets.modal = None;
        self.inline_drill_fix = None;
        self.two_object_align = TwoObjectAlignState::default();
        self.overlap_popup_pos = None;
        self.input_mode = InputMode::Normal;
        self.outline_tool.reset_transient();
        if self.ruler_mode != RulerMode::Off {
            self.needs_fit_on_next_frame = true;
        }
        self.ruler_mode = RulerMode::Off;
        self.p2p_start = None;
        self.p2p_end = None;
        self.gap_feature_a = None;
        self.gap_feature_b = None;
        self.gap_result = None;
    }

    pub(crate) fn capture_open_drc_rules(&mut self, category: DrcDialogCategory) {
        self.open_drc_dialog();
        self.drc_dialog.set_category(category);
    }

    pub(crate) fn capture_open_export(&mut self, format: ExportFormat) {
        self.open_export_dialog(format);
    }

    pub(crate) fn capture_open_code_report(&mut self, tab: CodeReportTab) {
        self.code_report.open = true;
        self.code_report.tab = tab;
    }

    pub(crate) fn capture_open_layer_transform(&mut self) {
        let Some(board) = &self.board else {
            return;
        };
        let target_idx = board
            .layers
            .iter()
            .position(|l| matches!(l.role, pcb_ir::LayerRole::Copper { .. }))
            .unwrap_or(0);
        self.layer_transform_dialog.open = true;
        self.layer_transform_dialog.target_layer_idx = target_idx;
        self.layer_transform_dialog.draft = LayerTransform {
            translate_nm: PointNm::new(250_000, -150_000),
            ..LayerTransform::default()
        };
    }

    pub(crate) fn capture_open_two_object_align(&mut self) {
        let Some(board) = &self.board else {
            return;
        };
        let mut layers_with_prims = board
            .layers
            .iter()
            .enumerate()
            .filter(|(_, l)| !l.primitives.is_empty())
            .map(|(i, _)| i);
        let target_li = layers_with_prims.next().unwrap_or(0);
        let source_li = layers_with_prims.next().unwrap_or(target_li);
        let center = board.bbox.map_or(PointNm::ZERO, pcb_ir::BBoxNm::center);
        let delta = PointNm::new(125_000, -80_000);
        self.two_object_align = TwoObjectAlignState {
            active: true,
            target: Some((target_li, 0, center)),
            source: Some((
                source_li,
                0,
                PointNm::new(center.x - delta.x, center.y - delta.y),
            )),
            preview_delta: Some(delta),
            pre_preview_transform: None,
        };
    }

    pub(crate) fn capture_open_inline_drill_fix(&mut self) {
        let Some(board) = &self.board else {
            return;
        };
        let layer_idx = board
            .layers
            .iter()
            .position(|l| matches!(l.role, pcb_ir::LayerRole::Drill { .. }))
            .unwrap_or(0);
        let file_name = board
            .layers
            .get(layer_idx)
            .map_or_else(|| "drill.drl".to_owned(), |l| l.source_filename.clone());
        self.inline_drill_fix = Some(InlineDrillFixState {
            layer_idx,
            file_name,
            draft: CoordinateFormat {
                units: CoordUnits::Millimeters,
                integer_digits: 3,
                decimal_digits: 3,
                zero_suppression: ZeroSuppression::Leading,
            },
        });
    }

    pub(crate) fn capture_set_nets_view(&mut self, view: NetsPanelView) {
        self.physical_nets.panel.view = view;
    }

    pub(crate) fn capture_extract_and_select_physical_net(&mut self) {
        let Some(board) = self.board.clone() else {
            return;
        };
        if self.physical_nets.netlist.is_none() {
            let cancel = AtomicBool::new(false);
            let cfg = ExtractionConfig {
                touch_tolerance_nm: self.config.netlist.touch_tolerance_nm(),
                ..ExtractionConfig::default()
            };
            if let Ok(nl) = extract_physical_netlist(&board, cfg, &cancel, |_| {}) {
                self.physical_nets.netlist = Some(Arc::new(nl));
                self.physical_nets.key = Some((self.board_gen, self.layer_revs.clone()));
                self.physical_nets.netlist_gen = self.physical_nets.netlist_gen.wrapping_add(1);
            }
        }
        self.physical_nets.panel.view = NetsPanelView::Physical;
        if let Some(nl) = self.physical_nets.netlist.clone() {
            let pick = nl
                .nets
                .iter()
                .find(|n| n.resolved_name.is_some())
                .or_else(|| nl.nets.iter().max_by_key(|n| n.island_indices.len()));
            if let Some(net) = pick {
                self.highlight_physical_net(net.id);
            }
        }
    }

    pub(crate) fn capture_set_preflight_checklist(&mut self, open: bool) {
        self.preflight_checklist_open = open;
    }

    pub(crate) fn capture_run_and_show_drc(&mut self) {
        let Some(board) = self.board.clone() else {
            return;
        };
        if self.drc_report.is_none() {
            let cancel = AtomicBool::new(false);
            let netlist_ref = self.physical_nets.netlist.as_deref();
            if let Ok(mut report) = run_drc(&board, netlist_ref, &self.drc_deck, &cancel, |_| {}) {
                report.preset_name = self.drc_preset_name.clone();
                if !self.drc_waivers.is_empty() {
                    pcb_drc::apply_waivers(&mut report, &self.drc_waivers);
                }
                self.drc_report = Some(report);
                self.drc_stale = false;
            }
        }
        self.left_tab = LeftTab::Drc;
        self.left_drawer_open = true;
        self.diagnostics_open = false;
        self.drc_filter.collapsed_categories.clear();
        self.drc_filter.expanded_rules.clear();
        if let Some(rep) = &self.drc_report
            && !rep.violations.is_empty()
        {
            // Expand one compact rule group (<= 15 findings) if available so the capture
            // showcases both expanded findings and collapsed violation types together,
            // preferring a rule with a clearance/edge witness segment.
            let mut counts: std::collections::HashMap<pcb_drc::DrcRuleId, (usize, usize, bool)> =
                std::collections::HashMap::new();
            for (idx, v) in rep.violations.iter().enumerate() {
                let has_witness = v.witness_segment_nm.is_some();
                counts
                    .entry(v.rule_id)
                    .and_modify(|(c, first, w)| {
                        *c += 1;
                        if has_witness && !*w {
                            *first = idx;
                            *w = true;
                        }
                    })
                    .or_insert((1, idx, has_witness));
            }
            let picked_idx = if let Some((rule_id, (_, first_idx, _))) = counts
                .into_iter()
                .filter(|(_, (c, _, _))| *c <= 15)
                .min_by_key(|(r, (c, _, has_w))| (!*has_w, *c > 6, *r))
            {
                self.drc_filter.expanded_rules.insert(rule_id);
                first_idx
            } else {
                0
            };
            self.active_selection = ActiveSelection::DrcViolation(picked_idx);
            if let Some(v) = rep.violations.get(picked_idx) {
                let center = if let Some((a, b)) = v.witness_segment_nm {
                    PointNm::new(a.x.saturating_add(b.x) / 2, a.y.saturating_add(b.y) / 2)
                } else {
                    v.location_nm
                };
                let half_nm = 2_500_000_i64;
                let frame = pcb_ir::BBoxNm::new(
                    PointNm::new(
                        center.x.saturating_sub(half_nm),
                        center.y.saturating_sub(half_nm),
                    ),
                    PointNm::new(
                        center.x.saturating_add(half_nm),
                        center.y.saturating_add(half_nm),
                    ),
                );
                self.needs_fit_on_next_frame = false;
                self.fit_bbox_to_view(frame);
            }
        }
    }

    pub(crate) fn capture_open_netlist_verify_modal(&mut self) {
        let ipc_count = self
            .board
            .as_ref()
            .and_then(|b| b.netlist.as_ref())
            .map_or(142, |n| n.nets.len());
        self.physical_nets.modal = Some(NetlistModalState::new(vec![
            DetectedNetlistSource {
                source: LogicalNetlistSource::Ipc356,
                net_count: ipc_count,
            },
            DetectedNetlistSource {
                source: LogicalNetlistSource::GerberX2,
                net_count: ipc_count.saturating_sub(4).max(12),
            },
        ]));
    }

    pub(crate) fn capture_open_unsaved_changes_modal(&mut self) {
        self.session.pending_unsaved_action = Some(PendingBoardAction::CloseBoard);
    }

    pub(crate) fn capture_open_unload_layer_modal(&mut self) {
        if self.board.as_ref().is_some_and(|b| !b.layers.is_empty()) {
            self.pending_unload_layer = Some(0);
        }
    }

    pub(crate) fn capture_show_sample_ruler(&mut self) {
        let Some(board) = self.board.clone() else {
            return;
        };
        let Some(bb) = Self::profile_or_board_bbox(&board) else {
            return;
        };
        let bc = bb.center();

        // Find two real nearby pads/flashes on Top Copper (or any copper layer) near the
        // center of the board profile so the close-up measurement shows crisp real geometry.
        let mut flashes: Vec<PointNm> = Vec::new();
        let copper_layer = board
            .layers
            .iter()
            .find(|l| {
                matches!(
                    l.role,
                    pcb_ir::LayerRole::Copper {
                        side: pcb_ir::CopperSide::Top,
                        ..
                    }
                )
            })
            .or_else(|| {
                board
                    .layers
                    .iter()
                    .find(|l| matches!(l.role, pcb_ir::LayerRole::Copper { .. }))
            });
        if let Some(layer) = copper_layer {
            for prim in &layer.primitives {
                if let pcb_ir::PrimitiveKind::Flash { position, .. } = prim.kind
                    && position.x >= bb.min.x
                    && position.x <= bb.max.x
                    && position.y >= bb.min.y
                    && position.y <= bb.max.y
                {
                    flashes.push(position);
                }
            }
        }

        // Keep up to 160 flashes closest to the board center to pick a clean ~2-4 mm pair.
        flashes.sort_by_key(|p| {
            let dx = (p.x - bc.x) as i128;
            let dy = (p.y - bc.y) as i128;
            dx * dx + dy * dy
        });
        flashes.truncate(160);

        let mut best_pair: Option<(PointNm, PointNm, f64)> = None;
        for i in 0..flashes.len() {
            for j in (i + 1)..flashes.len() {
                let a = flashes[i];
                let b = flashes[j];
                let dx = (b.x - a.x) as f64;
                let dy = (b.y - a.y) as f64;
                let dist = dx.hypot(dy);
                // Ideal close-up measurement span: 1.5 mm to 4.5 mm
                if !(1_500_000.0..=4_500_000.0).contains(&dist) {
                    continue;
                }
                let target_dist = 2_800_000.0;
                let score = (dist - target_dist).abs();
                if best_pair.is_none_or(|(_, _, s)| score < s) {
                    let (p0, p1) = if a.x <= b.x { (a, b) } else { (b, a) };
                    best_pair = Some((p0, p1, score));
                }
            }
        }

        let (p0, p1) = if let Some((p0, p1, _)) = best_pair {
            (p0, p1)
        } else {
            let span = (bb.width().min(bb.height()) as i64 / 8).clamp(1_500_000, 3_500_000);
            (
                PointNm::new(bc.x - span / 2, bc.y - span / 4),
                PointNm::new(bc.x + span / 2, bc.y + span / 4),
            )
        };

        self.ruler_mode = RulerMode::PointToPoint;
        self.p2p_start = Some(p0);
        self.p2p_end = Some(p1);

        let dist_nm = ((p1.x - p0.x) as f64).hypot((p1.y - p0.y) as f64);
        let half_nm = (dist_nm * 1.15).round().max(2_200_000.0) as i64;
        let mid = PointNm::new(p0.x.saturating_add(p1.x) / 2, p0.y.saturating_add(p1.y) / 2);
        let frame = pcb_ir::BBoxNm::new(
            PointNm::new(mid.x.saturating_sub(half_nm), mid.y.saturating_sub(half_nm)),
            PointNm::new(mid.x.saturating_add(half_nm), mid.y.saturating_add(half_nm)),
        );
        self.needs_fit_on_next_frame = false;
        self.fit_bbox_to_view(frame);
    }

    pub(crate) fn capture_clear_drc_and_reset_selection(&mut self) {
        self.drc_report = None;
        self.drc_stale = false;
        self.diagnostics_open = false;
        self.physical_nets.highlighted = None;
        self.needs_fit_on_next_frame = true;
        self.capture_select_sample_feature();
    }

    pub(crate) fn capture_show_overlap_hits_popup(&mut self) {
        let Some(board) = &self.board else {
            return;
        };
        let mut stack = Vec::new();
        for (li, layer) in board.layers.iter().enumerate() {
            if !layer.primitives.is_empty() {
                stack.push((li, 0));
                if stack.len() >= 4 {
                    break;
                }
            }
        }
        if !stack.is_empty() {
            self.overlap_stack = stack;
            self.overlap_index = 0;
            self.overlap_popup_pos = Some(egui::pos2(680.0, 380.0));
        }
    }

    pub(crate) fn capture_set_welcome(&mut self, open: bool) {
        self.welcome_modal_open = open;
    }

    pub(crate) fn capture_open_theme_prompt(&mut self) {
        self.capture_close_all_modals();
        self.theme_prompt_selection = self.config.appearance.theme;
        self.theme_prompt_modal_open = true;
    }

    pub(crate) fn capture_set_about(&mut self, open: bool) {
        self.about_modal_open = open;
    }

    pub(crate) fn capture_set_shortcuts(&mut self, open: bool) {
        self.shortcuts_modal_open = open;
    }

    pub(crate) fn capture_set_palette(&mut self, open: bool, query: &str) {
        self.palette_open = open;
        self.palette_query = query.to_owned();
    }

    pub(crate) fn capture_open_import_empty(&mut self) {
        self.import_dialog.open_empty(self.board.as_deref());
    }

    pub(crate) fn capture_open_import_staged(&mut self, paths: &[PathBuf]) {
        self.import_dialog
            .stage_fresh(paths, self.board.as_deref(), None);
    }

    pub(crate) fn capture_clear_board(&mut self) {
        self.board = None;
        self.active_plan = None;
        self.layer_displays.clear();
        self.layer_revs.clear();
        self.spatial_indices = Arc::new(Vec::new());
        self.netlist_index = None;
        self.preflight_report = None;
        self.drc_report = None;
        self.clear_selection_and_tools();
    }

    pub(crate) fn capture_focus_import_copper(&mut self) {
        self.import_dialog.capture_focus_copper_row();
    }

    pub(crate) fn capture_focus_import_drill(&mut self) {
        self.import_dialog.capture_focus_drill_row();
    }

    pub(crate) fn capture_open_import_layer_info(&mut self) {
        self.import_dialog.capture_open_layer_info();
    }

    pub(crate) fn capture_open_import_advisor(&mut self) {
        self.import_dialog.capture_open_advisor();
    }

    pub(crate) fn capture_open_import_format_popover(
        &mut self,
        kind: crate::import_dialog::FormatPopoverKind,
    ) {
        self.import_dialog.capture_open_format_popover(kind);
    }

    pub(crate) fn capture_open_edit_stackup(&mut self) {
        self.open_stackup_editor(None, None);
    }

    pub(crate) fn capture_set_flipped(&mut self, flipped: bool) {
        self.set_flipped_x(flipped);
    }

    pub(crate) fn capture_set_diagnostics_open(&mut self, open: bool) {
        self.diagnostics_open = open;
    }

    pub(crate) fn capture_menu_button_center(&self, name: &str) -> Option<egui::Pos2> {
        self.menu_button_rects.get(name).map(|r| r.center())
    }

    pub(crate) fn capture_open_settings(
        &mut self,
        category: crate::settings_dialog::SettingsCategory,
    ) {
        self.settings_dialog.open = true;
        self.settings_dialog.category = category;
    }

    pub(crate) fn capture_set_render_mode(&mut self, mode: RenderMode) {
        self.set_render_mode(mode);
    }

    pub(crate) fn capture_set_left_tab(&mut self, tab: LeftTab) {
        self.left_drawer_open = true;
        self.left_tab = tab;
        if tab == LeftTab::Layers
            && let Some(session) = &mut self.diff_session
        {
            let profile_bb = self.board.as_deref().and_then(Self::profile_or_board_bbox);
            // Solo Top Copper (if present) so inner-layer ground pours do not obscure
            // individual moved/rerouted traces in the close-up diff capture.
            let top_cu_idx = session
                .pairs
                .iter()
                .position(|p| p.label.contains("Top Copper"));
            if let Some(ti) = top_cu_idx {
                for (i, st) in session.pair_states.iter_mut().enumerate() {
                    st.visible = i == ti;
                }
            }

            // Focus on a localized Modified copper region (both added and removed geometry,
            // e.g. a moved/rerouted trace) inside the board profile.
            let mut best: Option<(usize, usize, pcb_ir::BBoxNm, u128, bool, bool, bool)> = None;
            for pair in &session.pairs {
                let is_top_cu = pair.label.contains("Top Copper");
                let is_copper = pair.label.contains("Copper");
                if !is_copper {
                    continue;
                }
                if let Some(res) = session.layer_results.get(&pair.id) {
                    for (r_idx, reg) in res.regions.iter().enumerate() {
                        let w = reg.bbox.width();
                        let h = reg.bbox.height();
                        if w < 300_000 && h < 300_000 {
                            continue;
                        }
                        if let Some(pbb) = profile_bb {
                            let c = reg.bbox.center();
                            if c.x < pbb.min.x
                                || c.x > pbb.max.x
                                || c.y < pbb.min.y
                                || c.y > pbb.max.y
                            {
                                continue;
                            }
                        }
                        let is_localized = w <= 10_000_000 && h <= 10_000_000;
                        let is_both = reg.added_polygon_count > 0 && reg.removed_polygon_count > 0;
                        let area = reg.added_area_nm2.saturating_add(reg.removed_area_nm2);
                        let better = match best {
                            None => true,
                            Some((_, _, _, best_area, best_top, best_loc, best_both)) => {
                                (is_top_cu, is_localized, is_both, area)
                                    > (best_top, best_loc, best_both, best_area)
                            }
                        };
                        if better {
                            best = Some((
                                pair.id,
                                r_idx,
                                reg.bbox,
                                area,
                                is_top_cu,
                                is_localized,
                                is_both,
                            ));
                        }
                    }
                }
            }
            let frame = if let Some((pair_id, r_idx, bbox, _, _, _, _)) = best {
                session.selected_region = Some((pair_id, r_idx));
                session.highlight_bbox = Some(bbox);
                let c = bbox.center();
                let half_x = (bbox.width() as i64 / 2).clamp(3_000_000, 5_500_000);
                let half_y = (bbox.height() as i64 / 2).clamp(2_500_000, 4_500_000);
                Some(pcb_ir::BBoxNm::new(
                    PointNm::new(c.x.saturating_sub(half_x), c.y.saturating_sub(half_y)),
                    PointNm::new(c.x.saturating_add(half_x), c.y.saturating_add(half_y)),
                ))
            } else {
                profile_bb.map(|bb| {
                    let c = bb.center();
                    let half_x = (bb.width() as i64 / 6).clamp(4_000_000, 7_000_000);
                    let half_y = (bb.height() as i64 / 8).clamp(3_000_000, 5_500_000);
                    pcb_ir::BBoxNm::new(
                        PointNm::new(c.x.saturating_sub(half_x), c.y.saturating_sub(half_y)),
                        PointNm::new(c.x.saturating_add(half_x), c.y.saturating_add(half_y)),
                    )
                })
            };
            if let Some(frame) = frame {
                self.needs_fit_on_next_frame = false;
                self.fit_bbox_to_view(frame);
            }
        }
    }

    pub(crate) fn capture_select_sample_feature(&mut self) {
        let Some(board) = &self.board else {
            return;
        };
        // Prefer a drill hit or pad flash so Inspector shows Geometry + IPC-356 Netlist
        let mut pick: Option<(usize, usize)> = None;
        for (li, layer) in board.layers.iter().enumerate() {
            for (pi, prim) in layer.primitives.iter().enumerate() {
                if matches!(prim.kind, pcb_ir::PrimitiveKind::DrillHit { .. }) {
                    pick = Some((li, pi));
                    break;
                }
            }
            if pick.is_some() {
                break;
            }
        }
        if pick.is_none() {
            for (li, layer) in board.layers.iter().enumerate() {
                if !layer.primitives.is_empty() {
                    pick = Some((li, 0));
                    break;
                }
            }
        }
        if let Some((li, pi)) = pick {
            self.overlap_stack = vec![(li, pi)];
            self.overlap_index = 0;
            self.active_selection = ActiveSelection::Primitive(li, pi);
        }
    }

    pub(crate) fn capture_select_first_named_net(&mut self) {
        self.physical_nets.panel.view = NetsPanelView::Logical;
        let Some(board) = &self.board else {
            return;
        };
        let Some(nl) = &board.netlist else {
            return;
        };
        for (ni, net) in nl.nets.iter().enumerate() {
            if net.kind != pcb_ir::NetKind::Unconnected && !net.padstack_indices.is_empty() {
                self.selected_net = Some(ni as u32);
                self.active_selection = ActiveSelection::Net(ni as u32);
                break;
            }
        }
    }

    pub(crate) fn capture_diff_worker_running(&self) -> bool {
        self.diff_session.as_ref().is_some_and(|s| s.worker_running)
    }

    pub(crate) fn capture_exit_diff(&mut self) {
        self.exit_diff_mode();
    }

    /// Populate a representative Pre-Flight report (Error + Warning + Info) and open
    /// the bottom drawer on the `Pre-Flight` tab for visual QA capture.
    pub(crate) fn capture_show_sample_preflight(&mut self) {
        let Some(board) = &self.board else {
            return;
        };
        let center = board.bbox.map_or(PointNm::ZERO, pcb_ir::BBoxNm::center);
        let nc_drill_idx = board
            .layers
            .iter()
            .position(|l| matches!(l.role, pcb_ir::LayerRole::Drill { .. }))
            .unwrap_or(0);
        let drill_file = board
            .layers
            .get(nc_drill_idx)
            .map(|l| l.source_filename.clone());
        let drill_name = board
            .layers
            .get(nc_drill_idx)
            .map_or_else(|| "Drills".to_owned(), |l| l.name.clone());
        let top_cu_idx = board
            .layers
            .iter()
            .position(|l| matches!(l.role, pcb_ir::LayerRole::Copper { .. }))
            .unwrap_or(0);
        let top_file = board
            .layers
            .get(top_cu_idx)
            .map(|l| l.source_filename.clone());
        let top_name = board
            .layers
            .get(top_cu_idx)
            .map_or_else(|| "Top Copper".to_owned(), |l| l.name.clone());

        let report = PreflightReport {
            findings: vec![
                pcb_drc::PreflightFinding {
                    rule_id: pcb_drc::PreflightRuleId::PF003DrillRegistrationMismatch,
                    severity: PreflightSeverity::Error,
                    title: format!("[QA Demo] Drill registration mismatch ({drill_name})"),
                    detail: "[Synthetic QA Fixture] Drill extents exceed 2.5x the board envelope (likely mm/inch or missing-decimal scale mismatch).".into(),
                    layer_idx: Some(nc_drill_idx),
                    file: drill_file,
                    location_nm: Some(center),
                    affected_features: Vec::new(),
                    physical_nets: Vec::new(),
                    quick_action: Some(pcb_drc::PreflightQuickAction::OpenExcellonFormatOverride {
                        layer_idx: nc_drill_idx,
                    }),
                },
                pcb_drc::PreflightFinding {
                    rule_id: pcb_drc::PreflightRuleId::PF004LayerExtentsOutsideProfile,
                    severity: PreflightSeverity::Warning,
                    title: format!("Layer extends outside board profile ({top_name})"),
                    detail: "Bounding box extends 3.25 mm beyond the closed board profile (> 2.0 mm threshold).".into(),
                    layer_idx: Some(top_cu_idx),
                    file: top_file.clone(),
                    location_nm: Some(PointNm::new(center.x + 12_000_000, center.y + 8_000_000)),
                    affected_features: Vec::new(),
                    physical_nets: Vec::new(),
                    quick_action: Some(pcb_drc::PreflightQuickAction::FocusLayer {
                        layer_idx: top_cu_idx,
                    }),
                },
                pcb_drc::PreflightFinding {
                    rule_id: pcb_drc::PreflightRuleId::PF024GuessedOutline,
                    severity: PreflightSeverity::Warning,
                    title: "[QA Demo] Board outline guessed heuristically".into(),
                    detail: "No dedicated outline layer was found; inferred outline from fabrication drawing — verify or override before fabrication.".into(),
                    layer_idx: Some(top_cu_idx),
                    file: top_file.clone(),
                    location_nm: Some(center),
                    affected_features: Vec::new(),
                    physical_nets: Vec::new(),
                    quick_action: Some(pcb_drc::PreflightQuickAction::OpenDefineOutline),
                },
                pcb_drc::PreflightFinding {
                    rule_id: pcb_drc::PreflightRuleId::PF012PaintedPadsDetected,
                    severity: PreflightSeverity::Info,
                    title: format!("Painted (stroked) pads detected ({top_name})"),
                    detail: "Found 2 compact parallel-stroke cluster(s) resembling legacy painted pads instead of flashed apertures.".into(),
                    layer_idx: Some(top_cu_idx),
                    file: top_file,
                    location_nm: Some(PointNm::new(center.x - 5_000_000, center.y - 4_000_000)),
                    affected_features: Vec::new(),
                    physical_nets: Vec::new(),
                    quick_action: Some(pcb_drc::PreflightQuickAction::FocusLayer {
                        layer_idx: top_cu_idx,
                    }),
                },
            ],
            checks_run: 24,
            error_count: 1,
            warning_count: 2,
            info_count: 1,
        };
        self.preflight_report = Some(report);
        self.preflight_banner_dismissed_gen = None;
        self.preflight_banner_elapsed_secs = 0.0;
        self.preflight_filter = PreflightFilterState::default();
        self.preflight_filter
            .expanded_rules
            .insert(pcb_drc::PreflightRuleId::PF003DrillRegistrationMismatch);
        self.preflight_filter
            .expanded_rules
            .insert(pcb_drc::PreflightRuleId::PF024GuessedOutline);
        self.physical_nets.highlighted = None;
        self.active_selection = ActiveSelection::PreflightFinding(0);
        self.left_tab = LeftTab::PreFlight;
        self.left_drawer_open = true;
        self.diagnostics_open = false;
    }

    pub(crate) fn capture_restore_preflight(&mut self) {
        if let Some(board) = &self.board {
            self.preflight_report = Some(pcb_drc::run_preflight(board, &self.spatial_indices));
        }
        self.preflight_filter = PreflightFilterState::default();
        self.diagnostics_open = false;
    }

    pub(crate) fn capture_open_define_outline(
        &mut self,
        mode: crate::outline_tool::OutlineSubMode,
    ) {
        self.left_drawer_open = true;
        self.left_tab = LeftTab::Layers;
        self.input_mode = InputMode::DefineOutline;
        self.outline_tool.reset_transient();
        self.outline_tool.mode = mode;
        self.outline_tool.target = crate::outline_tool::OutlineTarget::Outer;

        let Some(board) = self.board.clone() else {
            return;
        };
        let env = Self::profile_or_board_bbox(&board).unwrap_or(pcb_ir::BBoxNm {
            min: PointNm::ZERO,
            max: PointNm::new(50_000_000, 30_000_000),
        });
        let w = env.max.x - env.min.x;
        let h = env.max.y - env.min.y;

        match mode {
            crate::outline_tool::OutlineSubMode::PickLoop => {
                if let Some(prof) = board.profile.as_ref() {
                    let layer_name = match &prof.source {
                        pcb_ir::ProfileSource::Auto {
                            layer_name: Some(n),
                        }
                        | pcb_ir::ProfileSource::Guessed { layer_name: n }
                        | pcb_ir::ProfileSource::UserPicked {
                            layer_name: Some(n),
                        } => n.clone(),
                        _ => "Outline".to_owned(),
                    };
                    self.outline_tool.hovered_loop = Some(crate::outline_tool::HoveredLoop {
                        layer_name,
                        contour: prof.outer.clone(),
                        width_nm: w,
                        height_nm: h,
                        seg_count: prof.outer.segments.len(),
                        anchor_world: PointNm::new(env.min.x + w / 2, env.max.y),
                    });
                }
            }
            crate::outline_tool::OutlineSubMode::FromLines => {
                let target_li = board
                    .layers
                    .iter()
                    .position(|l| {
                        matches!(
                            l.role,
                            pcb_ir::LayerRole::Outline { .. } | pcb_ir::LayerRole::Copper { .. }
                        ) && l.primitives.iter().any(|p| {
                            matches!(
                                p.kind,
                                pcb_ir::PrimitiveKind::TraceSegment { .. }
                                    | pcb_ir::PrimitiveKind::TraceArc { .. }
                            )
                        })
                    })
                    .unwrap_or(0);
                if let Some(layer) = board.layers.get(target_li) {
                    let mut picked: Vec<(usize, usize)> = layer
                        .primitives
                        .iter()
                        .enumerate()
                        .filter(|(_, p)| {
                            matches!(
                                p.kind,
                                pcb_ir::PrimitiveKind::TraceSegment { .. }
                                    | pcb_ir::PrimitiveKind::TraceArc { .. }
                            )
                        })
                        .take(12)
                        .map(|(pi, _)| (target_li, pi))
                        .collect();
                    if picked.len() >= 2 && matches!(layer.role, pcb_ir::LayerRole::Outline { .. })
                    {
                        picked.pop(); // leave one open gap so Close Gap button & amber markers show
                    }
                    self.outline_tool.selected_prims = picked;
                    self.outline_tool.recompute_from_lines(&board);
                }
            }
            crate::outline_tool::OutlineSubMode::DrawRect => {
                self.outline_tool.rect_corner1 =
                    Some(PointNm::new(env.min.x + w / 6, env.min.y + h / 6));
                self.cursor_world_nm =
                    PointNm::new(env.min.x + (w * 5) / 6, env.min.y + (h * 5) / 6);
            }
        }
    }

    // ── Demo Clip Recording Helpers ───────────────────────────────────────────

    pub(crate) fn capture_camera_state(&self) -> (f64, f64, f64) {
        (
            self.camera.center_x_nm,
            self.camera.center_y_nm,
            self.camera.nm_per_pixel,
        )
    }

    pub(crate) fn capture_set_camera_state(&mut self, cx: f64, cy: f64, nm_per_px: f64) {
        self.needs_fit_on_next_frame = false;
        self.camera.center_x_nm = cx;
        self.camera.center_y_nm = cy;
        self.camera.nm_per_pixel = nm_per_px.max(1.0);
    }

    pub(crate) fn capture_fit_bbox_camera(&self, bbox: pcb_ir::BBoxNm) -> (f64, f64, f64) {
        let w_px = (self.last_viewport_rect.width() * self.last_ppp).max(1.0) as f64;
        let h_px = (self.last_viewport_rect.height() * self.last_ppp).max(1.0) as f64;
        let pad_x = (bbox.width().max(500_000) as f64 * 0.4).round() as i64;
        let pad_y = (bbox.height().max(500_000) as f64 * 0.4).round() as i64;
        let padded = pcb_ir::BBoxNm::new(
            PointNm::new(
                bbox.min.x.saturating_sub(pad_x),
                bbox.min.y.saturating_sub(pad_y),
            ),
            PointNm::new(
                bbox.max.x.saturating_add(pad_x),
                bbox.max.y.saturating_add(pad_y),
            ),
        );
        let mut cam = self.camera;
        cam.fit_bbox(padded, w_px, h_px, 0.12);
        (cam.center_x_nm, cam.center_y_nm, cam.nm_per_pixel)
    }

    pub(crate) fn capture_world_to_screen(&self, pt: PointNm) -> egui::Pos2 {
        crate::viewport::world_to_screen(pt, &self.camera, self.last_viewport_rect, self.last_ppp)
    }

    pub(crate) fn capture_viewport_rect(&self) -> egui::Rect {
        self.last_viewport_rect
    }

    pub(crate) fn capture_set_solder_mask_color(&mut self, color: pcb_render::SolderMaskColor) {
        self.realistic_style.mask_color = Some(color);
    }

    pub(crate) fn capture_clear_selection(&mut self) {
        self.clear_selection_and_tools();
    }

    pub(crate) fn capture_set_ruler_p2p(&mut self) {
        self.set_ruler_mode(RulerMode::PointToPoint);
    }

    pub(crate) fn capture_set_ruler_min_edge_gap(&mut self) {
        self.set_ruler_mode(RulerMode::MinEdgeGap);
    }

    /// Find two nearby real Top Copper pad flashes near the board center for close-up demos,
    /// returning `(pad_a, pad_b, focus_bbox)`.
    pub(crate) fn capture_find_dense_copper_pair(
        &self,
    ) -> Option<(PointNm, PointNm, pcb_ir::BBoxNm)> {
        let board = self.board.as_ref()?;
        let bb = Self::profile_or_board_bbox(board)?;
        let bc = bb.center();

        let copper_layer = board
            .layers
            .iter()
            .find(|l| {
                matches!(
                    l.role,
                    pcb_ir::LayerRole::Copper {
                        side: pcb_ir::CopperSide::Top,
                        ..
                    }
                )
            })
            .or_else(|| {
                board
                    .layers
                    .iter()
                    .find(|l| matches!(l.role, pcb_ir::LayerRole::Copper { .. }))
            })?;

        let mut flashes: Vec<PointNm> = copper_layer
            .primitives
            .iter()
            .filter_map(|prim| match prim.kind {
                pcb_ir::PrimitiveKind::Flash { position, .. }
                    if position.x >= bb.min.x
                        && position.x <= bb.max.x
                        && position.y >= bb.min.y
                        && position.y <= bb.max.y =>
                {
                    Some(position)
                }
                _ => None,
            })
            .collect();

        flashes.sort_by_key(|p| {
            let dx = (p.x - bc.x) as i128;
            let dy = (p.y - bc.y) as i128;
            dx * dx + dy * dy
        });
        flashes.truncate(180);

        let mut best_pair: Option<(PointNm, PointNm, f64)> = None;
        for i in 0..flashes.len() {
            for j in (i + 1)..flashes.len() {
                let a = flashes[i];
                let b = flashes[j];
                let dist = ((b.x - a.x) as f64).hypot((b.y - a.y) as f64);
                if !(1_400_000.0..=3_800_000.0).contains(&dist) {
                    continue;
                }
                let score = (dist - 2_400_000.0).abs();
                if best_pair.is_none_or(|(_, _, s)| score < s) {
                    let (p0, p1) = if a.x <= b.x { (a, b) } else { (b, a) };
                    best_pair = Some((p0, p1, score));
                }
            }
        }

        let (p0, p1) = if let Some((p0, p1, _)) = best_pair {
            (p0, p1)
        } else {
            let span = (bb.width().min(bb.height()) as i64 / 8).clamp(1_500_000, 3_000_000);
            (
                PointNm::new(bc.x - span / 2, bc.y - span / 4),
                PointNm::new(bc.x + span / 2, bc.y + span / 4),
            )
        };

        let dist_nm = ((p1.x - p0.x) as f64).hypot((p1.y - p0.y) as f64);
        let half_nm = (dist_nm * 1.45).round().max(2_600_000.0) as i64;
        let mid = PointNm::new(p0.x.saturating_add(p1.x) / 2, p0.y.saturating_add(p1.y) / 2);
        let frame = pcb_ir::BBoxNm::new(
            PointNm::new(mid.x.saturating_sub(half_nm), mid.y.saturating_sub(half_nm)),
            PointNm::new(mid.x.saturating_add(half_nm), mid.y.saturating_add(half_nm)),
        );
        Some((p0, p1, frame))
    }

    /// Collect up to `max_count` distinct localized Revision Diff regions for demo stepping,
    /// prioritizing Top Copper and Copper layers inside the board profile.
    pub(crate) fn capture_demo_diff_regions(
        &mut self,
        max_count: usize,
    ) -> Vec<(usize, usize, pcb_ir::BBoxNm)> {
        let profile_bb = self.board.as_deref().and_then(Self::profile_or_board_bbox);
        let Some(session) = &mut self.diff_session else {
            return Vec::new();
        };
        session.changes_drawer_open = true;
        // Solo Top Copper if present so inner pours don't hide rerouted traces
        if let Some(ti) = session
            .pairs
            .iter()
            .position(|p| p.label.contains("Top Copper"))
        {
            for (i, st) in session.pair_states.iter_mut().enumerate() {
                st.visible = i == ti;
            }
        }

        struct DiffCandidate {
            is_top_cu: bool,
            is_copper: bool,
            is_localized: bool,
            is_both: bool,
            area: u128,
            pair_id: usize,
            region_idx: usize,
            bbox: pcb_ir::BBoxNm,
        }
        let mut candidates: Vec<DiffCandidate> = Vec::new();
        for pair in &session.pairs {
            let is_top_cu = pair.label.contains("Top Copper");
            let is_copper = pair.label.contains("Copper");
            if let Some(res) = session.layer_results.get(&pair.id) {
                for (r_idx, reg) in res.regions.iter().enumerate() {
                    let w = reg.bbox.width();
                    let h = reg.bbox.height();
                    if w < 100_000 && h < 100_000 {
                        continue;
                    }
                    if let Some(pbb) = profile_bb {
                        let c = reg.bbox.center();
                        if c.x < pbb.min.x || c.x > pbb.max.x || c.y < pbb.min.y || c.y > pbb.max.y
                        {
                            continue;
                        }
                    }
                    let is_localized = w <= 12_000_000 && h <= 12_000_000;
                    let is_both = reg.added_polygon_count > 0 && reg.removed_polygon_count > 0;
                    let area = reg.added_area_nm2.saturating_add(reg.removed_area_nm2);
                    candidates.push(DiffCandidate {
                        is_top_cu,
                        is_copper,
                        is_localized,
                        is_both,
                        area,
                        pair_id: pair.id,
                        region_idx: r_idx,
                        bbox: reg.bbox,
                    });
                }
            }
        }
        candidates.sort_by_key(|c| {
            std::cmp::Reverse((c.is_top_cu, c.is_copper, c.is_localized, c.is_both, c.area))
        });

        let mut picked: Vec<(usize, usize, pcb_ir::BBoxNm)> = Vec::new();
        for cand in candidates {
            let c = cand.bbox.center();
            let too_close = picked.iter().any(|(_, _, prev_bb)| {
                let pc = prev_bb.center();
                ((c.x - pc.x) as f64).hypot((c.y - pc.y) as f64) < 2_500_000.0
            });
            if too_close {
                continue;
            }
            picked.push((cand.pair_id, cand.region_idx, cand.bbox));
            if picked.len() >= max_count {
                break;
            }
        }
        picked
    }

    pub(crate) fn capture_select_diff_region(
        &mut self,
        pair_id: usize,
        region_idx: usize,
        bbox: pcb_ir::BBoxNm,
    ) {
        if let Some(session) = &mut self.diff_session {
            if let Some(st) = session.pair_states.get_mut(pair_id) {
                st.visible = true;
            }
            session.selected_region = Some((pair_id, region_idx));
            session.highlight_bbox = Some(bbox);
        }
    }

    /// Deterministically drive Revision Diff A/B Blink state without wall-clock jitter.
    pub(crate) fn capture_set_diff_blink(&mut self, active: bool, show_new: bool) {
        if let Some(session) = &mut self.diff_session {
            if active {
                session.auto_blink_hz = Some(1.5);
                session.last_blink_toggle = Instant::now();
                session.blink_show_new = show_new;
                session.style.blink_override = Some(show_new);
            } else {
                session.auto_blink_hz = None;
                session.blink_show_new = false;
                session.style.blink_override = None;
            }
        }
    }

    /// Pick up to `max_count` visually distinct DRC violations (preferring distinct rule IDs
    /// and findings with witness segments) and return `(violation_idx, rule_id, focus_bbox)`.
    pub(crate) fn capture_demo_drc_findings(
        &self,
        max_count: usize,
    ) -> Vec<(usize, pcb_drc::DrcRuleId, pcb_ir::BBoxNm)> {
        let Some(rep) = &self.drc_report else {
            return Vec::new();
        };
        let mut candidates: Vec<(bool, usize, pcb_drc::DrcRuleId, PointNm)> = rep
            .violations
            .iter()
            .enumerate()
            .map(|(idx, v)| {
                let has_witness = v.witness_segment_nm.is_some();
                let center = if let Some((a, b)) = v.witness_segment_nm {
                    PointNm::new(a.x.saturating_add(b.x) / 2, a.y.saturating_add(b.y) / 2)
                } else {
                    v.location_nm
                };
                (has_witness, idx, v.rule_id, center)
            })
            .collect();
        candidates.sort_by_key(|(has_w, idx, rule, _)| (!*has_w, *rule, *idx));

        let mut picked: Vec<(usize, pcb_drc::DrcRuleId, PointNm)> = Vec::new();
        // First pass: prefer distinct rule IDs with separated locations
        for &(_, idx, rule, center) in &candidates {
            if picked.iter().any(|(_, r, _)| *r == rule) {
                continue;
            }
            if picked.iter().any(|(_, _, pc)| {
                ((center.x - pc.x) as f64).hypot((center.y - pc.y) as f64) < 2_500_000.0
            }) {
                continue;
            }
            picked.push((idx, rule, center));
            if picked.len() >= max_count {
                break;
            }
        }
        // Second pass: fill remaining slots with any spatially distinct findings
        if picked.len() < max_count {
            for &(_, idx, rule, center) in &candidates {
                if picked.iter().any(|(i, _, _)| *i == idx) {
                    continue;
                }
                if picked.iter().any(|(_, _, pc)| {
                    ((center.x - pc.x) as f64).hypot((center.y - pc.y) as f64) < 2_000_000.0
                }) {
                    continue;
                }
                picked.push((idx, rule, center));
                if picked.len() >= max_count {
                    break;
                }
            }
        }

        let half_nm = 2_400_000_i64;
        picked
            .into_iter()
            .map(|(idx, rule, center)| {
                let frame = pcb_ir::BBoxNm::new(
                    PointNm::new(
                        center.x.saturating_sub(half_nm),
                        center.y.saturating_sub(half_nm),
                    ),
                    PointNm::new(
                        center.x.saturating_add(half_nm),
                        center.y.saturating_add(half_nm),
                    ),
                );
                (idx, rule, frame)
            })
            .collect()
    }

    pub(crate) fn capture_select_drc_finding(&mut self, idx: usize, rule_id: pcb_drc::DrcRuleId) {
        self.left_tab = LeftTab::Drc;
        self.left_drawer_open = true;
        self.drc_filter.collapsed_categories.clear();
        self.drc_filter.expanded_rules.clear();
        self.drc_filter.expanded_rules.insert(rule_id);
        self.active_selection = ActiveSelection::DrcViolation(idx);
    }

    pub(crate) fn capture_ensure_netlist_extraction_started(&mut self, ctx: &egui::Context) {
        if self.physical_nets.netlist.is_none() && !self.physical_nets.is_busy() {
            self.start_physical_net_extraction(ctx);
        }
    }

    pub(crate) fn capture_poll_physical_nets(&mut self, ctx: &egui::Context) {
        self.poll_physical_nets(ctx);
    }

    pub(crate) fn capture_netlist_worker_running(&self) -> bool {
        self.physical_nets.is_busy()
    }

    pub(crate) fn capture_prepare_nets_panel(&mut self) {
        self.left_drawer_open = true;
        self.left_tab = LeftTab::Nets;
        self.physical_nets.panel.view = NetsPanelView::Physical;
        self.physical_nets.panel.filter = crate::panels::PhysicalNetsFilter::Named;
        self.physical_nets.panel.search.clear();
        self.clear_physical_net_highlight();
        self.selected_net = None;
    }

    pub(crate) fn capture_highlight_physical_net(&mut self, id: pcb_ir::PhysicalNetId) {
        self.left_drawer_open = true;
        self.left_tab = LeftTab::Nets;
        self.physical_nets.panel.view = NetsPanelView::Physical;
        self.physical_nets.panel.filter = crate::panels::PhysicalNetsFilter::Named;
        self.highlight_physical_net(id);
    }

    pub(crate) fn capture_clear_physical_net_highlight(&mut self) {
        self.clear_physical_net_highlight();
    }

    /// Pick up to `max_count` distinct, visually interesting named physical nets:
    /// - 1 polygon/pour net (contains `Region` pour primitives, e.g. `5V0` or `XDS_VDD`)
    /// - remaining slots (2 when `max_count == 3`) filled with trace-only signal nets
    ///   (contain `TraceSegment`/`TraceArc` primitives and no pour `Region` primitives,
    ///   preferring zero `Region` primitives, multiple trace segments/vias, and wide bbox diagonal).
    ///
    /// Returns `(net_id, display_name, bbox, is_pour)`.
    pub(crate) fn capture_demo_physical_nets(
        &self,
        max_count: usize,
    ) -> Vec<(pcb_ir::PhysicalNetId, String, pcb_ir::BBoxNm, bool)> {
        let Some(nl) = self.physical_nets.netlist.as_deref() else {
            return Vec::new();
        };
        let Some(board) = self.board.as_deref() else {
            return Vec::new();
        };
        let board_span = Self::profile_or_board_bbox(board)
            .map_or(80_000_000_i128, |b| b.width().max(b.height()).max(1));

        // Regions smaller than 2.5 mm in both axes are treated as pad-sized custom flashes rather
        // than copper pours; strictly zero-region nets are still strongly preferred for trace-only.
        const POUR_REGION_MIN_DIM_NM: i64 = 2_500_000;

        struct NetCand {
            id: pcb_ir::PhysicalNetId,
            name: String,
            bbox: pcb_ir::BBoxNm,
            is_gnd: bool,
            multi_layer: bool,
            ideal_span: bool,
            vias: usize,
            islands: usize,
            trace_count: usize,
            region_count: usize,
            pour_region_count: usize,
            diag_nm: i128,
        }

        let mut cands: Vec<NetCand> = nl
            .nets
            .iter()
            .filter_map(|n| {
                let name = n.resolved_name.as_deref()?.trim();
                if name.is_empty() || crate::panels::is_auto_unnamed_net(name) {
                    return None;
                }
                let bbox = n.bbox?;
                let islands = n.island_indices.len();
                let vias = n.bridge_indices.len();
                if islands < 2 {
                    return None;
                }

                let mut trace_count = 0usize;
                let mut region_count = 0usize;
                let mut pour_region_count = 0usize;
                for &isl_idx in &n.island_indices {
                    let Some(isl) = nl.islands.get(isl_idx as usize) else {
                        continue;
                    };
                    let Some(layer) = board.layers.get(isl.layer_idx) else {
                        continue;
                    };
                    for &prim_idx in &isl.source_primitives {
                        let Some(prim) = layer.primitives.get(prim_idx as usize) else {
                            continue;
                        };
                        match &prim.kind {
                            pcb_ir::PrimitiveKind::TraceSegment { .. }
                            | pcb_ir::PrimitiveKind::TraceArc { .. } => {
                                trace_count += 1;
                            }
                            pcb_ir::PrimitiveKind::Region { contours } => {
                                region_count += 1;
                                let mut min_x = i64::MAX;
                                let mut min_y = i64::MAX;
                                let mut max_x = i64::MIN;
                                let mut max_y = i64::MIN;
                                for c in contours {
                                    for seg in &c.segments {
                                        let (a, b) = match *seg {
                                            pcb_ir::ContourSegment::Line { start, end }
                                            | pcb_ir::ContourSegment::Arc { start, end, .. } => {
                                                (start, end)
                                            }
                                        };
                                        min_x = min_x.min(a.x).min(b.x);
                                        min_y = min_y.min(a.y).min(b.y);
                                        max_x = max_x.max(a.x).max(b.x);
                                        max_y = max_y.max(a.y).max(b.y);
                                    }
                                }
                                if min_x <= max_x {
                                    let dim = max_x
                                        .saturating_sub(min_x)
                                        .max(max_y.saturating_sub(min_y));
                                    if dim >= POUR_REGION_MIN_DIM_NM {
                                        pour_region_count += 1;
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }

                let span_nm = bbox.width().max(bbox.height());
                let diag_nm = (bbox.width() as f64).hypot(bbox.height() as f64).round() as i128;
                let upper = name.to_ascii_uppercase();
                let is_gnd = upper == "GND"
                    || upper == "AGND"
                    || upper == "DGND"
                    || upper == "PGND"
                    || upper == "VSS"
                    || upper.starts_with("GND_")
                    || upper.ends_with("_GND");
                let layers = if n.routed_layers.is_empty() {
                    n.copper_layers.len()
                } else {
                    n.routed_layers.len()
                };
                // Ideal visual span: ~20% to ~85% of board span so traces & pours pop clearly
                let frac = span_nm as f64 / board_span as f64;
                let ideal_span = (0.20..=0.85).contains(&frac) && vias <= 45;
                Some(NetCand {
                    id: n.id,
                    name: name.to_owned(),
                    bbox,
                    is_gnd,
                    multi_layer: layers >= 2,
                    ideal_span,
                    vias,
                    islands,
                    trace_count,
                    region_count,
                    pour_region_count,
                    diag_nm,
                })
            })
            .collect();

        let mut picked: Vec<(pcb_ir::PhysicalNetId, String, pcb_ir::BBoxNm, bool)> = Vec::new();
        if max_count == 0 {
            return picked;
        }

        // 1. Pick 1 polygon/pour net (prefer non-GND, pour regions, ideal span, multi-layer).
        let mut pour_cands: Vec<&NetCand> = cands
            .iter()
            .filter(|c| c.pour_region_count > 0 || c.region_count > 0)
            .collect();
        pour_cands.sort_by(|a, b| {
            (
                !a.is_gnd,
                a.pour_region_count > 0,
                a.ideal_span,
                a.multi_layer,
                a.vias.min(20),
                a.islands.min(30),
                a.diag_nm,
            )
                .cmp(&(
                    !b.is_gnd,
                    b.pour_region_count > 0,
                    b.ideal_span,
                    b.multi_layer,
                    b.vias.min(20),
                    b.islands.min(30),
                    b.diag_nm,
                ))
                .reverse()
        });
        if let Some(pour) = pour_cands.first() {
            picked.push((pour.id, pour.name.clone(), pour.bbox, true));
        }

        // 2. Fill remaining slots with trace-only signal nets (traces present, no pour regions;
        //    strongly prefer zero Region primitives, multiple trace segments & vias, wide diagonal).
        let mut trace_cands: Vec<&NetCand> = cands
            .iter()
            .filter(|c| {
                c.trace_count >= 2
                    && c.pour_region_count == 0
                    && !picked.iter().any(|(id, _, _, _)| *id == c.id)
            })
            .collect();
        trace_cands.sort_by(|a, b| {
            (
                a.region_count == 0,
                !a.is_gnd,
                a.ideal_span,
                a.vias >= 1,
                a.trace_count >= 6,
                a.multi_layer,
                a.diag_nm,
                a.trace_count.min(40),
                a.vias.min(15),
            )
                .cmp(&(
                    b.region_count == 0,
                    !b.is_gnd,
                    b.ideal_span,
                    b.vias >= 1,
                    b.trace_count >= 6,
                    b.multi_layer,
                    b.diag_nm,
                    b.trace_count.min(40),
                    b.vias.min(15),
                ))
                .reverse()
        });

        // First pass: prefer trace-only nets with spatially distinct centers from each other.
        for c in &trace_cands {
            if picked.len() >= max_count {
                break;
            }
            let center = c.bbox.center();
            let too_close_to_trace = picked.iter().any(|(_, _, pb, is_pour)| {
                if *is_pour {
                    return false;
                }
                let pc = pb.center();
                ((center.x - pc.x) as f64).hypot((center.y - pc.y) as f64) < 8_000_000.0
            });
            if too_close_to_trace {
                continue;
            }
            picked.push((c.id, c.name.clone(), c.bbox, false));
        }

        // Fallback pass: relax spatial separation among trace-only nets if needed.
        if picked.len() < max_count {
            for c in &trace_cands {
                if picked.len() >= max_count {
                    break;
                }
                if picked.iter().any(|(id, _, _, _)| *id == c.id) {
                    continue;
                }
                picked.push((c.id, c.name.clone(), c.bbox, false));
            }
        }

        // Final fallback if the board has fewer than max_count qualifying nets.
        if picked.len() < max_count {
            cands.sort_by_key(|c| std::cmp::Reverse((!c.is_gnd, c.ideal_span, c.diag_nm)));
            for c in &cands {
                if picked.len() >= max_count {
                    break;
                }
                if picked.iter().any(|(id, _, _, _)| *id == c.id) {
                    continue;
                }
                picked.push((c.id, c.name.clone(), c.bbox, c.pour_region_count > 0));
            }
        }

        picked
    }
}
