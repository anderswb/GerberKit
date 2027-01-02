//! ODB++ staging into [`ImportPlan`] and parallel (`rayon`) loading into [`pcb_ir::Board`].

use std::sync::Arc;

use pcb_ir::{
    Board, BoardSpecs, FilePolarity, Layer, LayerId, LayerRole, MetaTable, ParseWarning, Side,
    SymbolInterner, WarningCategory, WarningSeverity,
};
use rayon::prelude::*;
use tracing::debug;

use crate::odb::{
    MatrixContext, MatrixLayer, MatrixLayerType, OdbError, OdbJob, OdbUnits,
    build_odb_component_layer, build_odb_logical_netlist, step_has_layer_features,
};
use crate::plan::{
    AdvisorLevel, CompanionFileSummary, DetectedFileKind, DetectionSource, ImportAdvisorNote,
    ImportError, ImportPlan, PackageProvenance, StagedFile, remap_layer_tables,
    split_mixed_drill_layer,
};
use crate::{classify, profile};

/// Pick the default primary board step from an opened [`OdbJob`].
///
/// Prefers a step named `pcb` or `board` (case-insensitive) when multiple steps exist,
/// then the first non-panel step (no `STEP-REPEAT` records) with a `profile`, falling
/// back to the first step in `matrix/matrix`.
pub fn select_default_step(job: &OdbJob) -> Option<String> {
    let steps = &job.matrix.steps;
    if steps.is_empty() {
        return None;
    }
    if steps.len() == 1 {
        return Some(steps[0].name.clone());
    }

    // 1. Prefer conventional single-board step names ("pcb", "board", "main")
    for preferred in ["pcb", "board", "main"] {
        if let Some(s) = steps
            .iter()
            .find(|s| s.name.eq_ignore_ascii_case(preferred))
        {
            return Some(s.name.clone());
        }
    }

    // 2. Prefer first step without STEP-REPEAT (non-panel) that has a profile
    if let Some(s) = steps.iter().find(|s| {
        let is_panel = job
            .step_header(&s.name)
            .is_some_and(|h| !h.step_repeats.is_empty());
        let has_profile = job
            .vfs
            .exists(&format!("steps/{}/profile", s.name.to_ascii_lowercase()));
        !is_panel && has_profile
    }) {
        return Some(s.name.clone());
    }

    // 3. Fallback: first step in matrix order
    Some(steps[0].name.clone())
}

/// Build matrix-ordered [`StagedFile`] rows for `step_name`.
///
/// Skips `DIELECTRIC` (stackup metadata only) and matrix rows that have neither a `features`
/// file (for graphic/drill layers) nor a `components` file (for `COMPONENT` layers).
/// `CONTEXT=BOARD` layers are enabled by default; `MISC` / other contexts are unchecked.
pub fn build_odb_staged_files(job: &OdbJob, step_name: &str) -> Vec<StagedFile> {
    let mut files = Vec::new();
    let step_key = step_name.to_ascii_lowercase();

    for mlayer in &job.matrix.layers {
        if matches!(mlayer.layer_type, MatrixLayerType::Dielectric) {
            continue;
        }

        if mlayer.layer_type == MatrixLayerType::Component {
            let comp_path = format!(
                "steps/{step_key}/layers/{}/components",
                mlayer.name.to_ascii_lowercase()
            );
            if !job.vfs.exists(&comp_path) {
                continue;
            }
        } else if !step_has_layer_features(job, step_name, mlayer) {
            continue;
        }

        let kind = match mlayer.layer_type {
            MatrixLayerType::Drill | MatrixLayerType::Rout => DetectedFileKind::OdbDrill,
            _ => DetectedFileKind::OdbLayer,
        };
        let include = mlayer.context.is_board();
        let role = mlayer.role.unwrap_or(LayerRole::Unknown);
        let polarity = mlayer.polarity;

        let ctx_str = match &mlayer.context {
            MatrixContext::Board => "BOARD",
            MatrixContext::Misc => "MISC",
            MatrixContext::Other(s) => s.as_str(),
        };
        let pol_str = match polarity {
            FilePolarity::Positive => "POSITIVE",
            FilePolarity::Negative => "NEGATIVE",
        };
        let role_detail = Some(format!(
            "ODB++ matrix row {} ({ctx_str}, {:?}, {pol_str})",
            mlayer.row, mlayer.layer_type
        ));

        files.push(StagedFile {
            include,
            relative_path: mlayer.name.clone(),
            kind,
            role,
            polarity,
            detected_format: None,
            detected_format_source: None,
            detected_format_detail: None,
            format_override: None,
            ipc356_header: None,
            ipc356_units_override: None,
            detection_source: DetectionSource::OdbMatrix,
            role_detail,
            compare_old_layer: None,
            bytes: Vec::new(),
        });
    }

    files
}

