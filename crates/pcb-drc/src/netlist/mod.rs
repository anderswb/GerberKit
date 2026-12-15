//! Physical netlist extraction from copper + drill geometry and verification against
//! logical netlists (`pcb-drc::netlist`).

pub mod extract;
pub mod verify;

#[cfg(test)]
mod tests;

pub use extract::{
    ExtractionConfig, ExtractionError, ExtractionProgress, extract_physical_netlist,
};
pub use verify::{
    DetectedNetlistSource, LogicalNetlistSource, NetlistVerifyTarget, detect_logical_sources,
    verify_netlists,
};
