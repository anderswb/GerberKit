//! Excellon / XNC / `.rou` drill & rout parser plus Allegro companion integration
//! and bounding-box format auto-detection.

mod body;
mod format;
mod header;

#[cfg(test)]
mod tests;

pub use body::{
    parse_excellon, parse_excellon_with_companion, parse_excellon_with_companion_and_ref,
};
pub use format::{detect_excellon_format, detect_excellon_format_detailed, parse_excellon_coord};
