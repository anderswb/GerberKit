//! `pcb-cli check` subcommand: CAM Pre-Flight Audit, physical netlist extraction,
//! IPC-D-356 / Gerber X2 netlist verification, Geometric DRC (3a + 3b), and waiver application.

use std::sync::atomic::AtomicBool;

use pcb_drc::{
    BUILTIN_PRESET_IDS, DrcPreset, DrcReport, ExtractionConfig, NetlistVerifyTarget,
    PreflightReport, PreflightRuleId, PreflightSeverity, apply_waivers, detect_logical_sources,
    extract_physical_netlist, find_builtin_preset, load_preset_file, load_waiver_file, run_drc,
    run_preflight, verify_netlists,
};
use pcb_geom::LayerSpatialIndex;
use pcb_ir::{Board, BoardProfile, LayerRole};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::cli::{CheckArgs, FailOn};
use crate::format::format_check_report;
use crate::thumbnails::{ThumbnailArtifact, render_check_thumbnails};
use crate::{CliError, EXIT_FAIL, EXIT_PASS, apply_profile_override, load_board, write_output};

/// Schema version for JSON `pcb-cli check` reports.
pub const CHECK_REPORT_SCHEMA_VERSION: u32 = 1;

/// Summary of extracted physical connectivity and detected logical netlist sources.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetlistSummary {
    pub physical_net_count: usize,
    pub copper_island_count: usize,
    pub via_bridge_count: usize,
    pub logical_sources: Vec<String>,
}

/// Aggregated finding counts across Pre-Flight and Geometric DRC.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckTotals {
    pub active_errors: usize,
    pub active_warnings: usize,
    pub active_infos: usize,
    pub waived_findings: usize,
}

/// Complete machine-readable summary emitted by `pcb-cli check`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckSummaryReport {
    pub schema_version: u32,
    pub board_name: String,
    pub inputs: Vec<String>,
    pub passed: bool,
    pub fail_on: FailOn,
    pub preset_id: String,
    pub preset_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile_source: Option<String>,
    #[serde(default)]
    pub drc_filtered_to_profile: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub netlist: Option<NetlistSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preflight: Option<PreflightReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub drc: Option<DrcReport>,
    pub totals: CheckTotals,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub thumbnails: Vec<ThumbnailArtifact>,
}

/// Execute `pcb-cli check` and write the formatted report to `--output` or `stdout`.
pub fn run_check(args: &CheckArgs) -> Result<u8, CliError> {
    let (report, board, exit_code) = execute_check(args)?;
    let formatted = format_check_report(&report, &board, args.format)?;
    write_output(args.output.as_deref(), &formatted)?;
    Ok(exit_code)
}

