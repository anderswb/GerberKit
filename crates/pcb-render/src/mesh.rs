//! CPU geometry preparation, tessellation, and GPU batch data structures (rebased to `board_origin_nm`).

use bytemuck::{Pod, Zeroable};
use lyon_tessellation::geom::point;
use lyon_tessellation::path::Path;
use lyon_tessellation::{
    BuffersBuilder, FillOptions, FillRule, FillTessellator, FillVertex, VertexBuffers,
};
use pcb_geom::{
    RENDER_ARC_TOL_NM, boolean_diff_polygons, linearize_contour, normalize_region_contours,
    simplify_ring,
};
use pcb_ir::{
    ApertureDef, ApertureShape, ApertureTransform, BlockDef, BlockId, BoardProfile, CapStyle,
    ContourSegment, Layer, MirrorMode, PointNm, Polarity, PolygonNm, Primitive, PrimitiveKind,
};
use rayon::prelude::*;

/// SDF primitive kind tags shared with `sdf.wgsl`.
pub const SDF_CIRCLE: u32 = 0;
pub const SDF_RECT: u32 = 1;
pub const SDF_OBROUND: u32 = 2;
pub const SDF_POLYGON: u32 = 3;
pub const SDF_CAPSULE: u32 = 4;
pub const SDF_ARC: u32 = 5;

/// Flag bits in `SdfInstance::flags`.
pub const FLAG_COSMETIC_HAIRLINE: u32 = 1 << 1;

/// Vertex in local or board-origin-rebased `f32` nanometers for triangulated regions/macros.
#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
pub struct MeshVertex {
    pub pos: [f32; 2],
}

/// Per-instance 2D affine transform for triangulated meshes (regions & `%AM%` macros).
#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
pub struct MeshInstance {
    /// Column 0 of 2x2 linear matrix.
    pub m0: [f32; 2],
    /// Column 1 of 2x2 linear matrix.
    pub m1: [f32; 2],
    /// Translation in local or board-rebased `f32` nm.
    pub translate: [f32; 2],
}

impl MeshInstance {
    pub const IDENTITY: Self = Self {
        m0: [1.0, 0.0],
        m1: [0.0, 1.0],
        translate: [0.0, 0.0],
    };
}

/// GPU instance record for the instanced analytic SDF pipeline.
#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
pub struct SdfInstance {
    /// Primitive kind tag (`0`=circle, `1`=rect, `2`=obround, `3`=polygon, `4`=capsule, `5`=arc).
    pub kind: u32,
    /// Flags (bit 1: cosmetic 0-width hairline).
    pub flags: u32,
    /// Primary position / start point / arc center (rebased or block-local `f32` nm).
    pub p0: [f32; 2],
    /// Secondary point / end point / `[radius, half_w]` for arc / `[vertices, 0]` for polygon.
    pub p1: [f32; 2],
    /// Shape parameters:
    /// - Circle: `[radius, 0, hole_radius, 0]`
    /// - Rect/Obround: `[half_w, half_h, hole_radius, rotation_rad]`
    /// - Polygon: `[outer_radius, 0, hole_radius, start_rot_rad]`
    /// - Capsule: `[half_w, 0, 0, 0]`
    /// - Arc: `[cos_mid, sin_mid, cos_half_sweep, sin_half_sweep]`
    pub params: [f32; 4],
}

/// Exact `f64` 2D similarity transform (`LS -> LM -> LR + offset`) for nested `%AB%`/`%SR%` composition.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Affine2D {
    /// Column 0 of linear 2x2 matrix (image of `(1, 0)`).
    pub m0: [f64; 2],
    /// Column 1 of linear 2x2 matrix (image of `(0, 1)`).
    pub m1: [f64; 2],
    /// Translation in world nanometers.
    pub t: [f64; 2],
    /// Positive uniform scale factor (for cosmetic hairline scaling).
    pub scale: f64,
}

impl Affine2D {
    pub const IDENTITY: Self = Self {
        m0: [1.0, 0.0],
        m1: [0.0, 1.0],
        t: [0.0, 0.0],
        scale: 1.0,
    };

    /// Build from Ucamco §4.9 `ApertureTransform` (`LS -> LM -> LR`) followed by translation `offset_nm`.
    pub fn from_aperture_transform(tf: ApertureTransform, offset_nm: PointNm) -> Self {
        let s = tf.scale_f64();
        let (sx, sy) = match tf.mirror {
            MirrorMode::None => (s, s),
            MirrorMode::X => (-s, s),
            MirrorMode::Y => (s, -s),
            MirrorMode::XY => (-s, -s),
        };
        let (sin, cos) = tf.rotation_radians().sin_cos();
        Self {
            m0: [sx * cos, sx * sin],
            m1: [-sy * sin, sy * cos],
            t: [offset_nm.x as f64, offset_nm.y as f64],
            scale: s.max(1e-9),
        }
    }

    #[inline]
    pub fn apply_linear(self, v: [f64; 2]) -> [f64; 2] {
        [
            self.m0[0] * v[0] + self.m1[0] * v[1],
            self.m0[1] * v[0] + self.m1[1] * v[1],
        ]
    }

    #[inline]
    pub fn apply_point(self, p: [f64; 2]) -> [f64; 2] {
        let lp = self.apply_linear(p);
        [lp[0] + self.t[0], lp[1] + self.t[1]]
    }

    /// Compose `self` (outer) after `inner`: `self ∘ inner`.
    pub fn compose(self, inner: Self) -> Self {
        Self {
            m0: self.apply_linear(inner.m0),
            m1: self.apply_linear(inner.m1),
            t: self.apply_point(inner.t),
            scale: (self.scale * inner.scale).max(1e-9),
        }
    }

    /// Convert to a `MeshInstance` rebased relative to `origin_nm`.
    pub fn to_mesh_instance(self, origin_nm: PointNm) -> MeshInstance {
        MeshInstance {
            m0: [self.m0[0] as f32, self.m0[1] as f32],
            m1: [self.m1[0] as f32, self.m1[1] as f32],
            translate: [
                (self.t[0] - origin_nm.x as f64) as f32,
                (self.t[1] - origin_nm.y as f64) as f32,
            ],
        }
    }

