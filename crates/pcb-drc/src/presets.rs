//! DRC preset persistence, built-in presets, and `.gbrjob` rule seeding.
//!
//! All directory-taking functions accept `&Path` so `pcb-drc` remains independent
//! of platform config directory discovery (`directories` lives in `pcb-ui`).

use std::collections::HashSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use pcb_ir::board::BoardSpecs;
use pcb_ir::coords::nm_to_mm;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::rules::{DRC_PRESET_SCHEMA_VERSION, DrcRuleDeck, DrcSeverity, PresetUnit, WireRuleDeck};

/// Errors returned by preset loading, validation, and file management.
#[derive(Debug, Error)]
pub enum PresetError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("failed to parse preset TOML: {0}")]
    TomlParse(#[from] toml::de::Error),
    #[error("failed to serialize preset TOML: {0}")]
    TomlSerialize(#[from] toml::ser::Error),
    #[error("invalid preset schema: {0}")]
    InvalidSchema(String),
    #[error("built-in presets are read-only and cannot be modified or deleted")]
    ImmutableBuiltIn,
    #[error("preset not found: {0}")]
    NotFound(PathBuf),
}

/// Origin of a loaded DRC preset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PresetSource {
    BuiltIn,
    Custom(PathBuf),
}

/// Metadata header stored in `[meta]` of a `.toml` preset file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DrcPresetMeta {
    pub id: String,
    pub name: String,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub based_on: Option<String>,
    #[serde(default)]
    pub unit: PresetUnit,
}

impl Default for DrcPresetMeta {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::from("Custom Preset"),
            description: String::new(),
            based_on: None,
            unit: PresetUnit::Mm,
        }
    }
}

