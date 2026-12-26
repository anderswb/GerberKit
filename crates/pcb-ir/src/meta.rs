//! Deduplicated X2/X3 feature metadata records (`MetaTable`).

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use smallvec::SmallVec;

use crate::coords::PointNm;
use crate::intern::SymbolId;

/// Index into [`MetaTable`]. `0` always represents empty/no metadata.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct MetaId(pub u32);

impl MetaId {
    pub const NONE: Self = Self(0);

    #[inline]
    pub const fn is_none(self) -> bool {
        self.0 == 0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FeatureKind {
    Pad,
    Trace,
    Pour,
    Text,
    Drill,
    Slot,
    Outline,
    Component,
}

/// Gerber X2/X3 `%TA.AperFunction` semantics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AperFunction {
    SmdPadCuDef,
    SmdPadSmDef,
    ViaPad,
    ComponentPad,
    ThermalReliefPad,
    HeatsinkPad,
    CastellatedPad,
    FiducialPad,
    Conductor,
    NonConductor,
    EtchedComponent,
    AntiPad,
    Profile,
    ComponentDrill,
    ViaDrill,
    MechanicalDrill,
    Backdrill,
    ComponentMain,
    ComponentOutline,
    ComponentPin,
    Other(SymbolId),
}

/// Gerber X2 `%TO.N` net assignment semantics.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum NetRef {
    /// No `%TO.N` attribute was attached.
    #[default]
    Unassigned,
    /// Explicitly empty `%TO.N,*%` (not connected to any net).
    Unconnected,
    /// Reserved `%TO.N,N/C*%` (single-pad net).
    NoConnect,
    /// One or more logical net names (multiple entries represent net-ties / split objects).
    Nets(SmallVec<[SymbolId; 1]>),
}

/// Gerber X2/X3 `%TO.P,<refdes>,<pin>[,<function>]*%` pin reference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PinRef {
    pub component: SymbolId,
    pub pin: Option<SymbolId>,
    pub function: Option<SymbolId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MountType {
    Smd,
    ThroughHole,
    Pressfit,
    Other,
}

/// Gerber X3 component object metadata (`.CRot`, `.CMnt`, `.CMPN`, `.CVal`, `.CFtp`, `.CHgt`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct ComponentMeta {
    /// Component rotation in microdegrees CCW (`.CRot`).
    pub rotation_udeg: Option<i32>,
    /// Mount type (`.CMnt`).
    pub mount: Option<MountType>,
    /// Manufacturer part number (`.CMPN`).
    pub mpn: Option<SymbolId>,
    /// Component value (`.CVal`).
    pub value: Option<SymbolId>,
    /// Footprint name (`.CFtp`).
    pub footprint: Option<SymbolId>,
    /// Component height in nanometers (`.CHgt`).
    pub height_nm: Option<i64>,
    /// Reference point (e.g., Altium `Ref X/Y`), if distinct from centroid `Mid X/Y`.
    #[serde(default)]
    pub ref_pos_nm: Option<PointNm>,
    /// Pin-1 pad position (e.g., Altium `Pad X/Y`), drives body size & pin-1 indicator.
    #[serde(default)]
    pub pad_pos_nm: Option<PointNm>,
    /// Inferred or explicit component body `(width_nm, height_nm)` in local unrotated frame.
    #[serde(default)]
    pub body_size_nm: Option<(i64, i64)>,
}

/// Deduplicated metadata attached to primitives via [`MetaId`].
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct FeatureMeta {
    pub kind: Option<FeatureKind>,
    pub aper_function: Option<AperFunction>,
    /// `(+tol_nm, -tol_nm)` from `%TA.DrillTolerance` or Allegro drill comments.
    pub drill_tolerance: Option<(i64, i64)>,
    pub flash_text: Option<SymbolId>,
    pub nets: NetRef,
    pub component_ref: Option<SymbolId>,
    pub pin_ref: Option<PinRef>,
    pub component_meta: Option<Box<ComponentMeta>>,
    /// Active legacy RS-274X `%LN` level name interned via [`SymbolId`].
    #[serde(default)]
    pub level_name: Option<SymbolId>,
}

/// Board-level deduplicated table of [`FeatureMeta`] records.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MetaTable {
    entries: Vec<FeatureMeta>,
    #[serde(skip)]
    lookup: HashMap<FeatureMeta, MetaId>,
}

impl Default for MetaTable {
    fn default() -> Self {
        Self::new()
    }
}

impl MetaTable {
    pub fn new() -> Self {
        let empty = FeatureMeta::default();
        let mut lookup = HashMap::new();
        lookup.insert(empty.clone(), MetaId::NONE);
        Self {
            entries: vec![empty],
            lookup,
        }
    }

    /// Rebuild the deduplication index after deserialization (ensuring `MetaId::NONE` exists at index 0).
    pub fn rebuild_index(&mut self) {
        if self.entries.is_empty() {
            self.entries.push(FeatureMeta::default());
        }
        self.lookup.clear();
        for (i, entry) in self.entries.iter().enumerate() {
            if let Ok(idx) = u32::try_from(i) {
                self.lookup.entry(entry.clone()).or_insert(MetaId(idx));
            }
        }
    }

    pub fn insert(&mut self, meta: FeatureMeta) -> MetaId {
        if self.entries.is_empty() {
            self.rebuild_index();
        }
        if let Some(&id) = self.lookup.get(&meta) {
            return id;
        }
        let id = MetaId(
            u32::try_from(self.entries.len()).expect("meta table exceeded u32::MAX entries"),
        );
        self.entries.push(meta.clone());
        self.lookup.insert(meta, id);
        id
    }

    #[inline]
    pub fn get(&self, id: MetaId) -> &FeatureMeta {
        self.entries.get(id.0 as usize).unwrap_or(&self.entries[0])
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.entries.len() <= 1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn component_meta_new_fields_default_and_deduplicate() {
        let mut table = MetaTable::new();
        let cm = ComponentMeta {
            rotation_udeg: Some(90_000_000),
            ref_pos_nm: Some(PointNm::new(10_000_000, 20_000_000)),
            pad_pos_nm: Some(PointNm::new(9_250_000, 20_000_000)),
            body_size_nm: Some((1_500_000, 800_000)),
            ..ComponentMeta::default()
        };
        let fm = FeatureMeta {
            kind: Some(FeatureKind::Component),
            component_meta: Some(Box::new(cm.clone())),
            ..FeatureMeta::default()
        };
        let id1 = table.insert(fm.clone());
        let id2 = table.insert(fm);
        assert_eq!(id1, id2);
        let stored = table.get(id1).component_meta.as_deref().unwrap();
        assert_eq!(stored, &cm);
    }
}
