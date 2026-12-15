//! CPU tessellation + GPU upload of a single highlighted [`pcb_ir::PhysicalNet`] for CAM X-Ray mode.
//!
//! Built on demand when the highlighted net changes; the normal layer passes are dimmed by
//! [`NET_HIGHLIGHT_DIM_FACTOR`] and this net is drawn on top at full opacity.

use lyon_tessellation::FillTessellator;
use pcb_ir::{PhysicalNetId, PhysicalNetlist, PointNm};
use wgpu::util::DeviceExt;

use crate::mesh::{MeshVertex, tessellate_polygons};

/// Opacity multiplier applied to all normal CAM X-Ray layers while a net is highlighted.
pub const NET_HIGHLIGHT_DIM_FACTOR: f32 = 0.18;
/// Alpha used for highlighted copper on layers the user has hidden.
pub const NET_HIGHLIGHT_HIDDEN_ALPHA: f32 = 0.30;
/// Bright accent (linear RGB) used for plated via / PTH bridges.
pub const NET_HIGHLIGHT_VIA_ACCENT: [f32; 3] = [1.0, 0.96, 0.62];

/// Contiguous index range for one copper layer's islands (or all bridges).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NetHighlightGroup {
    /// Board layer index (`None` for the plated bridge group).
    pub layer_idx: Option<usize>,
    pub index_start: u32,
    pub index_count: u32,
}

/// CPU-side tessellated geometry for one physical net (board-origin rebased `f32` nm).
#[derive(Debug, Clone, Default)]
pub struct NetHighlightMesh {
    pub vertices: Vec<MeshVertex>,
    pub indices: Vec<u32>,
    /// Copper island groups sorted by ascending `layer_idx`, followed by the bridge group.
    pub groups: Vec<NetHighlightGroup>,
}

impl NetHighlightMesh {
    /// Tessellate `net_id`'s copper islands (grouped by `layer_idx`) and plated bridges.
    pub fn build(netlist: &PhysicalNetlist, net_id: PhysicalNetId, origin_nm: PointNm) -> Self {
        let mut out = Self::default();
        let Some(net) = netlist.nets.get(net_id.0 as usize) else {
            return out;
        };
        let mut tess = FillTessellator::new();

        let mut islands: Vec<&pcb_ir::CopperIsland> = net
            .island_indices
            .iter()
            .filter_map(|&i| netlist.islands.get(i as usize))
            .collect();
        islands.sort_by_key(|isl| isl.layer_idx);

        let mut i = 0;
        while i < islands.len() {
            let layer_idx = islands[i].layer_idx;
            let index_start = out.indices.len() as u32;
            while i < islands.len() && islands[i].layer_idx == layer_idx {
                tessellate_polygons(
                    &mut tess,
                    std::slice::from_ref(&islands[i].polygon),
                    origin_nm,
                    &mut out.vertices,
                    &mut out.indices,
                );
                i += 1;
            }
            out.push_group(Some(layer_idx), index_start);
        }

        let index_start = out.indices.len() as u32;
        for b in net
            .bridge_indices
            .iter()
            .filter_map(|&i| netlist.bridges.get(i as usize))
        {
            tessellate_polygons(
                &mut tess,
                std::slice::from_ref(&b.polygon),
                origin_nm,
                &mut out.vertices,
                &mut out.indices,
            );
        }
        out.push_group(None, index_start);
        out
    }

    fn push_group(&mut self, layer_idx: Option<usize>, index_start: u32) {
        let index_count = self.indices.len() as u32 - index_start;
        if index_count > 0 {
            self.groups.push(NetHighlightGroup {
                layer_idx,
                index_start,
                index_count,
            });
        }
    }
}

/// Uploaded GPU buffers for the currently highlighted physical net.
pub struct NetHighlightGpuData {
    pub net_id: PhysicalNetId,
    pub vertex_buffer: wgpu::Buffer,
    pub index_buffer: wgpu::Buffer,
    pub groups: Vec<NetHighlightGroup>,
    /// Bumped on every rebuild so cached frames are invalidated.
    pub generation: u64,
}

impl NetHighlightGpuData {
    /// Upload `mesh`; returns `None` when the net has no drawable geometry.
    pub fn upload(
        device: &wgpu::Device,
        net_id: PhysicalNetId,
        mesh: &NetHighlightMesh,
        generation: u64,
    ) -> Option<Self> {
        if mesh.indices.is_empty() {
            return None;
        }
        let vertex_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("pcb_net_highlight_vertices"),
            contents: bytemuck::cast_slice(&mesh.vertices),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let index_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("pcb_net_highlight_indices"),
            contents: bytemuck::cast_slice(&mesh.indices),
            usage: wgpu::BufferUsages::INDEX,
        });
        Some(Self {
            net_id,
            vertex_buffer,
            index_buffer,
            groups: mesh.groups.clone(),
            generation,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pcb_ir::{BBoxNm, CopperIsland, PhysicalNet, PolygonNm, ViaBridge};

    fn square(x: i64, y: i64, s: i64) -> PolygonNm {
        PolygonNm {
            outer: vec![
                PointNm { x, y },
                PointNm { x: x + s, y },
                PointNm { x: x + s, y: y + s },
                PointNm { x, y: y + s },
            ],
            holes: Vec::new(),
        }
    }

    fn island(layer_idx: usize, poly: PolygonNm) -> CopperIsland {
        CopperIsland {
            layer_idx,
            copper_layer_index: layer_idx as u16 + 1,
            bbox: BBoxNm::new(poly.outer[0], poly.outer[2]),
            polygon: poly,
            source_primitives: vec![0],
        }
    }

    #[test]
    fn groups_islands_by_layer_then_bridges() {
        let netlist = PhysicalNetlist {
            nets: vec![PhysicalNet {
                id: PhysicalNetId(0),
                resolved_name: None,
                island_indices: vec![0, 1, 2],
                bridge_indices: vec![0],
                copper_layers: vec![1, 2],
                routed_layers: vec![1, 2],
                bbox: None,
            }],
            islands: vec![
                island(1, square(0, 0, 1000)),
                island(0, square(0, 0, 1000)),
                island(1, square(5000, 0, 1000)),
            ],
            bridges: vec![ViaBridge {
                layer_idx: 2,
                prim_idx: 0,
                center_nm: PointNm { x: 500, y: 500 },
                diameter_nm: 300,
                is_slot: false,
                effective_span: (1, 2),
                polygon: square(350, 350, 300),
            }],
            island_to_net: vec![PhysicalNetId(0); 3],
            bridge_to_net: vec![Some(PhysicalNetId(0))],
            touch_tolerance_nm: 1000,
        };
        let mesh = NetHighlightMesh::build(&netlist, PhysicalNetId(0), PointNm { x: 0, y: 0 });
        let layers: Vec<_> = mesh.groups.iter().map(|g| g.layer_idx).collect();
        assert_eq!(layers, vec![Some(0), Some(1), None]);
        assert_eq!(mesh.groups[0].index_count, 6);
        assert_eq!(mesh.groups[1].index_count, 12);
        assert_eq!(mesh.groups[2].index_count, 6);
        let total: u32 = mesh.groups.iter().map(|g| g.index_count).sum();
        assert_eq!(total as usize, mesh.indices.len());

        let empty = NetHighlightMesh::build(&netlist, PhysicalNetId(7), PointNm { x: 0, y: 0 });
        assert!(empty.groups.is_empty());
    }
}