    /// Transform an axis-aligned local bounding box into a world-rebased AABB.
    pub fn transform_bounds_rebased(
        self,
        min: [f32; 2],
        max: [f32; 2],
        origin_nm: PointNm,
    ) -> ([f32; 2], [f32; 2]) {
        let corners = [
            [min[0] as f64, min[1] as f64],
            [max[0] as f64, min[1] as f64],
            [max[0] as f64, max[1] as f64],
            [min[0] as f64, max[1] as f64],
        ];
        let mut out_min = [f32::INFINITY; 2];
        let mut out_max = [f32::NEG_INFINITY; 2];
        for c in corners {
            let p = self.apply_point(c);
            let rx = (p[0] - origin_nm.x as f64) as f32;
            let ry = (p[1] - origin_nm.y as f64) as f32;
            out_min[0] = out_min[0].min(rx);
            out_min[1] = out_min[1].min(ry);
            out_max[0] = out_max[0].max(rx);
            out_max[1] = out_max[1].max(ry);
        }
        (out_min, out_max)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DrawRunKind {
    SdfInstances,
    TriangulatedMesh,
}

/// Contiguous painter's-order SDF draw batch sharing polarity.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DrawRun {
    pub kind: DrawRunKind,
    pub polarity: Polarity,
    pub start: u32,
    pub count: u32,
    pub bounds_min: [f32; 2],
    pub bounds_max: [f32; 2],
}

/// Ordered draw command inside a layer or `%AB%`/`%SR%` block.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DrawItem {
    SdfRun(DrawRun),
    MeshRun {
        polarity: Polarity,
        index_start: u32,
        index_count: u32,
        instance_start: u32,
        instance_count: u32,
        bounds_min: [f32; 2],
        bounds_max: [f32; 2],
    },
    BlockCall {
        block_id: BlockId,
        offset_nm: PointNm,
        transform: ApertureTransform,
        invert_polarity: bool,
    },
}

/// Pre-built draw command sequence and local bounds for either the top-level layer or a `BlockDef`.
#[derive(Debug, Default, Clone)]
pub struct BlockGpuData {
    pub items: Vec<DrawItem>,
    pub bounds: Option<([f32; 2], [f32; 2])>,
}

/// CPU-prepared GPU geometry batches for a single layer.
#[derive(Debug, Default)]
pub struct LayerGpuData {
    pub sdf_instances: Vec<SdfInstance>,
    pub mesh_vertices: Vec<MeshVertex>,
    pub mesh_indices: Vec<u32>,
    pub mesh_instances: Vec<MeshInstance>,
    pub top_level: BlockGpuData,
    pub blocks: Vec<BlockGpuData>,
}

/// CPU-prepared triangulated mesh for the reconstructed [`BoardProfile`] mask.
#[derive(Debug, Default)]
pub struct ProfileGpuData {
    pub vertices: Vec<MeshVertex>,
    pub indices: Vec<u32>,
    pub bounds: ([f32; 2], [f32; 2]),
}

const MORTON_CHUNK_SIZE: usize = 256;
const MAX_DIRECT_MESH_RUN_INDICES: u32 = 3072;

#[derive(Debug, Clone, Copy)]
struct MacroMeshSlice {
    index_start: u32,
    index_count: u32,
    local_bounds: ([f32; 2], [f32; 2]),
}

/// Build GPU geometry for all layers of a board in parallel via `rayon`.
pub fn build_all_layers_gpu_data(layers: &[Layer], board_origin_nm: PointNm) -> Vec<LayerGpuData> {
    layers
        .par_iter()
        .map(|layer| build_layer_gpu_data(layer, board_origin_nm))
        .collect()
}

/// Build CPU-side GPU geometry batches for a single [`Layer`].
pub fn build_layer_gpu_data(layer: &Layer, board_origin_nm: PointNm) -> LayerGpuData {
    let mut data = LayerGpuData {
        mesh_instances: vec![MeshInstance::IDENTITY],
        ..LayerGpuData::default()
    };

    let mut tess = FillTessellator::new();

    // 1. Pre-tessellate every unique `%AM%` macro aperture once in its local `(0, 0)` space.
    let macro_slices: Vec<Option<MacroMeshSlice>> = layer
        .apertures
        .iter()
        .map(|ap| {
            let ApertureShape::Macro(macro_geom) = &ap.shape else {
                return None;
            };
            if macro_geom.polygons.is_empty() {
                return None;
            }
            let index_start = data.mesh_indices.len() as u32;
            let bounds = tessellate_polygons(
                &mut tess,
                &macro_geom.polygons,
                PointNm::ZERO,
                &mut data.mesh_vertices,
                &mut data.mesh_indices,
            )?;
            let index_count = (data.mesh_indices.len() as u32).saturating_sub(index_start);
            if index_count == 0 {
                return None;
            }
            Some(MacroMeshSlice {
                index_start,
                index_count,
                local_bounds: bounds,
            })
        })
        .collect();

    let is_rs274d = matches!(
        layer.parse_stats,
        Some(pcb_ir::LayerParseStats::Gerber(ref s)) if s.is_rs274d
    );
    let cosmetic_zero = layer.role.uses_cosmetic_zero_width() || is_rs274d;

    // 2. Build each `%AB%`/`%SR%` block in its own local space (origin = `(0, 0)`).
    let mut blocks = Vec::with_capacity(layer.blocks.len());
    for block in &layer.blocks {
        let block_data = build_stream(
            &block.primitives,
            &layer.apertures,
            &macro_slices,
            PointNm::ZERO,
            cosmetic_zero,
            &mut tess,
            &mut data.sdf_instances,
            &mut data.mesh_vertices,
            &mut data.mesh_indices,
            &mut data.mesh_instances,
        );
        blocks.push(block_data);
    }
    data.blocks = blocks;

    // Resolve conservative local bounds for blocks that contain nested BlockCalls.
    propagate_block_bounds(&layer.blocks, &mut data.blocks);

    // 3. Build top-level primitives rebased to `board_origin_nm`.
    data.top_level = build_stream(
        &layer.primitives,
        &layer.apertures,
        &macro_slices,
        board_origin_nm,
        cosmetic_zero,
        &mut tess,
        &mut data.sdf_instances,
        &mut data.mesh_vertices,
        &mut data.mesh_indices,
        &mut data.mesh_instances,
    );

    // Fold top-level `%AB%`/`%SR%` BlockCall bounds into `top_level.bounds` so scissor rects cover them.
    for item in &data.top_level.items {
        if let DrawItem::BlockCall {
            block_id,
            offset_nm,
            transform,
            ..
        } = *item
            && let Some((bmin, bmax)) = data.blocks.get(block_id.0 as usize).and_then(|b| b.bounds)
        {
            let affine = Affine2D::from_aperture_transform(transform, offset_nm);
            let (wmin, wmax) = affine.transform_bounds_rebased(bmin, bmax, board_origin_nm);
            expand_opt_bounds(&mut data.top_level.bounds, wmin, wmax);
        }
    }

    data
}

