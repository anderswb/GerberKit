//! Coordinate format override state and helpers for Gerber and NC Drill/Rout files.

use pcb_import::{CoordinateFormat, DetectedFileKind, Units, ZeroSuppression};

/// Which bulk/per-file coordinate format editor is open inside the Import dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormatPopoverKind {
    Gerber,
    Drill,
}

#[derive(Debug, Clone)]
pub(super) struct FormatPopoverState {
    pub(super) kind: FormatPopoverKind,
    /// `None` = all files of `kind`; `Some(path)` = single file matched by `relative_path`.
    pub(super) target_file: Option<String>,
    pub(super) draft: CoordinateFormat,
}

pub(super) fn file_matches_popover_kind(
    kind: DetectedFileKind,
    pop_kind: FormatPopoverKind,
) -> bool {
    match pop_kind {
        FormatPopoverKind::Gerber => kind == DetectedFileKind::Gerber,
        FormatPopoverKind::Drill => {
            matches!(kind, DetectedFileKind::NcDrill | DetectedFileKind::NcRout)
        }
    }
}

pub(super) fn default_format_for_kind(kind: FormatPopoverKind) -> CoordinateFormat {
    match kind {
        FormatPopoverKind::Gerber => CoordinateFormat {
            units: Units::Millimeters,
            integer_digits: 4,
            decimal_digits: 6,
            zero_suppression: ZeroSuppression::Leading,
        },
        FormatPopoverKind::Drill => CoordinateFormat {
            units: Units::Millimeters,
            integer_digits: 3,
            decimal_digits: 3,
            zero_suppression: ZeroSuppression::Leading,
        },
    }
}
