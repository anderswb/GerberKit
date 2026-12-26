//! Persistent DRC waivers (`pcb-drc-waivers.toml`) for net-ties, planar RF structures,
//! and approved fabrication exceptions.
//!
//! All spatial tolerances (`location_mm` + `radius_mm`) are converted deterministically to
//! exact `i64` nanometers (`mm_to_nm`) and evaluated using overflow-free `i128` squared
//! Euclidean distance predicates.

use std::fs;
use std::path::{Path, PathBuf};

use pcb_ir::coords::{PointNm, mm_to_nm, nm_to_mm};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use thiserror::Error;

use crate::drc::{DrcReport, DrcRuleId, DrcViolation};
use crate::presets::write_file_atomic_bytes;

/// Schema version for `pcb-drc-waivers.toml` files.
pub const DRC_WAIVER_SCHEMA_VERSION: u32 = 1;

/// Canonical filename for version-controlled board DRC waiver files.
pub const DEFAULT_WAIVER_FILENAME: &str = "pcb-drc-waivers.toml";

/// Errors returned by waiver parsing, serialization, and file I/O.
#[derive(Debug, Error)]
pub enum WaiverError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("failed to parse waiver TOML: {0}")]
    TomlParse(#[from] toml::de::Error),
    #[error("failed to serialize waiver TOML: {0}")]
    TomlSerialize(#[from] toml::ser::Error),
    #[error("invalid waiver schema: {0}")]
    InvalidSchema(String),
    #[error("waiver file not found: {0}")]
    NotFound(PathBuf),
}

/// Top-level `pcb-drc-waivers.toml` document.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DrcWaiverFile {
    pub schema_version: u32,
    #[serde(default, alias = "waiver")]
    pub waivers: Vec<DrcWaiverEntry>,
}

impl Default for DrcWaiverFile {
    fn default() -> Self {
        Self {
            schema_version: DRC_WAIVER_SCHEMA_VERSION,
            waivers: Vec::new(),
        }
    }
}

impl DrcWaiverFile {
    /// Construct an empty waiver file at [`DRC_WAIVER_SCHEMA_VERSION`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns `true` if no waiver entries are present.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.waivers.is_empty()
    }

    /// Find the first waiver entry matching `violation`.
    #[must_use]
    pub fn find_matching_entry<'a>(
        &'a self,
        violation: &DrcViolation,
    ) -> Option<&'a DrcWaiverEntry> {
        self.waivers.iter().find(|entry| entry.matches(violation))
    }
}

/// A single persistent DRC waiver rule inside [`DrcWaiverFile`].
///
/// Every populated selector criterion (`rule_id`, `fingerprint`, `layer`, `net_a`/`net_b`,
/// `location_mm` + `radius_mm`) is combined with logical AND. At least one selector criterion
/// must be present for an entry to match.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DrcWaiverEntry {
    /// Optional rule filter (accepts `"DRC001"`, `"Drc001CopperClearance"`, or `"drc001_copper_clearance"`).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "opt_rule_id_serde"
    )]
    pub rule_id: Option<DrcRuleId>,
    /// Optional deterministic 16-hex-char finding hash (`DrcViolation::fingerprint`).
    #[serde(
        default,
        alias = "hash",
        alias = "finding_hash",
        skip_serializing_if = "Option::is_none"
    )]
    pub fingerprint: Option<String>,
    /// Optional layer name filter (case-insensitive, e.g. `"L1"`, `"F.Cu"`, or `"Board"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layer: Option<String>,
    /// Optional primary net name (for net-ties, planar RF shorts, or single-net exceptions).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub net_a: Option<String>,
    /// Optional secondary net name (matched order-independently with `net_a`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub net_b: Option<String>,
    /// Optional `[x_mm, y_mm]` spatial anchor in millimeters (converted to exact `i64` nm).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location_mm: Option<[f64; 2]>,
    /// Optional matching radius around `location_mm` in millimeters (converted to exact `i64` nm; defaults to `0.0` when omitted).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub radius_mm: Option<f64>,
    /// Human-readable engineering justification recorded on waived findings.
    #[serde(default)]
    pub reason: String,
    /// Optional author or reviewer identifier (e.g. `"anders"` or `"anders@example.com"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    /// Optional expiration date metadata (ISO-8601 `"YYYY-MM-DD"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires: Option<String>,
    /// Optional issue/ECO ticket identifier (e.g. `"HW-142"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ticket: Option<String>,
}