/// A complete DRC preset with source provenance, metadata, and rule deck.
#[derive(Debug, Clone, PartialEq)]
pub struct DrcPreset {
    pub source: PresetSource,
    pub meta: DrcPresetMeta,
    pub deck: DrcRuleDeck,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
struct WirePresetFile {
    schema_version: u32,
    meta: DrcPresetMeta,
    #[serde(flatten)]
    deck: WireRuleDeck,
}

impl Default for WirePresetFile {
    fn default() -> Self {
        Self {
            schema_version: DRC_PRESET_SCHEMA_VERSION,
            meta: DrcPresetMeta::default(),
            deck: WireRuleDeck::default(),
        }
    }
}

/// Return the three compiled-in read-only DRC presets (`default`, `fine_pitch_hdi`, `ipc_class_3`).
#[must_use]
pub fn builtin_presets() -> Vec<DrcPreset> {
    let default_preset = DrcPreset {
        source: PresetSource::BuiltIn,
        meta: DrcPresetMeta {
            id: String::from("default"),
            name: String::from("Default (Standard Fab)"),
            description: String::from("Balanced rules for standard 2-to-6 layer FR-4 fabrication"),
            based_on: None,
            unit: PresetUnit::Mm,
        },
        deck: DrcRuleDeck::default(),
    };

    let mut hdi_deck = DrcRuleDeck::default();
    hdi_deck.copper.min_clearance.value_nm = 90_000;
    hdi_deck.copper.to_board_edge.value_nm = 200_000;
    hdi_deck.copper.to_cutout.value_nm = 200_000;
    hdi_deck.drills.min_pth_annular_ring.value_nm = 75_000;
    hdi_deck.drills.min_via_annular_ring.value_nm = 75_000;
    hdi_deck.drills.min_hole_size.value_nm = 100_000;
    hdi_deck.drills.max_aspect_ratio.max_ratio = 12.0;
    hdi_deck.drills.max_aspect_ratio.severity = DrcSeverity::Warning;
    hdi_deck.drills.pth_to_copper.value_nm = 150_000;
    hdi_deck.drills.npth_to_copper.value_nm = 200_000;
    hdi_deck.drills.drill_to_drill.value_nm = 150_000;
    hdi_deck.drills.drill_to_board_edge.value_nm = 200_000;
    hdi_deck.drills.backdrill_to_copper.value_nm = 180_000;
    hdi_deck.solder_mask.min_mask_expansion.value_nm = 25_000;
    hdi_deck.solder_mask.min_mask_expansion.severity = DrcSeverity::Warning;
    hdi_deck.silkscreen.to_pad.value_nm = 50_000;
    hdi_deck.silkscreen.to_pad.severity = DrcSeverity::Warning;
    hdi_deck.silkscreen.to_drill.value_nm = 50_000;
    hdi_deck.silkscreen.to_drill.severity = DrcSeverity::Warning;
    hdi_deck.silkscreen.to_board_edge.value_nm = 100_000;
    hdi_deck.silkscreen.to_board_edge.severity = DrcSeverity::Info;
    hdi_deck.board.min_slot_width.value_nm = 500_000;
    hdi_deck.board.copper_to_vscore.value_nm = 300_000;
    hdi_deck.board.copper_to_vscore.severity = DrcSeverity::Warning;

    let fine_pitch_hdi = DrcPreset {
        source: PresetSource::BuiltIn,
        meta: DrcPresetMeta {
            id: String::from("fine_pitch_hdi"),
            name: String::from("Fine-Pitch / HDI"),
            description: String::from(
                "Tighter clearances and microvia rules for fine-pitch and HDI designs",
            ),
            based_on: None,
            unit: PresetUnit::Mm,
        },
        deck: hdi_deck,
    };

    let mut ipc3_deck = DrcRuleDeck::default();
    ipc3_deck.copper.min_clearance.value_nm = 150_000;
    ipc3_deck.copper.to_board_edge.value_nm = 500_000;
    ipc3_deck.copper.to_cutout.value_nm = 500_000;
    ipc3_deck.drills.min_pth_annular_ring.value_nm = 150_000;
    ipc3_deck.drills.min_via_annular_ring.value_nm = 125_000;
    ipc3_deck.drills.min_hole_size.value_nm = 200_000;
    ipc3_deck.drills.max_aspect_ratio.max_ratio = 8.0;
    ipc3_deck.drills.max_aspect_ratio.severity = DrcSeverity::Warning;
    ipc3_deck.drills.pth_to_copper.value_nm = 300_000;
    ipc3_deck.drills.npth_to_copper.value_nm = 350_000;
    ipc3_deck.drills.drill_to_drill.value_nm = 300_000;
    ipc3_deck.drills.drill_to_board_edge.value_nm = 500_000;
    ipc3_deck.drills.backdrill_to_copper.value_nm = 300_000;
    ipc3_deck.solder_mask.min_mask_expansion.value_nm = 50_000;
    ipc3_deck.solder_mask.min_mask_expansion.severity = DrcSeverity::Warning;
    ipc3_deck.silkscreen.to_pad.value_nm = 150_000;
    ipc3_deck.silkscreen.to_pad.severity = DrcSeverity::Warning;
    ipc3_deck.silkscreen.to_drill.value_nm = 150_000;
    ipc3_deck.silkscreen.to_drill.severity = DrcSeverity::Warning;
    ipc3_deck.silkscreen.to_board_edge.value_nm = 200_000;
    ipc3_deck.silkscreen.to_board_edge.severity = DrcSeverity::Info;
    ipc3_deck.board.min_slot_width.value_nm = 800_000;
    ipc3_deck.board.copper_to_vscore.value_nm = 500_000;
    ipc3_deck.board.copper_to_vscore.severity = DrcSeverity::Warning;

    let ipc_class_3 = DrcPreset {
        source: PresetSource::BuiltIn,
        meta: DrcPresetMeta {
            id: String::from("ipc_class_3"),
            name: String::from("IPC-6012 Class 3"),
            description: String::from(
                "High-reliability rules aligned with IPC-6012 Class 3 requirements",
            ),
            based_on: None,
            unit: PresetUnit::Mm,
        },
        deck: ipc3_deck,
    };

    vec![default_preset, fine_pitch_hdi, ipc_class_3]
}

/// Discover built-in presets followed by valid custom `*.toml` presets in `dir`.
///
/// Custom presets are sorted alphabetically by display name (case-insensitive).
/// Malformed `.toml` files are skipped with a non-fatal warning message.
#[must_use]
pub fn discover_presets(dir: &Path) -> (Vec<DrcPreset>, Vec<String>) {
    let mut presets = builtin_presets();
    let mut warnings = Vec::new();

    if !dir.exists() {
        return (presets, warnings);
    }

    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) => {
            warnings.push(format!(
                "Failed to read DRC preset directory '{}': {err}",
                dir.display()
            ));
            return (presets, warnings);
        }
    };

    let mut custom = Vec::new();
    for entry in entries {
        let entry = match entry {
            Ok(e) => e,
            Err(err) => {
                warnings.push(format!("Failed to read preset directory entry: {err}"));
                continue;
            }
        };
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let is_toml = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("toml"));
        if !is_toml {
            continue;
        }

        match load_preset_file(&path) {
            Ok(preset) => custom.push(preset),
            Err(err) => warnings.push(format!(
                "Skipped malformed DRC preset '{}': {err}",
                path.display()
            )),
        }
    }

    custom.sort_by(|a, b| {
        a.meta
            .name
            .to_lowercase()
            .cmp(&b.meta.name.to_lowercase())
            .then_with(|| a.meta.id.cmp(&b.meta.id))
    });
    presets.extend(custom);
    (presets, warnings)
}

