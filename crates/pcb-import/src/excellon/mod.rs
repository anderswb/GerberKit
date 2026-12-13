//! Excellon / XNC / `.rou` drill & rout parser plus Allegro companion integration
//! and bounding-box format auto-detection.

mod body;
mod format;
mod header;
pub mod tooltable;

#[cfg(test)]
mod tests;

pub use body::{
    parse_excellon, parse_excellon_with_companion, parse_excellon_with_companion_and_ref,
    parse_excellon_with_external_tools,
};
pub use format::{detect_excellon_format, detect_excellon_format_detailed, parse_excellon_coord};
pub use tooltable::{default_undefined_tool_diameter_nm, parse_generic_tool_table};
