//! Parsers for ODB++ `misc/info`, `matrix/matrix`, and `steps/<step>/stephdr`.
//!
//! Resolves `matrix/matrix` rows into `pcb_ir::LayerRole`, `FilePolarity`, and `LayerSpan`.

use std::collections::HashMap;

use pcb_ir::{
    CopperKind, CopperSide, DrawingKind, DrillLayerKind, FilePolarity, LayerRole, LayerSpan, Side,
};

use super::structured::parse_structured;

/// Active measurement units in an ODB++ file (`UNITS=MM` or `UNITS=INCH`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum OdbUnits {
    /// Imperial inches (`1 coord unit = 25_400_000 nm`, `1 symbol unit = 1 mil = 25_400 nm`).
    /// Per ODB++ spec, imperial is the default when `UNITS=` is omitted.
    #[default]
    Inch,
    /// Metric millimeters (`1 coord unit = 1_000_000 nm`, `1 symbol unit = 1 µm = 1_000 nm`).
    Mm,
}

impl OdbUnits {
    /// Parse an ODB++ `UNITS` value (`MM`, `INCH`, `IN`, `METRIC`, `IMPERIAL`).
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_uppercase().as_str() {
            "MM" | "METRIC" => Some(Self::Mm),
            "INCH" | "IN" | "IMPERIAL" => Some(Self::Inch),
            _ => None,
        }
    }

    /// Nanometers per coordinate unit (`1_000_000.0` for MM, `25_400_000.0` for INCH).
    #[inline]
    pub const fn nm_per_coord(self) -> f64 {
        match self {
            Self::Mm => 1_000_000.0,
            Self::Inch => 25_400_000.0,
        }
    }

    /// Nanometers per standard-symbol parameter unit (1/1000 of coord unit: `1_000.0` nm for MM, `25_400.0` nm for INCH).
    #[inline]
    pub const fn nm_per_symbol(self) -> f64 {
        match self {
            Self::Mm => 1_000.0,
            Self::Inch => 25_400.0,
        }
    }

    /// Convert a floating-point coordinate in this unit system to `i64` nanometers.
    #[inline]
    pub fn coord_to_nm(self, val: f64) -> i64 {
        (val * self.nm_per_coord()).round() as i64
    }
}

/// Parsed `misc/info` product model metadata.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MiscInfo {
    pub units: Option<OdbUnits>,
    pub product_model_name: Option<String>,
    pub odb_version_major: Option<u32>,
    pub odb_version_minor: Option<u32>,
    pub odb_source: Option<String>,
    pub creation_date: Option<String>,
    pub save_date: Option<String>,
    pub save_app: Option<String>,
    pub save_user: Option<String>,
    pub max_uid: Option<u64>,
}

impl MiscInfo {
    /// Product model default units (falls back to `OdbUnits::Inch` when `UNITS=` is omitted).
    #[inline]
    pub fn default_units(&self) -> OdbUnits {
        self.units.unwrap_or(OdbUnits::Inch)
    }
}

/// Parse `misc/info` text.
pub fn parse_misc_info(text: &str) -> MiscInfo {
    let doc = parse_structured(text);
    MiscInfo {
        units: doc.get_non_empty("UNITS").and_then(OdbUnits::parse),
        product_model_name: doc
            .get_non_empty("PRODUCT_MODEL_NAME")
            .map(ToOwned::to_owned),
        odb_version_major: doc
            .get_non_empty("ODB_VERSION_MAJOR")
            .and_then(|s| s.parse().ok()),
        odb_version_minor: doc
            .get_non_empty("ODB_VERSION_MINOR")
            .and_then(|s| s.parse().ok()),
        odb_source: doc.get_non_empty("ODB_SOURCE").map(ToOwned::to_owned),
        creation_date: doc.get_non_empty("CREATION_DATE").map(ToOwned::to_owned),
        save_date: doc.get_non_empty("SAVE_DATE").map(ToOwned::to_owned),
        save_app: doc.get_non_empty("SAVE_APP").map(ToOwned::to_owned),
        save_user: doc.get_non_empty("SAVE_USER").map(ToOwned::to_owned),
        max_uid: doc.get_non_empty("MAX_UID").and_then(|s| s.parse().ok()),
    }
}

/// A `STEP` column entry in `matrix/matrix`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatrixStep {
    pub col: u32,
    pub id: Option<u64>,
    pub name: String,
}

/// `CONTEXT` value of a `LAYER` row in `matrix/matrix`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MatrixContext {
    Board,
    Misc,
    Other(String),
}

impl MatrixContext {
    fn parse(s: &str) -> Self {
        match s.trim().to_ascii_uppercase().as_str() {
            "BOARD" => Self::Board,
            "MISC" => Self::Misc,
            other => Self::Other(other.to_string()),
        }
    }

    #[inline]
    pub fn is_board(&self) -> bool {
        matches!(self, Self::Board)
    }
}