/// Stage an opened [`OdbJob`] into an [`ImportPlan`] ready for review or direct import.
///
/// `mixed_gerber_count` records how many non-ODB++ Gerber/Excellon files were present
/// alongside the ODB++ tree in a mixed archive (e.g. dual ODB++ + Gerber vendor zips)
/// so an informational advisor note can explain why duplicate Gerbers were skipped.
pub fn stage_odb_job(
    fallback_board_name: String,
    job: OdbJob,
    mixed_gerber_count: usize,
) -> ImportPlan {
    let board_name = job
        .info
        .product_model_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| clean_archive_board_name(&fallback_board_name));

    let selected_step = select_default_step(&job);
    let files = selected_step
        .as_deref()
        .map(|s| build_odb_staged_files(&job, s))
        .unwrap_or_default();

    let version_str = match (job.info.odb_version_major, job.info.odb_version_minor) {
        (Some(maj), Some(min)) => Some(format!("v{maj}.{min}")),
        (Some(maj), None) => Some(format!("v{maj}")),
        _ => None,
    };

    let raw_eda = job
        .info
        .odb_source
        .as_deref()
        .or(job.info.save_app.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let detected_eda = match (raw_eda, version_str.as_deref()) {
        (Some(src), Some(ver)) => Some(format!("{src} (ODB++ {ver})")),
        (Some(src), None) => Some(format!("{src} (ODB++)")),
        (None, Some(ver)) => Some(format!("ODB++ {ver}")),
        (None, None) => Some("ODB++".to_string()),
    };
    let eda_evidence = match (job.info.odb_source.as_deref(), version_str.as_deref()) {
        (Some(_), Some(ver)) => Some(format!("ODB_SOURCE in misc/info (ODB++ {ver})")),
        (Some(_), None) => Some("ODB_SOURCE in misc/info".to_string()),
        (None, Some(ver)) => Some(format!("ODB++ {ver} product model (matrix/matrix)")),
        (None, None) => Some("ODB++ product model (matrix/matrix)".to_string()),
    };

    let mut provenance = PackageProvenance {
        detected_eda: detected_eda.clone(),
        eda_evidence,
        companion_files: Vec::new(),
    };

    // Summarize misc/info
    let mut info_settings = Vec::new();
    if let Some(ver) = &version_str {
        info_settings.push(("ODB++ Version".into(), ver.clone()));
    }
    if let Some(src) = &job.info.odb_source {
        info_settings.push(("Source EDA".into(), src.clone()));
    }
    if let Some(model) = &job.info.product_model_name {
        info_settings.push(("Product Model".into(), model.clone()));
    }
    let units_str = match job.info.default_units() {
        OdbUnits::Mm => "Millimeters (MM)",
        OdbUnits::Inch => "Inches (INCH)",
    };
    info_settings.push(("Default Units".into(), units_str.into()));
    if job.vfs.exists("misc/info") {
        provenance.companion_files.push(CompanionFileSummary {
            relative_path: "misc/info".into(),
            kind_label: "ODB++ Job Info".into(),
            settings: info_settings,
        });
    }

    // Summarize matrix/matrix
    let step_names: Vec<&str> = job.matrix.steps.iter().map(|s| s.name.as_str()).collect();
    provenance.companion_files.push(CompanionFileSummary {
        relative_path: "matrix/matrix".into(),
        kind_label: "ODB++ Layer Matrix".into(),
        settings: vec![
            ("Steps".into(), step_names.join(", ")),
            (
                "Copper Layers".into(),
                format!("{}", job.matrix.copper_count),
            ),
            ("Matrix Rows".into(), format!("{}", job.matrix.layers.len())),
        ],
    });

    if let Some(step) = &selected_step {
        let step_key = step.to_ascii_lowercase();
        let prof_path = format!("steps/{step_key}/profile");
        if job.vfs.exists(&prof_path) {
            provenance.companion_files.push(CompanionFileSummary {
                relative_path: prof_path,
                kind_label: "ODB++ Step Profile".into(),
                settings: vec![("Step".into(), step.clone())],
            });
        }
        let eda_path = format!("steps/{step_key}/eda/data");
        if job.vfs.exists(&eda_path) {
            provenance.companion_files.push(CompanionFileSummary {
                relative_path: eda_path,
                kind_label: "ODB++ EDA Data (Nets & Packages)".into(),
                settings: vec![("Step".into(), step.clone())],
            });
        }
        let cadnet_path = format!("steps/{step_key}/netlists/cadnet/netlist");
        if job.vfs.exists(&cadnet_path) {
            provenance.companion_files.push(CompanionFileSummary {
                relative_path: cadnet_path,
                kind_label: "ODB++ CAD Netlist".into(),
                settings: vec![("Step".into(), step.clone())],
            });
        }
        if let Ok(zones) = job.parse_step_zones(step)
            && !zones.is_empty()
        {
            let zone_names: Vec<&str> = zones.iter().map(|z| z.name.as_str()).collect();
            provenance.companion_files.push(CompanionFileSummary {
                relative_path: format!("steps/{step_key}/zones"),
                kind_label: "ODB++ Rigid-Flex Zones".into(),
                settings: vec![("Zones".into(), zone_names.join(", "))],
            });
        }
    }

    let mut board_specs = BoardSpecs {
        project_id: job.info.product_model_name.clone(),
        generation_software: detected_eda,
        copper_layer_count: (job.matrix.copper_count > 0).then_some(job.matrix.copper_count),
        ..BoardSpecs::default()
    };
    if let Ok(Some(stackup)) = job.parse_stackup_xml() {
        provenance.companion_files.push(CompanionFileSummary {
            relative_path: "matrix/stackup.xml".into(),
            kind_label: "ODB++ Stackup XML".into(),
            settings: vec![("Layers".into(), format!("{}", stackup.entries.len()))],
        });
        board_specs.material_stackup = stackup.entries;
        board_specs.total_thickness_nm = stackup.total_thickness_nm;
    }
    let specs = Some(board_specs);

    let mut advisor_notes = Vec::new();
    if mixed_gerber_count > 0 {
        advisor_notes.push(ImportAdvisorNote {
            level: AdvisorLevel::Info,
            title: "Mixed ODB++ and Gerber archive".into(),
            file: None,
            detail: format!(
                "Archive contains both an ODB++ product model and {mixed_gerber_count} loose Gerber/drill files. Loaded the ODB++ product model and skipped duplicate Gerber files."
            ),
            affected_file_indices: Vec::new(),
        });
    }
    if job.matrix.steps.len() > 1
        && let Some(step) = &selected_step
    {
        advisor_notes.push(ImportAdvisorNote {
            level: AdvisorLevel::Info,
            title: format!("Multiple ODB++ steps ({})", job.matrix.steps.len()),
            file: None,
            detail: format!(
                "Selected primary step '{step}'. Available steps: {}.",
                step_names.join(", ")
            ),
            affected_file_indices: Vec::new(),
        });
    }

    let mut plan = ImportPlan {
        board_name,
        specs,
        companion: Default::default(),
        provenance,
        advisor_notes,
        files,
        warnings: Vec::new(),
        odb_job: Some(Arc::new(job)),
        odb_step: selected_step,
    };
    crate::plan::refresh_advisor_file_indices(&mut plan);
    plan
}

