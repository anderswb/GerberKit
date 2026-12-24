//! Unit tests for [`DrcRulesDraft`] state transitions and active unit conversions.

use pcb_drc::{CopperDistanceRule, DrcRuleDeck, builtin_presets};

use crate::config::DisplayUnit;

use super::categories::{nm_to_unit_value, unit_value_to_nm};
use super::{DrcDialogCategory, DrcRulesDraft};

#[test]
fn draft_is_modified_detects_single_field_edit_and_revert() {
    let presets = builtin_presets();
    let default_preset = &presets[0];
    let mut draft = DrcRulesDraft::from_preset(default_preset, &default_preset.deck);
    assert!(!draft.is_modified());

    let orig = draft.deck.copper.min_clearance.value_nm;
    draft.deck.copper.min_clearance.value_nm = orig + 10_000;
    assert!(draft.is_modified());

    draft.deck.copper.min_clearance.value_nm = orig;
    assert!(!draft.is_modified());
}

#[test]
fn reset_category_only_resets_target_category() {
    let presets = builtin_presets();
    let default_preset = &presets[0];
    let mut draft = DrcRulesDraft::from_preset(default_preset, &default_preset.deck);

    let base_cu = draft.base_deck.copper.min_clearance.value_nm;
    let base_drill = draft.base_deck.drills.min_hole_size.value_nm;

    draft.deck.copper.min_clearance.value_nm = base_cu + 50_000;
    draft.deck.drills.min_hole_size.value_nm = base_drill + 40_000;
    draft.deck.options.same_net_filtering = !draft.base_deck.options.same_net_filtering;

    draft.reset_category(DrcDialogCategory::Copper);

    assert_eq!(draft.deck.copper.min_clearance.value_nm, base_cu);
    assert_eq!(
        draft.deck.drills.min_hole_size.value_nm,
        base_drill + 40_000
    );
    assert_ne!(
        draft.deck.options.same_net_filtering,
        draft.base_deck.options.same_net_filtering
    );
    assert!(draft.is_modified());
}

#[test]
fn copper_distance_rule_outer_inner_toggle_semantics() {
    let mut rule = CopperDistanceRule {
        value_nm: 150_000,
        inner_value_nm: None,
        ..CopperDistanceRule::default()
    };

    assert_eq!(rule.effective_nm(false), 150_000);
    assert_eq!(rule.effective_nm(true), 150_000);

    // Enable separate inner threshold (initialized from outer value)
    rule.inner_value_nm = Some(rule.value_nm);
    assert_eq!(rule.effective_nm(true), 150_000);

    // Edit inner threshold independently
    rule.inner_value_nm = Some(100_000);
    assert_eq!(rule.effective_nm(false), 150_000);
    assert_eq!(rule.effective_nm(true), 100_000);

    // Collapse back to global value
    rule.inner_value_nm = None;
    assert_eq!(rule.effective_nm(true), 150_000);
}

#[test]
fn preset_switching_replaces_draft_and_clears_modified_flag() {
    let presets = builtin_presets();
    let mut draft = DrcRulesDraft::from_preset(&presets[0], &DrcRuleDeck::default());
    draft.deck.copper.min_clearance.value_nm = 250_000;
    assert!(draft.is_modified());

    draft.set_preset(&presets[1]);
    assert!(!draft.is_modified());
    assert_eq!(draft.preset_id, presets[1].meta.id);
    assert_eq!(draft.preset_name, presets[1].meta.name);
    assert_eq!(draft.deck, presets[1].deck);
    assert_eq!(draft.base_deck, presets[1].deck);
}

#[test]
fn unit_conversion_roundtrip_mm_mil_inch() {
    let cases = [0_i64, 50_000, 125_000, 150_000, 300_000, 1_270_000];
    for unit in [DisplayUnit::Mm, DisplayUnit::Mil, DisplayUnit::Inch] {
        for &nm in &cases {
            let display = nm_to_unit_value(nm, unit);
            let roundtrip = unit_value_to_nm(display, unit);
            assert!(
                (roundtrip - nm).abs() <= 1,
                "unit {unit:?} roundtrip failed for {nm} nm: got {roundtrip} nm"
            );
        }
    }
    // Negative inputs clamp to 0
    assert_eq!(unit_value_to_nm(-5.0, DisplayUnit::Mm), 0);
    assert_eq!(unit_value_to_nm(-1.0, DisplayUnit::Mil), 0);
    assert_eq!(unit_value_to_nm(-0.5, DisplayUnit::Inch), 0);
}