/// `TYPE` value of a `LAYER` row in `matrix/matrix`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MatrixLayerType {
    Signal,
    PowerGround,
    Mixed,
    Dielectric,
    SolderMask,
    SolderPaste,
    SilkScreen,
    Drill,
    Rout,
    Document,
    Component,
    Mask,
    ConductivePaste,
    Other(String),
}

impl MatrixLayerType {
    fn parse(s: &str) -> Self {
        match s.trim().to_ascii_uppercase().as_str() {
            "SIGNAL" => Self::Signal,
            "POWER_GROUND" => Self::PowerGround,
            "MIXED" => Self::Mixed,
            "DIELECTRIC" => Self::Dielectric,
            "SOLDER_MASK" => Self::SolderMask,
            "SOLDER_PASTE" => Self::SolderPaste,
            "SILK_SCREEN" => Self::SilkScreen,
            "DRILL" => Self::Drill,
            "ROUT" => Self::Rout,
            "DOCUMENT" => Self::Document,
            "COMPONENT" => Self::Component,
            "MASK" => Self::Mask,
            "CONDUCTIVE_PASTE" => Self::ConductivePaste,
            other => Self::Other(other.to_string()),
        }
    }

    /// Returns `true` for physical copper layers (`SIGNAL`, `POWER_GROUND`, `MIXED`).
    #[inline]
    pub fn is_copper(&self) -> bool {
        matches!(self, Self::Signal | Self::PowerGround | Self::Mixed)
    }
}

/// A `LAYER` row in `matrix/matrix` with resolved `pcb_ir::LayerRole`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatrixLayer {
    pub row: u32,
    pub id: Option<u64>,
    pub context: MatrixContext,
    pub layer_type: MatrixLayerType,
    pub name: String,
    pub old_name: Option<String>,
    pub polarity: FilePolarity,
    pub start_name: Option<String>,
    pub end_name: Option<String>,
    pub add_type: Option<String>,
    pub ref_id: Option<u64>,
    pub dielectric_type: Option<String>,
    pub dielectric_name: Option<String>,
    pub form: Option<String>,
    pub cu_top: Option<u64>,
    pub cu_bottom: Option<u64>,
    /// Optional suggested display color parsed from ODB++ `COLOR=RRGGBB` (00–99% per channel).
    pub color_rgb: Option<[u8; 3]>,
    /// Resolved `pcb_ir::LayerRole`. `None` for non-graphic stackup-only layers (`DIELECTRIC`).
    pub role: Option<LayerRole>,
}

/// Parsed `matrix/matrix` file (steps sorted by `COL`, layers sorted by `ROW`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Matrix {
    pub steps: Vec<MatrixStep>,
    pub layers: Vec<MatrixLayer>,
    /// Number of `CONTEXT=BOARD` copper layers (`SIGNAL`, `POWER_GROUND`, `MIXED`).
    pub copper_count: u16,
}

impl Matrix {
    /// Lookup a layer by name (case-insensitive).
    pub fn layer_by_name(&self, name: &str) -> Option<&MatrixLayer> {
        self.layers
            .iter()
            .find(|l| l.name.eq_ignore_ascii_case(name))
    }

    /// Iterate over all `CONTEXT=BOARD` copper layers in stackup order.
    pub fn copper_layers(&self) -> impl Iterator<Item = &MatrixLayer> {
        self.layers
            .iter()
            .filter(|l| l.context.is_board() && l.layer_type.is_copper())
    }
}