/// Parse and validate a preset from a TOML string.
pub fn load_preset_from_str(
    toml_str: &str,
    source: PresetSource,
) -> Result<DrcPreset, PresetError> {
    let mut wire: WirePresetFile = toml::from_str(toml_str)?;
    if wire.schema_version == 0 || wire.schema_version > DRC_PRESET_SCHEMA_VERSION {
        return Err(PresetError::InvalidSchema(format!(
            "unsupported schema_version {} (expected 1..={DRC_PRESET_SCHEMA_VERSION})",
            wire.schema_version
        )));
    }

    if wire.meta.name.trim().is_empty() {
        return Err(PresetError::InvalidSchema(String::from(
            "meta.name must not be empty",
        )));
    }

    if wire.meta.id.trim().is_empty() {
        wire.meta.id = slugify_preset_id(&wire.meta.name, &[]);
    }

    let unit = wire.meta.unit;
    let deck = wire.deck.into_deck(unit);
    Ok(DrcPreset {
        source,
        meta: wire.meta,
        deck,
    })
}

/// Load and validate a preset `.toml` file from disk.
pub fn load_preset_file(path: &Path) -> Result<DrcPreset, PresetError> {
    let content = match fs::read_to_string(path) {
        Ok(c) => c,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err(PresetError::NotFound(path.to_path_buf()));
        }
        Err(err) => return Err(PresetError::Io(err)),
    };
    load_preset_from_str(&content, PresetSource::Custom(path.to_path_buf()))
}

/// Serialize a preset canonically in millimeters (`unit = "mm"`).
pub fn serialize_preset_toml(
    meta: &DrcPresetMeta,
    deck: &DrcRuleDeck,
) -> Result<String, PresetError> {
    let mut canonical_meta = meta.clone();
    canonical_meta.unit = PresetUnit::Mm;
    let wire = WirePresetFile {
        schema_version: DRC_PRESET_SCHEMA_VERSION,
        meta: canonical_meta,
        deck: WireRuleDeck::from_deck(deck, PresetUnit::Mm),
    };
    Ok(toml::to_string_pretty(&wire)?)
}

/// Generate a safe filesystem slug from `name`, deduplicating against `existing_ids` with `-2`, `-3`, etc.
#[must_use]
pub fn slugify_preset_id(name: &str, existing_ids: &[&str]) -> String {
    let mut base = String::with_capacity(name.len());
    let mut prev_sep = false;
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            base.push(ch.to_ascii_lowercase());
            prev_sep = false;
        } else if !prev_sep && !base.is_empty() {
            base.push('_');
            prev_sep = true;
        }
    }
    while base.ends_with('_') {
        base.pop();
    }
    if base.is_empty() {
        base.push_str("custom_preset");
    }

    let existing: HashSet<String> = existing_ids
        .iter()
        .map(|s| s.to_ascii_lowercase())
        .collect();
    if !existing.contains(&base) {
        return base;
    }

    let mut suffix = 2_u32;
    loop {
        let candidate = format!("{base}-{suffix}");
        if !existing.contains(&candidate) {
            return candidate;
        }
        suffix += 1;
    }
}

/// Atomically write `content` to `dest` via a sibling temporary file + rename.
fn write_file_atomic(dest: &Path, content: &[u8]) -> Result<(), PresetError> {
    if let Some(parent) = dest.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }

    let file_name = dest
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("preset");
    let pid = std::process::id();
    let temp_path = dest.with_file_name(format!(".{file_name}.{pid}.tmp"));

    {
        let mut file = fs::File::create(&temp_path)?;
        file.write_all(content)?;
        file.sync_all()?;
    }

    if let Err(err) = fs::rename(&temp_path, dest) {
        let _ = fs::remove_file(&temp_path);
        return Err(PresetError::Io(err));
    }

    Ok(())
}

