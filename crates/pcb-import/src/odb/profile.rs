//! ODB++ step `profile` parser (`steps/<step>/profile`) → [`pcb_ir::BoardProfile`].
//!
//! An ODB++ `profile` file uses the `features` surface syntax (`S` / `OB` / `OS` / `OC` / `OE` / `SE`)
//! with one outer island (`I`) and zero or more internal cutout holes (`H`).

use pcb_geom::{DRC_ARC_TOL_NM, linearize_contour, ring_signed_area2_i128};
use pcb_ir::{BoardProfile, Contour, ParseWarning, ProfileSource};

use crate::lines::normalized_lines;

use super::features::{OdbSurfaceContour, parse_surface_contours};
use super::matrix::OdbUnits;

/// Parse an ODB++ `steps/<step>/profile` file into a [`pcb_ir::BoardProfile`].
///
/// Returns `None` if no valid surface contour is found in `text`.
pub fn parse_step_profile(
    text: &str,
    default_units: OdbUnits,
    source_name: &str,
    warnings: &mut Vec<ParseWarning>,
) -> Option<BoardProfile> {
    let mut units = default_units;
    let mut all_contours: Vec<OdbSurfaceContour> = Vec::new();

    let mut lines = normalized_lines(text)
        .enumerate()
        .map(|(idx, l)| (idx + 1, l.trim()));

    while let Some((_, line)) = lines.next() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(u_val) = line
            .strip_prefix("UNITS=")
            .or_else(|| line.strip_prefix("units="))
        {
            if let Some(parsed) = OdbUnits::parse(u_val) {
                units = parsed;
            }
            continue;
        }
        if line == "S" || line.starts_with("S ") || line.starts_with("S\t") {
            let mut surface = parse_surface_contours(&mut lines, units, source_name, warnings);
            all_contours.append(&mut surface);
        }
    }

    if all_contours.is_empty() {
        return None;
    }

    let mut islands: Vec<Contour> = Vec::new();
    let mut holes: Vec<Contour> = Vec::new();
    for sc in all_contours {
        if sc.is_island {
            islands.push(sc.contour);
        } else {
            holes.push(sc.contour);
        }
    }

    // Pick the island with the largest enclosed area as the outer board profile.
    // (Fallback to the largest hole contour if a malformed file tagged everything `H`.)
    let outer = if !islands.is_empty() {
        let best_idx = largest_contour_index(&islands);
        islands.swap_remove(best_idx)
    } else {
        let best_idx = largest_contour_index(&holes);
        holes.swap_remove(best_idx)
    };

    Some(BoardProfile {
        outer,
        cutouts: holes,
        is_closed: true,
        source: ProfileSource::Auto {
            layer_name: Some("profile".to_string()),
        },
    })
}

fn largest_contour_index(contours: &[Contour]) -> usize {
    let mut best_idx = 0usize;
    let mut best_area: i128 = -1;
    for (idx, contour) in contours.iter().enumerate() {
        let ring = linearize_contour(contour, DRC_ARC_TOL_NM);
        let area = ring_signed_area2_i128(&ring).abs();
        if area > best_area {
            best_area = area;
            best_idx = idx;
        }
    }
    best_idx
}

#[cfg(test)]
mod tests {
    use super::*;
    use pcb_ir::{ContourSegment, MM_NM, PointNm};

    #[test]
    fn parses_profile_with_arc_and_internal_cutout() {
        let text = "\
UNITS=MM
ID=58
F 1
S P 0
OB 0 0 I
OS 50 0
OC 50 20 50 10 N
OS 0 20
OS 0 0
OE
OB 10 5 H
OS 20 5
OS 20 15
OS 10 15
OS 10 5
OE
SE
";
        let mut warnings = Vec::new();
        let profile = parse_step_profile(text, OdbUnits::Inch, "steps/pcb/profile", &mut warnings)
            .expect("expected valid BoardProfile");
        assert!(warnings.is_empty());
        assert!(profile.is_closed);
        assert_eq!(profile.outer.segments.len(), 4);
        assert!(matches!(
            profile.outer.segments[1],
            ContourSegment::Arc {
                clockwise: false,
                full_circle: false,
                center,
                ..
            } if center == PointNm::new(50 * MM_NM, 10 * MM_NM)
        ));
        assert_eq!(profile.cutouts.len(), 1);
        assert_eq!(profile.cutouts[0].segments.len(), 4);
    }
}
