//! Background physical netlist extraction & verification worker (`NETLIST_SPEC.md` §7.2).
//!
//! Each job runs on its own thread with an [`AtomicBool`] cancellation token and reports
//! progress / completion over an `mpsc` channel, requesting a repaint on every message.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError};

use pcb_drc::netlist::{
    ExtractionConfig, ExtractionError, ExtractionProgress, NetlistVerifyTarget,
    extract_physical_netlist, verify_netlists,
};
use pcb_drc::{PreflightFinding, PreflightReport, PreflightRuleId, PreflightSeverity};
use pcb_ir::{Board, PhysicalNetlist};

use crate::config::MultiNetlistPolicy;

enum WorkerMsg {
    Progress(ExtractionProgress),
    Extracted(Result<PhysicalNetlist, String>),
    Verified(Vec<PreflightFinding>),
}

/// Final result of a finished [`NetlistWorker`] job.
pub(crate) enum WorkerOutcome {
    Extracted(Result<PhysicalNetlist, String>),
    Verified(Vec<PreflightFinding>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum JobKind {
    Extract,
    Verify,
}

/// Handle to an in-flight extraction or verification job. Dropping it cancels the job.
pub(crate) struct NetlistWorker {
    rx: Receiver<WorkerMsg>,
    cancel: Arc<AtomicBool>,
    kind: JobKind,
    progress: Option<(usize, usize)>,
}

impl NetlistWorker {
    /// Spawn `extract_physical_netlist` for `board` on a background thread.
    pub(crate) fn spawn_extract(
        ctx: &egui::Context,
        board: Arc<Board>,
        touch_tolerance_nm: i64,
    ) -> Self {
        let config = ExtractionConfig {
            touch_tolerance_nm,
            ..ExtractionConfig::default()
        };
        Self::spawn(ctx, JobKind::Extract, move |cancel, tx, ctx| {
            let progress_tx = tx.clone();
            let progress_ctx = ctx.clone();
            let result = extract_physical_netlist(&board, config, cancel, move |p| {
                let _ = progress_tx.send(WorkerMsg::Progress(p));
                progress_ctx.request_repaint();
            });
            if !matches!(result, Err(ExtractionError::Cancelled)) {
                let _ = tx.send(WorkerMsg::Extracted(result.map_err(|e| e.to_string())));
            }
        })
    }

    /// Spawn `verify_netlists` against the logical source(s) selected by `target`.
    pub(crate) fn spawn_verify(
        ctx: &egui::Context,
        board: Arc<Board>,
        physical: Arc<PhysicalNetlist>,
        target: NetlistVerifyTarget,
        misaligned_netlist: bool,
    ) -> Self {
        Self::spawn(ctx, JobKind::Verify, move |cancel, tx, _| {
            let findings = verify_netlists(&board, &physical, target, misaligned_netlist);
            if !cancel.load(Ordering::Relaxed) {
                let _ = tx.send(WorkerMsg::Verified(findings));
            }
        })
    }

    fn spawn<F>(ctx: &egui::Context, kind: JobKind, job: F) -> Self
    where
        F: FnOnce(&AtomicBool, &std::sync::mpsc::Sender<WorkerMsg>, &egui::Context)
            + Send
            + 'static,
    {
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = std::sync::mpsc::channel();
        let cancel_job = Arc::clone(&cancel);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            job(&cancel_job, &tx, &ctx);
            ctx.request_repaint();
        });
        Self {
            rx,
            cancel,
            kind,
            progress: None,
        }
    }

    pub(crate) fn kind(&self) -> JobKind {
        self.kind
    }

    pub(crate) fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    /// Drain pending messages; returns the final outcome once the job finished.
    /// Returns `Some(Err(()))` if the worker thread exited without a result.
    pub(crate) fn poll(&mut self) -> Option<Result<WorkerOutcome, ()>> {
        loop {
            match self.rx.try_recv() {
                Ok(WorkerMsg::Progress(p)) => self.progress = Some((p.completed, p.total)),
                Ok(WorkerMsg::Extracted(r)) => return Some(Ok(WorkerOutcome::Extracted(r))),
                Ok(WorkerMsg::Verified(f)) => return Some(Ok(WorkerOutcome::Verified(f))),
                Err(TryRecvError::Empty) => return None,
                Err(TryRecvError::Disconnected) => return Some(Err(())),
            }
        }
    }

    /// Compact status text, e.g. `"Extracting nets… (3/6)"`.
    pub(crate) fn status_label(&self) -> String {
        match (self.kind, self.progress) {
            (JobKind::Extract, Some((done, total))) => format!("Extracting nets… ({done}/{total})"),
            (JobKind::Extract, None) => "Extracting nets…".to_owned(),
            (JobKind::Verify, _) => "Verifying netlist…".to_owned(),
        }
    }
}