/// Switch the selected ODB++ step on an [`ImportPlan`] and rebuild its staged layer rows.
pub fn set_odb_plan_step(plan: &mut ImportPlan, step_name: &str) {
    let Some(job) = plan.odb_job.clone() else {
        return;
    };
    let Some(matched) = job
        .matrix
        .steps
        .iter()
        .find(|s| s.name.eq_ignore_ascii_case(step_name))
    else {
        return;
    };
    plan.odb_step = Some(matched.name.clone());
    plan.files = build_odb_staged_files(&job, &matched.name);
    crate::plan::refresh_advisor_file_indices(plan);
}

struct ParsedOdbBatch {
    plan_index: usize,
    layer: Layer,
    interner: SymbolInterner,
    meta: MetaTable,
    warnings: Vec<ParseWarning>,
}

/// Execute an ODB++ [`ImportPlan`] in parallel via `rayon` into a unified [`Board`].
pub fn import_odb_plan(plan: &ImportPlan) -> Result<Board, ImportError> {
    let Some(job) = plan.odb_job.as_deref() else {
        return Err(ImportError::EmptyInput);
    };
    let step_name = plan
        .odb_step
        .as_deref()
        .or_else(|| job.matrix.steps.first().map(|s| s.name.as_str()))
        .ok_or(ImportError::EmptyInput)?;

    let included: Vec<(usize, &StagedFile)> = plan
        .files
        .iter()
        .enumerate()
        .filter(|(_, f)| {
            f.include
                && matches!(
                    f.kind,
                    DetectedFileKind::OdbLayer | DetectedFileKind::OdbDrill
                )
        })
        .collect();

    debug!(
        board = %plan.board_name,
        step = step_name,
        layers = included.len(),
        "Importing staged ODB++ plan in parallel"
    );

    // Parse step-level EDA data, components (top/bottom), and cadnet once before parallel layer parse.
    let eda_data = job.parse_step_eda(step_name)?;
    let cadnet_data = job.parse_step_cadnet(step_name)?;
    let top_comp_layer_name = job
        .matrix
        .layers
        .iter()
        .find(|l| {
            l.layer_type == MatrixLayerType::Component
                && matches!(
                    l.role,
                    Some(LayerRole::Component {
                        side: Side::Top,
                        ..
                    })
                )
        })
        .map(|l| l.name.as_str())
        .unwrap_or("comp_+_top");
    let bot_comp_layer_name = job
        .matrix
        .layers
        .iter()
        .find(|l| {
            l.layer_type == MatrixLayerType::Component
                && matches!(
                    l.role,
                    Some(LayerRole::Component {
                        side: Side::Bottom,
                        ..
                    })
                )
        })
        .map(|l| l.name.as_str())
        .unwrap_or("comp_+_bot");
    let top_comps = job.parse_step_components_layer(step_name, top_comp_layer_name, Side::Top)?;
    let bot_comps =
        job.parse_step_components_layer(step_name, bot_comp_layer_name, Side::Bottom)?;
    let feature_net_index = eda_data
        .as_ref()
        .map(|eda| eda.build_feature_net_index(top_comps.as_ref(), bot_comps.as_ref()));

    // Parse all included graphic, drill/rout, and component layers in parallel with local tables.
    let parsed_results: Vec<Result<Option<ParsedOdbBatch>, OdbError>> = included
        .par_iter()
        .map(|&(plan_index, sf)| {
            let mut interner = SymbolInterner::new();
            let mut meta = MetaTable::new();

            let Some(orig_mlayer) = job.matrix.layer_by_name(&sf.relative_path) else {
                return Ok(None);
            };
            // Respect any user role or polarity overrides made in the Import Review Dialog.
            let mut effective_mlayer: MatrixLayer = orig_mlayer.clone();
            effective_mlayer.role = Some(sf.role);
            effective_mlayer.polarity = sf.polarity;

            if effective_mlayer.layer_type == MatrixLayerType::Component {
                let side = match sf.role {
                    LayerRole::Component { side, .. } => side,
                    _ if sf.relative_path.to_ascii_lowercase().contains("bot") => Side::Bottom,
                    _ => Side::Top,
                };
                let parsed_opt = match side {
                    Side::Top if sf.relative_path.eq_ignore_ascii_case(top_comp_layer_name) => {
                        top_comps.as_ref()
                    }
                    Side::Bottom if sf.relative_path.eq_ignore_ascii_case(bot_comp_layer_name) => {
                        bot_comps.as_ref()
                    }
                    _ => None,
                };
                let owned_fallback;
                let comps = match parsed_opt {
                    Some(c) => c,
                    None => {
                        owned_fallback =
                            job.parse_step_components_layer(step_name, &sf.relative_path, side)?;
                        let Some(c) = owned_fallback.as_ref() else {
                            return Ok(None);
                        };
                        c
                    }
                };
                let layer = build_odb_component_layer(
                    comps,
                    eda_data.as_ref(),
                    LayerId(0),
                    sf.relative_path.clone(),
                    sf.relative_path.clone(),
                    &mut interner,
                    &mut meta,
                );
                return Ok(Some(ParsedOdbBatch {
                    plan_index,
                    layer,
                    interner,
                    meta,
                    warnings: Vec::new(),
                }));
            }

            let layer_key = effective_mlayer.name.to_ascii_lowercase();
            let layer_nets = feature_net_index
                .as_ref()
                .and_then(|idx| idx.get(&layer_key));

            let is_drill = sf.kind == DetectedFileKind::OdbDrill
                || matches!(
                    effective_mlayer.layer_type,
                    MatrixLayerType::Drill | MatrixLayerType::Rout
                );

            if is_drill {
                let Some(mut out) = job.parse_drill_layer_with_nets(
                    step_name,
                    &effective_mlayer,
                    LayerId(0),
                    layer_nets,
                    &mut interner,
                    &mut meta,
                )?
                else {
                    return Ok(None);
                };
                out.layer.source_filename = sf.relative_path.clone();
                Ok(Some(ParsedOdbBatch {
                    plan_index,
                    layer: out.layer,
                    interner,
                    meta,
                    warnings: out.warnings,
                }))
            } else {
                let Some(mut out) = job.parse_graphic_layer_with_nets(
                    step_name,
                    &effective_mlayer,
                    LayerId(0),
                    layer_nets,
                    &mut interner,
                    &mut meta,
                )?
                else {
                    return Ok(None);
                };
                out.layer.source_filename = sf.relative_path.clone();
                Ok(Some(ParsedOdbBatch {
                    plan_index,
                    layer: out.layer,
                    interner,
                    meta,
                    warnings: out.warnings,
                }))
            }
        })
        .collect();

    let mut parsed_batches: Vec<ParsedOdbBatch> = Vec::with_capacity(parsed_results.len());
    for res in parsed_results {
        if let Some(batch) = res? {
            parsed_batches.push(batch);
        }
    }
    parsed_batches.sort_by_key(|b| b.plan_index);

    let mut board = Board::new(plan.board_name.clone());
    board.specs = plan.specs.clone();
    board.warnings.extend(plan.warnings.iter().cloned());

    for batch in parsed_batches {
        board.warnings.extend(batch.warnings);
        let mut layer = batch.layer;
        remap_layer_tables(
            &mut layer,
            &batch.interner,
            &batch.meta,
            &mut board.interner,
            &mut board.meta,
        );
        for mut sub_layer in split_mixed_drill_layer(layer) {
            sub_layer.display = classify::default_display_for_role(sub_layer.role);
            board.layers.push(sub_layer);
        }
    }

    // Assign sequential LayerIds in the preserved `plan.files` order.
    for (idx, layer) in board.layers.iter_mut().enumerate() {
        layer.id = LayerId(idx as u32);
    }

    // Build canonical LogicalNetlist from `eda/data` + `components` + `cadnet/netlist`.
    let nl_source = if eda_data.is_some() {
        format!("steps/{}/eda/data", step_name.to_ascii_lowercase())
    } else {
        format!(
            "steps/{}/netlists/cadnet/netlist",
            step_name.to_ascii_lowercase()
        )
    };
    board.netlist = build_odb_logical_netlist(
        nl_source,
        job.matrix.copper_count,
        eda_data.as_ref(),
        cadnet_data.as_ref(),
        top_comps.as_ref(),
        bot_comps.as_ref(),
        &mut board.interner,
    );

    // Parse authoritative ODB++ step profile, falling back to cross-layer reconstruction if absent.
    let mut prof_warnings = Vec::new();
    match job.parse_step_profile(step_name, &mut prof_warnings) {
        Ok(Some(prof)) => {
            board.profile = Some(prof);
        }
        Ok(None) => {
            board.profile =
                profile::reconstruct_board_profile_for_board(&board, &mut prof_warnings);
        }
        Err(err) => {
            prof_warnings.push(ParseWarning {
                file: format!("steps/{}/profile", step_name.to_ascii_lowercase()),
                line: None,
                severity: WarningSeverity::Warning,
                category: WarningCategory::Syntax,
                message: format!("Failed to parse ODB++ step profile: {err}"),
                location_nm: None,
            });
            board.profile =
                profile::reconstruct_board_profile_for_board(&board, &mut prof_warnings);
        }
    }
    board.warnings.extend(prof_warnings);

    board.recompute_bounds();
    Ok(board)
}

