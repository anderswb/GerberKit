//! Background DRC worker orchestration and `GerberKitApp` DRC operations.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;

use pcb_drc::{
    DrcError, DrcReport, DrcRuleDeck, ExtractionConfig, builtin_presets, discover_presets,
    extract_physical_netlist, run_drc,
};
use pcb_ir::{BBoxNm, PhysicalNetlist};

use crate::config::UserConfig;
use crate::panels::{ActiveSelection, DiagnosticsTab};

use super::GerberKitApp;

/// Live progress snapshot reported by the background DRC thread.
#[derive(Debug, Clone, Default)]
pub(crate) struct DrcRunProgress {
    pub(crate) stage: String,
    pub(crate) completed: usize,
    pub(crate) total: usize,
}

/// Messages sent from the background DRC worker to the UI thread.
pub(crate) enum DrcWorkerEvent {
    Progress(DrcRunProgress),
    Finished(Result<(DrcReport, Option<PhysicalNetlist>), String>),
}

/// Active background DRC run handle stored on [`GerberKitApp`].
pub(crate) struct DrcRunState {
    rx: Receiver<DrcWorkerEvent>,
    cancel: Arc<AtomicBool>,
    pub(crate) progress: DrcRunProgress,
}

/// Resolve a preset ID to `(resolved_id, display_name, rule_deck)`.
///
/// Uses `discover_presets` when the user presets directory exists, otherwise falls back to
/// `builtin_presets()`. Unknown IDs fall back cleanly to `"default"`.
pub(super) fn resolve_drc_preset_tuple(preset_id: &str) -> (String, String, DrcRuleDeck) {
    let presets = match UserConfig::drc_presets_dir() {
        Some(dir) if dir.exists() => {
            let (discovered, _) = discover_presets(&dir);
            if discovered.is_empty() {
                builtin_presets()
            } else {
                discovered
            }
        }
        _ => builtin_presets(),
    };
    let chosen = presets
        .iter()
        .find(|p| p.meta.id.eq_ignore_ascii_case(preset_id))
        .or_else(|| presets.iter().find(|p| p.meta.id == "default"))
        .or_else(|| presets.first());
    match chosen {
        Some(p) => (p.meta.id.clone(), p.meta.name.clone(), p.deck.clone()),
        None => (
            "default".to_owned(),
            "Default (Standard Fab)".to_owned(),
            DrcRuleDeck::default(),
        ),
    }
}

impl GerberKitApp {
    /// Resolve `preset_id` to `(display_name, rule_deck)` using user + built-in presets.
    pub(super) fn resolve_drc_preset(&self, preset_id: &str) -> (String, DrcRuleDeck) {
        let (_id, name, deck) = resolve_drc_preset_tuple(preset_id);
        (name, deck)
    }

    /// Open the DRC Rules & Presets tool window for the currently active preset and deck.
    pub(super) fn open_drc_dialog(&mut self) {
        let presets_dir = UserConfig::drc_presets_dir();
        self.drc_dialog
            .open(presets_dir.as_deref(), &self.drc_preset_id, &self.drc_deck);
    }

    /// Launch a non-blocking geometric DRC run on a background thread.
    pub(super) fn start_drc_run(&mut self) {
        let Some(board) = self.board.clone() else {
            self.show_toast("Load a board before running DRC");
            return;
        };

        // Cancel any in-flight run first so only the latest job updates the report.
        self.cancel_drc_run();

        let existing_netlist = self.physical_nets.netlist.clone();
        let deck = self.drc_deck.clone();
        let preset_name = self.drc_preset_name.clone();
        let touch_tol_nm =
            (self.config.netlist.touch_tolerance_um.max(0.0) * 1000.0).round() as i64;

        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_worker = Arc::clone(&cancel);
        let (tx, rx) = mpsc::channel();

        let initial_stage = if deck.options.same_net_filtering && existing_netlist.is_none() {
            "Extracting physical nets…"
        } else {
            "Preparing DRC geometry…"
        };
        self.drc_run = Some(DrcRunState {
            rx,
            cancel,
            progress: DrcRunProgress {
                stage: initial_stage.to_owned(),
                completed: 0,
                total: 0,
            },
        });

        thread::spawn(move || {
            let mut newly_extracted: Option<PhysicalNetlist> = None;

            if deck.options.same_net_filtering && existing_netlist.is_none() {
                let _ = tx.send(DrcWorkerEvent::Progress(DrcRunProgress {
                    stage: "Extracting physical nets…".to_owned(),
                    completed: 0,
                    total: 1,
                }));
                let cfg = ExtractionConfig {
                    touch_tolerance_nm: touch_tol_nm,
                    ..ExtractionConfig::default()
                };
                let tx_ext = tx.clone();
                match extract_physical_netlist(&board, cfg, &cancel_worker, |prog| {
                    let _ = tx_ext.send(DrcWorkerEvent::Progress(DrcRunProgress {
                        stage: format!("Extracting physical nets ({})", prog.stage),
                        completed: prog.completed,
                        total: prog.total,
                    }));
                }) {
                    Ok(nl) => newly_extracted = Some(nl),
                    Err(pcb_drc::ExtractionError::Cancelled) => {
                        let _ = tx.send(DrcWorkerEvent::Finished(Err("cancelled".to_owned())));
                        return;
                    }
                    Err(err) => {
                        let _ = tx.send(DrcWorkerEvent::Finished(Err(format!(
                            "Physical net extraction failed: {err}"
                        ))));
                        return;
                    }
                }
            }

            let netlist_ref = existing_netlist.as_deref().or(newly_extracted.as_ref());

            let tx_drc = tx.clone();
            let result = run_drc(&board, netlist_ref, &deck, &cancel_worker, |prog| {
                let _ = tx_drc.send(DrcWorkerEvent::Progress(DrcRunProgress {
                    stage: prog.current_stage,
                    completed: prog.completed_checks,
                    total: prog.total_checks,
                }));
            });

            match result {
                Ok(mut report) => {
                    report.preset_name = preset_name;
                    let _ = tx.send(DrcWorkerEvent::Finished(Ok((report, newly_extracted))));
                }
                Err(DrcError::Cancelled) => {
                    let _ = tx.send(DrcWorkerEvent::Finished(Err("cancelled".to_owned())));
                }
                Err(err) => {
                    let _ = tx.send(DrcWorkerEvent::Finished(Err(format!("DRC failed: {err}"))));
                }
            }
        });
    }

