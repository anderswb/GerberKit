//! CAM Intake Pre-Flight Audit (`PF001`–`PF023`).
//!
//! Pure, deterministic structural, registration, stackup, and Gerber/Excellon hygiene checks
//! that complete in `< 25 ms` on dense multi-layer boards.

mod checks;
mod rules;

#[cfg(test)]
mod tests;

pub use checks::run_preflight;
pub use rules::{
    PreflightFinding, PreflightQuickAction, PreflightReport, PreflightRuleId, PreflightSeverity,
};