/// Parse `matrix/matrix` text, sorting steps by `COL`, layers by `ROW`, and resolving
/// `pcb_ir::LayerRole`, `FilePolarity`, and `LayerSpan`.
pub fn parse_matrix(text: &str) -> Matrix {
    let doc = parse_structured(text);

    let mut steps = Vec::new();
    for (idx, sec) in doc.sections_named("STEP").enumerate() {
        let Some(name) = sec.get_non_empty("NAME") else {
            continue;
        };
        let col = sec
            .get_non_empty("COL")
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or((idx + 1) as u32);
        let id = sec.get_non_empty("ID").and_then(|s| s.parse().ok());
        steps.push(MatrixStep {
            col,
            id,
            name: name.to_string(),
        });
    }
    steps.sort_by_key(|s| s.col);

    let mut layers = Vec::new();
    for (idx, sec) in doc.sections_named("LAYER").enumerate() {
        let Some(name) = sec.get_non_empty("NAME") else {
            continue;
        };
        let row = sec
            .get_non_empty("ROW")
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or((idx + 1) as u32);
        let id = sec.get_non_empty("ID").and_then(|s| s.parse().ok());
        let context = sec
            .get_non_empty("CONTEXT")
            .map(MatrixContext::parse)
            .unwrap_or(MatrixContext::Misc);
        let layer_type = sec
            .get_non_empty("TYPE")
            .map(MatrixLayerType::parse)
            .unwrap_or_else(|| MatrixLayerType::Other(String::new()));
        let raw_negative = sec
            .get_non_empty("POLARITY")
            .is_some_and(|s| s.eq_ignore_ascii_case("NEGATIVE"));
        // In ODB++, `TYPE=SOLDER_MASK` with `POLARITY=POSITIVE` means drawn features
        // represent mask openings (absence of resist), which is the inverse of
        // `pcb_ir::FilePolarity` (Gerber X2 convention: `Negative` = mask openings,
        // `Positive` = resist film). Normalize `SOLDER_MASK` to `pcb-ir` semantics.
        let polarity = match (&layer_type, raw_negative) {
            (MatrixLayerType::SolderMask, false) => FilePolarity::Negative,
            (MatrixLayerType::SolderMask, true) => FilePolarity::Positive,
            (_, true) => FilePolarity::Negative,
            (_, false) => FilePolarity::Positive,
        };

        layers.push(MatrixLayer {
            row,
            id,
            context,
            layer_type,
            name: name.to_string(),
            old_name: sec.get_non_empty("OLD_NAME").map(ToOwned::to_owned),
            polarity,
            start_name: sec.get_non_empty("START_NAME").map(ToOwned::to_owned),
            end_name: sec.get_non_empty("END_NAME").map(ToOwned::to_owned),
            add_type: sec.get_non_empty("ADD_TYPE").map(ToOwned::to_owned),
            ref_id: sec.get_non_empty("REF").and_then(|s| s.parse().ok()),
            dielectric_type: sec.get_non_empty("DIELECTRIC_TYPE").map(ToOwned::to_owned),
            dielectric_name: sec.get_non_empty("DIELECTRIC_NAME").map(ToOwned::to_owned),
            form: sec.get_non_empty("FORM").map(ToOwned::to_owned),
            cu_top: sec.get_non_empty("CU_TOP").and_then(|s| s.parse().ok()),
            cu_bottom: sec.get_non_empty("CU_BOTTOM").and_then(|s| s.parse().ok()),
            color_rgb: sec.get_non_empty("COLOR").and_then(parse_odb_color),
            role: None,
        });
    }
    layers.sort_by_key(|l| l.row);

    let copper_count = resolve_layer_roles(&mut layers);

    Matrix {
        steps,
        layers,
        copper_count,
    }
}

