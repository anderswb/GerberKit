//! Format-agnostic extracted physical connectivity (copper islands, plated bridges, nets).
//!
//! Runtime artifact produced by `pcb-drc::netlist`; kept separate from [`crate::Board`]
//! so board/project serialization stays unchanged.

use serde::{Deserialize, Serialize};

use crate::{BBoxNm, PointNm, PolygonNm};

/// Stable 0-based index into [`PhysicalNetlist::nets`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct PhysicalNetId(pub u32);

/// One connected copper polygon island on a single copper layer after polarity
/// resolution and NPTH subtraction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CopperIsland {
    pub layer_idx: usize,
    /// 1-based copper layer index (`LayerRole::Copper { index, .. }`).
    pub copper_layer_index: u16,
    pub polygon: PolygonNm,
    pub bbox: BBoxNm,
    /// Source `prim_idx` dark copper primitives (on `layer_idx`) contributing to this island.
    pub source_primitives: Vec<u32>,
}

/// Plated drill hit or slot that bridges copper layers across its effective span.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViaBridge {
    pub layer_idx: usize,
    pub prim_idx: u32,
    pub center_nm: PointNm,
    pub diameter_nm: i64,
    pub is_slot: bool,
    /// Effective 1-based `(from_copper, to_copper)` plated span after backdrill trimming.
    pub effective_span: (u16, u16),
    /// Exact flattened geometry (circle or slot) for GPU highlight rendering.
    pub polygon: PolygonNm,
}

/// One electrically connected physical net across copper layers and plated drills.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhysicalNet {
    pub id: PhysicalNetId,
    /// Display name resolved from IPC-D-356 or Gerber X2 (`%TO.N`), or `None` (`"Net #N"`).
    pub resolved_name: Option<String>,
    /// Indices into [`PhysicalNetlist::islands`].
    pub island_indices: Vec<u32>,
    /// Indices into [`PhysicalNetlist::bridges`].
    pub bridge_indices: Vec<u32>,
    /// Sorted, deduplicated 1-based copper layer indices touched by this net.
    pub copper_layers: Vec<u16>,
    /// Sorted, deduplicated 1-based copper layers carrying active copper (traces, pours,
    /// SMD/component pads, outer THT pins), excluding pass-through-only via pad layers.
    #[serde(default)]
    pub routed_layers: Vec<u16>,
    pub bbox: Option<BBoxNm>,
}

/// Complete extracted physical connectivity graph for a [`crate::Board`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhysicalNetlist {
    pub nets: Vec<PhysicalNet>,
    pub islands: Vec<CopperIsland>,
    pub bridges: Vec<ViaBridge>,
    /// Parallel to `islands`: maps `island_idx -> PhysicalNetId`.
    pub island_to_net: Vec<PhysicalNetId>,
    /// Parallel to `bridges`: maps `bridge_idx -> Option<PhysicalNetId>`.
    pub bridge_to_net: Vec<Option<PhysicalNetId>>,
    /// Extraction tolerance used (in nanometers).
    pub touch_tolerance_nm: i64,
}

impl PhysicalNetlist {
    /// Net containing source primitive `prim_idx` on `layer_idx` (copper island source or
    /// plated bridge). Returns the first match when a primitive spans multiple islands.
    pub fn net_for_primitive(&self, layer_idx: usize, prim_idx: u32) -> Option<PhysicalNetId> {
        self.islands
            .iter()
            .zip(&self.island_to_net)
            .find(|(isl, _)| {
                isl.layer_idx == layer_idx && isl.source_primitives.contains(&prim_idx)
            })
            .map(|(_, &net)| net)
            .or_else(|| {
                self.bridges
                    .iter()
                    .zip(&self.bridge_to_net)
                    .find(|(b, _)| b.layer_idx == layer_idx && b.prim_idx == prim_idx)
                    .and_then(|(_, &net)| net)
            })
    }

    /// Net whose copper island (or plated bridge) on `layer_idx` contains `point_nm`.
    pub fn net_at_point(&self, layer_idx: usize, point_nm: PointNm) -> Option<PhysicalNetId> {
        self.islands
            .iter()
            .zip(&self.island_to_net)
            .find(|(isl, _)| {
                isl.layer_idx == layer_idx
                    && isl.bbox.contains_point(point_nm)
                    && polygon_contains(&isl.polygon, point_nm)
            })
            .map(|(_, &net)| net)
            .or_else(|| {
                self.bridges
                    .iter()
                    .zip(&self.bridge_to_net)
                    .find(|(b, _)| {
                        b.layer_idx == layer_idx && polygon_contains(&b.polygon, point_nm)
                    })
                    .and_then(|(_, &net)| net)
            })
    }

    /// Net at `point_nm` on copper layer `layer_idx` (1-based `copper_layer_index`).
    ///
    /// Checks copper islands on `layer_idx` first, then falls back to plated bridges whose
    /// effective span covers `copper_layer_index` (bridges live on drill layers, so
    /// [`Self::net_at_point`] cannot match them for copper-layer queries).
    pub fn net_at_copper_layer(
        &self,
        layer_idx: usize,
        copper_layer_index: u16,
        point_nm: PointNm,
    ) -> Option<PhysicalNetId> {
        self.islands
            .iter()
            .zip(&self.island_to_net)
            .find(|(isl, _)| {
                isl.layer_idx == layer_idx
                    && isl.bbox.contains_point(point_nm)
                    && polygon_contains(&isl.polygon, point_nm)
            })
            .map(|(_, &net)| net)
            .or_else(|| {
                self.bridges
                    .iter()
                    .zip(&self.bridge_to_net)
                    .find(|(b, _)| {
                        let (from, to) = b.effective_span;
                        from <= copper_layer_index
                            && copper_layer_index <= to
                            && polygon_contains(&b.polygon, point_nm)
                    })
                    .and_then(|(_, &net)| net)
            })
    }
}

fn polygon_contains(poly: &PolygonNm, p: PointNm) -> bool {
    ring_contains(&poly.outer, p) && !poly.holes.iter().any(|h| ring_contains(h, p))
}

/// Even-odd crossing test using exact `i128` arithmetic.
fn ring_contains(ring: &[PointNm], p: PointNm) -> bool {
    let n = ring.len();
    if n < 3 {
        return false;
    }
    let mut inside = false;
    let mut j = n - 1;
    for i in 0..n {
        let (a, b) = (ring[i], ring[j]);
        if (a.y > p.y) != (b.y > p.y) {
            // x-intersection test: p.x < a.x + (p.y - a.y) * (b.x - a.x) / (b.y - a.y)
            let lhs = i128::from(p.x - a.x) * i128::from(b.y - a.y);
            let rhs = i128::from(p.y - a.y) * i128::from(b.x - a.x);
            if (b.y > a.y && lhs < rhs) || (b.y < a.y && lhs > rhs) {
                inside = !inside;
            }
        }
        j = i;
    }
    inside
}