/// Build the triangulated mask mesh for a closed [`BoardProfile`].
pub fn build_profile_gpu_data(
    profile: &BoardProfile,
    board_origin_nm: PointNm,
) -> Option<ProfileGpuData> {
    if !profile.is_closed || profile.outer.segments.is_empty() {
        return None;
    }

    let outer_pts = linearize_contour(&profile.outer, RENDER_ARC_TOL_NM);
    if outer_pts.len() < 3 {
        return None;
    }

    let mut polys = simplify_ring(&outer_pts).ok()?;
    if polys.is_empty() {
        return None;
    }

    if !profile.cutouts.is_empty() {
        let mut cutout_polys = Vec::new();
        for cutout in &profile.cutouts {
            let pts = linearize_contour(cutout, RENDER_ARC_TOL_NM);
            if pts.len() >= 3
                && let Ok(mut simplified) = simplify_ring(&pts)
            {
                cutout_polys.append(&mut simplified);
            }
        }
        if !cutout_polys.is_empty()
            && let Ok(diffed) = boolean_diff_polygons(&polys, &cutout_polys)
        {
            polys = diffed;
        }
    }

    let mut tess = FillTessellator::new();
    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    let bounds = tessellate_polygons(
        &mut tess,
        &polys,
        board_origin_nm,
        &mut vertices,
        &mut indices,
    )?;
    if indices.is_empty() {
        return None;
    }
    Some(ProfileGpuData {
        vertices,
        indices,
        bounds,
    })
}