impl DrcWaiverEntry {
    /// Create a waiver entry targeting `rule_id` with `reason`.
    #[must_use]
    pub fn new(rule_id: DrcRuleId, reason: impl Into<String>) -> Self {
        Self {
            rule_id: Some(rule_id),
            reason: reason.into(),
            ..Self::default()
        }
    }

    /// Create an exact fingerprint-pinned waiver entry from an existing [`DrcViolation`].
    #[must_use]
    pub fn from_violation(v: &DrcViolation, reason: impl Into<String>) -> Self {
        Self {
            rule_id: Some(v.rule_id),
            fingerprint: Some(v.effective_fingerprint()),
            layer: v.layer_name.clone(),
            net_a: v.net_a.clone(),
            net_b: v.net_b.clone(),
            location_mm: Some([nm_to_mm(v.location_nm.x), nm_to_mm(v.location_nm.y)]),
            radius_mm: Some(0.05),
            reason: reason.into(),
            author: None,
            expires: None,
            ticket: None,
        }
    }

    /// Returns `true` if at least one matching selector criterion is populated.
    #[must_use]
    pub fn has_selector(&self) -> bool {
        self.rule_id.is_some()
            || non_empty_opt(&self.fingerprint).is_some()
            || non_empty_opt(&self.layer).is_some()
            || non_empty_opt(&self.net_a).is_some()
            || non_empty_opt(&self.net_b).is_some()
            || self.location_mm.is_some()
    }

    /// Exact `i64` nanometer coordinates of `location_mm`, if present and finite.
    #[must_use]
    pub fn location_nm(&self) -> Option<PointNm> {
        let [x_mm, y_mm] = self.location_mm?;
        if !x_mm.is_finite() || !y_mm.is_finite() {
            return None;
        }
        Some(PointNm::new(mm_to_nm(x_mm), mm_to_nm(y_mm)))
    }

    /// Exact `i64` nanometer tolerance radius of `radius_mm`, if present and finite.
    #[must_use]
    pub fn radius_nm(&self) -> Option<i64> {
        let r_mm = self.radius_mm?;
        if !r_mm.is_finite() || r_mm < 0.0 {
            return None;
        }
        Some(mm_to_nm(r_mm).max(0))
    }

    /// Pure deterministic helper checking whether an ISO-8601 `"YYYY-MM-DD"` `expires` date
    /// is strictly earlier than `reference_yyyy_mm_dd`.
    #[must_use]
    pub fn is_expired_on(&self, reference_yyyy_mm_dd: &str) -> bool {
        match non_empty_opt(&self.expires) {
            Some(exp) => exp < reference_yyyy_mm_dd.trim(),
            None => false,
        }
    }

    /// Returns `true` if `violation` satisfies all populated selector criteria on this entry.
    #[must_use]
    pub fn matches(&self, violation: &DrcViolation) -> bool {
        if !self.has_selector() {
            return false;
        }

        if let Some(rid) = self.rule_id
            && violation.rule_id != rid
        {
            return false;
        }

        if let Some(fp) = non_empty_opt(&self.fingerprint) {
            let v_fp = violation.effective_fingerprint();
            if !v_fp.eq_ignore_ascii_case(fp) {
                return false;
            }
        }

        if let Some(layer_filter) = non_empty_opt(&self.layer) {
            let matched = match violation.layer_name.as_deref().map(str::trim) {
                Some(v_layer) if !v_layer.is_empty() => v_layer.eq_ignore_ascii_case(layer_filter),
                _ => match violation.layer_idx {
                    None => layer_filter.eq_ignore_ascii_case("board"),
                    Some(idx) => {
                        layer_filter
                            .parse::<usize>()
                            .is_ok_and(|parsed| parsed == idx)
                            || layer_filter
                                .strip_prefix(['L', 'l'])
                                .and_then(|rest| rest.parse::<usize>().ok())
                                .is_some_and(|one_based| one_based == idx + 1)
                    }
                },
            };
            if !matched {
                return false;
            }
        }

        let wa = non_empty_opt(&self.net_a);
        let wb = non_empty_opt(&self.net_b);
        match (wa, wb) {
            (Some(a), Some(b)) => {
                let (Some(va), Some(vb)) = (
                    non_empty_opt(&violation.net_a),
                    non_empty_opt(&violation.net_b),
                ) else {
                    return false;
                };
                let direct = va.eq_ignore_ascii_case(a) && vb.eq_ignore_ascii_case(b);
                let swapped = va.eq_ignore_ascii_case(b) && vb.eq_ignore_ascii_case(a);
                if !direct && !swapped {
                    return false;
                }
            }
            (Some(target), None) | (None, Some(target)) => {
                let hit_a = non_empty_opt(&violation.net_a)
                    .is_some_and(|va| va.eq_ignore_ascii_case(target));
                let hit_b = non_empty_opt(&violation.net_b)
                    .is_some_and(|vb| vb.eq_ignore_ascii_case(target));
                if !hit_a && !hit_b {
                    return false;
                }
            }
            (None, None) => {}
        }

        if self.location_mm.is_some() {
            let Some(center_nm) = self.location_nm() else {
                return false;
            };
            let radius_nm = match self.radius_mm {
                Some(_) => match self.radius_nm() {
                    Some(r) => r,
                    None => return false,
                },
                None => 0,
            };
            let r128 = i128::from(radius_nm);
            if violation.location_nm.dist_sq(center_nm) > r128 * r128 {
                return false;
            }
        }

        true
    }
}

