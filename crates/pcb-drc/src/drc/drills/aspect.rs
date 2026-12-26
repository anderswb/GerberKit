//! Minimum hole size (`DRC012`) and maximum drill aspect ratio (`DRC013`) checks.

use pcb_ir::{LayerSpan, PointNm};

use crate::drc::drills::DrillFeature;
use crate::drc::{
    DrcContext, DrcError, DrcRuleId, DrcViolation, RuleResult, check_cancelled, midpoint_nm,
    push_violation, sort_violations,
};
use crate::rules::{DrcCategory, DrcSeverity};

pub(super) fn check_min_hole_size(
    ctx: &DrcContext<'_>,
    drills: &[DrillFeature],
) -> Result<RuleResult, DrcError> {
    let rule = ctx.deck.drills.min_hole_size;
    let req_nm = rule.value_nm;
    let cap = ctx.deck.options.max_violations_per_rule;

    if req_nm <= 0 || drills.is_empty() {
        return Ok(RuleResult {
            rule_id: DrcRuleId::Drc012MinHoleSize,
            violations: Vec::new(),
            capped: false,
        });
    }

    let mut violations = Vec::new();
    let mut capped = false;

    for (i, drill) in drills.iter().enumerate() {
        if i & 127 == 0 {
            check_cancelled(ctx.cancel)?;
        }
        if drill.diameter_nm < req_nm {
            let witness = drill_diameter_witness(drill);
            let pushed = push_violation(
                &mut violations,
                &mut capped,
                cap,
                DrcViolation::new(
                    DrcRuleId::Drc012MinHoleSize,
                    DrcCategory::Drills,
                    rule.severity,
                    format!("Undersized drill on {}", drill.layer_name),
                    format!(
                        "Finished {} diameter is below minimum drill size on {}",
                        if drill.is_slot { "slot" } else { "hole" },
                        drill.layer_name
                    ),
                    Some(drill.diameter_nm),
                    Some(req_nm),
                    Some(drill.layer_idx),
                    drill.center,
                    witness,
                    vec![(drill.layer_idx, drill.prim_idx)],
                ),
            );
            if !pushed {
                break;
            }
        }
    }

    sort_violations(&mut violations);
    if cap > 0 && violations.len() > cap {
        violations.truncate(cap);
        capped = true;
    }

    Ok(RuleResult {
        rule_id: DrcRuleId::Drc012MinHoleSize,
        violations,
        capped,
    })
}

pub(super) fn drill_diameter_witness(drill: &DrillFeature) -> Option<(PointNm, PointNm)> {
    if drill.radius_nm <= 0 {
        return None;
    }
    if drill.is_slot
        && let Some(&(a, b)) = drill.slot_segments.first()
    {
        let mid = midpoint_nm(a, b);
        let dx = (i128::from(b.x) - i128::from(a.x)) as f64;
        let dy = (i128::from(b.y) - i128::from(a.y)) as f64;
        let len = dx.hypot(dy);
        let (nx, ny) = if len > 1.0 {
            (-dy / len, dx / len)
        } else {
            (1.0, 0.0)
        };
        let r = drill.radius_nm as f64;
        let p0 = PointNm::new(
            mid.x.saturating_sub((nx * r).round() as i64),
            mid.y.saturating_sub((ny * r).round() as i64),
        );
        let p1 = PointNm::new(
            mid.x.saturating_add((nx * r).round() as i64),
            mid.y.saturating_add((ny * r).round() as i64),
        );
        return Some((p0, p1));
    }
    Some((
        PointNm::new(
            drill.center.x.saturating_sub(drill.radius_nm),
            drill.center.y,
        ),
        PointNm::new(
            drill.center.x.saturating_add(drill.radius_nm),
            drill.center.y,
        ),
    ))
}

pub(super) fn check_max_aspect_ratio(
    ctx: &DrcContext<'_>,
    drills: &[DrillFeature],
) -> Result<RuleResult, DrcError> {
    let rule = ctx.deck.drills.max_aspect_ratio;
    let cap = ctx.deck.options.max_violations_per_rule;

    if rule.max_ratio <= 0.0 {
        return Ok(RuleResult {
            rule_id: DrcRuleId::Drc013MaxAspectRatio,
            violations: Vec::new(),
            capped: false,
        });
    }

    let through_drills: Vec<&DrillFeature> = drills
        .iter()
        .filter(|d| !d.is_backdrill && matches!(d.raw_span, LayerSpan::ThroughHole))
        .collect();

    if through_drills.is_empty() {
        return Ok(RuleResult {
            rule_id: DrcRuleId::Drc013MaxAspectRatio,
            violations: Vec::new(),
            capped: false,
        });
    }

    let Some(thickness_nm) = ctx
        .board
        .specs
        .as_ref()
        .and_then(|s| s.total_thickness_nm)
        .filter(|&t| t > 0)
    else {
        let first = through_drills[0];
        return Ok(RuleResult {
            rule_id: DrcRuleId::Drc013MaxAspectRatio,
            violations: vec![DrcViolation::new(
                DrcRuleId::Drc013MaxAspectRatio,
                DrcCategory::Drills,
                DrcSeverity::Info,
                "Drill aspect ratio check skipped".to_owned(),
                "Board total thickness is unknown (no .gbrjob stackup thickness); drill aspect ratio check was skipped".to_owned(),
                None,
                None,
                Some(first.layer_idx),
                first.center,
                None,
                Vec::new(),
            )],
            capped: false,
        });
    };

    let mut violations = Vec::new();
    let mut capped = false;

    for (i, drill) in through_drills.iter().enumerate() {
        if i & 127 == 0 {
            check_cancelled(ctx.cancel)?;
        }
        if drill.diameter_nm <= 0 {
            continue;
        }
        let ratio = (thickness_nm as f64) / (drill.diameter_nm as f64);
        if ratio > rule.max_ratio {
            let max_allowed_thickness_nm = ((drill.diameter_nm as f64) * rule.max_ratio)
                .floor()
                .min(i64::MAX as f64) as i64;
            let min_drill_mm = ((thickness_nm as f64) / rule.max_ratio) / 1_000_000.0;
            let pushed = push_violation(
                &mut violations,
                &mut capped,
                cap,
                DrcViolation::new(
                    DrcRuleId::Drc013MaxAspectRatio,
                    DrcCategory::Drills,
                    rule.severity,
                    format!("Excessive drill aspect ratio on {}", drill.layer_name),
                    format!(
                        "Aspect ratio {ratio:.2}:1 exceeds maximum {:.2}:1 (thickness {:.3} mm / drill {:.3} mm; min drill {:.3} mm)",
                        rule.max_ratio,
                        thickness_nm as f64 / 1_000_000.0,
                        drill.diameter_nm as f64 / 1_000_000.0,
                        min_drill_mm,
                    ),
                    Some(thickness_nm),
                    Some(max_allowed_thickness_nm),
                    Some(drill.layer_idx),
                    drill.center,
                    drill_diameter_witness(drill),
                    vec![(drill.layer_idx, drill.prim_idx)],
                ),
            );
            if !pushed {
                break;
            }
        }
    }

    sort_violations(&mut violations);
    if cap > 0 && violations.len() > cap {
        violations.truncate(cap);
        capped = true;
    }

    Ok(RuleResult {
        rule_id: DrcRuleId::Drc013MaxAspectRatio,
        violations,
        capped,
    })
}