fn clean_archive_board_name(stem: &str) -> String {
    let mut s = stem.trim().to_string();
    for suffix in [".tar", ".odb"] {
        if s.len() > suffix.len() && s[s.len() - suffix.len()..].eq_ignore_ascii_case(suffix) {
            s.truncate(s.len() - suffix.len());
        }
    }
    if s.is_empty() {
        String::from("Untitled Board")
    } else {
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::loader::stage_raw_files;
    use crate::plan::{RawSourceFile, import_plan, stage_paths};
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use pcb_ir::CopperSide;

    fn synthetic_odb_entries() -> Vec<RawSourceFile> {
        let info = "\
UNITS=MM
PRODUCT_MODEL_NAME=demo_odb_board
ODB_VERSION_MAJOR=8
ODB_VERSION_MINOR=1
ODB_SOURCE=KiCad 8.0
";
        let matrix = "\
STEP {
    COL=1
    NAME=panel
}
STEP {
    COL=2
    NAME=pcb
}
LAYER {
    ROW=1
    CONTEXT=BOARD
    TYPE=COMPONENT
    NAME=comp_+_top
    POLARITY=POSITIVE
}
LAYER {
    ROW=2
    CONTEXT=BOARD
    TYPE=SIGNAL
    NAME=top
    POLARITY=POSITIVE
}
LAYER {
    ROW=3
    CONTEXT=BOARD
    TYPE=DIELECTRIC
    NAME=core_1
    POLARITY=POSITIVE
}
LAYER {
    ROW=4
    CONTEXT=BOARD
    TYPE=POWER_GROUND
    NAME=bot
    POLARITY=NEGATIVE
}
LAYER {
    ROW=5
    CONTEXT=BOARD
    TYPE=DRILL
    NAME=drill
    POLARITY=POSITIVE
    START_NAME=top
    END_NAME=bot
}
LAYER {
    ROW=6
    CONTEXT=MISC
    TYPE=DOCUMENT
    NAME=fab_notes
    POLARITY=POSITIVE
}
";
        let profile = "\
UNITS=MM
S P 0
OB 0 0 I
OS 50 0
OS 50 30
OS 0 30
OS 0 0
OE
SE
";
        let top_features = "\
UNITS=MM
$0 r1000
L 5 5 45 5 0 P 0
P 10 10 0 P 0 0
";
        let bot_features = "\
UNITS=MM
$0 r1000
P 20 20 0 P 0 0
";
        let drill_tools = "\
UNITS=MM
THICKNESS=1.6
TOOLS {
    NUM=1
    TYPE=PLATED
    FINISH_SIZE=800
    DRILL_SIZE=800
}
TOOLS {
    NUM=2
    TYPE=NON_PLATED
    FINISH_SIZE=3200
    DRILL_SIZE=3200
}
";
        let drill_features = "\
UNITS=MM
$0 r800
$1 r3200
P 10 10 0 P 0 0
P 40 20 1 P 0 0
";
        let misc_features = "\
UNITS=MM
$0 r200
L 0 0 10 10 0 P 0
";
        let panel_stephdr = "\
UNITS=MM
STEP-REPEAT {
    NAME=pcb
    X=0
    Y=0
    DX=55
    DY=0
    NX=2
    NY=1
    ANGLE=0
    FLIP=NO
    MIRROR=NO
}
";

        vec![
            RawSourceFile {
                relative_path: "job/misc/info".into(),
                bytes: info.as_bytes().to_vec(),
            },
            RawSourceFile {
                relative_path: "job/matrix/matrix".into(),
                bytes: matrix.as_bytes().to_vec(),
            },
            RawSourceFile {
                relative_path: "job/steps/panel/stephdr".into(),
                bytes: panel_stephdr.as_bytes().to_vec(),
            },
            RawSourceFile {
                relative_path: "job/steps/panel/profile".into(),
                bytes: profile.as_bytes().to_vec(),
            },
            RawSourceFile {
                relative_path: "job/steps/panel/layers/top/features".into(),
                bytes: top_features.as_bytes().to_vec(),
            },
            RawSourceFile {
                relative_path: "job/steps/pcb/profile".into(),
                bytes: profile.as_bytes().to_vec(),
            },
            RawSourceFile {
                relative_path: "job/steps/pcb/layers/top/features".into(),
                bytes: top_features.as_bytes().to_vec(),
            },
            RawSourceFile {
                relative_path: "job/steps/pcb/layers/bot/features".into(),
                bytes: bot_features.as_bytes().to_vec(),
            },
            RawSourceFile {
                relative_path: "job/steps/pcb/layers/drill/tools".into(),
                bytes: drill_tools.as_bytes().to_vec(),
            },
            RawSourceFile {
                relative_path: "job/steps/pcb/layers/drill/features".into(),
                bytes: drill_features.as_bytes().to_vec(),
            },
            RawSourceFile {
                relative_path: "job/steps/pcb/layers/fab_notes/features".into(),
                bytes: misc_features.as_bytes().to_vec(),
            },
        ]
    }

    #[test]
    fn stages_odb_plan_matrix_order_provenance_and_step_selection() {
        let mut plan = stage_raw_files("fallback".into(), synthetic_odb_entries())
            .expect("stage_raw_files should detect ODB++");

        assert!(plan.odb_job.is_some());
        assert_eq!(plan.board_name, "demo_odb_board");
        // Primary step selection prefers "pcb" over "panel"
        assert_eq!(plan.odb_step.as_deref(), Some("pcb"));
        assert_eq!(
            plan.provenance.detected_eda.as_deref(),
            Some("KiCad 8.0 (ODB++ v8.1)")
        );
        assert_eq!(
            plan.specs.as_ref().and_then(|s| s.copper_layer_count),
            Some(2)
        );

        // DIELECTRIC and COMPONENT skipped; matrix ROW order preserved: top, bot, drill, fab_notes
        let names: Vec<&str> = plan
            .files
            .iter()
            .map(|f| f.relative_path.as_str())
            .collect();
        assert_eq!(names, vec!["top", "bot", "drill", "fab_notes"]);

        // CONTEXT=BOARD enabled by default; CONTEXT=MISC unchecked by default
        assert!(plan.files[0].include);
        assert!(plan.files[1].include);
        assert_eq!(plan.files[1].polarity, FilePolarity::Negative);
        assert!(plan.files[2].include);
        assert_eq!(plan.files[2].kind, DetectedFileKind::OdbDrill);
        assert!(!plan.files[3].include);

        // Switching step to panel rebuilds staged files including STEP-REPEAT inherited layers
        set_odb_plan_step(&mut plan, "panel");
        assert_eq!(plan.odb_step.as_deref(), Some("panel"));
        let panel_names: Vec<&str> = plan
            .files
            .iter()
            .map(|f| f.relative_path.as_str())
            .collect();
        assert_eq!(panel_names, vec!["top", "bot", "drill", "fab_notes"]);
    }

    #[test]
    fn mixed_odb_and_gerber_archive_skips_duplicate_gerbers() {
        let mut entries = synthetic_odb_entries();
        entries.push(RawSourceFile {
            relative_path: "gerbers/top.gtl".into(),
            bytes: b"%FSLAX26Y26*%\n%MOMM*%\n%ADD10C,1.0*%\nD10*\nX1000000Y1000000D03*\nM02*\n"
                .to_vec(),
        });

        let plan = stage_raw_files("mixed_pkg".into(), entries).expect("stage mixed archive");
        assert!(plan.odb_job.is_some());
        assert!(
            plan.files.iter().all(|f| matches!(
                f.kind,
                DetectedFileKind::OdbLayer | DetectedFileKind::OdbDrill
            )),
            "expected no duplicate Gerber rows in mixed ODB++ archive"
        );
        assert!(
            plan.advisor_notes
                .iter()
                .any(|n| n.title.contains("Mixed ODB++")),
            "expected informational advisor note for mixed archive"
        );
    }

    #[test]
    fn imports_odb_plan_from_dir_and_tgz_with_mixed_drill_split() {
        let tmp =
            std::env::temp_dir().join(format!("gerberkit_odb_phase3_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let dir = tmp.join("unpacked");
        let entries = synthetic_odb_entries();
        for rf in &entries {
            let p = dir.join(&rf.relative_path);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, &rf.bytes).unwrap();
        }

        // 1. Stage & import unpacked directory
        let plan_dir = stage_paths(std::slice::from_ref(&dir)).expect("stage ODB dir");
        let board_dir = import_plan(&plan_dir).expect("import ODB dir");

        // top, bot, drill (PTH), drill (NPTH) — fab_notes is MISC (unchecked)
        assert_eq!(board_dir.layers.len(), 4);
        assert!(matches!(
            board_dir.layers[0].role,
            LayerRole::Copper {
                index: 1,
                side: CopperSide::Top,
                ..
            }
        ));
        assert_eq!(board_dir.layers[1].file_polarity, FilePolarity::Negative);
        assert_eq!(board_dir.layers[2].name, "drill (PTH)");
        assert_eq!(board_dir.layers[3].name, "drill (NPTH)");
        assert!(matches!(
            board_dir.layers[2].role,
            LayerRole::Drill {
                plated: true,
                mixed_plating: false,
                ..
            }
        ));
        assert!(matches!(
            board_dir.layers[3].role,
            LayerRole::Drill {
                plated: false,
                mixed_plating: false,
                ..
            }
        ));
        let prof = board_dir.profile.as_ref().expect("profile present");
        assert!(prof.is_closed);
        assert_eq!(prof.outer.segments.len(), 4);
        let bb = board_dir.bbox.expect("board bbox present");
        assert!(
            bb.width() >= 40_000_000,
            "unexpected bbox width: {}",
            bb.width()
        );
        assert!(
            bb.height() >= 15_000_000,
            "unexpected bbox height: {}",
            bb.height()
        );

        // 2. Pack into .tgz and stage & import via stage_paths
        let tgz_path = tmp.join("demo_odb.tgz");
        {
            let file = std::fs::File::create(&tgz_path).unwrap();
            let enc = GzEncoder::new(file, Compression::fast());
            let mut tar = tar::Builder::new(enc);
            for rf in &entries {
                let mut hdr = tar::Header::new_gnu();
                hdr.set_size(rf.bytes.len() as u64);
                hdr.set_mode(0o644);
                hdr.set_cksum();
                tar.append_data(&mut hdr, &rf.relative_path, rf.bytes.as_slice())
                    .unwrap();
            }
            tar.finish().unwrap();
        }

        let plan_tgz = stage_paths(std::slice::from_ref(&tgz_path)).expect("stage ODB .tgz");
        let board_tgz = import_plan(&plan_tgz).expect("import ODB .tgz");
        assert_eq!(board_tgz.layers.len(), board_dir.layers.len());
        assert_eq!(board_tgz.bbox, board_dir.bbox);

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn phase5_imports_components_logical_netlist_and_per_primitive_net_meta() {
        let mut entries = synthetic_odb_entries();
        entries.push(RawSourceFile {
            relative_path: "job/steps/pcb/layers/comp_+_top/components".into(),
            bytes: b"\
UNITS=MM
@0 .comp_mount_type
CMP 0 10.0 10.0 0.0 N R1 RES_10K ;0=1
PRP Value '10k'
TOP 0 10.0 10.0 0.0 N 1 0 1
"
            .to_vec(),
        });
        entries.push(RawSourceFile {
            relative_path: "job/steps/pcb/eda/data".into(),
            bytes: b"\
UNITS=MM
LYR top bot drill
NET $NONE$
NET VCC
SNT TOP T 0 0
FID C 0 1
FID H 2 0
SNT TRC
FID C 0 0
PKG R_0603 1.6 -1.0 -0.5 1.0 0.5
RC -1.0 -0.5 2.0 1.0
PIN 1 S 0.0 0.0 0 E S
RC -0.25 -0.25 0.5 0.5
"
            .to_vec(),
        });
        entries.push(RawSourceFile {
            relative_path: "job/steps/pcb/netlists/cadnet/netlist".into(),
            bytes: b"\
UNITS=MM
H optimize n staggered n
$0 $NONE$
$1 VCC
1 0 10.0 10.0 T 0.5 0.5 e e
"
            .to_vec(),
        });

        let plan = stage_raw_files("phase5_demo".into(), entries).expect("stage phase5 ODB++");
        let board = import_plan(&plan).expect("import phase5 ODB++");

        // Component layer should be imported with LayerRole::Component
        let comp_layer = board
            .layers
            .iter()
            .find(|l| {
                matches!(
                    l.role,
                    LayerRole::Component {
                        side: Side::Top,
                        ..
                    }
                )
            })
            .expect("expected comp_+_top Component layer");
        assert!(!comp_layer.primitives.is_empty());

        // LogicalNetlist populated with OdbPP source kind and VCC net
        let nl = board.netlist.as_ref().expect("expected Board::netlist");
        assert_eq!(nl.source_kind, Some(pcb_ir::NetlistSourceKind::OdbPP));
        assert!(
            nl.nets
                .iter()
                .any(|n| board.interner.resolve(n.name) == Some("VCC"))
        );
        assert!(!nl.padstacks.is_empty());

        // Copper top layer primitives (f_num 0 trace & f_num 1 pad) must have VCC net MetaId attached
        let top_layer = board
            .layers
            .iter()
            .find(|l| l.name == "top")
            .expect("top layer");
        assert_eq!(top_layer.primitives.len(), 2);
        for prim in &top_layer.primitives {
            let fm = board.meta.get(prim.meta_id);
            match &fm.nets {
                pcb_ir::NetRef::Nets(syms) => {
                    assert_eq!(board.interner.resolve(syms[0]), Some("VCC"));
                }
                other => panic!("expected VCC net on top primitive, got {other:?}"),
            }
        }
        // Pad (f_num 1) should also carry PinRef(R1, 1)
        let pad_meta = board.meta.get(top_layer.primitives[1].meta_id);
        assert_eq!(
            pad_meta
                .pin_ref
                .and_then(|p| board.interner.resolve(p.component)),
            Some("R1")
        );
        assert_eq!(
            pad_meta
                .pin_ref
                .and_then(|p| p.pin)
                .and_then(|s| board.interner.resolve(s)),
            Some("1")
        );

        // PTH drill hit (f_num 0) should also carry VCC net
        let drill_pth = board
            .layers
            .iter()
            .find(|l| l.name == "drill (PTH)")
            .expect("drill (PTH)");
        let drill_meta = board.meta.get(drill_pth.primitives[0].meta_id);
        assert!(matches!(drill_meta.nets, pcb_ir::NetRef::Nets(_)));
    }

    #[test]
    fn imports_odb_solder_mask_polarity_as_gerber_x2_semantics() {
        let info = "UNITS=MM\nPRODUCT_MODEL_NAME=mask_pol_test\n";
        let matrix = "\
STEP {
    COL=1
    NAME=pcb
}
LAYER {
    ROW=1
    CONTEXT=BOARD
    TYPE=SOLDER_MASK
    NAME=smt
    POLARITY=POSITIVE
}
LAYER {
    ROW=2
    CONTEXT=BOARD
    TYPE=SIGNAL
    NAME=top
    POLARITY=POSITIVE
}
LAYER {
    ROW=3
    CONTEXT=BOARD
    TYPE=SOLDER_MASK
    NAME=smb_resist
    POLARITY=NEGATIVE
}
";
        let features = "UNITS=MM\n$0 r1000\nP 10 10 0 P 0 0\n";
        let entries = vec![
            RawSourceFile {
                relative_path: "job/misc/info".into(),
                bytes: info.as_bytes().to_vec(),
            },
            RawSourceFile {
                relative_path: "job/matrix/matrix".into(),
                bytes: matrix.as_bytes().to_vec(),
            },
            RawSourceFile {
                relative_path: "job/steps/pcb/layers/smt/features".into(),
                bytes: features.as_bytes().to_vec(),
            },
            RawSourceFile {
                relative_path: "job/steps/pcb/layers/top/features".into(),
                bytes: features.as_bytes().to_vec(),
            },
            RawSourceFile {
                relative_path: "job/steps/pcb/layers/smb_resist/features".into(),
                bytes: features.as_bytes().to_vec(),
            },
        ];

        let plan = stage_raw_files("mask_pol_test".into(), entries).expect("stage ODB++");
        let smt_staged = plan
            .files
            .iter()
            .find(|f| f.relative_path == "smt")
            .expect("smt staged");
        let top_staged = plan
            .files
            .iter()
            .find(|f| f.relative_path == "top")
            .expect("top staged");
        let smb_staged = plan
            .files
            .iter()
            .find(|f| f.relative_path == "smb_resist")
            .expect("smb_resist staged");
        assert_eq!(smt_staged.polarity, FilePolarity::Negative);
        assert_eq!(top_staged.polarity, FilePolarity::Positive);
        assert_eq!(smb_staged.polarity, FilePolarity::Positive);

        let board = import_plan(&plan).expect("import ODB++");
        let smt = board
            .layers
            .iter()
            .find(|l| l.name == "smt")
            .expect("smt layer");
        let top = board
            .layers
            .iter()
            .find(|l| l.name == "top")
            .expect("top layer");
        let smb = board
            .layers
            .iter()
            .find(|l| l.name == "smb_resist")
            .expect("smb_resist layer");
        assert!(matches!(
            smt.role,
            LayerRole::SolderMask {
                side: Side::Top,
                ..
            }
        ));
        assert_eq!(smt.file_polarity, FilePolarity::Negative);
        assert_eq!(top.file_polarity, FilePolarity::Positive);
        assert!(matches!(
            smb.role,
            LayerRole::SolderMask {
                side: Side::Bottom,
                ..
            }
        ));
        assert_eq!(smb.file_polarity, FilePolarity::Positive);
    }
}