fn resolve_layer_roles(layers: &mut [MatrixLayer]) -> u16 {
    // Pass 1: Identify all CONTEXT=BOARD copper layers in ROW order and build lookup tables.
    let mut copper_indices_by_pos: Vec<(usize, u16)> = Vec::new();
    let mut copper_by_name: HashMap<String, u16> = HashMap::new();
    let mut copper_by_uid: HashMap<u64, u16> = HashMap::new();
    let mut pos_by_name: HashMap<String, usize> = HashMap::new();

    for (pos, layer) in layers.iter().enumerate() {
        pos_by_name.insert(layer.name.to_ascii_lowercase(), pos);
        if layer.context.is_board() && layer.layer_type.is_copper() {
            let cu_idx = (copper_indices_by_pos.len() + 1) as u16;
            copper_indices_by_pos.push((pos, cu_idx));
            copper_by_name.insert(layer.name.to_ascii_lowercase(), cu_idx);
            if let Some(uid) = layer.id {
                copper_by_uid.insert(uid, cu_idx);
            }
        }
    }

    let copper_count = copper_indices_by_pos.len() as u16;
    let first_copper_pos = copper_indices_by_pos.first().map(|(p, _)| *p);
    let last_copper_pos = copper_indices_by_pos.last().map(|(p, _)| *p);

    // Track per-side 1-based indices for SolderMask and Silkscreen.
    let mut top_mask_idx: u8 = 0;
    let mut bot_mask_idx: u8 = 0;
    let mut top_silk_idx: u8 = 0;
    let mut bot_silk_idx: u8 = 0;

    // Pass 2: Assign LayerRole to every matrix row.
    for (pos, layer) in layers.iter_mut().enumerate() {
        if !layer.context.is_board() {
            layer.role = Some(LayerRole::Drawing(DrawingKind::Other));
            continue;
        }

        let role = match &layer.layer_type {
            MatrixLayerType::Signal | MatrixLayerType::PowerGround | MatrixLayerType::Mixed => {
                let cu_idx = copper_by_name
                    .get(&layer.name.to_ascii_lowercase())
                    .copied()
                    .unwrap_or(1);
                let side = if cu_idx == 1 {
                    CopperSide::Top
                } else if cu_idx == copper_count && copper_count > 1 {
                    CopperSide::Bottom
                } else {
                    CopperSide::Inner
                };
                let kind = match layer.layer_type {
                    MatrixLayerType::Signal => Some(CopperKind::Signal),
                    MatrixLayerType::PowerGround => Some(CopperKind::Plane),
                    MatrixLayerType::Mixed => Some(CopperKind::Mixed),
                    _ => None,
                };
                Some(LayerRole::Copper {
                    index: cu_idx,
                    side,
                    kind,
                })
            }
            MatrixLayerType::SolderMask => {
                let side = infer_side(
                    layer,
                    pos,
                    first_copper_pos,
                    last_copper_pos,
                    copper_count,
                    &copper_by_uid,
                );
                let index = match side {
                    Side::Top => {
                        top_mask_idx = top_mask_idx.saturating_add(1);
                        top_mask_idx
                    }
                    Side::Bottom => {
                        bot_mask_idx = bot_mask_idx.saturating_add(1);
                        bot_mask_idx
                    }
                };
                Some(LayerRole::SolderMask { side, index })
            }
            MatrixLayerType::SolderPaste => {
                let side = infer_side(
                    layer,
                    pos,
                    first_copper_pos,
                    last_copper_pos,
                    copper_count,
                    &copper_by_uid,
                );
                Some(LayerRole::Paste { side })
            }
            MatrixLayerType::SilkScreen => {
                let side = infer_side(
                    layer,
                    pos,
                    first_copper_pos,
                    last_copper_pos,
                    copper_count,
                    &copper_by_uid,
                );
                let index = match side {
                    Side::Top => {
                        top_silk_idx = top_silk_idx.saturating_add(1);
                        top_silk_idx
                    }
                    Side::Bottom => {
                        bot_silk_idx = bot_silk_idx.saturating_add(1);
                        bot_silk_idx
                    }
                };
                Some(LayerRole::Silkscreen { side, index })
            }
            MatrixLayerType::Component => {
                let side = infer_side(
                    layer,
                    pos,
                    first_copper_pos,
                    last_copper_pos,
                    copper_count,
                    &copper_by_uid,
                );
                let layer_index = match side {
                    Side::Top => 1,
                    Side::Bottom => copper_count.max(1),
                };
                Some(LayerRole::Component { side, layer_index })
            }
            MatrixLayerType::Drill => {
                let span = resolve_drill_span(
                    layer,
                    copper_count,
                    &copper_by_name,
                    &pos_by_name,
                    &copper_indices_by_pos,
                );
                let is_backdrill = matches!(span, LayerSpan::Backdrill { .. });
                let plated = !is_backdrill && !name_suggests_non_plated(&layer.name);
                Some(LayerRole::Drill {
                    plated,
                    mixed_plating: false,
                    span,
                    kind: DrillLayerKind::Drill,
                })
            }
            MatrixLayerType::Rout => {
                let span = resolve_drill_span(
                    layer,
                    copper_count,
                    &copper_by_name,
                    &pos_by_name,
                    &copper_indices_by_pos,
                );
                Some(LayerRole::Drill {
                    plated: false,
                    mixed_plating: false,
                    span,
                    kind: DrillLayerKind::Rout,
                })
            }
            MatrixLayerType::Dielectric => None,
            MatrixLayerType::Document
            | MatrixLayerType::Mask
            | MatrixLayerType::ConductivePaste
            | MatrixLayerType::Other(_) => Some(LayerRole::Drawing(DrawingKind::Other)),
        };

        layer.role = role;
    }

    copper_count
}

fn infer_side(
    layer: &MatrixLayer,
    pos: usize,
    first_copper_pos: Option<usize>,
    last_copper_pos: Option<usize>,
    copper_count: u16,
    copper_by_uid: &HashMap<u64, u16>,
) -> Side {
    // 1. Explicit ODB++ REF UID pointing to top or bottom copper.
    if let Some(ref_uid) = layer.ref_id
        && let Some(&cu_idx) = copper_by_uid.get(&ref_uid)
    {
        if cu_idx == 1 {
            return Side::Top;
        }
        if cu_idx == copper_count && copper_count > 1 {
            return Side::Bottom;
        }
    }

    // 2. Physical stackup position relative to the copper stack.
    if let (Some(first), Some(last)) = (first_copper_pos, last_copper_pos) {
        if pos < first {
            return Side::Top;
        }
        if pos > last {
            return Side::Bottom;
        }
    }

    // 3. Name-based fallback (important for single-copper boards or inner coverlays).
    if let Some(side) = infer_side_from_name(&layer.name) {
        return side;
    }

    // 4. Nearest copper edge fallback.
    if let (Some(first), Some(last)) = (first_copper_pos, last_copper_pos) {
        if pos.abs_diff(first) <= pos.abs_diff(last) {
            return Side::Top;
        }
        return Side::Bottom;
    }

    Side::Top
}

fn infer_side_from_name(name: &str) -> Option<Side> {
    let lower = name.to_ascii_lowercase();
    let has_top = lower.contains("top")
        || lower.contains("front")
        || matches!(
            lower.as_str(),
            "sst" | "smt" | "spt" | "gtl" | "gto" | "gts" | "gtp" | "comp_+_top"
        )
        || lower.ends_with("_t")
        || lower.ends_with("-t");
    let has_bot = lower.contains("bot")
        || lower.contains("back")
        || matches!(
            lower.as_str(),
            "ssb" | "smb" | "spb" | "gbl" | "gbo" | "gbs" | "gbp" | "comp_+_bot"
        )
        || lower.ends_with("_b")
        || lower.ends_with("-b");

    match (has_top, has_bot) {
        (true, false) => Some(Side::Top),
        (false, true) => Some(Side::Bottom),
        _ => None,
    }
}