/// Run the full `check` pipeline in-memory, returning the structured report, loaded [`Board`],
/// and deterministic exit code (`0` or `1`).
pub fn execute_check(args: &CheckArgs) -> Result<(CheckSummaryReport, Board, u8), CliError> {
    let mut preset = resolve_preset(args)?;
    preset.deck.options.check_outside_profile = args.include_outside_profile;
    let waivers = match &args.waivers {
        Some(path) => Some(load_waiver_file(path)?),
        None => None,
    };

    let mut board = load_board(&args.input)?;
    if let Some(ref profile_path) = args.profile_from {
        apply_profile_override(&mut board, profile_path)?;
    }
    let cancel = AtomicBool::new(false);

    let logical_detected = detect_logical_sources(&board);
    let has_copper = board
        .layers
        .iter()
        .any(|l| matches!(l.role, LayerRole::Copper { .. }));

    let physical_netlist =
        if has_copper && (!args.no_drc || (!args.no_preflight && !logical_detected.is_empty())) {
            Some(extract_physical_netlist(
                &board,
                ExtractionConfig::default(),
                &cancel,
                |_| {},
            )?)
        } else {
            None
        };

    let netlist_summary = physical_netlist.as_ref().map(|nl| NetlistSummary {
        physical_net_count: nl.nets.len(),
        copper_island_count: nl.islands.len(),
        via_bridge_count: nl.bridges.len(),
        logical_sources: logical_detected
            .iter()
            .map(|d| format!("{} ({} nets)", d.source.label(), d.net_count))
            .collect(),
    });

    let preflight_report = if args.no_preflight {
        None
    } else {
        let spatial_indices: Vec<LayerSpatialIndex> = board
            .layers
            .par_iter()
            .map(LayerSpatialIndex::from_layer)
            .collect();
        let mut pf = run_preflight(&board, &spatial_indices);

        if !logical_detected.is_empty()
            && let Some(ref phys) = physical_netlist
        {
            let misaligned = pf
                .findings
                .iter()
                .any(|f| f.rule_id == PreflightRuleId::PF020MisalignedNetlist);
            let net_findings = verify_netlists(&board, phys, NetlistVerifyTarget::Auto, misaligned);
            pf.checks_run += 3;
            if !net_findings.is_empty() {
                pf.findings.extend(net_findings);
                resort_and_recount_preflight(&mut pf);
            }
        }
        Some(pf)
    };

    let drc_report = if args.no_drc {
        None
    } else {
        let mut drc = run_drc(
            &board,
            physical_netlist.as_ref(),
            &preset.deck,
            &cancel,
            |_| {},
        )?;
        drc.preset_name.clone_from(&preset.meta.name);
        if let Some(ref waiver_file) = waivers {
            apply_waivers(&mut drc, waiver_file);
        }
        Some(drc)
    };

    let thumbnails = match &args.thumbnails_dir {
        Some(dir) => {
            render_check_thumbnails(&board, drc_report.as_ref(), preflight_report.as_ref(), dir)?
        }
        None => Vec::new(),
    };

    let pf_errors = preflight_report.as_ref().map_or(0, |r| r.error_count);
    let pf_warnings = preflight_report.as_ref().map_or(0, |r| r.warning_count);
    let pf_infos = preflight_report.as_ref().map_or(0, |r| r.info_count);

    let drc_errors = drc_report.as_ref().map_or(0, |r| r.error_count);
    let drc_warnings = drc_report.as_ref().map_or(0, |r| r.warning_count);
    let drc_infos = drc_report.as_ref().map_or(0, |r| r.info_count);
    let waived_findings = drc_report.as_ref().map_or(0, |r| r.waived_count);

    let totals = CheckTotals {
        active_errors: pf_errors + drc_errors,
        active_warnings: pf_warnings + drc_warnings,
        active_infos: pf_infos + drc_infos,
        waived_findings,
    };

    let failed = match args.fail_on {
        FailOn::Error => totals.active_errors > 0,
        FailOn::Warning => totals.active_errors > 0 || totals.active_warnings > 0,
    };
    let passed = !failed;
    let exit_code = if passed { EXIT_PASS } else { EXIT_FAIL };

    let profile_source = board.profile.as_ref().map(BoardProfile::source_label);
    let drc_filtered_to_profile = drc_report
        .as_ref()
        .is_some_and(|r| r.excluded_outside_profile);

    let report = CheckSummaryReport {
        schema_version: CHECK_REPORT_SCHEMA_VERSION,
        board_name: board.name.clone(),
        inputs: args
            .input
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect(),
        passed,
        fail_on: args.fail_on,
        preset_id: preset.meta.id,
        preset_name: preset.meta.name,
        profile_source,
        drc_filtered_to_profile,
        netlist: netlist_summary,
        preflight: preflight_report,
        drc: drc_report,
        totals,
        thumbnails,
    };

    Ok((report, board, exit_code))
}

fn resolve_preset(args: &CheckArgs) -> Result<DrcPreset, CliError> {
    if let Some(ref rules_path) = args.rules {
        return Ok(load_preset_file(rules_path)?);
    }
    if let Some(ref preset_id) = args.preset {
        return find_builtin_preset(preset_id).ok_or_else(|| {
            CliError::InvalidArgs(format!(
                "unknown built-in DRC preset '{preset_id}' (available: {})",
                BUILTIN_PRESET_IDS.join(", ")
            ))
        });
    }
    find_builtin_preset("default")
        .ok_or_else(|| CliError::InvalidArgs(String::from("missing built-in 'default' preset")))
}

fn resort_and_recount_preflight(pf: &mut PreflightReport) {
    pf.findings.sort_by(|a, b| {
        (
            a.severity,
            a.rule_id,
            a.layer_idx.unwrap_or(usize::MAX),
            a.file.as_deref().unwrap_or(""),
            a.title.as_str(),
        )
            .cmp(&(
                b.severity,
                b.rule_id,
                b.layer_idx.unwrap_or(usize::MAX),
                b.file.as_deref().unwrap_or(""),
                b.title.as_str(),
            ))
    });

    let mut errors = 0usize;
    let mut warnings = 0usize;
    let mut infos = 0usize;
    for f in &pf.findings {
        match f.severity {
            PreflightSeverity::Error => errors += 1,
            PreflightSeverity::Warning => warnings += 1,
            PreflightSeverity::Info => infos += 1,
        }
    }
    pf.error_count = errors;
    pf.warning_count = warnings;
    pf.info_count = infos;
}
