//! 5-tier layer auto-classification engine (`.gbrjob` -> X2/XNC -> Allegro G04 -> filename -> Unknown).

use pcb_ir::{CopperSide, DrawingKind, DrillLayerKind, FilePolarity, LayerRole, LayerSpan, Side};

use crate::{DetectedFileKind, DetectionSource};

/// Identify the high-level file format from filename and leading content bytes.
pub fn detect_file_kind(relative_path: &str, _bytes: &[u8]) -> DetectedFileKind {
    let lower = relative_path.to_ascii_lowercase();
    let basename = lower.rsplit('/').next().unwrap_or(&lower);

    if matches!(
        basename,
        "art_param.txt" | "nc_param.txt" | "nc_tools_auto.txt" | "ncroutebits_auto.txt"
    ) {
        return DetectedFileKind::CompanionParam;
    }
    if basename.ends_with(".gbrjob") {
        return DetectedFileKind::GerberJob;
    }
    if basename.ends_with(".ipc") || basename.ends_with(".356") {
        return DetectedFileKind::NetlistIpc356;
    }
    if basename.ends_with(".rou") {
        return DetectedFileKind::NcRout;
    }
    if basename.ends_with(".drl") || basename.ends_with(".xln") || basename.ends_with(".xnc") {
        return DetectedFileKind::NcDrill;
    }
    if basename.ends_with(".gbr")
        || basename.ends_with(".art")
        || basename.ends_with(".gtl")
        || basename.ends_with(".gbl")
        || basename.ends_with(".gts")
        || basename.ends_with(".gbs")
        || basename.ends_with(".gto")
        || basename.ends_with(".gbo")
        || basename.ends_with(".gtp")
        || basename.ends_with(".gbp")
        || basename.ends_with(".gko")
        || basename.ends_with(".gm1")
    {
        return DetectedFileKind::Gerber;
    }
    DetectedFileKind::Unknown
}

/// Tier 4 fallback filename heuristic classification (used when `.gbrjob`, X2, and Allegro `G04` are absent).
pub fn classify_filename(
    relative_path: &str,
    kind: DetectedFileKind,
) -> (LayerRole, FilePolarity, DetectionSource) {
    let lower = relative_path.to_ascii_lowercase();
    let basename = lower.rsplit('/').next().unwrap_or(&lower);

    if matches!(kind, DetectedFileKind::NcDrill | DetectedFileKind::NcRout) {
        let plated = !(basename.contains("npth") || basename.contains("-np"));
        let drill_kind = if kind == DetectedFileKind::NcRout || basename.contains("rout") {
            DrillLayerKind::Rout
        } else {
            DrillLayerKind::Drill
        };
        return (
            LayerRole::Drill {
                plated,
                span: LayerSpan::ThroughHole,
                kind: drill_kind,
            },
            FilePolarity::Positive,
            DetectionSource::Filename,
        );
    }

    if basename.ends_with(".gtl") || basename.contains("_top.") || basename.contains("copper-top") {
        return (
            LayerRole::Copper {
                index: 1,
                side: CopperSide::Top,
                kind: None,
            },
            FilePolarity::Positive,
            DetectionSource::Filename,
        );
    }
    if basename.ends_with(".gbl") || basename.contains("copper-bottom") {
        return (
            LayerRole::Copper {
                index: 2,
                side: CopperSide::Bottom,
                kind: None,
            },
            FilePolarity::Positive,
            DetectionSource::Filename,
        );
    }
    if basename.ends_with(".gts") || basename.contains("soldermask-top") || basename.contains("f_mask") {
        return (
            LayerRole::SolderMask {
                side: Side::Top,
                index: 1,
            },
            FilePolarity::Negative,
            DetectionSource::Filename,
        );
    }
    if basename.ends_with(".gbs") || basename.contains("soldermask-bottom") || basename.contains("b_mask") {
        return (
            LayerRole::SolderMask {
                side: Side::Bottom,
                index: 1,
            },
            FilePolarity::Negative,
            DetectionSource::Filename,
        );
    }
    if basename.ends_with(".gko")
        || basename.contains("outline")
        || basename.contains("edge_cuts")
        || basename.contains("profile")
    {
        return (
            LayerRole::Outline { edge_plated: false },
            FilePolarity::Positive,
            DetectionSource::Filename,
        );
    }
    if basename.contains("assembly") {
        return (
            LayerRole::Drawing(DrawingKind::Assembly),
            FilePolarity::Positive,
            DetectionSource::Filename,
        );
    }

    (
        LayerRole::Unknown,
        FilePolarity::Positive,
        DetectionSource::Filename,
    )
}