/// Save a custom preset atomically into `dir` as `<id>.toml`.
pub fn save_custom_preset(dir: &Path, preset: &DrcPreset) -> Result<PathBuf, PresetError> {
    if matches!(preset.source, PresetSource::BuiltIn) {
        return Err(PresetError::ImmutableBuiltIn);
    }
    if preset.meta.id.trim().is_empty()
        || preset.meta.id.contains('/')
        || preset.meta.id.contains('\\')
        || preset.meta.id.contains("..")
    {
        return Err(PresetError::InvalidSchema(String::from(
            "meta.id must be a non-empty safe filename slug without path separators or '..'",
        )));
    }

    fs::create_dir_all(dir)?;
    let target = match &preset.source {
        PresetSource::Custom(path) if path.parent() == Some(dir) => path.clone(),
        _ => dir.join(format!("{}.toml", preset.meta.id)),
    };

    let toml = serialize_preset_toml(&preset.meta, &preset.deck)?;
    write_file_atomic(&target, toml.as_bytes())?;
    Ok(target)
}

/// Rename a custom preset's display name and persist atomically.
pub fn rename_custom_preset(
    dir: &Path,
    preset: &DrcPreset,
    new_name: &str,
) -> Result<DrcPreset, PresetError> {
    if matches!(preset.source, PresetSource::BuiltIn) {
        return Err(PresetError::ImmutableBuiltIn);
    }
    let trimmed = new_name.trim();
    if trimmed.is_empty() {
        return Err(PresetError::InvalidSchema(String::from(
            "new preset name must not be empty",
        )));
    }

    let mut updated = preset.clone();
    updated.meta.name = trimmed.to_owned();
    let saved_path = save_custom_preset(dir, &updated)?;
    updated.source = PresetSource::Custom(saved_path);
    Ok(updated)
}

/// Delete a custom preset `.toml` file from disk.
pub fn delete_custom_preset(preset: &DrcPreset) -> Result<(), PresetError> {
    match &preset.source {
        PresetSource::BuiltIn => Err(PresetError::ImmutableBuiltIn),
        PresetSource::Custom(path) => match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                Err(PresetError::NotFound(path.clone()))
            }
            Err(err) => Err(PresetError::Io(err)),
        },
    }
}

/// Validate an external `.toml` preset, deduplicate its ID against existing presets in `dir`,
/// and save it atomically into `dir`.
pub fn import_preset_file(src: &Path, dir: &Path) -> Result<DrcPreset, PresetError> {
    let mut imported = load_preset_file(src)?;
    let (existing, _) = discover_presets(dir);
    let existing_ids: Vec<String> = existing.into_iter().map(|p| p.meta.id).collect();
    let id_refs: Vec<&str> = existing_ids.iter().map(String::as_str).collect();

    imported.meta.id = slugify_preset_id(&imported.meta.id, &id_refs);

    let dest = dir.join(format!("{}.toml", imported.meta.id));
    imported.source = PresetSource::Custom(dest.clone());
    let saved_path = save_custom_preset(dir, &imported)?;
    imported.source = PresetSource::Custom(saved_path);
    Ok(imported)
}

/// Export a preset metadata + rule deck atomically to `dest` in canonical `mm` TOML format.
pub fn export_preset_file(
    dest: &Path,
    meta: &DrcPresetMeta,
    deck: &DrcRuleDeck,
) -> Result<(), PresetError> {
    let toml = serialize_preset_toml(meta, deck)?;
    write_file_atomic(dest, toml.as_bytes())
}

#[derive(Default)]
struct LayerSplitMin {
    outer: Option<i64>,
    inner: Option<i64>,
    global: Option<i64>,
}

impl LayerSplitMin {
    fn record(&mut self, layers: &str, value: i64) {
        let lower = layers.to_ascii_lowercase();
        let has_outer = lower.contains("outer");
        let has_inner = lower.contains("inner");
        match (has_outer, has_inner) {
            (true, false) => update_min(&mut self.outer, value),
            (false, true) => update_min(&mut self.inner, value),
            _ => update_min(&mut self.global, value),
        }
    }