#[allow(clippy::too_many_arguments)]
fn build_stream(
    primitives: &[Primitive],
    apertures: &[ApertureDef],
    macro_slices: &[Option<MacroMeshSlice>],
    origin_nm: PointNm,
    cosmetic_zero: bool,
    tess: &mut FillTessellator,
    sdf_instances: &mut Vec<SdfInstance>,
    mesh_vertices: &mut Vec<MeshVertex>,
    mesh_indices: &mut Vec<u32>,
    mesh_instances: &mut Vec<MeshInstance>,
) -> BlockGpuData {
    let mut items: Vec<DrawItem> = Vec::new();
    let mut stream_bounds: Option<([f32; 2], [f32; 2])> = None;

    for prim in primitives {
        match &prim.kind {
            PrimitiveKind::Flash {
                aperture_id,
                position,
                transform,
            } => {
                let Some(ap) = apertures.get(aperture_id.0 as usize) else {
                    continue;
                };
                match &ap.shape {
                    ApertureShape::Macro(_) => {
                        let Some(slice) = macro_slices.get(aperture_id.0 as usize).and_then(|s| *s)
                        else {
                            continue;
                        };
                        let affine = Affine2D::from_aperture_transform(*transform, *position);
                        let inst = affine.to_mesh_instance(origin_nm);
                        let inst_idx = mesh_instances.len() as u32;
                        mesh_instances.push(inst);
                        let (bmin, bmax) = affine.transform_bounds_rebased(
                            slice.local_bounds.0,
                            slice.local_bounds.1,
                            origin_nm,
                        );
                        expand_opt_bounds(&mut stream_bounds, bmin, bmax);
                        push_macro_mesh_run(
                            &mut items,
                            prim.polarity,
                            slice.index_start,
                            slice.index_count,
                            inst_idx,
                            bmin,
                            bmax,
                        );
                    }
                    _ => {
                        if let Some((inst, bmin, bmax)) = build_standard_flash_sdf(
                            &ap.shape,
                            *position,
                            *transform,
                            origin_nm,
                            cosmetic_zero,
                        ) {
                            let idx = sdf_instances.len() as u32;
                            sdf_instances.push(inst);
                            expand_opt_bounds(&mut stream_bounds, bmin, bmax);
                            push_sdf_run(&mut items, prim.polarity, idx, bmin, bmax);
                        }
                    }
                }
            }
            PrimitiveKind::TraceSegment {
                start,
                end,
                width_nm,
                cap_style,
            } => {
                if let Some((inst, bmin, bmax)) = build_trace_segment_sdf(
                    *start,
                    *end,
                    *width_nm,
                    *cap_style,
                    origin_nm,
                    cosmetic_zero,
                ) {
                    let idx = sdf_instances.len() as u32;
                    sdf_instances.push(inst);
                    expand_opt_bounds(&mut stream_bounds, bmin, bmax);
                    push_sdf_run(&mut items, prim.polarity, idx, bmin, bmax);
                }
            }
            PrimitiveKind::TraceArc {
                start,
                end,
                center,
                clockwise,
                full_circle,
                width_nm,
            } => {
                if let Some((inst, bmin, bmax)) = build_trace_arc_sdf(
                    *start,
                    *end,
                    *center,
                    *clockwise,
                    *full_circle,
                    *width_nm,
                    origin_nm,
                    cosmetic_zero,
                ) {
                    let idx = sdf_instances.len() as u32;
                    sdf_instances.push(inst);
                    expand_opt_bounds(&mut stream_bounds, bmin, bmax);
                    push_sdf_run(&mut items, prim.polarity, idx, bmin, bmax);
                }
            }
            PrimitiveKind::Region { contours } => {
                let Ok(polys) = normalize_region_contours(contours, RENDER_ARC_TOL_NM) else {
                    continue;
                };
                if polys.is_empty() {
                    continue;
                }
                let index_start = mesh_indices.len() as u32;
                let Some((bmin, bmax)) =
                    tessellate_polygons(tess, &polys, origin_nm, mesh_vertices, mesh_indices)
                else {
                    continue;
                };
                let index_count = (mesh_indices.len() as u32).saturating_sub(index_start);
                if index_count == 0 {
                    continue;
                }
                expand_opt_bounds(&mut stream_bounds, bmin, bmax);
                push_direct_mesh_run(
                    &mut items,
                    prim.polarity,
                    index_start,
                    index_count,
                    bmin,
                    bmax,
                );
            }
            PrimitiveKind::DrillHit {
                center,
                finished_diameter_nm,
                ..
            } => {
                if *finished_diameter_nm <= 0 {
                    continue;
                }
                let p = rebase_point(*center, origin_nm);
                let r = (*finished_diameter_nm as f64 * 0.5) as f32;
                let inst = SdfInstance {
                    kind: SDF_CIRCLE,
                    flags: 0,
                    p0: p,
                    p1: [0.0, 0.0],
                    params: [r, 0.0, 0.0, 0.0],
                };
                let bmin = [p[0] - r, p[1] - r];
                let bmax = [p[0] + r, p[1] + r];
                let idx = sdf_instances.len() as u32;
                sdf_instances.push(inst);
                expand_opt_bounds(&mut stream_bounds, bmin, bmax);
                push_sdf_run(&mut items, prim.polarity, idx, bmin, bmax);
            }
            PrimitiveKind::DrillSlot { path, width_nm, .. } => {
                if *width_nm <= 0 {
                    continue;
                }
                for seg in path {
                    let built = match *seg {
                        ContourSegment::Line { start, end } => build_trace_segment_sdf(
                            start,
                            end,
                            *width_nm,
                            CapStyle::Round,
                            origin_nm,
                            false,
                        ),
                        ContourSegment::Arc {
                            start,
                            end,
                            center,
                            clockwise,
                            full_circle,
                        } => build_trace_arc_sdf(
                            start,
                            end,
                            center,
                            clockwise,
                            full_circle,
                            *width_nm,
                            origin_nm,
                            false,
                        ),
                    };
                    if let Some((inst, bmin, bmax)) = built {
                        let idx = sdf_instances.len() as u32;
                        sdf_instances.push(inst);
                        expand_opt_bounds(&mut stream_bounds, bmin, bmax);
                        push_sdf_run(&mut items, prim.polarity, idx, bmin, bmax);
                    }
                }
            }
            PrimitiveKind::BlockInstance {
                block_id,
                offset,
                transform,
                invert_polarity,
            } => {
                items.push(DrawItem::BlockCall {
                    block_id: *block_id,
                    offset_nm: *offset,
                    transform: *transform,
                    invert_polarity: *invert_polarity,
                });
            }
        }
    }

    let items = chunk_items_spatially(items, macro_slices, sdf_instances, mesh_instances);

    BlockGpuData {
        items,
        bounds: stream_bounds,
    }
}

