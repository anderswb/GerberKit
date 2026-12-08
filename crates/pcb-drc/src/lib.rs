//! CAM Intake Pre-Flight Audit and future geometric DRC engine (`pcb-drc`).
//!
//! Pure, deterministic analysis depending strictly on `pcb-ir` and `pcb-geom` (plus `rayon`),
//! with zero GPU or UI dependencies so `pcb-ui` and future `pcb-cli` share one canonical engine.

pub mod preflight;

pub use preflight::{
    PreflightFinding, PreflightQuickAction, PreflightReport, PreflightRuleId, PreflightSeverity,
    run_preflight,
};