    fn resolve(self) -> Option<(i64, Option<i64>)> {
        let outer = match (self.outer, self.global) {
            (Some(o), Some(g)) => Some(o.min(g)),
            (Some(o), None) => Some(o),
            (None, Some(g)) => Some(g),
            (None, None) => None,
        };
        let inner = match (self.inner, self.global) {
            (Some(i), Some(g)) => Some(i.min(g)),
            (Some(i), None) => Some(i),
            (None, _) => None,
        };

        match (outer, inner) {
            (Some(o), Some(i)) => Some((o, (i != o).then_some(i))),
            (Some(o), None) => Some((o, None)),
            (None, Some(i)) => Some((i, Some(i))),
            (None, None) => None,
        }
    }
}

fn update_min(slot: &mut Option<i64>, candidate: i64) {
    *slot = Some(match *slot {
        Some(prev) => prev.min(candidate),
        None => candidate,
    });
}

fn format_split_mm(outer_nm: i64, inner_nm: Option<i64>) -> String {
    match inner_nm {
        Some(inner) => format!(
            "{:.3} mm outer / {:.3} mm inner",
            nm_to_mm(outer_nm),
            nm_to_mm(inner)
        ),
        None => format!("{:.3} mm", nm_to_mm(outer_nm)),
    }
}

/// Seed a [`DrcRuleDeck`] from `.gbrjob` `BoardSpecs::design_rules` entries.
///
/// Returns concise human-readable summary strings describing the populated rules.
pub fn seed_deck_from_gbrjob(deck: &mut DrcRuleDeck, specs: &BoardSpecs) -> Vec<String> {
    let mut clearance = LayerSplitMin::default();
    let mut annular_ring = LayerSplitMin::default();
    let mut to_profile = LayerSplitMin::default();

    for entry in &specs.design_rules {
        let copper_clearances = [
            entry.pad_to_pad_nm,
            entry.pad_to_track_nm,
            entry.track_to_track_nm,
            entry.track_to_region_nm,
            entry.region_to_region_nm,
        ];
        for val in copper_clearances.into_iter().flatten() {
            clearance.record(&entry.layers, val);
        }
        if let Some(ring) = entry.min_ring_nm {
            annular_ring.record(&entry.layers, ring);
        }
        if let Some(edge) = entry.min_clearance_to_profile_nm {
            to_profile.record(&entry.layers, edge);
        }
    }

    let mut summary = Vec::new();
    if let Some((outer, inner)) = clearance.resolve() {
        deck.copper.min_clearance.value_nm = outer;
        deck.copper.min_clearance.inner_value_nm = inner;
        summary.push(format!(
            "Copper clearance: {}",
            format_split_mm(outer, inner)
        ));
    }
    if let Some((outer, inner)) = annular_ring.resolve() {
        deck.drills.min_pth_annular_ring.value_nm = outer;
        deck.drills.min_pth_annular_ring.inner_value_nm = inner;
        summary.push(format!(
            "PTH annular ring: {}",
            format_split_mm(outer, inner)
        ));
    }
    if let Some((outer, inner)) = to_profile.resolve() {
        deck.copper.to_board_edge.value_nm = outer;
        deck.copper.to_board_edge.inner_value_nm = inner;
        deck.copper.to_cutout.value_nm = outer;
        deck.copper.to_cutout.inner_value_nm = inner;
        summary.push(format!(
            "Copper to board edge/cutout: {}",
            format_split_mm(outer, inner)
        ));
    }

    summary
}

#[cfg(test)]
mod tests {
    use super::*;
    use pcb_ir::board::DesignRuleEntry;

    fn unique_temp_dir(label: &str) -> PathBuf {
        let mut dir = std::env::temp_dir();
        let pid = std::process::id();
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        dir.push(format!("gerberkit_drc_test_{label}_{pid}_{nanos}"));
        fs::create_dir_all(&dir).expect("create temp test dir");
        dir
    }

