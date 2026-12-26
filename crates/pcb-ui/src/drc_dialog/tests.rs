//! Unit tests for [`DrcRulesDialog`], [`DrcRulesDraft`] state transitions, Milestone 3b rule editing,
//! all 11 built-in presets, and active unit conversions.

use pcb_drc::{
    BUILTIN_PRESET_IDS, CopperDistanceRule, DistanceRule, DrcCategory, DrcPresetMeta, DrcRuleDeck,
    DrcSeverity, PresetSource, builtin_presets, load_preset_from_str, serialize_preset_toml,
};

use crate::config::DisplayUnit;

use super::categories::{nm_to_unit_value, show_category_editor, unit_value_to_nm};
use super::{DrcDialogCategory, DrcRulesDialog, DrcRulesDraft};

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

#[test]
fn dialog_exposes_all_11_builtin_presets_in_canonical_order() {
    let mut dialog = DrcRulesDialog::new();
    assert_eq!(dialog.presets().len(), 11);
    let ids: Vec<&str> = dialog
        .presets()
        .iter()
        .map(|p| p.meta.id.as_str())
        .collect();
    assert_eq!(ids.as_slice(), &BUILTIN_PRESET_IDS);

    // Confirm specific required vendor & IPC presets can be opened and switched cleanly.
    for expected_id in [
        "default",
        "fine_pitch_hdi",
        "ipc_class_3",
        "ipc_class_2",
        "jlcpcb_std",
        "jlcpcb_advanced",
        "pcbway_std",
        "oshpark_2layer",
        "oshpark_4layer",
        "eurocircuits_6c",
        "eurocircuits_8d",
    ] {
        let preset = dialog
            .presets()
            .iter()
            .find(|p| p.meta.id == expected_id)
            .cloned()
            .unwrap_or_else(|| panic!("missing built-in preset {expected_id}"));
        assert!(!preset.meta.name.is_empty());
        assert!(!preset.meta.description.is_empty());
        dialog.open(None, expected_id, &preset.deck);
        assert_eq!(dialog.draft().preset_id, expected_id);
        assert!(dialog.draft().is_builtin);
        assert!(!dialog.draft().is_modified());
    }
}

#[test]
fn milestone_3b_rules_edit_roundtrip_reset_and_passive_render_cleanliness() {
    let mut dialog = DrcRulesDialog::new();

    // 1. Passively rendering every category tab in all 3 display units must NOT mutate
    //    `None` 3b fields or mark an untouched built-in preset as modified.
    let ctx = egui::Context::default();
    for unit in [DisplayUnit::Mm, DisplayUnit::Mil, DisplayUnit::Inch] {
        for cat in DrcDialogCategory::ALL {
            let mut full_output = ctx.run_ui(egui::RawInput::default(), |ui| {
                show_category_editor(ui, cat, &mut dialog.draft_mut().deck, unit);
            });
            full_output.textures_delta.clear();
            assert!(
                !dialog.draft().is_modified(),
                "passive render of {cat:?} in {unit:?} must not mark draft modified"
            );
        }
    }

    // 2. Enable and configure all 5 Milestone 3b rules (including outer/inner split on min_trace_width).
    {
        let deck = &mut dialog.draft_mut().deck;
        deck.copper.min_trace_width = Some(CopperDistanceRule {
            enabled: true,
            severity: DrcSeverity::Error,
            value_nm: unit_value_to_nm(5.0, DisplayUnit::Mil), // 127_000 nm
            inner_value_nm: Some(unit_value_to_nm(3.5, DisplayUnit::Mil)), // 88_900 nm
        });
        deck.copper.min_copper_sliver = Some(DistanceRule {
            enabled: true,
            severity: DrcSeverity::Warning,
            value_nm: unit_value_to_nm(0.08, DisplayUnit::Mm), // 80_000 nm
        });
        deck.copper.acid_trap_angle_deg = Some(60.0);
        deck.solder_mask.min_mask_bridge = Some(DistanceRule {
            enabled: true,
            severity: DrcSeverity::Warning,
            value_nm: unit_value_to_nm(0.075, DisplayUnit::Mm), // 75_000 nm
        });
        deck.silkscreen.min_line_width = Some(DistanceRule {
            enabled: true,
            severity: DrcSeverity::Warning,
            value_nm: unit_value_to_nm(0.12, DisplayUnit::Mm), // 120_000 nm
        });
    }

    assert!(dialog.draft().is_modified());
    assert_eq!(
        dialog
            .draft()
            .deck
            .category_rule_counts(DrcCategory::Copper),
        (6, 6)
    );
    assert_eq!(
        dialog
            .draft()
            .deck
            .category_rule_counts(DrcCategory::SolderMask),
        (3, 4)
    );
    assert_eq!(
        dialog
            .draft()
            .deck
            .category_rule_counts(DrcCategory::Silkscreen),
        (4, 4)
    );

    // Render active 3b controls across categories to exercise live widget branches.
    for cat in [
        DrcDialogCategory::Copper,
        DrcDialogCategory::SolderMask,
        DrcDialogCategory::Silkscreen,
    ] {
        let mut full_output = ctx.run_ui(egui::RawInput::default(), |ui| {
            show_category_editor(ui, cat, &mut dialog.draft_mut().deck, DisplayUnit::Mil);
        });
        full_output.textures_delta.clear();
    }

    // 3. Verify TOML preset serialization round-trip preserves all 5 Milestone 3b rules.
    let meta = DrcPresetMeta {
        id: "custom_3b".into(),
        name: "Custom 3b Fab".into(),
        description: "Test 3b rules".into(),
        ..DrcPresetMeta::default()
    };
    let toml_str = serialize_preset_toml(&meta, &dialog.draft().deck).expect("serialize 3b deck");
    let loaded = load_preset_from_str(&toml_str, PresetSource::BuiltIn).expect("parse 3b deck");
    assert_eq!(loaded.deck, dialog.draft().deck);
    assert_eq!(
        loaded
            .deck
            .copper
            .min_trace_width
            .unwrap()
            .effective_nm(false),
        127_000
    );
    assert_eq!(
        loaded
            .deck
            .copper
            .min_trace_width
            .unwrap()
            .effective_nm(true),
        88_900
    );
    assert_eq!(loaded.deck.copper.acid_trap_angle_deg, Some(60.0));

    // 4. Category resets restore each section cleanly back to base_deck.
    dialog.draft_mut().reset_category(DrcDialogCategory::Copper);
    assert!(dialog.draft().deck.copper.min_trace_width.is_none());
    assert!(dialog.draft().deck.copper.min_copper_sliver.is_none());
    assert!(dialog.draft().deck.copper.acid_trap_angle_deg.is_none());
    assert!(dialog.draft().is_modified()); // Mask & Silk still modified

    dialog
        .draft_mut()
        .reset_category(DrcDialogCategory::SolderMask);
    dialog
        .draft_mut()
        .reset_category(DrcDialogCategory::Silkscreen);
    assert!(!dialog.draft().is_modified());
}