fn name_suggests_non_plated(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.contains("npth")
        || lower.contains("non_plated")
        || lower.contains("non-plated")
        || lower.contains("nonplated")
        || lower.contains("unplated")
}

fn resolve_drill_span(
    layer: &MatrixLayer,
    copper_count: u16,
    copper_by_name: &HashMap<String, u16>,
    pos_by_name: &HashMap<String, usize>,
    copper_indices_by_pos: &[(usize, u16)],
) -> LayerSpan {
    let is_backdrill = layer
        .add_type
        .as_deref()
        .is_some_and(|s| s.eq_ignore_ascii_case("BACKDRILL"));

    if copper_count <= 1 {
        return LayerSpan::ThroughHole;
    }

    let start_cu = layer.start_name.as_deref().and_then(|n| {
        resolve_endpoint_to_copper(n, true, copper_by_name, pos_by_name, copper_indices_by_pos)
    });
    let end_cu = layer.end_name.as_deref().and_then(|n| {
        resolve_endpoint_to_copper(n, false, copper_by_name, pos_by_name, copper_indices_by_pos)
    });

    let (from, to) = match (start_cu, end_cu) {
        (None, None) => return LayerSpan::ThroughHole,
        (Some(s), Some(e)) => (s.min(e), s.max(e)),
        (Some(s), None) => (s, copper_count),
        (None, Some(e)) => (1, e),
    };

    if is_backdrill {
        return LayerSpan::Backdrill { from, to };
    }

    if from <= 1 && to >= copper_count {
        LayerSpan::ThroughHole
    } else if from <= 1 || to >= copper_count {
        LayerSpan::Blind { from, to }
    } else {
        LayerSpan::Buried { from, to }
    }
}

/// Map a `START_NAME`/`END_NAME` matrix layer name to a 1-based copper layer index.
/// If the referenced layer is not itself copper (e.g. a top mask or dielectric),
/// clamp to the first copper layer at/below (for `is_start`) or at/above (for `!is_start`).
fn resolve_endpoint_to_copper(
    name: &str,
    is_start: bool,
    copper_by_name: &HashMap<String, u16>,
    pos_by_name: &HashMap<String, usize>,
    copper_indices_by_pos: &[(usize, u16)],
) -> Option<u16> {
    let lower = name.to_ascii_lowercase();
    if let Some(&cu) = copper_by_name.get(&lower) {
        return Some(cu);
    }
    let &pos = pos_by_name.get(&lower)?;
    if is_start {
        copper_indices_by_pos
            .iter()
            .find(|(cu_pos, _)| *cu_pos >= pos)
            .or_else(|| copper_indices_by_pos.last())
            .map(|(_, cu)| *cu)
    } else {
        copper_indices_by_pos
            .iter()
            .rev()
            .find(|(cu_pos, _)| *cu_pos <= pos)
            .or_else(|| copper_indices_by_pos.first())
            .map(|(_, cu)| *cu)
    }
}

fn parse_odb_color(val: &str) -> Option<[u8; 3]> {
    let trimmed = val.trim();
    if trimmed.len() != 6 || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let r: u32 = trimmed[0..2].parse().ok()?;
    let g: u32 = trimmed[2..4].parse().ok()?;
    let b: u32 = trimmed[4..6].parse().ok()?;
    if r == 0 && g == 0 && b == 0 {
        return None;
    }
    let scale = |pct: u32| ((pct.min(99) * 255 + 49) / 99) as u8;
    Some([scale(r), scale(g), scale(b)])
}

/// A `STEP-REPEAT` array instance inside `steps/<step>/stephdr`.
#[derive(Debug, Clone, PartialEq)]
pub struct StepRepeat {
    pub name: String,
    pub x_nm: i64,
    pub y_nm: i64,
    pub dx_nm: i64,
    pub dy_nm: i64,
    pub nx: u32,
    pub ny: u32,
    /// Rotation angle in degrees (ODB++ clockwise convention).
    pub angle_deg: f64,
    pub flip: bool,
    pub mirror: bool,
}

/// Parsed `steps/<step>/stephdr` metadata.
#[derive(Debug, Clone, PartialEq)]
pub struct StepHeader {
    pub units: OdbUnits,
    pub id: Option<u64>,
    pub x_datum_nm: i64,
    pub y_datum_nm: i64,
    pub x_origin_nm: i64,
    pub y_origin_nm: i64,
    pub top_active_nm: Option<i64>,
    pub bottom_active_nm: Option<i64>,
    pub left_active_nm: Option<i64>,
    pub right_active_nm: Option<i64>,
    pub step_repeats: Vec<StepRepeat>,
}