    #[test]
    fn builtin_presets_match_spec_values() {
        let presets = builtin_presets();
        assert_eq!(presets.len(), 3);
        assert_eq!(presets[0].meta.id, "default");
        assert_eq!(presets[1].meta.id, "fine_pitch_hdi");
        assert_eq!(presets[2].meta.id, "ipc_class_3");

        let def = &presets[0].deck;
        assert_eq!(def.copper.min_clearance.value_nm, 150_000);
        assert_eq!(def.copper.to_board_edge.value_nm, 300_000);
        assert_eq!(def.drills.min_pth_annular_ring.value_nm, 125_000);
        assert_eq!(def.drills.min_via_annular_ring.value_nm, 100_000);
        assert_eq!(def.drills.min_hole_size.value_nm, 200_000);
        assert_eq!(def.drills.max_aspect_ratio.max_ratio, 10.0);
        assert_eq!(def.drills.pth_to_copper.value_nm, 250_000);
        assert_eq!(def.drills.npth_to_copper.value_nm, 300_000);
        assert_eq!(def.drills.drill_to_drill.value_nm, 250_000);
        assert_eq!(def.drills.drill_to_board_edge.value_nm, 300_000);
        assert_eq!(def.drills.backdrill_to_copper.value_nm, 250_000);
        assert_eq!(def.solder_mask.min_mask_expansion.value_nm, 50_000);
        assert_eq!(def.silkscreen.to_pad.value_nm, 100_000);
        assert_eq!(def.silkscreen.to_board_edge.value_nm, 150_000);
        assert_eq!(def.board.min_slot_width.value_nm, 800_000);
        assert_eq!(def.board.copper_to_vscore.value_nm, 400_000);

        let hdi = &presets[1].deck;
        assert_eq!(hdi.copper.min_clearance.value_nm, 90_000);
        assert_eq!(hdi.copper.to_board_edge.value_nm, 200_000);
        assert_eq!(hdi.drills.min_pth_annular_ring.value_nm, 75_000);
        assert_eq!(hdi.drills.min_via_annular_ring.value_nm, 75_000);
        assert_eq!(hdi.drills.min_hole_size.value_nm, 100_000);
        assert_eq!(hdi.drills.max_aspect_ratio.max_ratio, 12.0);
        assert_eq!(hdi.drills.backdrill_to_copper.value_nm, 180_000);
        assert_eq!(hdi.solder_mask.min_mask_expansion.value_nm, 25_000);
        assert_eq!(hdi.silkscreen.to_pad.value_nm, 50_000);
        assert_eq!(hdi.board.min_slot_width.value_nm, 500_000);
        assert_eq!(hdi.board.copper_to_vscore.value_nm, 300_000);

        let ipc3 = &presets[2].deck;
        assert_eq!(ipc3.copper.min_clearance.value_nm, 150_000);
        assert_eq!(ipc3.copper.to_board_edge.value_nm, 500_000);
        assert_eq!(ipc3.drills.min_pth_annular_ring.value_nm, 150_000);
        assert_eq!(ipc3.drills.min_via_annular_ring.value_nm, 125_000);
        assert_eq!(ipc3.drills.max_aspect_ratio.max_ratio, 8.0);
        assert_eq!(ipc3.drills.pth_to_copper.value_nm, 300_000);
        assert_eq!(ipc3.drills.npth_to_copper.value_nm, 350_000);
        assert_eq!(ipc3.drills.drill_to_board_edge.value_nm, 500_000);
        assert_eq!(ipc3.silkscreen.to_pad.value_nm, 150_000);
        assert_eq!(ipc3.silkscreen.to_board_edge.value_nm, 200_000);
        assert_eq!(ipc3.board.copper_to_vscore.value_nm, 500_000);
    }

    #[test]
    fn slugify_deduplicates_collisions() {
        assert_eq!(slugify_preset_id("My 4-Layer Fab!", &[]), "my_4_layer_fab");
        assert_eq!(
            slugify_preset_id("Default", &["default", "default-2"]),
            "default-3"
        );
        assert_eq!(slugify_preset_id("   ", &[]), "custom_preset");
    }