impl Drop for NetlistWorker {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// Verification target implied by a non-`Ask` policy.
pub(crate) const fn policy_target(policy: MultiNetlistPolicy) -> Option<NetlistVerifyTarget> {
    match policy {
        MultiNetlistPolicy::Ask => None,
        MultiNetlistPolicy::Ipc356 => Some(NetlistVerifyTarget::Ipc356Only),
        MultiNetlistPolicy::GerberX2 => Some(NetlistVerifyTarget::GerberX2Only),
        MultiNetlistPolicy::All => Some(NetlistVerifyTarget::All),
    }
}

/// Policy that remembers the user's modal choice of `target`.
pub(crate) const fn target_policy(target: NetlistVerifyTarget) -> MultiNetlistPolicy {
    match target {
        NetlistVerifyTarget::Ipc356Only => MultiNetlistPolicy::Ipc356,
        NetlistVerifyTarget::GerberX2Only => MultiNetlistPolicy::GerberX2,
        NetlistVerifyTarget::Auto | NetlistVerifyTarget::All => MultiNetlistPolicy::All,
    }
}

pub(crate) const fn is_netlist_rule(rule: PreflightRuleId) -> bool {
    matches!(
        rule,
        PreflightRuleId::PF021NetlistOpen
            | PreflightRuleId::PF022NetlistShort
            | PreflightRuleId::PF023UnmatchedNetlistPad
    )
}

/// Replace any `PF021`–`PF023` findings in `report` with `findings`, re-sort and recount.
pub(crate) fn merge_netlist_findings(report: &mut PreflightReport, findings: &[PreflightFinding]) {
    report.findings.retain(|f| !is_netlist_rule(f.rule_id));
    report.findings.extend(findings.iter().cloned());
    report.findings.sort_by(|a, b| {
        (
            a.severity,
            a.rule_id,
            a.layer_idx.unwrap_or(usize::MAX),
            a.file.as_deref().unwrap_or(""),
            a.title.as_str(),
        )
            .cmp(&(
                b.severity,
                b.rule_id,
                b.layer_idx.unwrap_or(usize::MAX),
                b.file.as_deref().unwrap_or(""),
                b.title.as_str(),
            ))
    });
    let count = |s| report.findings.iter().filter(|f| f.severity == s).count();
    report.error_count = count(PreflightSeverity::Error);
    report.warning_count = count(PreflightSeverity::Warning);
    report.info_count = count(PreflightSeverity::Info);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn finding(rule_id: PreflightRuleId, severity: PreflightSeverity) -> PreflightFinding {
        PreflightFinding {
            rule_id,
            severity,
            title: format!("{rule_id:?}"),
            detail: String::new(),
            layer_idx: None,
            file: None,
            location_nm: None,
            affected_features: Vec::new(),
            physical_nets: Vec::new(),
            quick_action: None,
        }
    }

    #[test]
    fn merge_replaces_prior_netlist_findings_and_recounts() {
        let mut report = PreflightReport {
            findings: vec![
                finding(
                    PreflightRuleId::PF020MisalignedNetlist,
                    PreflightSeverity::Warning,
                ),
                finding(PreflightRuleId::PF021NetlistOpen, PreflightSeverity::Error),
            ],
            checks_run: 20,
            error_count: 1,
            warning_count: 1,
            info_count: 0,
        };
        merge_netlist_findings(
            &mut report,
            &[
                finding(PreflightRuleId::PF022NetlistShort, PreflightSeverity::Error),
                finding(
                    PreflightRuleId::PF023UnmatchedNetlistPad,
                    PreflightSeverity::Info,
                ),
            ],
        );
        assert_eq!(report.findings.len(), 3);
        assert!(
            !report
                .findings
                .iter()
                .any(|f| f.rule_id == PreflightRuleId::PF021NetlistOpen)
        );
        assert_eq!(report.counts(), (1, 1, 1));
        assert_eq!(
            report.findings[0].rule_id,
            PreflightRuleId::PF022NetlistShort
        );
    }

    #[test]
    fn policy_round_trips_through_target() {
        for p in [
            MultiNetlistPolicy::Ipc356,
            MultiNetlistPolicy::GerberX2,
            MultiNetlistPolicy::All,
        ] {
            assert_eq!(target_policy(policy_target(p).unwrap()), p);
        }
        assert!(policy_target(MultiNetlistPolicy::Ask).is_none());
    }
}
