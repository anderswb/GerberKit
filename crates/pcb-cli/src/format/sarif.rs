//! OASIS SARIF 2.1.0 serializer for `pcb-cli check` and `pcb-cli diff`.

use std::collections::BTreeMap;

use pcb_diff::{DrillChangeKind, LayerDiffStatus, LayerPairKind};
use pcb_drc::{DrcSeverity, PreflightSeverity};
use pcb_ir::Board;
use pcb_ir::coords::nm_to_mm;
use serde::Serialize;
use serde_json::json;

use super::nm2_to_mm2;
use crate::CliError;
use crate::check::CheckSummaryReport;
use crate::diff::DiffSummaryReport;

/// Canonical JSON Schema URI for SARIF 2.1.0.
pub const SARIF_2_1_0_SCHEMA: &str = "https://json.schemastore.org/sarif-2.1.0.json";
pub const SARIF_VERSION: &str = "2.1.0";

#[derive(Debug, Serialize)]
struct SarifLog {
    #[serde(rename = "$schema")]
    schema: &'static str,
    version: &'static str,
    runs: Vec<SarifRun>,
}

#[derive(Debug, Serialize)]
struct SarifRun {
    tool: SarifTool,
    results: Vec<SarifResult>,
}

#[derive(Debug, Serialize)]
struct SarifTool {
    driver: SarifDriver,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct SarifDriver {
    name: &'static str,
    full_name: &'static str,
    version: &'static str,
    information_uri: &'static str,
    rules: Vec<SarifReportingDescriptor>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct SarifReportingDescriptor {
    id: String,
    name: String,
    short_description: SarifMessage,
    #[serde(skip_serializing_if = "Option::is_none")]
    full_description: Option<SarifMessage>,
    default_configuration: SarifDefaultConfiguration,
}

#[derive(Debug, Serialize)]
struct SarifDefaultConfiguration {
    level: &'static str,
}

#[derive(Debug, Serialize)]
struct SarifMessage {
    text: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct SarifResult {
    rule_id: String,
    level: &'static str,
    message: SarifMessage,
    locations: Vec<SarifLocation>,
    #[serde(skip_serializing_if = "Option::is_none")]
    partial_fingerprints: Option<BTreeMap<String, String>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    suppressions: Vec<SarifSuppression>,
    #[serde(skip_serializing_if = "Option::is_none")]
    properties: Option<serde_json::Value>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct SarifLocation {
    physical_location: SarifPhysicalLocation,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    logical_locations: Vec<SarifLogicalLocation>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct SarifPhysicalLocation {
    artifact_location: SarifArtifactLocation,
}

#[derive(Debug, Serialize)]
struct SarifArtifactLocation {
    uri: String,
}

#[derive(Debug, Serialize)]
struct SarifLogicalLocation {
    name: String,
    kind: &'static str,
}

#[derive(Debug, Serialize)]
struct SarifSuppression {
    kind: &'static str,
    status: &'static str,
    justification: String,
}

/// Format a [`CheckSummaryReport`] as a valid SARIF 2.1.0 JSON document.
pub fn format_check_sarif(report: &CheckSummaryReport, board: &Board) -> Result<String, CliError> {
    let fallback_uri = report
        .inputs
        .first()
        .map_or_else(|| board.name.clone(), |s| normalize_uri(s));

    let mut rules_map: BTreeMap<String, SarifReportingDescriptor> = BTreeMap::new();
    let mut results: Vec<SarifResult> = Vec::new();

    if let Some(ref pf) = report.preflight {
        for finding in &pf.findings {
            let code = finding.rule_id.code().to_owned();
            let level = preflight_sarif_level(finding.severity);

            rules_map
                .entry(code.clone())
                .or_insert_with(|| SarifReportingDescriptor {
                    id: code.clone(),
                    name: finding.rule_id.check_name().to_owned(),
                    short_description: SarifMessage {
                        text: finding.plain_summary().to_owned(),
                    },
                    full_description: Some(SarifMessage {
                        text: finding.why_it_matters().to_owned(),
                    }),
                    default_configuration: SarifDefaultConfiguration { level },
                });

            let layer_info = finding.layer_idx.and_then(|idx| board.layers.get(idx));
            let uri = finding
                .file
                .as_deref()
                .or_else(|| layer_info.map(|l| l.source_filename.as_str()))
                .map_or_else(|| fallback_uri.clone(), normalize_uri);

            let logical_locations = layer_info
                .map(|l| {
                    vec![SarifLogicalLocation {
                        name: l.name.clone(),
                        kind: "layer",
                    }]
                })
                .unwrap_or_default();

            let props = finding.location_nm.map(|pt| {
                json!({
                    "category": "preflight",
                    "x_mm": nm_to_mm(pt.x),
                    "y_mm": nm_to_mm(pt.y),
                })
            });

            results.push(SarifResult {
                rule_id: code,
                level,
                message: SarifMessage {
                    text: format!("{}: {}", finding.title, finding.detail),
                },
                locations: vec![SarifLocation {
                    physical_location: SarifPhysicalLocation {
                        artifact_location: SarifArtifactLocation { uri },
                    },
                    logical_locations,
                }],
                partial_fingerprints: None,
                suppressions: Vec::new(),
                properties: props,
            });
        }
    }

    if let Some(ref drc) = report.drc {
        for v in &drc.violations {
            let code = v.rule_id.code().to_owned();
            let level = drc_sarif_level(v.severity);

            rules_map
                .entry(code.clone())
                .or_insert_with(|| SarifReportingDescriptor {
                    id: code.clone(),
                    name: v.rule_id.variant_name().to_owned(),
                    short_description: SarifMessage {
                        text: v.rule_id.label().to_owned(),
                    },
                    full_description: None,
                    default_configuration: SarifDefaultConfiguration { level },
                });

            let layer_info = v.layer_idx.and_then(|idx| board.layers.get(idx));
            let uri = layer_info
                .map(|l| normalize_uri(&l.source_filename))
                .unwrap_or_else(|| fallback_uri.clone());

            let layer_label = v
                .layer_name
                .clone()
                .or_else(|| layer_info.map(|l| l.name.clone()));
            let logical_locations = layer_label
                .map(|name| {
                    vec![SarifLogicalLocation {
                        name,
                        kind: "layer",
                    }]
                })
                .unwrap_or_default();

            let fp = v.effective_fingerprint();
            let mut fp_map = BTreeMap::new();
            fp_map.insert(String::from("primaryLocationLineHash"), fp.clone());

            let suppressions = if v.waived {
                vec![SarifSuppression {
                    kind: "external",
                    status: "accepted",
                    justification: v
                        .waiver_reason
                        .clone()
                        .unwrap_or_else(|| String::from("Waived by pcb-drc-waivers.toml")),
                }]
            } else {
                Vec::new()
            };

            let props = json!({
                "category": format!("{:?}", v.category),
                "x_mm": nm_to_mm(v.location_nm.x),
                "y_mm": nm_to_mm(v.location_nm.y),
                "measured_mm": v.measured_nm.map(nm_to_mm),
                "required_mm": v.required_nm.map(nm_to_mm),
                "net_a": v.net_a,
                "net_b": v.net_b,
                "fingerprint": fp,
                "waived": v.waived,
            });

            results.push(SarifResult {
                rule_id: code,
                level,
                message: SarifMessage {
                    text: format!("{}: {}", v.title, v.detail),
                },
                locations: vec![SarifLocation {
                    physical_location: SarifPhysicalLocation {
                        artifact_location: SarifArtifactLocation { uri },
                    },
                    logical_locations,
                }],
                partial_fingerprints: Some(fp_map),
                suppressions,
                properties: Some(props),
            });
        }
    }

    let log = SarifLog {
        schema: SARIF_2_1_0_SCHEMA,
        version: SARIF_VERSION,
        runs: vec![SarifRun {
            tool: SarifTool {
                driver: SarifDriver {
                    name: "pcb-cli",
                    full_name: "GerberKit Headless PCB Verification CLI",
                    version: env!("CARGO_PKG_VERSION"),
                    information_uri: "https://github.com/gerberkit/gerberkit",
                    rules: rules_map.into_values().collect(),
                },
            },
            results,
        }],
    };

    Ok(serde_json::to_string_pretty(&log)?)
}

/// Format a [`DiffSummaryReport`] as a valid SARIF 2.1.0 JSON document.
pub fn format_diff_sarif(
    report: &DiffSummaryReport,
    board_old: &Board,
    board_new: &Board,
) -> Result<String, CliError> {
    let old_uri = normalize_uri(&report.old_input);
    let new_uri = normalize_uri(&report.new_input);

    let mut rules_map: BTreeMap<String, SarifReportingDescriptor> = BTreeMap::new();
    let mut results: Vec<SarifResult> = Vec::new();

    let mut ensure_rule = |id: &str, name: &str, desc: &str, level: &'static str| {
        rules_map
            .entry(id.to_owned())
            .or_insert_with(|| SarifReportingDescriptor {
                id: id.to_owned(),
                name: name.to_owned(),
                short_description: SarifMessage {
                    text: desc.to_owned(),
                },
                full_description: None,
                default_configuration: SarifDefaultConfiguration { level },
            });
    };

    if report.summary.profile_dimensions_changed {
        let rule_id = "DIFF001";
        ensure_rule(
            rule_id,
            "ProfileDimensionsChanged",
            "Board outline dimensions changed between revisions",
            "warning",
        );
        results.push(SarifResult {
            rule_id: rule_id.to_owned(),
            level: "warning",
            message: SarifMessage {
                text: String::from("Board profile dimensions changed between Rev A and Rev B"),
            },
            locations: vec![SarifLocation {
                physical_location: SarifPhysicalLocation {
                    artifact_location: SarifArtifactLocation {
                        uri: new_uri.clone(),
                    },
                },
                logical_locations: Vec::new(),
            }],
            partial_fingerprints: None,
            suppressions: Vec::new(),
            properties: None,
        });
    }

    for pair in &report.summary.pairs {
        if pair.polarity_changed {
            let rule_id = "DIFF002";
            ensure_rule(
                rule_id,
                "LayerPolarityChanged",
                "Layer image or semantic file polarity changed",
                "warning",
            );
            results.push(SarifResult {
                rule_id: rule_id.to_owned(),
                level: "warning",
                message: SarifMessage {
                    text: format!("Layer '{}' changed polarity between revisions", pair.label),
                },
                locations: vec![SarifLocation {
                    physical_location: SarifPhysicalLocation {
                        artifact_location: SarifArtifactLocation {
                            uri: pair_artifact_uri(pair.kind, board_old, board_new, &new_uri),
                        },
                    },
                    logical_locations: vec![SarifLogicalLocation {
                        name: pair.label.clone(),
                        kind: "layer",
                    }],
                }],
                partial_fingerprints: None,
                suppressions: Vec::new(),
                properties: None,
            });
        }
    }

    for lr in &report.summary.layer_results {
        let pair = report.summary.pairs.iter().find(|p| p.id == lr.pair_id);
        let label = pair.map_or("Layer", |p| p.label.as_str());
        let uri = pair.map_or_else(
            || new_uri.clone(),
            |p| pair_artifact_uri(p.kind, board_old, board_new, &new_uri),
        );

        match &lr.status {
            LayerDiffStatus::Identical => {}
            LayerDiffStatus::OnlyInA => {
                let rule_id = "DIFF003";
                ensure_rule(
                    rule_id,
                    "LayerRemoved",
                    "Layer present only in baseline revision (Rev A)",
                    "warning",
                );
                results.push(SarifResult {
                    rule_id: rule_id.to_owned(),
                    level: "warning",
                    message: SarifMessage {
                        text: format!(
                            "Layer '{label}' was removed in Rev B (present only in Rev A)"
                        ),
                    },
                    locations: vec![SarifLocation {
                        physical_location: SarifPhysicalLocation {
                            artifact_location: SarifArtifactLocation {
                                uri: pair.map_or_else(
                                    || old_uri.clone(),
                                    |p| pair_artifact_uri(p.kind, board_old, board_new, &old_uri),
                                ),
                            },
                        },
                        logical_locations: vec![SarifLogicalLocation {
                            name: label.to_owned(),
                            kind: "layer",
                        }],
                    }],
                    partial_fingerprints: None,
                    suppressions: Vec::new(),
                    properties: None,
                });
            }
            LayerDiffStatus::OnlyInB => {
                let rule_id = "DIFF004";
                ensure_rule(
                    rule_id,
                    "LayerAdded",
                    "Layer present only in target revision (Rev B)",
                    "warning",
                );
                results.push(SarifResult {
                    rule_id: rule_id.to_owned(),
                    level: "warning",
                    message: SarifMessage {
                        text: format!("Layer '{label}' was added in Rev B"),
                    },
                    locations: vec![SarifLocation {
                        physical_location: SarifPhysicalLocation {
                            artifact_location: SarifArtifactLocation { uri },
                        },
                        logical_locations: vec![SarifLogicalLocation {
                            name: label.to_owned(),
                            kind: "layer",
                        }],
                    }],
                    partial_fingerprints: None,
                    suppressions: Vec::new(),
                    properties: None,
                });
            }
            LayerDiffStatus::Changed { .. } => {
                let rule_id = "DIFF010";
                ensure_rule(
                    rule_id,
                    "LayerGeometryChanged",
                    "Vector XOR geometry difference detected on layer",
                    "warning",
                );
                for reg in &lr.regions {
                    results.push(SarifResult {
                        rule_id: rule_id.to_owned(),
                        level: "warning",
                        message: SarifMessage {
                            text: format!(
                                "{:?} copper/feature region on '{label}' at ({:.3}, {:.3}) mm (+{:.4} mm² / -{:.4} mm²)",
                                reg.kind,
                                nm_to_mm(reg.center.x),
                                nm_to_mm(reg.center.y),
                                nm2_to_mm2(reg.added_area_nm2),
                                nm2_to_mm2(reg.removed_area_nm2),
                            ),
                        },
                        locations: vec![SarifLocation {
                            physical_location: SarifPhysicalLocation {
                                artifact_location: SarifArtifactLocation { uri: uri.clone() },
                            },
                            logical_locations: vec![SarifLogicalLocation {
                                name: label.to_owned(),
                                kind: "layer",
                            }],
                        }],
                        partial_fingerprints: None,
                        suppressions: Vec::new(),
                        properties: Some(json!({
                            "kind": format!("{:?}", reg.kind),
                            "x_mm": nm_to_mm(reg.center.x),
                            "y_mm": nm_to_mm(reg.center.y),
                            "added_area_mm2": nm2_to_mm2(reg.added_area_nm2),
                            "removed_area_mm2": nm2_to_mm2(reg.removed_area_nm2),
                        })),
                    });
                }
            }
            LayerDiffStatus::Error(err) => {
                let rule_id = "DIFF099";
                ensure_rule(
                    rule_id,
                    "LayerDiffError",
                    "Layer pair could not be flattened for boolean XOR",
                    "error",
                );
                results.push(SarifResult {
                    rule_id: rule_id.to_owned(),
                    level: "error",
                    message: SarifMessage {
                        text: format!("Error diffing '{label}': {err}"),
                    },
                    locations: vec![SarifLocation {
                        physical_location: SarifPhysicalLocation {
                            artifact_location: SarifArtifactLocation { uri },
                        },
                        logical_locations: Vec::new(),
                    }],
                    partial_fingerprints: None,
                    suppressions: Vec::new(),
                    properties: None,
                });
            }
        }
    }

    for item in &report.summary.drill_diff.items {
        let rule_id = "DIFF020";
        ensure_rule(
            rule_id,
            "DrillChanged",
            "Drill or rout hole added, removed, resized, or changed plating/span",
            "warning",
        );
        let desc = match item.kind {
            DrillChangeKind::Added => format!(
                "Added {:.3} mm drill at ({:.3}, {:.3}) mm",
                nm_to_mm(item.diameter_nm),
                nm_to_mm(item.location_nm.x),
                nm_to_mm(item.location_nm.y)
            ),
            DrillChangeKind::Removed => format!(
                "Removed {:.3} mm drill at ({:.3}, {:.3}) mm",
                nm_to_mm(item.diameter_nm),
                nm_to_mm(item.location_nm.x),
                nm_to_mm(item.location_nm.y)
            ),
            DrillChangeKind::Resized {
                old_diam_nm,
                new_diam_nm,
            } => format!(
                "Resized drill {:.3} -> {:.3} mm at ({:.3}, {:.3}) mm",
                nm_to_mm(old_diam_nm),
                nm_to_mm(new_diam_nm),
                nm_to_mm(item.location_nm.x),
                nm_to_mm(item.location_nm.y)
            ),
            DrillChangeKind::PlatingOrSpanChanged => format!(
                "Drill plating or span changed at ({:.3}, {:.3}) mm",
                nm_to_mm(item.location_nm.x),
                nm_to_mm(item.location_nm.y)
            ),
        };
        let uri = item
            .layer_b
            .and_then(|i| board_new.layers.get(i))
            .map(|l| normalize_uri(&l.source_filename))
            .or_else(|| {
                item.layer_a
                    .and_then(|i| board_old.layers.get(i))
                    .map(|l| normalize_uri(&l.source_filename))
            })
            .unwrap_or_else(|| new_uri.clone());

        results.push(SarifResult {
            rule_id: rule_id.to_owned(),
            level: "warning",
            message: SarifMessage { text: desc },
            locations: vec![SarifLocation {
                physical_location: SarifPhysicalLocation {
                    artifact_location: SarifArtifactLocation { uri },
                },
                logical_locations: Vec::new(),
            }],
            partial_fingerprints: None,
            suppressions: Vec::new(),
            properties: Some(json!({
                "x_mm": nm_to_mm(item.location_nm.x),
                "y_mm": nm_to_mm(item.location_nm.y),
                "diameter_mm": nm_to_mm(item.diameter_nm),
                "is_slot": item.is_slot,
            })),
        });
    }

    let log = SarifLog {
        schema: SARIF_2_1_0_SCHEMA,
        version: SARIF_VERSION,
        runs: vec![SarifRun {
            tool: SarifTool {
                driver: SarifDriver {
                    name: "pcb-cli",
                    full_name: "GerberKit Headless PCB Revision Diff CLI",
                    version: env!("CARGO_PKG_VERSION"),
                    information_uri: "https://github.com/gerberkit/gerberkit",
                    rules: rules_map.into_values().collect(),
                },
            },
            results,
        }],
    };

    Ok(serde_json::to_string_pretty(&log)?)
}

const fn preflight_sarif_level(sev: PreflightSeverity) -> &'static str {
    match sev {
        PreflightSeverity::Error => "error",
        PreflightSeverity::Warning => "warning",
        PreflightSeverity::Info => "note",
    }
}

const fn drc_sarif_level(sev: DrcSeverity) -> &'static str {
    match sev {
        DrcSeverity::Error => "error",
        DrcSeverity::Warning => "warning",
        DrcSeverity::Info => "note",
    }
}

fn pair_artifact_uri(
    kind: LayerPairKind,
    board_old: &Board,
    board_new: &Board,
    fallback: &str,
) -> String {
    match kind {
        LayerPairKind::Matched { rev_b, .. } | LayerPairKind::OnlyInB { rev_b } => {
            board_new.layers.get(rev_b).map_or_else(
                || fallback.to_owned(),
                |l| normalize_uri(&l.source_filename),
            )
        }
        LayerPairKind::OnlyInA { rev_a } => board_old.layers.get(rev_a).map_or_else(
            || fallback.to_owned(),
            |l| normalize_uri(&l.source_filename),
        ),
    }
}

fn normalize_uri(raw: &str) -> String {
    raw.replace('\\', "/")
}