    /// Cancel an active background DRC run, if any.
    pub(super) fn cancel_drc_run(&mut self) {
        if let Some(run) = self.drc_run.take() {
            run.cancel.store(true, Ordering::Relaxed);
        }
    }

    /// Non-blockingly poll the background DRC worker channel each frame.
    pub(super) fn poll_drc_worker(&mut self, ctx: &egui::Context) {
        let mut finished: Option<Result<(DrcReport, Option<PhysicalNetlist>), String>> = None;
        let mut disconnected = false;

        if let Some(run) = &mut self.drc_run {
            loop {
                match run.rx.try_recv() {
                    Ok(DrcWorkerEvent::Progress(p)) => {
                        run.progress = p;
                    }
                    Ok(DrcWorkerEvent::Finished(res)) => {
                        finished = Some(res);
                        break;
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }
            if finished.is_none() && !disconnected {
                ctx.request_repaint_after(std::time::Duration::from_millis(50));
            }
        }

        if let Some(res) = finished {
            self.drc_run = None;
            match res {
                Ok((report, newly_extracted)) => {
                    if let Some(nl) = newly_extracted
                        && self.physical_nets.netlist.is_none()
                    {
                        self.physical_nets.netlist = Some(Arc::new(nl));
                        self.physical_nets.netlist_gen =
                            self.physical_nets.netlist_gen.wrapping_add(1);
                    }
                    let viol_len = report.violations.len();
                    let err_n = report.error_count;
                    let warn_n = report.warning_count;
                    self.drc_report = Some(report);
                    self.drc_stale = false;
                    if let ActiveSelection::DrcViolation(i) = self.active_selection
                        && i >= viol_len
                    {
                        self.active_selection = ActiveSelection::None;
                    }
                    self.diagnostics_open = true;
                    self.diagnostics_tab = DiagnosticsTab::Drc;
                    let toast = if err_n == 0 && warn_n == 0 {
                        "DRC passed: 0 errors, 0 warnings".to_owned()
                    } else {
                        format!("DRC complete: {err_n} error(s), {warn_n} warning(s)")
                    };
                    self.show_toast(toast);
                }
                Err(msg) if msg == "cancelled" => {
                    self.show_toast("DRC cancelled");
                }
                Err(msg) => {
                    self.show_toast(msg);
                }
            }
        } else if disconnected {
            self.drc_run = None;
            self.show_toast("DRC worker stopped unexpectedly");
        }
    }

    /// Mark an existing DRC report as stale after a board/layer mutation.
    pub(super) fn mark_drc_stale(&mut self) {
        if self.drc_report.is_some() {
            self.drc_stale = true;
        }
    }

    /// Cancel any running DRC job and clear all DRC report/selection state.
    pub(super) fn clear_drc_state(&mut self) {
        self.cancel_drc_run();
        self.drc_report = None;
        self.drc_stale = false;
        if matches!(self.active_selection, ActiveSelection::DrcViolation(_)) {
            self.active_selection = ActiveSelection::None;
        }
    }

    /// Select a DRC violation, open Inspector, and zoom/pan smoothly to its location or witness segment.
    pub(super) fn jump_to_drc_violation(&mut self, idx: usize) {
        let Some(violation) = self
            .drc_report
            .as_ref()
            .and_then(|r| r.violations.get(idx))
            .cloned()
        else {
            return;
        };

        self.overlap_stack.clear();
        self.multi_selection.clear();
        self.active_selection = ActiveSelection::DrcViolation(idx);
        self.inspector_open = true;

        if let Some((a, b)) = violation.witness_segment_nm {
            let bbox = BBoxNm::from_point(a).expand_point(b);
            let w_px = (self.last_viewport_rect.width() * self.last_ppp).max(1.0) as f64;
            let h_px = (self.last_viewport_rect.height() * self.last_ppp).max(1.0) as f64;
            // Ensure a sensible minimum zoom frame around very short witness segments.
            let span = (bbox.width().max(bbox.height()) as i64).max(400_000);
            let pad = (span / 2).max(200_000);
            let cx = bbox.center().x;
            let cy = bbox.center().y;
            let padded = BBoxNm::from_point(pcb_ir::PointNm::new(cx - pad, cy - pad))
                .expand_point(pcb_ir::PointNm::new(cx + pad, cy + pad));
            self.camera.fit_bbox(padded, w_px, h_px, 0.25);
        } else {
            self.jump_camera_to(violation.location_nm);
        }
    }
}