#[inline]
fn non_empty_opt(opt: &Option<String>) -> Option<&str> {
    opt.as_deref().map(str::trim).filter(|s| !s.is_empty())
}

mod opt_rule_id_serde {
    use super::*;

    pub fn serialize<S>(val: &Option<DrcRuleId>, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match val {
            Some(id) => serializer.serialize_some(id.code()),
            None => serializer.serialize_none(),
        }
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<Option<DrcRuleId>, D::Error>
    where
        D: Deserializer<'de>,
    {
        let opt = Option::<String>::deserialize(deserializer)?;
        match opt {
            None => Ok(None),
            Some(raw) => DrcRuleId::parse_id(&raw)
                .map(Some)
                .ok_or_else(|| serde::de::Error::custom(format!("unknown DRC rule_id '{raw}'"))),
        }
    }
}

/// Validate a [`DrcWaiverFile`] schema version and entry invariants.
pub fn validate_waiver_file(file: &DrcWaiverFile) -> Result<(), WaiverError> {
    if file.schema_version == 0 || file.schema_version > DRC_WAIVER_SCHEMA_VERSION {
        return Err(WaiverError::InvalidSchema(format!(
            "unsupported schema_version {} (expected 1..={DRC_WAIVER_SCHEMA_VERSION})",
            file.schema_version
        )));
    }

    for (idx, entry) in file.waivers.iter().enumerate() {
        let num = idx + 1;
        if !entry.has_selector() {
            return Err(WaiverError::InvalidSchema(format!(
                "waiver #{num} must specify at least one selector (rule_id, fingerprint, layer, net_a/net_b, or location_mm)"
            )));
        }
        if entry.radius_mm.is_some() && entry.location_mm.is_none() {
            return Err(WaiverError::InvalidSchema(format!(
                "waiver #{num} specifies radius_mm without location_mm"
            )));
        }
        if let Some([x, y]) = entry.location_mm
            && (!x.is_finite() || !y.is_finite())
        {
            return Err(WaiverError::InvalidSchema(format!(
                "waiver #{num} has non-finite location_mm coordinates"
            )));
        }
        if let Some(r) = entry.radius_mm
            && (!r.is_finite() || r < 0.0)
        {
            return Err(WaiverError::InvalidSchema(format!(
                "waiver #{num} radius_mm must be finite and >= 0.0"
            )));
        }
    }

    Ok(())
}

/// Parse and validate a `pcb-drc-waivers.toml` document from a TOML string.
pub fn parse_waivers_toml(toml_str: &str) -> Result<DrcWaiverFile, WaiverError> {
    let file: DrcWaiverFile = toml::from_str(toml_str)?;
    validate_waiver_file(&file)?;
    Ok(file)
}

/// Serialize a [`DrcWaiverFile`] canonically to pretty TOML.
pub fn serialize_waivers_toml(file: &DrcWaiverFile) -> Result<String, WaiverError> {
    let mut canonical = file.clone();
    if canonical.schema_version == 0 {
        canonical.schema_version = DRC_WAIVER_SCHEMA_VERSION;
    }
    validate_waiver_file(&canonical)?;
    Ok(toml::to_string_pretty(&canonical)?)
}

/// Load and validate a `pcb-drc-waivers.toml` file from disk.
pub fn load_waiver_file(path: &Path) -> Result<DrcWaiverFile, WaiverError> {
    let content = match fs::read_to_string(path) {
        Ok(c) => c,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err(WaiverError::NotFound(path.to_path_buf()));
        }
        Err(err) => return Err(WaiverError::Io(err)),
    };
    parse_waivers_toml(&content)
}