/// Parse `steps/<step>/stephdr`, falling back to `default_units` (from `misc/info`) when `UNITS=` is omitted.
pub fn parse_step_header(text: &str, default_units: OdbUnits) -> StepHeader {
    let doc = parse_structured(text);
    let units = doc
        .get_non_empty("UNITS")
        .and_then(OdbUnits::parse)
        .unwrap_or(default_units);

    let coord = |key: &str| -> Option<i64> {
        doc.get_non_empty(key)
            .and_then(|s| s.parse::<f64>().ok())
            .map(|v| units.coord_to_nm(v))
    };

    let mut step_repeats = Vec::new();
    for sec in doc.sections_named("STEP-REPEAT") {
        let Some(name) = sec.get_non_empty("NAME") else {
            continue;
        };
        let sec_coord = |key: &str| -> i64 {
            sec.get_non_empty(key)
                .and_then(|s| s.parse::<f64>().ok())
                .map(|v| units.coord_to_nm(v))
                .unwrap_or(0)
        };
        let nx = sec
            .get_non_empty("NX")
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(1)
            .max(1);
        let ny = sec
            .get_non_empty("NY")
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(1)
            .max(1);
        let angle_deg = sec
            .get_non_empty("ANGLE")
            .and_then(|s| s.parse::<f64>().ok())
            .unwrap_or(0.0);
        let flip = parse_yes_no(sec.get_non_empty("FLIP"));
        let mirror = parse_yes_no(sec.get_non_empty("MIRROR"));

        step_repeats.push(StepRepeat {
            name: name.to_string(),
            x_nm: sec_coord("X"),
            y_nm: sec_coord("Y"),
            dx_nm: sec_coord("DX"),
            dy_nm: sec_coord("DY"),
            nx,
            ny,
            angle_deg,
            flip,
            mirror,
        });
    }

    StepHeader {
        units,
        id: doc.get_non_empty("ID").and_then(|s| s.parse().ok()),
        x_datum_nm: coord("X_DATUM").unwrap_or(0),
        y_datum_nm: coord("Y_DATUM").unwrap_or(0),
        x_origin_nm: coord("X_ORIGIN").unwrap_or(0),
        y_origin_nm: coord("Y_ORIGIN").unwrap_or(0),
        top_active_nm: coord("TOP_ACTIVE"),
        bottom_active_nm: coord("BOTTOM_ACTIVE"),
        left_active_nm: coord("LEFT_ACTIVE"),
        right_active_nm: coord("RIGHT_ACTIVE"),
        step_repeats,
    }
}

