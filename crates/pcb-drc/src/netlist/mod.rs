//! Physical netlist extraction from copper + drill geometry (`pcb-drc::netlist`).

pub mod extract;

#[cfg(test)]
mod tests;

pub use extract::{
    ExtractionConfig, ExtractionError, ExtractionProgress, extract_physical_netlist,
};