/// Atomically serialize and save a [`DrcWaiverFile`] to `path`.
pub fn save_waiver_file(path: &Path, file: &DrcWaiverFile) -> Result<(), WaiverError> {
    let toml_str = serialize_waivers_toml(file)?;
    write_file_atomic_bytes(path, toml_str.as_bytes())?;
    Ok(())
}

/// Apply `waivers` to `report`, marking matched findings as `waived = true` with `waiver_reason`
/// and updating active `error_count` / `warning_count` / `info_count` and `waived_count`.
///
/// Idempotent: any previously waived findings on `report` that no longer match `waivers`
/// are unwaived before recomputing counts. Returns the total number of waived findings.
pub fn apply_waivers(report: &mut DrcReport, waivers: &DrcWaiverFile) -> usize {
    for violation in &mut report.violations {
        if let Some(entry) = waivers.find_matching_entry(violation) {
            violation.waived = true;
            let trimmed = entry.reason.trim();
            violation.waiver_reason = Some(if trimmed.is_empty() {
                String::from("Waived")
            } else {
                trimmed.to_owned()
            });
        } else {
            violation.waived = false;
            violation.waiver_reason = None;
        }
    }
    report.recompute_counts();
    report.waived_count
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicBool;

    use pcb_ir::{
        BBoxNm, Board, Contour, ContourSegment, CopperIsland, CopperSide, Layer, LayerId,
        LayerRole, MetaId, PhysicalNet, PhysicalNetId, PhysicalNetlist, PointNm, Polarity,
        PolygonNm, Primitive, PrimitiveKind,
    };

    use super::*;
    use crate::drc::{run_drc, violation_fingerprint};
    use crate::rules::{DrcCategory, DrcRuleDeck, DrcSeverity};

    fn unique_temp_dir(label: &str) -> PathBuf {
        let mut dir = std::env::temp_dir();
        let pid = std::process::id();
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        dir.push(format!("gerberkit_waiver_test_{label}_{pid}_{nanos}"));
        fs::create_dir_all(&dir).expect("create temp test dir");
        dir
    }

    fn make_violation(
        rule_id: DrcRuleId,
        severity: DrcSeverity,
        layer_idx: Option<usize>,
        layer_name: Option<&str>,
        loc_nm: PointNm,
        net_a: Option<&str>,
        net_b: Option<&str>,
    ) -> DrcViolation {
        let mut v = DrcViolation::new(
            rule_id,
            rule_id.category(),
            severity,
            format!("{} violation", rule_id.code()),
            String::from("synthetic test finding"),
            Some(100_000),
            Some(150_000),
            layer_idx,
            loc_nm,
            None,
            Vec::new(),
        );
        v.layer_name = layer_name.map(str::to_owned);
        v.net_a = net_a.map(str::to_owned);
        v.net_b = net_b.map(str::to_owned);
        v.fingerprint = violation_fingerprint(&v);
        v
    }

    #[test]
    fn parse_and_roundtrip_waivers_toml_with_all_fields_and_rule_formats() {
        let toml_input = r#"
schema_version = 1

[[waivers]]
rule_id = "DRC001"
layer = "F.Cu"
net_a = "GND"
net_b = "RF_ANT"
location_mm = [12.5, -4.25]
radius_mm = 0.35
reason = "Planar inverted-F antenna feed short / net-tie"
author = "anders@example.com"
expires = "2027-06-30"
ticket = "RF-108"

[[waivers]]
rule_id = "Drc010PthAnnularRing"
fingerprint = "0123456789abcdef"
reason = "Approved legacy connector footprint"

[[waivers]]
rule_id = "drc030_silk_to_pad"
layer = "TopSilk"
reason = "Reference designator clipped by mask"
"#;

        let parsed = parse_waivers_toml(toml_input).expect("parse waivers");
        assert_eq!(parsed.schema_version, 1);
        assert_eq!(parsed.waivers.len(), 3);
        assert_eq!(
            parsed.waivers[0].rule_id,
            Some(DrcRuleId::Drc001CopperClearance)
        );
        assert_eq!(
            parsed.waivers[0].location_nm(),
            Some(PointNm::new(12_500_000, -4_250_000))
        );
        assert_eq!(parsed.waivers[0].radius_nm(), Some(350_000));
        assert_eq!(parsed.waivers[0].ticket.as_deref(), Some("RF-108"));
        assert!(!parsed.waivers[0].is_expired_on("2027-06-30"));
        assert!(parsed.waivers[0].is_expired_on("2027-07-01"));

        assert_eq!(
            parsed.waivers[1].rule_id,
            Some(DrcRuleId::Drc010PthAnnularRing)
        );
        assert_eq!(parsed.waivers[2].rule_id, Some(DrcRuleId::Drc030SilkToPad));

        // Canonical round-trip serialization + disk save/load
        let serialized = serialize_waivers_toml(&parsed).expect("serialize");
        assert!(serialized.contains("rule_id = \"DRC001\""));
        assert!(serialized.contains("rule_id = \"DRC010\""));
        assert!(serialized.contains("rule_id = \"DRC030\""));

        let reparsed = parse_waivers_toml(&serialized).expect("reparse");
        assert_eq!(reparsed, parsed);

        let dir = unique_temp_dir("io");
        let path = dir.join(DEFAULT_WAIVER_FILENAME);
        save_waiver_file(&path, &parsed).expect("save file");
        let loaded = load_waiver_file(&path).expect("load file");
        assert_eq!(loaded, parsed);

        let missing = load_waiver_file(&dir.join("nonexistent.toml"));
        assert!(matches!(missing, Err(WaiverError::NotFound(_))));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn validation_rejects_empty_selector_bad_schema_and_orphan_radius() {
        assert!(matches!(
            parse_waivers_toml("schema_version = 99\n"),
            Err(WaiverError::InvalidSchema(_))
        ));
        assert!(matches!(
            parse_waivers_toml("schema_version = 1\n[[waivers]]\nreason = \"Wildcard!\"\n"),
            Err(WaiverError::InvalidSchema(_))
        ));
        assert!(matches!(
            parse_waivers_toml(
                "schema_version = 1\n[[waivers]]\nrule_id = \"DRC001\"\nradius_mm = 0.5\nreason = \"No loc\"\n"
            ),
            Err(WaiverError::InvalidSchema(_))
        ));
        assert!(matches!(
            parse_waivers_toml(
                "schema_version = 1\n[[waivers]]\nrule_id = \"DRC001\"\nlocation_mm = [0.0, 0.0]\nradius_mm = -0.1\nreason = \"Neg\"\n"
            ),
            Err(WaiverError::InvalidSchema(_))
        ));
    }

    #[test]
    fn matching_covers_fingerprint_symmetric_nets_exact_nm_radius_and_rule_layer() {
        let v_rf = make_violation(
            DrcRuleId::Drc001CopperClearance,
            DrcSeverity::Error,
            Some(0),
            Some("F.Cu"),
            PointNm::new(10_000_000, 20_000_000),
            Some("RF_FEED"),
            Some("GND"),
        );
        let v_other_net = make_violation(
            DrcRuleId::Drc001CopperClearance,
            DrcSeverity::Error,
            Some(0),
            Some("F.Cu"),
            PointNm::new(10_000_000, 20_000_000),
            Some("VCC_3V3"),
            Some("GND"),
        );
        let v_ring = make_violation(
            DrcRuleId::Drc010PthAnnularRing,
            DrcSeverity::Error,
            Some(1),
            Some("B.Cu"),
            PointNm::new(5_000_000, 5_000_000),
            Some("VBAT"),
            None,
        );
        let v_silk = make_violation(
            DrcRuleId::Drc030SilkToPad,
            DrcSeverity::Warning,
            Some(2),
            Some("F.SilkS"),
            PointNm::new(3_000_000, 4_000_000),
            None,
            None,
        );

        // 1. Fingerprint match (case-insensitive)
        let fp_upper = v_ring.fingerprint.to_ascii_uppercase();
        let w_fp = DrcWaiverEntry {
            fingerprint: Some(fp_upper),
            reason: String::from("Exact fingerprint waiver"),
            ..DrcWaiverEntry::default()
        };
        assert!(w_fp.matches(&v_ring));
        assert!(!w_fp.matches(&v_rf));

        // 2. Order-independent net-pair match (`GND` + `RF_FEED` matches `RF_FEED` + `GND`)
        let w_nettie = DrcWaiverEntry {
            rule_id: Some(DrcRuleId::Drc001CopperClearance),
            net_a: Some(String::from("gnd")),
            net_b: Some(String::from("rf_feed")),
            reason: String::from("Net-tie bridge"),
            ..DrcWaiverEntry::default()
        };
        assert!(w_nettie.matches(&v_rf));
        assert!(!w_nettie.matches(&v_other_net));

        // 3. Exact `i64` nm location + radius boundary (Pythagorean 3-4-5 triangle: 0.3^2 + 0.4^2 = 0.5^2 mm)
        let w_loc_exact = DrcWaiverEntry {
            rule_id: Some(DrcRuleId::Drc030SilkToPad),
            location_mm: Some([2.7, 3.6]), // dx = 300_000 nm, dy = 400_000 nm -> dist = 500_000 nm
            radius_mm: Some(0.5),          // exact 500_000 nm boundary -> MATCH
            reason: String::from("Local silkscreen overlap"),
            ..DrcWaiverEntry::default()
        };
        assert!(w_loc_exact.matches(&v_silk));

        let mut w_loc_1nm_short = w_loc_exact.clone();
        w_loc_1nm_short.radius_mm = Some(0.499_999); // 499_999 nm -> MUST NOT MATCH
        assert!(!w_loc_1nm_short.matches(&v_silk));

        // 4. Rule + layer match (case-insensitive)
        let w_rule_layer = DrcWaiverEntry {
            rule_id: Some(DrcRuleId::Drc030SilkToPad),
            layer: Some(String::from("f.silks")),
            reason: String::from("Top silkscreen waived"),
            ..DrcWaiverEntry::default()
        };
        assert!(w_rule_layer.matches(&v_silk));
        assert!(!w_rule_layer.matches(&v_ring));
    }

    #[test]
    fn apply_waivers_updates_report_counts_and_integrates_with_run_drc() {
        // Build a synthetic 1-layer board with an intentional RF net-tie clearance violation
        // (100 um gap < 150 um) and an unwaived clearance violation (80 um gap < 150 um).
        let rect = |x0, y0, x1, y1| Contour {
            segments: vec![
                ContourSegment::Line {
                    start: PointNm::new(x0, y0),
                    end: PointNm::new(x1, y0),
                },
                ContourSegment::Line {
                    start: PointNm::new(x1, y0),
                    end: PointNm::new(x1, y1),
                },
                ContourSegment::Line {
                    start: PointNm::new(x1, y1),
                    end: PointNm::new(x0, y1),
                },
                ContourSegment::Line {
                    start: PointNm::new(x0, y1),
                    end: PointNm::new(x0, y0),
                },
            ],
        };
        let poly = |x0, y0, x1, y1| PolygonNm {
            outer: vec![
                PointNm::new(x0, y0),
                PointNm::new(x1, y0),
                PointNm::new(x1, y1),
                PointNm::new(x0, y1),
            ],
            holes: Vec::new(),
        };

        let mut board = Board::new("waiver_e2e");
        let mut l1 = Layer::new(
            LayerId(0),
            String::from("F.Cu"),
            String::from("f_cu.gbr"),
            LayerRole::Copper {
                index: 1,
                side: CopperSide::Top,
                kind: None,
            },
        );
        let coords = [
            (0_i64, 0_i64, 1_000_000_i64, 1_000_000_i64),
            (1_100_000, 0, 2_100_000, 1_000_000),
            (5_000_000, 0, 6_000_000, 1_000_000),
            (6_080_000, 0, 7_080_000, 1_000_000),
        ];
        for (i, &(x0, y0, x1, y1)) in coords.iter().enumerate() {
            l1.primitives.push(Primitive {
                polarity: Polarity::Dark,
                draw_order: i as u32,
                meta_id: MetaId::NONE,
                kind: PrimitiveKind::Region {
                    contours: vec![rect(x0, y0, x1, y1)],
                },
            });
        }
        board.layers.push(l1);

        let nl = PhysicalNetlist {
            nets: vec![
                PhysicalNet {
                    id: PhysicalNetId(0),
                    resolved_name: Some(String::from("GND")),
                    island_indices: vec![0],
                    bridge_indices: Vec::new(),
                    copper_layers: vec![1],
                    routed_layers: vec![1],
                    bbox: None,
                },
                PhysicalNet {
                    id: PhysicalNetId(1),
                    resolved_name: Some(String::from("RF_STUB")),
                    island_indices: vec![1],
                    bridge_indices: Vec::new(),
                    copper_layers: vec![1],
                    routed_layers: vec![1],
                    bbox: None,
                },
                PhysicalNet {
                    id: PhysicalNetId(2),
                    resolved_name: Some(String::from("VCC")),
                    island_indices: vec![2],
                    bridge_indices: Vec::new(),
                    copper_layers: vec![1],
                    routed_layers: vec![1],
                    bbox: None,
                },
                PhysicalNet {
                    id: PhysicalNetId(3),
                    resolved_name: Some(String::from("SDA")),
                    island_indices: vec![3],
                    bridge_indices: Vec::new(),
                    copper_layers: vec![1],
                    routed_layers: vec![1],
                    bbox: None,
                },
            ],
            islands: coords
                .iter()
                .enumerate()
                .map(|(i, &(x0, y0, x1, y1))| CopperIsland {
                    layer_idx: 0,
                    copper_layer_index: 1,
                    polygon: poly(x0, y0, x1, y1),
                    bbox: BBoxNm::new(PointNm::new(x0, y0), PointNm::new(x1, y1)),
                    source_primitives: vec![i as u32],
                })
                .collect(),
            bridges: Vec::new(),
            island_to_net: vec![
                PhysicalNetId(0),
                PhysicalNetId(1),
                PhysicalNetId(2),
                PhysicalNetId(3),
            ],
            bridge_to_net: Vec::new(),
            touch_tolerance_nm: 0,
        };

        let mut deck = DrcRuleDeck::default();
        deck.copper.to_board_edge.enabled = false;
        deck.copper.to_cutout.enabled = false;
        deck.board.min_slot_width.enabled = false;
        deck.board.copper_to_vscore.enabled = false;

        let cancel = AtomicBool::new(false);
        let mut report = run_drc(&board, Some(&nl), &deck, &cancel, |_| {}).expect("drc ok");
        assert_eq!(report.violations.len(), 2);
        assert_eq!(report.error_count, 2);
        assert_eq!(report.waived_count, 0);

        // Waive only the RF_STUB <-> GND clearance pair via TOML
        let waiver_file = parse_waivers_toml(
            r#"
schema_version = 1

[[waivers]]
rule_id = "DRC001"
layer = "F.Cu"
net_a = "RF_STUB"
net_b = "GND"
reason = "Intentional RF coupler gap"
"#,
        )
        .expect("parse waiver");

        let waived_n = apply_waivers(&mut report, &waiver_file);
        assert_eq!(waived_n, 1);
        assert_eq!(report.error_count, 1);
        assert_eq!(report.waived_count, 1);

        let waived_v = report.violations.iter().find(|v| v.waived).unwrap();
        assert_eq!(
            waived_v.waiver_reason.as_deref(),
            Some("Intentional RF coupler gap")
        );
        let active_v = report.violations.iter().find(|v| !v.waived).unwrap();
        assert_eq!(active_v.waiver_reason, None);
        assert_eq!(active_v.category, DrcCategory::Copper);

        // Re-applying an empty waiver file cleanly unwaives and restores error_count = 2.
        let unwaived_n = apply_waivers(&mut report, &DrcWaiverFile::new());
        assert_eq!(unwaived_n, 0);
        assert_eq!(report.error_count, 2);
        assert_eq!(report.waived_count, 0);
        assert!(
            report
                .violations
                .iter()
                .all(|v| !v.waived && v.waiver_reason.is_none())
        );
    }
}