fn propagate_block_bounds(block_defs: &[BlockDef], blocks: &mut [BlockGpuData]) {
    // Fixed-point propagation for nested `%AB%` blocks (bounded by block count).
    let n = blocks.len();
    for _ in 0..n.min(16) {
        let mut changed = false;
        for i in 0..n {
            let calls: Vec<(BlockId, PointNm, ApertureTransform)> = blocks[i]
                .items
                .iter()
                .filter_map(|item| match *item {
                    DrawItem::BlockCall {
                        block_id,
                        offset_nm,
                        transform,
                        ..
                    } => Some((block_id, offset_nm, transform)),
                    _ => None,
                })
                .collect();
            for (child_id, offset, tf) in calls {
                let Some(child_bounds) = blocks.get(child_id.0 as usize).and_then(|b| b.bounds)
                else {
                    continue;
                };
                let affine = Affine2D::from_aperture_transform(tf, offset);
                let (cmin, cmax) =
                    affine.transform_bounds_rebased(child_bounds.0, child_bounds.1, PointNm::ZERO);
                let prev = blocks[i].bounds;
                expand_opt_bounds(&mut blocks[i].bounds, cmin, cmax);
                if blocks[i].bounds != prev {
                    changed = true;
                }
            }
            // Fallback to IR block bbox if still None
            if blocks[i].bounds.is_none()
                && let Some(bb) = block_defs.get(i).and_then(|d| d.bbox)
            {
                blocks[i].bounds = Some((
                    [bb.min.x as f32, bb.min.y as f32],
                    [bb.max.x as f32, bb.max.y as f32],
                ));
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
}

fn build_standard_flash_sdf(
    shape: &ApertureShape,
    position: PointNm,
    transform: ApertureTransform,
    origin_nm: PointNm,
    cosmetic_zero: bool,
) -> Option<(SdfInstance, [f32; 2], [f32; 2])> {
    let p0 = rebase_point(position, origin_nm);
    let s = transform.scale_f64();

    match *shape {
        ApertureShape::Circle {
            diameter_nm,
            hole_diameter_nm,
        } => {
            if diameter_nm <= 0 {
                if !cosmetic_zero {
                    return None;
                }
                let inst = SdfInstance {
                    kind: SDF_CIRCLE,
                    flags: FLAG_COSMETIC_HAIRLINE,
                    p0,
                    p1: [0.0, 0.0],
                    params: [0.0, 0.0, 0.0, 0.0],
                };
                return Some((inst, p0, p0));
            }
            let r = ((diameter_nm as f64) * 0.5 * s) as f32;
            let hole_r = hole_diameter_nm.map_or(0.0, |h| ((h.max(0) as f64) * 0.5 * s) as f32);
            let inst = SdfInstance {
                kind: SDF_CIRCLE,
                flags: 0,
                p0,
                p1: [0.0, 0.0],
                params: [r, 0.0, hole_r, 0.0],
            };
            Some((inst, [p0[0] - r, p0[1] - r], [p0[0] + r, p0[1] + r]))
        }
        ApertureShape::Rectangle {
            width_nm,
            height_nm,
            hole_diameter_nm,
        }
        | ApertureShape::Obround {
            width_nm,
            height_nm,
            hole_diameter_nm,
        } => {
            if width_nm <= 0 || height_nm <= 0 {
                return None;
            }
            let kind = if matches!(shape, ApertureShape::Rectangle { .. }) {
                SDF_RECT
            } else {
                SDF_OBROUND
            };
            let hw = ((width_nm as f64) * 0.5 * s) as f32;
            let hh = ((height_nm as f64) * 0.5 * s) as f32;
            let hole_r = hole_diameter_nm.map_or(0.0, |h| ((h.max(0) as f64) * 0.5 * s) as f32);
            let rot = transform.rotation_radians() as f32;
            let (sin, cos) = rot.sin_cos();
            let ex = hw * cos.abs() + hh * sin.abs();
            let ey = hw * sin.abs() + hh * cos.abs();
            let inst = SdfInstance {
                kind,
                flags: 0,
                p0,
                p1: [0.0, 0.0],
                params: [hw, hh, hole_r, rot],
            };
            Some((inst, [p0[0] - ex, p0[1] - ey], [p0[0] + ex, p0[1] + ey]))
        }
        ApertureShape::Polygon {
            outer_diameter_nm,
            vertices,
            rotation_udeg,
            hole_diameter_nm,
        } => {
            if outer_diameter_nm <= 0 || vertices < 3 {
                return None;
            }
            let r = ((outer_diameter_nm as f64) * 0.5 * s) as f32;
            let hole_r = hole_diameter_nm.map_or(0.0, |h| ((h.max(0) as f64) * 0.5 * s) as f32);

            // Apply Scale -> Mirror -> Rotate around (0, 0) to the polygon's starting vertex angle.
            let canon = transform.canonicalize();
            let poly_rot_rad = ((rotation_udeg as f64) / 1_000_000.0).to_radians();
            let tf_rot_rad = canon.rotation_radians();
            let final_rot = match canon.mirror {
                MirrorMode::None => poly_rot_rad + tf_rot_rad,
                MirrorMode::X => std::f64::consts::PI - poly_rot_rad + tf_rot_rad,
                _ => unreachable!("canonicalize only produces None or X"),
            } as f32;

            let inst = SdfInstance {
                kind: SDF_POLYGON,
                flags: 0,
                p0,
                p1: [vertices as f32, 0.0],
                params: [r, 0.0, hole_r, final_rot],
            };
            Some((inst, [p0[0] - r, p0[1] - r], [p0[0] + r, p0[1] + r]))
        }
        ApertureShape::Macro(_) => None,
    }
}

fn build_trace_segment_sdf(
    start: PointNm,
    end: PointNm,
    width_nm: i64,
    cap_style: CapStyle,
    origin_nm: PointNm,
    cosmetic_zero: bool,
) -> Option<(SdfInstance, [f32; 2], [f32; 2])> {
    let p0 = rebase_point(start, origin_nm);
    let p1 = rebase_point(end, origin_nm);

    if width_nm <= 0 {
        if !cosmetic_zero {
            return None;
        }
        let bmin = [p0[0].min(p1[0]), p0[1].min(p1[1])];
        let bmax = [p0[0].max(p1[0]), p0[1].max(p1[1])];
        let inst = SdfInstance {
            kind: SDF_CAPSULE,
            flags: FLAG_COSMETIC_HAIRLINE,
            p0,
            p1,
            params: [0.0, 0.0, 0.0, 0.0],
        };
        return Some((inst, bmin, bmax));
    }

    let hw = (width_nm as f64 * 0.5) as f32;
    match cap_style {
        CapStyle::Round => {
            let bmin = [p0[0].min(p1[0]) - hw, p0[1].min(p1[1]) - hw];
            let bmax = [p0[0].max(p1[0]) + hw, p0[1].max(p1[1]) + hw];
            let inst = SdfInstance {
                kind: SDF_CAPSULE,
                flags: 0,
                p0,
                p1,
                params: [hw, 0.0, 0.0, 0.0],
            };
            Some((inst, bmin, bmax))
        }
        CapStyle::Square => {
            let cx = 0.5 * (p0[0] + p1[0]);
            let cy = 0.5 * (p0[1] + p1[1]);
            let dx = (end.x - start.x) as f64;
            let dy = (end.y - start.y) as f64;
            let half_len = (dx.hypot(dy) * 0.5) as f32 + hw;
            let rot = dy.atan2(dx) as f32;
            let (sin, cos) = rot.sin_cos();
            let ex = half_len * cos.abs() + hw * sin.abs();
            let ey = half_len * sin.abs() + hw * cos.abs();
            let inst = SdfInstance {
                kind: SDF_RECT,
                flags: 0,
                p0: [cx, cy],
                p1: [0.0, 0.0],
                params: [half_len, hw, 0.0, rot],
            };
            Some((inst, [cx - ex, cy - ey], [cx + ex, cy + ey]))
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn build_trace_arc_sdf(
    start: PointNm,
    end: PointNm,
    center: PointNm,
    clockwise: bool,
    full_circle: bool,
    width_nm: i64,
    origin_nm: PointNm,
    cosmetic_zero: bool,
) -> Option<(SdfInstance, [f32; 2], [f32; 2])> {
    let flags = if width_nm <= 0 {
        if !cosmetic_zero {
            return None;
        }
        FLAG_COSMETIC_HAIRLINE
    } else {
        0
    };
    let hw = (width_nm.max(0) as f64 * 0.5) as f32;

    // Valid G74 0° arc: render as a round cap at `start`.
    if !full_circle && start == end {
        let p = rebase_point(start, origin_nm);
        let inst = SdfInstance {
            kind: SDF_CIRCLE,
            flags,
            p0: p,
            p1: [0.0, 0.0],
            params: [hw, 0.0, 0.0, 0.0],
        };
        return Some((inst, [p[0] - hw, p[1] - hw], [p[0] + hw, p[1] + hw]));
    }

    let c = rebase_point(center, origin_nm);
    let r = (((start.x - center.x) as f64).hypot((start.y - center.y) as f64)) as f32;

    let (mid_ang, half_sweep) = if full_circle {
        (0.0_f64, std::f64::consts::PI)
    } else {
        let start_ang = ((start.y - center.y) as f64).atan2((start.x - center.x) as f64);
        let end_ang = ((end.y - center.y) as f64).atan2((end.x - center.x) as f64);
        let mut delta = end_ang - start_ang;
        if clockwise {
            if delta >= 0.0 {
                delta -= std::f64::consts::TAU;
            }
        } else if delta <= 0.0 {
            delta += std::f64::consts::TAU;
        }
        (
            start_ang + 0.5 * delta,
            (0.5 * delta.abs()).min(std::f64::consts::PI),
        )
    };

    let (sin_mid, cos_mid) = mid_ang.sin_cos();
    let (sin_hs, cos_hs) = half_sweep.sin_cos();
    let inst = SdfInstance {
        kind: SDF_ARC,
        flags,
        p0: c,
        p1: [r, hw],
        params: [cos_mid as f32, sin_mid as f32, cos_hs as f32, sin_hs as f32],
    };
    let (bmin, bmax) = sdf_instance_bounds(&inst);
    Some((inst, bmin, bmax))
}

pub(crate) fn tessellate_polygons(
    tess: &mut FillTessellator,
    polygons: &[PolygonNm],
    origin_nm: PointNm,
    vertices: &mut Vec<MeshVertex>,
    indices: &mut Vec<u32>,
) -> Option<([f32; 2], [f32; 2])> {
    let mut builder = Path::builder();
    let mut bmin = [f32::INFINITY; 2];
    let mut bmax = [f32::NEG_INFINITY; 2];
    let mut any_ring = false;

    for poly in polygons {
        if poly.outer.len() < 3 {
            continue;
        }
        any_ring = true;
        add_ring_to_path(&mut builder, &poly.outer, origin_nm, &mut bmin, &mut bmax);
        for hole in &poly.holes {
            if hole.len() >= 3 {
                add_ring_to_path(&mut builder, hole, origin_nm, &mut bmin, &mut bmax);
            }
        }
    }
    if !any_ring {
        return None;
    }

    let path = builder.build();
    let mut buffers: VertexBuffers<MeshVertex, u32> = VertexBuffers::new();
    let options = FillOptions::default().with_fill_rule(FillRule::EvenOdd);
    if tess
        .tessellate_path(
            &path,
            &options,
            &mut BuffersBuilder::new(&mut buffers, |v: FillVertex| MeshVertex {
                pos: [v.position().x, v.position().y],
            }),
        )
        .is_err()
    {
        return None;
    }

    if buffers.indices.is_empty() {
        return None;
    }

    let base_vertex = vertices.len() as u32;
    vertices.extend_from_slice(&buffers.vertices);
    indices.extend(buffers.indices.into_iter().map(|i| i + base_vertex));
    Some((bmin, bmax))
}

fn add_ring_to_path(
    builder: &mut lyon_tessellation::path::path::Builder,
    ring: &[PointNm],
    origin_nm: PointNm,
    bmin: &mut [f32; 2],
    bmax: &mut [f32; 2],
) {
    let first = rebase_point(ring[0], origin_nm);
    expand_bounds(bmin, bmax, first);
    builder.begin(point(first[0], first[1]));
    for &pt in &ring[1..] {
        let p = rebase_point(pt, origin_nm);
        expand_bounds(bmin, bmax, p);
        builder.line_to(point(p[0], p[1]));
    }
    builder.close();
}

#[inline]
fn rebase_point(p: PointNm, origin_nm: PointNm) -> [f32; 2] {
    [(p.x - origin_nm.x) as f32, (p.y - origin_nm.y) as f32]
}

#[inline]
fn expand_bounds(bmin: &mut [f32; 2], bmax: &mut [f32; 2], p: [f32; 2]) {
    bmin[0] = bmin[0].min(p[0]);
    bmin[1] = bmin[1].min(p[1]);
    bmax[0] = bmax[0].max(p[0]);
    bmax[1] = bmax[1].max(p[1]);
}

#[inline]
fn expand_opt_bounds(acc: &mut Option<([f32; 2], [f32; 2])>, bmin: [f32; 2], bmax: [f32; 2]) {
    match acc {
        Some((amin, amax)) => {
            amin[0] = amin[0].min(bmin[0]);
            amin[1] = amin[1].min(bmin[1]);
            amax[0] = amax[0].max(bmax[0]);
            amax[1] = amax[1].max(bmax[1]);
        }
        None => *acc = Some((bmin, bmax)),
    }
}

fn push_sdf_run(
    items: &mut Vec<DrawItem>,
    polarity: Polarity,
    idx: u32,
    bmin: [f32; 2],
    bmax: [f32; 2],
) {
    if let Some(DrawItem::SdfRun(run)) = items.last_mut()
        && run.polarity == polarity
        && run.start + run.count == idx
    {
        run.count += 1;
        run.bounds_min[0] = run.bounds_min[0].min(bmin[0]);
        run.bounds_min[1] = run.bounds_min[1].min(bmin[1]);
        run.bounds_max[0] = run.bounds_max[0].max(bmax[0]);
        run.bounds_max[1] = run.bounds_max[1].max(bmax[1]);
        return;
    }
    items.push(DrawItem::SdfRun(DrawRun {
        kind: DrawRunKind::SdfInstances,
        polarity,
        start: idx,
        count: 1,
        bounds_min: bmin,
        bounds_max: bmax,
    }));
}

#[inline]
fn aabb_area(min: [f32; 2], max: [f32; 2]) -> f64 {
    ((max[0] - min[0]).max(0.0) as f64) * ((max[1] - min[1]).max(0.0) as f64)
}

fn push_direct_mesh_run(
    items: &mut Vec<DrawItem>,
    polarity: Polarity,
    index_start: u32,
    index_count: u32,
    bmin: [f32; 2],
    bmax: [f32; 2],
) {
    if let Some(DrawItem::MeshRun {
        polarity: p,
        index_start: istart,
        index_count: icount,
        instance_start,
        instance_count,
        bounds_min,
        bounds_max,
    }) = items.last_mut()
        && *p == polarity
        && *instance_start == 0
        && *instance_count == 1
        && *istart + *icount == index_start
        && *icount + index_count <= MAX_DIRECT_MESH_RUN_INDICES
    {
        let merged_min = [bounds_min[0].min(bmin[0]), bounds_min[1].min(bmin[1])];
        let merged_max = [bounds_max[0].max(bmax[0]), bounds_max[1].max(bmax[1])];
        let sum_area = aabb_area(*bounds_min, *bounds_max) + aabb_area(bmin, bmax);
        let merged_area = aabb_area(merged_min, merged_max);
        if merged_area <= 2.0 * sum_area + 1.0 {
            *icount += index_count;
            *bounds_min = merged_min;
            *bounds_max = merged_max;
            return;
        }
    }
    items.push(DrawItem::MeshRun {
        polarity,
        index_start,
        index_count,
        instance_start: 0,
        instance_count: 1,
        bounds_min: bmin,
        bounds_max: bmax,
    });
}

fn push_macro_mesh_run(
    items: &mut Vec<DrawItem>,
    polarity: Polarity,
    index_start: u32,
    index_count: u32,
    instance_idx: u32,
    bmin: [f32; 2],
    bmax: [f32; 2],
) {
    if let Some(DrawItem::MeshRun {
        polarity: p,
        index_start: istart,
        index_count: icount,
        instance_start,
        instance_count,
        bounds_min,
        bounds_max,
    }) = items.last_mut()
        && *p == polarity
        && *istart == index_start
        && *icount == index_count
        && *instance_start + *instance_count == instance_idx
    {
        *instance_count += 1;
        bounds_min[0] = bounds_min[0].min(bmin[0]);
        bounds_min[1] = bounds_min[1].min(bmin[1]);
        bounds_max[0] = bounds_max[0].max(bmax[0]);
        bounds_max[1] = bounds_max[1].max(bmax[1]);
        return;
    }
    items.push(DrawItem::MeshRun {
        polarity,
        index_start,
        index_count,
        instance_start: instance_idx,
        instance_count: 1,
        bounds_min: bmin,
        bounds_max: bmax,
    });
}

#[inline]
fn part1by1(mut n: u32) -> u32 {
    n &= 0x0000_FFFF;
    n = (n | (n << 8)) & 0x00FF_00FF;
    n = (n | (n << 4)) & 0x0F0F_0F0F;
    n = (n | (n << 2)) & 0x3333_3333;
    n = (n | (n << 1)) & 0x5555_5555;
    n
}

#[inline]
fn morton_2d(x: u32, y: u32) -> u32 {
    part1by1(x) | (part1by1(y) << 1)
}

#[inline]
fn morton_key_in_bounds(cx: f32, cy: f32, bmin: [f32; 2], inv_span: [f32; 2]) -> u32 {
    let nx = (((cx - bmin[0]) * inv_span[0]).clamp(0.0, 1.0) * 65535.0) as u32;
    let ny = (((cy - bmin[1]) * inv_span[1]).clamp(0.0, 1.0) * 65535.0) as u32;
    morton_2d(nx, ny)
}

fn sdf_instance_bounds(inst: &SdfInstance) -> ([f32; 2], [f32; 2]) {
    let p0 = inst.p0;
    match inst.kind {
        SDF_CIRCLE | SDF_POLYGON => {
            let r = inst.params[0];
            ([p0[0] - r, p0[1] - r], [p0[0] + r, p0[1] + r])
        }
        SDF_RECT | SDF_OBROUND => {
            let hw = inst.params[0];
            let hh = inst.params[1];
            let (s, c) = inst.params[3].sin_cos();
            let ex = hw * c.abs() + hh * s.abs();
            let ey = hw * s.abs() + hh * c.abs();
            ([p0[0] - ex, p0[1] - ey], [p0[0] + ex, p0[1] + ey])
        }
        SDF_CAPSULE => {
            let p1 = inst.p1;
            let hw = inst.params[0];
            (
                [p0[0].min(p1[0]) - hw, p0[1].min(p1[1]) - hw],
                [p0[0].max(p1[0]) + hw, p0[1].max(p1[1]) + hw],
            )
        }
        SDF_ARC => {
            let r = inst.p1[0];
            let hw = inst.p1[1];
            let cos_mid = inst.params[0];
            let sin_mid = inst.params[1];
            let cos_hs = inst.params[2];
            let sin_hs = inst.params[3];
            let x_min = r * cos_hs - hw;
            let x_max = r + hw;
            let y_ext = if cos_hs < 0.0 { r } else { r * sin_hs } + hw;
            let corners = [
                [x_min, -y_ext],
                [x_max, -y_ext],
                [x_max, y_ext],
                [x_min, y_ext],
            ];
            let mut bmin = [f32::INFINITY; 2];
            let mut bmax = [f32::NEG_INFINITY; 2];
            for [lx, ly] in corners {
                let x = p0[0] + lx * cos_mid - ly * sin_mid;
                let y = p0[1] + lx * sin_mid + ly * cos_mid;
                bmin[0] = bmin[0].min(x);
                bmin[1] = bmin[1].min(y);
                bmax[0] = bmax[0].max(x);
                bmax[1] = bmax[1].max(y);
            }
            (bmin, bmax)
        }
        _ => (p0, p0),
    }
}

fn transform_mesh_instance_bounds(
    inst: &MeshInstance,
    local_min: [f32; 2],
    local_max: [f32; 2],
) -> ([f32; 2], [f32; 2]) {
    let corners = [
        [local_min[0], local_min[1]],
        [local_max[0], local_min[1]],
        [local_max[0], local_max[1]],
        [local_min[0], local_max[1]],
    ];
    let mut bmin = [f32::INFINITY; 2];
    let mut bmax = [f32::NEG_INFINITY; 2];
    for [cx, cy] in corners {
        let x = inst.m0[0] * cx + inst.m1[0] * cy + inst.translate[0];
        let y = inst.m0[1] * cx + inst.m1[1] * cy + inst.translate[1];
        bmin[0] = bmin[0].min(x);
        bmin[1] = bmin[1].min(y);
        bmax[0] = bmax[0].max(x);
        bmax[1] = bmax[1].max(y);
    }
    (bmin, bmax)
}

/// Spatially sort large same-polarity SDF and macro-instance runs by 2D Morton code
/// and split them into `MORTON_CHUNK_SIZE`-item chunks with tight bounds for frustum culling.
fn chunk_items_spatially(
    items: Vec<DrawItem>,
    macro_slices: &[Option<MacroMeshSlice>],
    sdf_instances: &mut [SdfInstance],
    mesh_instances: &mut [MeshInstance],
) -> Vec<DrawItem> {
    let mut out = Vec::with_capacity(items.len());

    for item in items {
        match item {
            DrawItem::SdfRun(run) if (run.count as usize) > MORTON_CHUNK_SIZE => {
                let start = run.start as usize;
                let count = run.count as usize;
                let slice = &mut sdf_instances[start..start + count];
                let inv_span = [
                    1.0 / (run.bounds_max[0] - run.bounds_min[0]).max(1e-6),
                    1.0 / (run.bounds_max[1] - run.bounds_min[1]).max(1e-6),
                ];

                let mut keyed: Vec<(u32, [f32; 2], [f32; 2], SdfInstance)> = slice
                    .iter()
                    .map(|&inst| {
                        let (bmin, bmax) = sdf_instance_bounds(&inst);
                        let cx = 0.5 * (bmin[0] + bmax[0]);
                        let cy = 0.5 * (bmin[1] + bmax[1]);
                        let key = morton_key_in_bounds(cx, cy, run.bounds_min, inv_span);
                        (key, bmin, bmax, inst)
                    })
                    .collect();
                keyed.sort_unstable_by_key(|entry| entry.0);

                for (dst, entry) in slice.iter_mut().zip(keyed.iter()) {
                    *dst = entry.3;
                }

                for (chunk_idx, chunk) in keyed.chunks(MORTON_CHUNK_SIZE).enumerate() {
                    let mut cmin = [f32::INFINITY; 2];
                    let mut cmax = [f32::NEG_INFINITY; 2];
                    for &(_, bmin, bmax, _) in chunk {
                        cmin[0] = cmin[0].min(bmin[0]);
                        cmin[1] = cmin[1].min(bmin[1]);
                        cmax[0] = cmax[0].max(bmax[0]);
                        cmax[1] = cmax[1].max(bmax[1]);
                    }
                    out.push(DrawItem::SdfRun(DrawRun {
                        kind: run.kind,
                        polarity: run.polarity,
                        start: run.start + (chunk_idx * MORTON_CHUNK_SIZE) as u32,
                        count: chunk.len() as u32,
                        bounds_min: cmin,
                        bounds_max: cmax,
                    }));
                }
            }
            DrawItem::MeshRun {
                polarity,
                index_start,
                index_count,
                instance_start,
                instance_count,
                bounds_min,
                bounds_max,
            } if instance_start > 0 && (instance_count as usize) > MORTON_CHUNK_SIZE => {
                let start = instance_start as usize;
                let count = instance_count as usize;
                let slice = &mut mesh_instances[start..start + count];
                let inv_span = [
                    1.0 / (bounds_max[0] - bounds_min[0]).max(1e-6),
                    1.0 / (bounds_max[1] - bounds_min[1]).max(1e-6),
                ];
                let local_bounds = macro_slices
                    .iter()
                    .flatten()
                    .find(|s| s.index_start == index_start && s.index_count == index_count)
                    .map(|s| s.local_bounds);

                let mut keyed: Vec<(u32, [f32; 2], [f32; 2], MeshInstance)> = slice
                    .iter()
                    .map(|&inst| {
                        let (bmin, bmax) = match local_bounds {
                            Some((lmin, lmax)) => transform_mesh_instance_bounds(&inst, lmin, lmax),
                            None => (inst.translate, inst.translate),
                        };
                        let key = morton_key_in_bounds(
                            inst.translate[0],
                            inst.translate[1],
                            bounds_min,
                            inv_span,
                        );
                        (key, bmin, bmax, inst)
                    })
                    .collect();
                keyed.sort_unstable_by_key(|entry| entry.0);

                for (dst, entry) in slice.iter_mut().zip(keyed.iter()) {
                    *dst = entry.3;
                }

                for (chunk_idx, chunk) in keyed.chunks(MORTON_CHUNK_SIZE).enumerate() {
                    let mut cmin = [f32::INFINITY; 2];
                    let mut cmax = [f32::NEG_INFINITY; 2];
                    for &(_, bmin, bmax, _) in chunk {
                        cmin[0] = cmin[0].min(bmin[0]);
                        cmin[1] = cmin[1].min(bmin[1]);
                        cmax[0] = cmax[0].max(bmax[0]);
                        cmax[1] = cmax[1].max(bmax[1]);
                    }
                    out.push(DrawItem::MeshRun {
                        polarity,
                        index_start,
                        index_count,
                        instance_start: instance_start + (chunk_idx * MORTON_CHUNK_SIZE) as u32,
                        instance_count: chunk.len() as u32,
                        bounds_min: cmin,
                        bounds_max: cmax,
                    });
                }
            }
            other => out.push(other),
        }
    }

    out
}
