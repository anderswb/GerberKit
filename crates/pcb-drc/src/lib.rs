//! CAM Intake Pre-Flight Audit and geometric DRC engine (`pcb-drc`).
//!
//! Pure, deterministic analysis depending strictly on `pcb-ir` and `pcb-geom` (plus `rayon`),
//! with zero GPU or UI dependencies so `pcb-ui` and future `pcb-cli` share one canonical engine.

pub mod drc;
pub mod netlist;
pub mod preflight;
pub mod presets;
pub mod rules;
pub mod waivers;

pub use drc::{
    DrcError, DrcProgress, DrcReport, DrcRuleId, DrcViolation, run_drc, violation_fingerprint,
};
pub use netlist::{
    DetectedNetlistSource, ExtractionConfig, ExtractionError, ExtractionProgress,
    LogicalNetlistSource, NetlistVerifyTarget, detect_logical_sources, extract_physical_netlist,
    verify_netlists,
};
pub use preflight::{
    PreflightFinding, PreflightQuickAction, PreflightReport, PreflightRuleId, PreflightSeverity,
    run_preflight,
};
pub use presets::{
    BUILTIN_PRESET_IDS, DrcPreset, DrcPresetMeta, PresetError, PresetSource, builtin_presets,
    delete_custom_preset, discover_presets, export_preset_file, find_builtin_preset,
    import_preset_file, load_preset_file, load_preset_from_str, rename_custom_preset,
    save_custom_preset, seed_deck_from_gbrjob, serialize_preset_toml, slugify_preset_id,
};
pub use rules::{
    BoardRules, CopperDistanceRule, CopperRules, DRC_PRESET_SCHEMA_VERSION, DistanceRule,
    DrcCategory, DrcRuleDeck, DrcRunOptions, DrcSeverity, DrillRules, FlagRule, PresetUnit,
    RatioRule, SilkscreenRules, SolderMaskRules, mil_to_nm,
};
pub use waivers::{
    DEFAULT_WAIVER_FILENAME, DRC_WAIVER_SCHEMA_VERSION, DrcWaiverEntry, DrcWaiverFile, WaiverError,
    apply_waivers, load_waiver_file, parse_waivers_toml, save_waiver_file, serialize_waivers_toml,
    validate_waiver_file,
};