fn parse_yes_no(val: Option<&str>) -> bool {
    matches!(
        val.map(|s| s.trim().to_ascii_uppercase()).as_deref(),
        Some("YES" | "Y" | "TRUE" | "1")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_misc_info_with_defaults() {
        let info = parse_misc_info(
            "\
UNITS=MM
PRODUCT_MODEL_NAME=demo_board
ODB_VERSION_MAJOR=8
ODB_VERSION_MINOR=1
ODB_SOURCE=KiCad 9.0
SAVE_APP=KiCad
",
        );
        assert_eq!(info.default_units(), OdbUnits::Mm);
        assert_eq!(info.product_model_name.as_deref(), Some("demo_board"));
        assert_eq!(info.odb_version_major, Some(8));
        assert_eq!(info.odb_version_minor, Some(1));
        assert_eq!(info.odb_source.as_deref(), Some("KiCad 9.0"));

        // Omitted UNITS defaults to Inch per ODB++ spec.
        let legacy = parse_misc_info("PRODUCT_MODEL_NAME=old_v6\n");
        assert_eq!(legacy.default_units(), OdbUnits::Inch);
    }

    #[test]
    fn resolves_4_layer_matrix_roles_polarities_and_drill_spans() {
        // Intentionally out-of-order ROW numbers to verify sorting by ROW.
        let matrix_text = "\
STEP {
    COL=2
    NAME=panel
}
STEP {
    COL=1
    NAME=pcb
}
LAYER {
    ROW=10
    CONTEXT=BOARD
    TYPE=SIGNAL
    NAME=bot
    POLARITY=POSITIVE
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
    TYPE=SOLDER_PASTE
    NAME=spt
    POLARITY=POSITIVE
}
LAYER {
    ROW=3
    CONTEXT=BOARD
    TYPE=SILK_SCREEN
    NAME=sst
    POLARITY=POSITIVE
}
LAYER {
    ROW=4
    CONTEXT=BOARD
    TYPE=SOLDER_MASK
    NAME=smt
    POLARITY=POSITIVE
}
LAYER {
    ROW=5
    CONTEXT=BOARD
    TYPE=SIGNAL
    NAME=top
    POLARITY=POSITIVE
}
LAYER {
    ROW=6
    CONTEXT=BOARD
    TYPE=DIELECTRIC
    NAME=core1
    POLARITY=POSITIVE
    DIELECTRIC_TYPE=CORE
}
LAYER {
    ROW=7
    CONTEXT=BOARD
    TYPE=POWER_GROUND
    NAME=gnd
    POLARITY=NEGATIVE
}
LAYER {
    ROW=8
    CONTEXT=BOARD
    TYPE=MIXED
    NAME=pwr
    POLARITY=POSITIVE
}
LAYER {
    ROW=11
    CONTEXT=BOARD
    TYPE=SOLDER_MASK
    NAME=smb
    POLARITY=POSITIVE
}
LAYER {
    ROW=12
    CONTEXT=BOARD
    TYPE=DRILL
    NAME=drill_pth
    POLARITY=POSITIVE
    START_NAME=top
    END_NAME=bot
}
LAYER {
    ROW=13
    CONTEXT=BOARD
    TYPE=DRILL
    NAME=blind_1_2
    POLARITY=POSITIVE
    START_NAME=top
    END_NAME=gnd
}
LAYER {
    ROW=14
    CONTEXT=BOARD
    TYPE=DRILL
    NAME=buried_2_3
    POLARITY=POSITIVE
    START_NAME=gnd
    END_NAME=pwr
}
LAYER {
    ROW=15
    CONTEXT=BOARD
    TYPE=DRILL
    NAME=backdrill_4_2
    POLARITY=POSITIVE
    START_NAME=gnd
    END_NAME=bot
    ADD_TYPE=BACKDRILL
}
LAYER {
    ROW=16
    CONTEXT=BOARD
    TYPE=ROUT
    NAME=rout
    POLARITY=POSITIVE
}
LAYER {
    ROW=17
    CONTEXT=MISC
    TYPE=DOCUMENT
    NAME=fab_notes
    POLARITY=POSITIVE
}
";

        let m = parse_matrix(matrix_text);
        assert_eq!(m.steps.len(), 2);
        assert_eq!(m.steps[0].name, "pcb");
        assert_eq!(m.steps[1].name, "panel");
        assert_eq!(m.copper_count, 4);

        assert_eq!(
            m.layer_by_name("comp_+_top").unwrap().role,
            Some(LayerRole::Component {
                side: Side::Top,
                layer_index: 1
            })
        );
        assert_eq!(
            m.layer_by_name("spt").unwrap().role,
            Some(LayerRole::Paste { side: Side::Top })
        );
        assert_eq!(
            m.layer_by_name("sst").unwrap().role,
            Some(LayerRole::Silkscreen {
                side: Side::Top,
                index: 1
            })
        );
        assert_eq!(
            m.layer_by_name("smt").unwrap().role,
            Some(LayerRole::SolderMask {
                side: Side::Top,
                index: 1
            })
        );
        assert_eq!(
            m.layer_by_name("smt").unwrap().polarity,
            FilePolarity::Negative
        );
        assert_eq!(
            m.layer_by_name("top").unwrap().role,
            Some(LayerRole::Copper {
                index: 1,
                side: CopperSide::Top,
                kind: Some(CopperKind::Signal)
            })
        );
        assert_eq!(
            m.layer_by_name("top").unwrap().polarity,
            FilePolarity::Positive
        );
        assert_eq!(m.layer_by_name("core1").unwrap().role, None);

        let gnd = m.layer_by_name("gnd").unwrap();
        assert_eq!(gnd.polarity, FilePolarity::Negative);
        assert_eq!(
            gnd.role,
            Some(LayerRole::Copper {
                index: 2,
                side: CopperSide::Inner,
                kind: Some(CopperKind::Plane)
            })
        );

        assert_eq!(
            m.layer_by_name("pwr").unwrap().role,
            Some(LayerRole::Copper {
                index: 3,
                side: CopperSide::Inner,
                kind: Some(CopperKind::Mixed)
            })
        );
        assert_eq!(
            m.layer_by_name("bot").unwrap().role,
            Some(LayerRole::Copper {
                index: 4,
                side: CopperSide::Bottom,
                kind: Some(CopperKind::Signal)
            })
        );
        assert_eq!(
            m.layer_by_name("smb").unwrap().role,
            Some(LayerRole::SolderMask {
                side: Side::Bottom,
                index: 1
            })
        );
        assert_eq!(
            m.layer_by_name("smb").unwrap().polarity,
            FilePolarity::Negative
        );
        assert_eq!(
            m.layer_by_name("drill_pth").unwrap().role,
            Some(LayerRole::Drill {
                plated: true,
                mixed_plating: false,
                span: LayerSpan::ThroughHole,
                kind: DrillLayerKind::Drill
            })
        );
        assert_eq!(
            m.layer_by_name("blind_1_2").unwrap().role,
            Some(LayerRole::Drill {
                plated: true,
                mixed_plating: false,
                span: LayerSpan::Blind { from: 1, to: 2 },
                kind: DrillLayerKind::Drill
            })
        );
        assert_eq!(
            m.layer_by_name("buried_2_3").unwrap().role,
            Some(LayerRole::Drill {
                plated: true,
                mixed_plating: false,
                span: LayerSpan::Buried { from: 2, to: 3 },
                kind: DrillLayerKind::Drill
            })
        );
        assert_eq!(
            m.layer_by_name("backdrill_4_2").unwrap().role,
            Some(LayerRole::Drill {
                plated: false,
                mixed_plating: false,
                span: LayerSpan::Backdrill { from: 2, to: 4 },
                kind: DrillLayerKind::Drill
            })
        );
        assert_eq!(
            m.layer_by_name("rout").unwrap().role,
            Some(LayerRole::Drill {
                plated: false,
                mixed_plating: false,
                span: LayerSpan::ThroughHole,
                kind: DrillLayerKind::Rout
            })
        );
        assert_eq!(
            m.layer_by_name("fab_notes").unwrap().role,
            Some(LayerRole::Drawing(DrawingKind::Other))
        );
    }

    #[test]
    fn parses_step_header_and_step_repeat_in_inches_and_mm() {
        let hdr_text = "\
UNITS=INCH
X_DATUM=0.5
Y_DATUM=1.0
X_ORIGIN=0.25
Y_ORIGIN=0
STEP-REPEAT {
    NAME=1UP
    X=1.5
    Y=2.0
    DX=1.0
    DY=2.0
    NX=3
    NY=2
    ANGLE=90
    FLIP=NO
    MIRROR=YES
}
TOP_ACTIVE=0.5
";
        let hdr = parse_step_header(hdr_text, OdbUnits::Mm);
        assert_eq!(hdr.units, OdbUnits::Inch);
        assert_eq!(hdr.x_datum_nm, 12_700_000);
        assert_eq!(hdr.y_datum_nm, 25_400_000);
        assert_eq!(hdr.x_origin_nm, 6_350_000);
        assert_eq!(hdr.top_active_nm, Some(12_700_000));
        assert_eq!(hdr.step_repeats.len(), 1);
        let sr = &hdr.step_repeats[0];
        assert_eq!(sr.name, "1UP");
        assert_eq!(sr.x_nm, 38_100_000);
        assert_eq!(sr.y_nm, 50_800_000);
        assert_eq!(sr.dx_nm, 25_400_000);
        assert_eq!(sr.dy_nm, 50_800_000);
        assert_eq!(sr.nx, 3);
        assert_eq!(sr.ny, 2);
        assert_eq!(sr.angle_deg, 90.0);
        assert!(!sr.flip);
        assert!(sr.mirror);
    }

    #[test]
    fn normalizes_solder_mask_polarity_to_gerber_x2_semantics() {
        let matrix_text = "\
STEP {
    COL=1
    NAME=pcb
}
LAYER {
    ROW=1
    CONTEXT=BOARD
    TYPE=SOLDER_PASTE
    NAME=spt
    POLARITY=POSITIVE
}
LAYER {
    ROW=2
    CONTEXT=BOARD
    TYPE=SILK_SCREEN
    NAME=sst
    POLARITY=POSITIVE
}
LAYER {
    ROW=3
    CONTEXT=BOARD
    TYPE=SOLDER_MASK
    NAME=smt_pos
    POLARITY=POSITIVE
}
LAYER {
    ROW=4
    CONTEXT=BOARD
    TYPE=SOLDER_MASK
    NAME=smt_default
}
LAYER {
    ROW=5
    CONTEXT=BOARD
    TYPE=SIGNAL
    NAME=top
    POLARITY=POSITIVE
}
LAYER {
    ROW=6
    CONTEXT=BOARD
    TYPE=POWER_GROUND
    NAME=gnd
    POLARITY=NEGATIVE
}
LAYER {
    ROW=7
    CONTEXT=BOARD
    TYPE=SOLDER_MASK
    NAME=smb_neg
    POLARITY=NEGATIVE
}
";
        let m = parse_matrix(matrix_text);

        // ODB++ SOLDER_MASK POLARITY=POSITIVE (or omitted) -> openings -> FilePolarity::Negative
        assert_eq!(
            m.layer_by_name("smt_pos").unwrap().polarity,
            FilePolarity::Negative
        );
        assert_eq!(
            m.layer_by_name("smt_default").unwrap().polarity,
            FilePolarity::Negative
        );
        // ODB++ SOLDER_MASK POLARITY=NEGATIVE -> resist film -> FilePolarity::Positive
        assert_eq!(
            m.layer_by_name("smb_neg").unwrap().polarity,
            FilePolarity::Positive
        );

        // Non-solder-mask layers preserve ODB++ polarity directly
        assert_eq!(
            m.layer_by_name("top").unwrap().polarity,
            FilePolarity::Positive
        );
        assert_eq!(
            m.layer_by_name("spt").unwrap().polarity,
            FilePolarity::Positive
        );
        assert_eq!(
            m.layer_by_name("sst").unwrap().polarity,
            FilePolarity::Positive
        );
        assert_eq!(
            m.layer_by_name("gnd").unwrap().polarity,
            FilePolarity::Negative
        );
    }
}