    #[test]
    fn custom_preset_crud_discover_and_malformed_skip() {
        let dir = unique_temp_dir("crud");
        let export_dir = unique_temp_dir("export");

        let mut custom = DrcPreset {
            source: PresetSource::Custom(dir.join("my_fab.toml")),
            meta: DrcPresetMeta {
                id: String::from("my_fab"),
                name: String::from("Alpha Fab"),
                description: String::from("Custom fab preset"),
                based_on: Some(String::from("default")),
                unit: PresetUnit::Mm,
            },
            deck: DrcRuleDeck::default(),
        };
        custom.deck.copper.min_clearance.value_nm = 120_000;

        let saved_path = save_custom_preset(&dir, &custom).expect("save custom");
        assert!(saved_path.exists());

        // Write a malformed .toml file alongside the valid one.
        fs::write(dir.join("broken.toml"), "not = [valid toml").expect("write broken");
        fs::write(
            dir.join("future.toml"),
            "schema_version = 99\n[meta]\nname = \"Future\"",
        )
        .expect("write future");

        let (discovered, warnings) = discover_presets(&dir);
        assert_eq!(discovered.len(), 4); // 3 built-ins + 1 valid custom
        assert_eq!(discovered[3].meta.id, "my_fab");
        assert_eq!(discovered[3].deck.copper.min_clearance.value_nm, 120_000);
        assert_eq!(warnings.len(), 2);

        // Built-in protection.
        let builtin = &discovered[0];
        assert!(matches!(
            save_custom_preset(&dir, builtin),
            Err(PresetError::ImmutableBuiltIn)
        ));
        assert!(matches!(
            delete_custom_preset(builtin),
            Err(PresetError::ImmutableBuiltIn)
        ));

        // Rename custom preset.
        let renamed = rename_custom_preset(&dir, &discovered[3], "Beta Fab").expect("rename");
        assert_eq!(renamed.meta.name, "Beta Fab");

        // Export & re-import (should deduplicate ID).
        let exported_file = export_dir.join("shared.toml");
        export_preset_file(&exported_file, &renamed.meta, &renamed.deck).expect("export");
        let imported = import_preset_file(&exported_file, &dir).expect("import");
        assert_eq!(imported.meta.id, "my_fab-2");

        // Delete both custom presets.
        delete_custom_preset(&renamed).expect("delete renamed");
        delete_custom_preset(&imported).expect("delete imported");

        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&export_dir);
    }

    #[test]
    fn seed_deck_from_gbrjob_handles_global_and_outer_inner_split() {
        let specs = BoardSpecs {
            design_rules: vec![
                DesignRuleEntry {
                    layers: String::from("Outer"),
                    pad_to_pad_nm: Some(150_000),
                    pad_to_track_nm: Some(125_000),
                    track_to_track_nm: Some(125_000),
                    track_to_region_nm: Some(150_000),
                    region_to_region_nm: None,
                    min_line_width_nm: Some(125_000),
                    min_ring_nm: Some(130_000),
                    min_clearance_to_profile_nm: Some(280_000),
                },
                DesignRuleEntry {
                    layers: String::from("Inner"),
                    pad_to_pad_nm: Some(120_000),
                    pad_to_track_nm: Some(100_000),
                    track_to_track_nm: Some(100_000),
                    track_to_region_nm: None,
                    region_to_region_nm: None,
                    min_line_width_nm: None,
                    min_ring_nm: Some(150_000),
                    min_clearance_to_profile_nm: Some(350_000),
                },
            ],
            ..BoardSpecs::default()
        };

        let mut deck = DrcRuleDeck::default();
        let summary = seed_deck_from_gbrjob(&mut deck, &specs);
        assert_eq!(summary.len(), 3);
        assert_eq!(deck.copper.min_clearance.value_nm, 125_000);
        assert_eq!(deck.copper.min_clearance.inner_value_nm, Some(100_000));
        assert_eq!(deck.drills.min_pth_annular_ring.value_nm, 130_000);
        assert_eq!(
            deck.drills.min_pth_annular_ring.inner_value_nm,
            Some(150_000)
        );
        assert_eq!(deck.copper.to_board_edge.value_nm, 280_000);
        assert_eq!(deck.copper.to_board_edge.inner_value_nm, Some(350_000));
        assert_eq!(deck.copper.to_cutout.value_nm, 280_000);
        assert_eq!(deck.copper.to_cutout.inner_value_nm, Some(350_000));
    }

    #[test]
    fn import_preset_file_sanitizes_path_traversal_id() {
        let dir =
            std::env::temp_dir().join(format!("gk_preset_import_sanitize_{}", std::process::id()));
        let src = dir.join("evil.toml");
        let store = dir.join("store");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&store).unwrap();

        let toml = r#"
schema_version = 1

[meta]
id = "../../escape"
name = "Crafted Preset"
"#;
        fs::write(&src, toml).unwrap();

        let imported = import_preset_file(&src, &store).expect("import should sanitize id");
        assert!(!imported.meta.id.contains('/'));
        assert!(!imported.meta.id.contains('\\'));
        assert!(!imported.meta.id.contains(".."));
        match imported.source {
            PresetSource::Custom(path) => {
                assert_eq!(path.parent(), Some(store.as_path()));
                assert!(path.exists());
            }
            PresetSource::BuiltIn => panic!("expected custom preset source"),
        }

        let _ = fs::remove_dir_all(&dir);
    }
}
