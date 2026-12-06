//! Gerber Job (`.gbrjob`) JSON parser (Ucamco Rev 2020.08 / 2023.06)
//! and shared Gerber X2/X3 `FileFunction` / `FilePolarity` string parsers.

use pcb_ir::coords::mm_to_nm;
use pcb_ir::{
    BoardSpecs, CopperKind, CopperSide, DesignRuleEntry, DrawingKind, DrillLayerKind, FilePolarity,
    LayerRole, LayerSpan, MaterialStackupEntry, Side,
};
use serde::Deserialize;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum GbrJobError {
    #[error("failed to parse .gbrjob JSON: {0}")]
    Json(#[from] serde_json::Error),
}

/// Per-file classification entry extracted from `.gbrjob` `FilesAttributes`.
#[derive(Debug, Clone)]
pub struct GbrJobFileAttr {
    pub path: String,
    pub file_function: Option<String>,
    pub role: Option<LayerRole>,
    pub file_polarity: Option<FilePolarity>,
}

/// Full parsed `.gbrjob` payload: board specs plus per-file attribute overrides.
#[derive(Debug, Clone, Default)]
pub struct GbrJobData {
    pub specs: BoardSpecs,
    pub files: Vec<GbrJobFileAttr>,
}

#[derive(Debug, Deserialize)]
struct RawGbrJob {
    #[serde(rename = "Header")]
    header: Option<RawHeader>,
    #[serde(rename = "GeneralSpecs")]
    general_specs: Option<RawGeneralSpecs>,
    #[serde(rename = "DesignRules")]
    design_rules: Option<Vec<RawDesignRule>>,
    #[serde(rename = "FilesAttributes")]
    files_attributes: Option<Vec<RawFileAttr>>,
    #[serde(rename = "MaterialStackup")]
    material_stackup: Option<Vec<RawStackupEntry>>,
}

#[derive(Debug, Deserialize)]
struct RawHeader {
    #[serde(rename = "GenerationSoftware")]
    generation_software: Option<RawGenSoftware>,
}

#[derive(Debug, Deserialize)]
struct RawGenSoftware {
    #[serde(rename = "Vendor")]
    vendor: Option<String>,
    #[serde(rename = "Application")]
    application: Option<String>,
    #[serde(rename = "Version")]
    version: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RawGeneralSpecs {
    #[serde(rename = "ProjectId")]
    project_id: Option<RawProjectId>,
    #[serde(rename = "Size")]
    size: Option<RawSize>,
    #[serde(rename = "LayerNumber")]
    layer_number: Option<u16>,
    #[serde(rename = "BoardThickness")]
    board_thickness: Option<f64>,
    #[serde(rename = "Finish")]
    finish: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RawProjectId {
    #[serde(rename = "Name")]
    name: Option<String>,
    #[serde(rename = "Revision")]
    revision: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RawSize {
    #[serde(rename = "X")]
    x: Option<f64>,
    #[serde(rename = "Y")]
    y: Option<f64>,
}

#[derive(Debug, Deserialize)]
struct RawDesignRule {
    #[serde(rename = "Layers")]
    layers: Option<String>,
    #[serde(rename = "PadToPad")]
    pad_to_pad: Option<f64>,
    #[serde(rename = "PadToTrack")]
    pad_to_track: Option<f64>,
    #[serde(rename = "TrackToTrack")]
    track_to_track: Option<f64>,
    #[serde(rename = "TrackToRegion")]
    track_to_region: Option<f64>,
    #[serde(rename = "RegionToRegion")]
    region_to_region: Option<f64>,
    #[serde(rename = "MinLineWidth")]
    min_line_width: Option<f64>,
    #[serde(rename = "MinRing")]
    min_ring: Option<f64>,
    #[serde(rename = "MinClearanceToProfile")]
    min_clearance_to_profile: Option<f64>,
}

#[derive(Debug, Deserialize)]
struct RawFileAttr {
    #[serde(rename = "Path")]
    path: String,
    #[serde(rename = "FileFunction")]
    file_function: Option<String>,
    #[serde(rename = "FilePolarity")]
    file_polarity: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RawStackupEntry {
    #[serde(rename = "Type")]
    layer_type: Option<String>,
    #[serde(rename = "Name")]
    name: Option<String>,
    #[serde(rename = "Material")]
    material: Option<String>,
    #[serde(rename = "Color")]
    color: Option<String>,
    #[serde(rename = "Thickness")]
    thickness: Option<f64>,
    #[serde(rename = "DielectricConstant")]
    dielectric_constant: Option<f64>,
    #[serde(rename = "LossTangent")]
    loss_tangent: Option<f64>,
}

/// Parse `.gbrjob` bytes into [`BoardSpecs`] (convenience wrapper).
pub fn parse_gbrjob(bytes: &[u8]) -> Result<BoardSpecs, GbrJobError> {
    Ok(parse_gbrjob_full(bytes)?.specs)
}

/// Parse `.gbrjob` bytes into [`GbrJobData`] containing both [`BoardSpecs`] and `FilesAttributes`.
pub fn parse_gbrjob_full(bytes: &[u8]) -> Result<GbrJobData, GbrJobError> {
    // Strip optional UTF-8 BOM
    let slice = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    let raw: RawGbrJob = serde_json::from_slice(slice)?;

    let mut specs = BoardSpecs::default();

    if let Some(hdr) = raw.header
        && let Some(gs) = hdr.generation_software
    {
        let parts: Vec<&str> = [
            gs.vendor.as_deref(),
            gs.application.as_deref(),
            gs.version.as_deref(),
        ]
        .into_iter()
        .flatten()
        .filter(|s| !s.is_empty())
        .collect();
        if !parts.is_empty() {
            specs.generation_software = Some(parts.join(" "));
        }
    }

    if let Some(gs) = raw.general_specs {
        if let Some(pid) = gs.project_id {
            specs.project_id = pid.name;
            specs.project_revision = pid.revision;
        }
        if let Some(sz) = gs.size
            && let (Some(x), Some(y)) = (sz.x, sz.y)
        {
            specs.size_nm = Some((mm_to_nm(x), mm_to_nm(y)));
        }
        specs.copper_layer_count = gs.layer_number;
        specs.total_thickness_nm = gs.board_thickness.map(mm_to_nm);
        specs.surface_finish = gs.finish;
    }

    if let Some(stackup) = raw.material_stackup {
        for entry in stackup {
            let layer_type = entry.layer_type.unwrap_or_default();
            if specs.solder_mask_color.is_none()
                && layer_type.eq_ignore_ascii_case("SolderMask")
                && entry.color.is_some()
            {
                specs.solder_mask_color = entry.color.clone();
            }
            specs.material_stackup.push(MaterialStackupEntry {
                layer_type,
                name: entry.name,
                material: entry.material,
                color: entry.color,
                thickness_nm: entry.thickness.map(mm_to_nm),
                dielectric_constant: entry.dielectric_constant,
                loss_tangent: entry.loss_tangent,
            });
        }
    }

    if let Some(rules) = raw.design_rules {
        for r in rules {
            specs.design_rules.push(DesignRuleEntry {
                layers: r.layers.unwrap_or_default(),
                pad_to_pad_nm: r.pad_to_pad.map(mm_to_nm),
                pad_to_track_nm: r.pad_to_track.map(mm_to_nm),
                track_to_track_nm: r.track_to_track.map(mm_to_nm),
                track_to_region_nm: r.track_to_region.map(mm_to_nm),
                region_to_region_nm: r.region_to_region.map(mm_to_nm),
                min_line_width_nm: r.min_line_width.map(mm_to_nm),
                min_ring_nm: r.min_ring.map(mm_to_nm),
                min_clearance_to_profile_nm: r.min_clearance_to_profile.map(mm_to_nm),
            });
        }
    }

    let mut files = Vec::new();
    if let Some(attrs) = raw.files_attributes {
        for a in attrs {
            let role = a
                .file_function
                .as_deref()
                .and_then(parse_file_function_str);
            let file_polarity = a
                .file_polarity
                .as_deref()
                .and_then(parse_file_polarity_str);
            files.push(GbrJobFileAttr {
                path: a.path.replace('\\', "/"),
                file_function: a.file_function,
                role,
                file_polarity,
            });
        }
    }

    Ok(GbrJobData { specs, files })
}

/// Match a `.gbrjob` `FilesAttributes` entry against a staged file's `relative_path`,
/// supporting exact path match, suffix match, and basename fallback across subdirectories.
pub fn match_gbrjob_file<'a>(
    job: &'a GbrJobData,
    relative_path: &str,
) -> Option<&'a GbrJobFileAttr> {
    let norm = relative_path.replace('\\', "/");
    let lower = norm.to_ascii_lowercase();
    let basename = lower.rsplit('/').next().unwrap_or(&lower);

    // 1. Exact case-insensitive path match
    if let Some(found) = job
        .files
        .iter()
        .find(|f| f.path.to_ascii_lowercase() == lower)
    {
        return Some(found);
    }

    // 2. Suffix path match (when archive has a top-level wrapper folder)
    if let Some(found) = job.files.iter().find(|f| {
        let fl = f.path.to_ascii_lowercase();
        lower.ends_with(&format!("/{fl}")) || fl.ends_with(&format!("/{lower}"))
    }) {
        return Some(found);
    }

    // 3. Basename fallback
    job.files.iter().find(|f| {
        let fl = f.path.to_ascii_lowercase();
        let fb = fl.rsplit('/').next().unwrap_or(&fl);
        fb == basename
    })
}

/// Parse Gerber X2/X3 `.FilePolarity` value (`Positive` | `Negative`).
pub fn parse_file_polarity_str(s: &str) -> Option<FilePolarity> {
    match s.trim().to_ascii_lowercase().as_str() {
        "positive" => Some(FilePolarity::Positive),
        "negative" => Some(FilePolarity::Negative),
        _ => None,
    }
}

/// Parse Gerber X2/X3 `%TF.FileFunction` or `.gbrjob` `FileFunction` value into [`LayerRole`].
///
/// Examples:
/// - `Copper,L1,Top` / `Copper,L2,Inr,Plane` / `Copper,L4,Bot,Signal`
/// - `Soldermask,Top` / `Soldermask,Bot,2`
/// - `Legend,Top` (Silkscreen)
/// - `Paste,Top` / `Paste,Bot`
/// - `Profile,NP` / `Profile,P`
/// - `Component,L1,Top` / `Component,L4,Bot`
/// - `Plated,1,10,PTH` / `Plated,1,2,Blind,Drill` / `Plated,2,9,Buried` / `NonPlated,1,10,NPTH,Rout`
/// - `Drawing,Drillmap` / `Drawing,Assembly` / `FabricationDrawing` / `AssemblyDrawing,Top`
pub fn parse_file_function_str(s: &str) -> Option<LayerRole> {
    let fields: Vec<&str> = s.split(',').map(str::trim).collect();
    let head = fields.first()?.to_ascii_lowercase();

    match head.as_str() {
        "copper" => {
            let index = fields
                .get(1)
                .and_then(|f| f.strip_prefix(['L', 'l']))
                .and_then(|n| n.parse::<u16>().ok())
                .unwrap_or(1);
            let side = match fields
                .get(2)
                .map(|f| f.to_ascii_lowercase())
                .as_deref()
            {
                Some("top") => CopperSide::Top,
                Some("bot" | "bottom") => CopperSide::Bottom,
                Some("inr" | "inner") => CopperSide::Inner,
                _ if index == 1 => CopperSide::Top,
                _ => CopperSide::Inner,
            };
            let kind = fields.get(3).and_then(|f| {
                match f.to_ascii_lowercase().as_str() {
                    "signal" => Some(CopperKind::Signal),
                    "plane" => Some(CopperKind::Plane),
                    "mixed" => Some(CopperKind::Mixed),
                    "hatched" => Some(CopperKind::Hatched),
                    _ => None,
                }
            });
            Some(LayerRole::Copper { index, side, kind })
        }
        "soldermask" => {
            let side = parse_side(fields.get(1).copied()).unwrap_or(Side::Top);
            let index = fields
                .get(2)
                .and_then(|f| f.parse::<u8>().ok())
                .unwrap_or(1);
            Some(LayerRole::SolderMask { side, index })
        }
        "legend" | "silkscreen" => {
            let side = parse_side(fields.get(1).copied()).unwrap_or(Side::Top);
            let index = fields
                .get(2)
                .and_then(|f| f.parse::<u8>().ok())
                .unwrap_or(1);
            Some(LayerRole::Silkscreen { side, index })
        }
        "paste" => {
            let side = parse_side(fields.get(1).copied()).unwrap_or(Side::Top);
            Some(LayerRole::Paste { side })
        }
        "component" => {
            // Component,L1,Top or Component,Top
            let (layer_index, side) = if let Some(l) = fields
                .get(1)
                .and_then(|f| f.strip_prefix(['L', 'l']))
                .and_then(|n| n.parse::<u16>().ok())
            {
                (l, parse_side(fields.get(2).copied()).unwrap_or(Side::Top))
            } else {
                let s = parse_side(fields.get(1).copied()).unwrap_or(Side::Top);
                (if s == Side::Top { 1 } else { 2 }, s)
            };
            Some(LayerRole::Component { side, layer_index })
        }
        "profile" => {
            let edge_plated = fields
                .get(1)
                .is_some_and(|f| f.eq_ignore_ascii_case("p") || f.eq_ignore_ascii_case("plated"));
            Some(LayerRole::Outline { edge_plated })
        }
        "vcut" | "vscore" => {
            let side = parse_side(fields.get(1).copied());
            Some(LayerRole::VScore { side })
        }
        "plated" | "nonplated" | "mixedplating" => {
            let plated = head != "nonplated";
            let mixed_plating = head == "mixedplating";
            let from = fields
                .get(1)
                .and_then(|f| f.parse::<u16>().ok())
                .unwrap_or(1);
            let to = fields
                .get(2)
                .and_then(|f| f.parse::<u16>().ok())
                .unwrap_or(from);
            let span_str = fields
                .get(3)
                .map(|f| f.to_ascii_lowercase())
                .unwrap_or_default();
            let span = match span_str.as_str() {
                "blind" => LayerSpan::Blind { from, to },
                "buried" => LayerSpan::Buried { from, to },
                "backdrill" => LayerSpan::Backdrill { from, to },
                _ => LayerSpan::ThroughHole,
            };
            let kind_str = fields
                .get(4)
                .map(|f| f.to_ascii_lowercase())
                .unwrap_or_default();
            let kind = match kind_str.as_str() {
                "rout" => DrillLayerKind::Rout,
                "mixed" => DrillLayerKind::Mixed,
                _ => DrillLayerKind::Drill,
            };
            Some(LayerRole::Drill {
                plated,
                mixed_plating,
                span,
                kind,
            })
        }
        "drillmap" => Some(LayerRole::Drawing(DrawingKind::DrillMap)),
        "fabricationdrawing" => Some(LayerRole::Drawing(DrawingKind::Fabrication)),
        "assemblydrawing" => Some(LayerRole::Drawing(DrawingKind::Assembly)),
        "arraydrawing" => Some(LayerRole::Drawing(DrawingKind::Array)),
        "otherdrawing" | "drawing" => {
            let sub = fields
                .get(1)
                .map(|f| f.to_ascii_lowercase())
                .unwrap_or_default();
            let dk = if sub.contains("drill") {
                DrawingKind::DrillMap
            } else if sub.contains("fab") {
                DrawingKind::Fabrication
            } else if sub.contains("ass") {
                DrawingKind::Assembly
            } else if sub.contains("array") {
                DrawingKind::Array
            } else {
                DrawingKind::Other
            };
            Some(LayerRole::Drawing(dk))
        }
        "keepout" | "glue" | "carbonmask" | "goldmask" | "heatsinkmask" | "peelablemask"
        | "silvermask" | "tinmask" | "viafill" | "pads" | "other" => {
            Some(LayerRole::Drawing(DrawingKind::Other))
        }
        _ => None,
    }
}

fn parse_side(s: Option<&str>) -> Option<Side> {
    match s?.trim().to_ascii_lowercase().as_str() {
        "top" => Some(Side::Top),
        "bot" | "bottom" => Some(Side::Bottom),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_file_functions_across_roles() {
        assert_eq!(
            parse_file_function_str("Copper,L1,Top,Signal"),
            Some(LayerRole::Copper {
                index: 1,
                side: CopperSide::Top,
                kind: Some(CopperKind::Signal),
            })
        );
        assert_eq!(
            parse_file_function_str("Plated,2,9,Buried,Drill"),
            Some(LayerRole::Drill {
                plated: true,
                mixed_plating: false,
                span: LayerSpan::Buried { from: 2, to: 9 },
                kind: DrillLayerKind::Drill,
            })
        );
        assert_eq!(
            parse_file_function_str("Component,L1,Top"),
            Some(LayerRole::Component {
                side: Side::Top,
                layer_index: 1,
            })
        );
        assert_eq!(
            parse_file_function_str("Profile,NP"),
            Some(LayerRole::Outline { edge_plated: false })
        );
    }
}
