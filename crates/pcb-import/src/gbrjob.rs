//! Gerber Job (`.gbrjob`) JSON parser (Ucamco Rev 2020.08 / 2023.06).

use pcb_ir::BoardSpecs;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum GbrJobError {
    #[error("failed to parse .gbrjob JSON: {0}")]
    Json(#[from] serde_json::Error),
}

/// Parse `.gbrjob` bytes into [`BoardSpecs`] (full schema mapping implemented in Milestone 1).
pub fn parse_gbrjob(bytes: &[u8]) -> Result<BoardSpecs, GbrJobError> {
    let _value: serde_json::Value = serde_json::from_slice(bytes)?;
    Ok(BoardSpecs::default())
}
