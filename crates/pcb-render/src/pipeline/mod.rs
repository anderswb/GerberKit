//! Single-pass reverse-order `Stencil8` renderer (`1x` interactive / `4x` MSAA settled) and cached `Rgba8Unorm` blitter.

use std::mem::size_of;

use bytemuck::{Pod, Zeroable};
use pcb_ir::{Board, FilePolarity, PhysicalNetId, PhysicalNetlist, PointNm, Polarity};

use crate::camera::Camera2D;
use crate::diff::{DiffRenderItem, DiffStyle, DiffStyleUniform};
use crate::mesh::{
    Affine2D, LayerGpuData, MeshInstance, MeshVertex, ProfileGpuData, SdfInstance,
    build_all_layers_gpu_data, build_layer_gpu_data, build_profile_gpu_data,
};
use crate::net_highlight::{NetHighlightGpuData, NetHighlightMesh};
use crate::realistic::{RealisticMaterialUniform, RealisticStyle, RenderMode};

mod cam_pass;
mod diff_pass;
mod init;
mod realistic_pass;
mod resources;

pub(in crate::pipeline) use resources::{create_block_tf_bg, upload_layer_gpu, upload_profile_gpu};

const MSAA_SAMPLE_COUNT: u32 = 4;
const MAX_BLOCK_RECURSION_DEPTH: usize = 32;
const STENCIL_PROFILE_BIT: u32 = 0x80;
const STENCIL_LAYER_MASK: u32 = 0x7F;
const MAX_LAYER_SLOT: u32 = 127;

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct CameraUniform {
    center_nm: [f32; 2],
    inv_half_extent_nm: [f32; 2],
    nm_per_pixel: f32,
    _pad: [f32; 3],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct DrawTransformUniform {
    m0: [f32; 2],
    m1: [f32; 2],
    translate: [f32; 2],
    inv_scale: f32,
    _pad: f32,
    color_premul: [f32; 4],
}

impl DrawTransformUniform {
    const IDENTITY: Self = Self {
        m0: [1.0, 0.0],
        m1: [0.0, 1.0],
        translate: [0.0, 0.0],
        inv_scale: 1.0,
        _pad: 0.0,
        color_premul: [0.0, 0.0, 0.0, 0.0],
    };

    #[inline]
    fn identity_with_color(color_premul: [f32; 4]) -> Self {
        Self {
            color_premul,
            ..Self::IDENTITY
        }
    }

    #[inline]
    fn from_affine_rebased(affine: Affine2D, origin_nm: PointNm, color_premul: [f32; 4]) -> Self {
        Self {
            m0: [affine.m0[0] as f32, affine.m0[1] as f32],
            m1: [affine.m1[0] as f32, affine.m1[1] as f32],
            translate: [
                (affine.t[0] - origin_nm.x as f64) as f32,
                (affine.t[1] - origin_nm.y as f64) as f32,
            ],
            inv_scale: (1.0 / affine.scale.max(1e-9)) as f32,
            _pad: 0.0,
            color_premul,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct VisibleLayerKey {
    layer_idx: usize,
    color_rgb: [u8; 3],
    opacity_bits: u32,
    render_mask_film: bool,
    inverted: bool,
    image_polarity: Polarity,
    file_polarity: FilePolarity,
}

#[derive(Debug, Clone, PartialEq)]
struct RenderKey {
    camera: Camera2D,
    viewport_size: (u32, u32),
    board_origin_nm: PointNm,
    has_profile: bool,
    msaa: bool,
    render_mode: RenderMode,
    visible_layers: Vec<VisibleLayerKey>,
    /// `(generation, per-layer state)` of the active net highlight, if any. Per-layer state is
    /// `None` for visible layers and `Some(rgb)` for hidden layers (whose highlight color is
    /// not otherwise captured by `visible_layers`).
    net_highlight: Option<(u64, Vec<Option<[u8; 3]>>)>,
}

struct FrameTargets {
    _msaa_color: wgpu::Texture,
    msaa_color_view: wgpu::TextureView,
    _msaa_stencil: wgpu::Texture,
    msaa_stencil_view: wgpu::TextureView,
    _stencil_1x: wgpu::Texture,
    stencil_1x_view: wgpu::TextureView,
    _resolved_color: wgpu::Texture,
    resolved_color_view: wgpu::TextureView,
    blit_bind_group: wgpu::BindGroup,
    _diff_accum_color: wgpu::Texture,
    diff_accum_view: wgpu::TextureView,
    diff_accum_blit_bind_group: wgpu::BindGroup,
    size: (u32, u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DiffBlitMode {
    DirectDiffShader,
    AccumBlit,
}

struct StencilPipelines {
    profile_stamp: wgpu::RenderPipeline,
    outside_profile_lock: wgpu::RenderPipeline,
    fullscreen_paint: wgpu::RenderPipeline,
    fullscreen_add: wgpu::RenderPipeline,
    stencil_reset: wgpu::RenderPipeline,
    sdf_paint: wgpu::RenderPipeline,
    sdf_add: wgpu::RenderPipeline,
    sdf_mask: wgpu::RenderPipeline,
    mesh_paint: wgpu::RenderPipeline,
    mesh_add: wgpu::RenderPipeline,
    mesh_mask: wgpu::RenderPipeline,
}

struct LayerGpuResources {
    data: LayerGpuData,
    sdf_buffer: Option<wgpu::Buffer>,
    mesh_vertex_buffer: Option<wgpu::Buffer>,
    mesh_index_buffer: Option<wgpu::Buffer>,
    mesh_instance_buffer: Option<wgpu::Buffer>,
}

struct ProfileGpuResources {
    vertex_buffer: wgpu::Buffer,
    index_buffer: wgpu::Buffer,
    index_count: u32,
    bounds: ([f32; 2], [f32; 2]),
}

/// Recorded draw op emitted in reverse painter's order for a single visible layer.
enum RecordedOp {
    Sdf {
        polarity: Polarity,
        tf_offset: u32,
        start: u32,
        count: u32,
    },
    Mesh {
        polarity: Polarity,
        tf_offset: u32,
        index_start: u32,
        index_count: u32,
        instance_start: u32,
        instance_count: u32,
    },
}

struct PreparedLayerPlan {
    layer_idx: usize,
    layer_tf_offset: u32,
    clip_to_profile: bool,
    effective_invert: bool,
    scissor: (u32, u32, u32, u32),
    ops: Vec<RecordedOp>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActivePipeline {
    ProfileStamp,
    OutsideProfileLock,
    FullscreenPaint,
    FullscreenAdd,
    StencilReset,
    SdfPaint,
    SdfAdd,
    SdfMask,
    MeshPaint,
    MeshAdd,
    MeshMask,
}

/// Persistent `wgpu` renderer state implementing Single-Pass Reverse-Order Stencil `4x` MSAA.
pub struct BoardRenderer {
    pub viewport_size: (u32, u32),
    target_format: wgpu::TextureFormat,
    uniform_align: u32,

    // Single-pass Stencil8 pipelines (4x MSAA settled/golden + 1x interactive pan/zoom)
    pipelines_4x: StencilPipelines,
    pipelines_1x: StencilPipelines,

    // Final 1x fullscreen blit into swapchain/headless target_format (X-Ray, Realistic 2D & Diff)
    blit_pipeline: wgpu::RenderPipeline,
    realistic_blit_pipeline: wgpu::RenderPipeline,
    diff_blit_pipeline: wgpu::RenderPipeline,
    diff_accum_pipeline: wgpu::RenderPipeline,
    diff_ref_accum_pipeline: wgpu::RenderPipeline,

    // Shared bind group layouts
    block_tf_bgl: wgpu::BindGroupLayout,
    blit_bgl: wgpu::BindGroupLayout,

    // Camera uniform
    camera_buffer: wgpu::Buffer,
    camera_bind_group: wgpu::BindGroup,

    // Realistic 2D PCB material uniform
    realistic_mat_buffer: wgpu::Buffer,
    realistic_mat_bind_group: wgpu::BindGroup,

    // Diff style uniforms (Overlay/Direct + DiffOnly for race-free multi-pair compositing)
    diff_style_overlay_buffer: wgpu::Buffer,
    diff_style_overlay_bind_group: wgpu::BindGroup,
    diff_style_only_buffer: wgpu::Buffer,
    diff_style_only_bind_group: wgpu::BindGroup,
    last_render_mode: RenderMode,
    last_diff_blit_mode: DiffBlitMode,

    // Dynamic uniform buffer for DrawTransformUniform
    block_tf_buffer: wgpu::Buffer,
    block_tf_capacity: u64,
    block_tf_bind_group: wgpu::BindGroup,

    // Viewport-sized textures (msaa_color, msaa_stencil, stencil_1x, resolved_color, diff_accum)
    targets: Option<FrameTargets>,
    rendered_key: Option<RenderKey>,
    diff_rendered_key: Option<diff_pass::DiffRenderKey>,
    has_rendered_content: bool,

    // Primary board-specific resources (also Old / Rev A in Diff mode)
    board_origin_nm: PointNm,
    layers: Vec<LayerGpuResources>,
    profile_gpu: Option<ProfileGpuResources>,

    // Secondary board-specific resources (New / Rev B in Diff mode)
    diff_board_origin_nm: PointNm,
    diff_layers: Vec<LayerGpuResources>,
    diff_profile_gpu: Option<ProfileGpuResources>,
    identity_mesh_instance_buffer: wgpu::Buffer,

    // Single highlighted physical net (CAM X-Ray only)
    net_highlight: Option<NetHighlightGpuData>,
    net_highlight_gen: u64,
}

impl BoardRenderer {
    pub fn target_format(&self) -> wgpu::TextureFormat {
        self.target_format
    }

    /// Build GPU geometry for all layers in parallel via `rayon` and upload static buffers.
    pub fn sync_board(&mut self, device: &wgpu::Device, board: &Board) {
        self.board_origin_nm = board.board_origin_nm;
        let all_data = build_all_layers_gpu_data(&board.layers, board.board_origin_nm);
        self.layers = all_data
            .into_iter()
            .map(|data| upload_layer_gpu(device, data))
            .collect();

        self.profile_gpu = board
            .profile
            .as_ref()
            .and_then(|p| build_profile_gpu_data(p, board.board_origin_nm))
            .map(|pg| upload_profile_gpu(device, &pg));
        self.net_highlight = None;
        self.rendered_key = None;
        self.diff_rendered_key = None;
    }

    /// Highlight one physical net in CAM X-Ray mode (dims all other copper), or clear with `None`.
    ///
    /// Tessellates only the selected net's islands and plated bridges; call again after
    /// [`Self::sync_board`] since a board resync drops the highlight geometry.
    pub fn set_highlighted_physical_net(
        &mut self,
        device: &wgpu::Device,
        board: &Board,
        net: Option<(&PhysicalNetlist, PhysicalNetId)>,
    ) {
        self.net_highlight = net.and_then(|(netlist, id)| {
            self.net_highlight_gen += 1;
            let mesh = NetHighlightMesh::build(netlist, id, board.board_origin_nm);
            NetHighlightGpuData::upload(device, id, &mesh, self.net_highlight_gen)
        });
        self.rendered_key = None;
    }

    /// Currently highlighted physical net, if any.
    pub fn highlighted_physical_net(&self) -> Option<PhysicalNetId> {
        self.net_highlight.as_ref().map(|h| h.net_id)
    }

    /// Build GPU geometry for the secondary (New / Rev B) board used in Diff Mode.
    pub fn sync_diff_board(&mut self, device: &wgpu::Device, board: &Board) {
        self.diff_board_origin_nm = board.board_origin_nm;
        let all_data = build_all_layers_gpu_data(&board.layers, board.board_origin_nm);
        self.diff_layers = all_data
            .into_iter()
            .map(|data| upload_layer_gpu(device, data))
            .collect();

        self.diff_profile_gpu = board
            .profile
            .as_ref()
            .and_then(|p| build_profile_gpu_data(p, board.board_origin_nm))
            .map(|pg| upload_profile_gpu(device, &pg));
        self.diff_rendered_key = None;
    }

    /// Release GPU resources for the secondary (New / Rev B) diff board.
    pub fn clear_diff_board(&mut self) {
        self.diff_layers.clear();
        self.diff_profile_gpu = None;
        self.diff_board_origin_nm = PointNm::ZERO;
        self.diff_rendered_key = None;
    }

    /// Re-upload a single layer (e.g. after live Excellon format override) without rebuilding others.
    pub fn sync_layer(&mut self, device: &wgpu::Device, board: &Board, layer_index: usize) {
        let Some(layer) = board.layers.get(layer_index) else {
            return;
        };
        let data = build_layer_gpu_data(layer, self.board_origin_nm);
        let res = upload_layer_gpu(device, data);
        if layer_index < self.layers.len() {
            self.layers[layer_index] = res;
        }
        self.rendered_key = None;
    }

    /// Update viewport dimensions; lazily reallocates the 3 frame targets on the next render.
    pub fn resize(&mut self, width: u32, height: u32) {
        let new_size = (width.max(1), height.max(1));
        if self.viewport_size != new_size {
            self.viewport_size = new_size;
            self.rendered_key = None;
        }
    }

    /// Blit the cached resolved `4x` MSAA RGBA texture into an active `wgpu::RenderPass`.
    pub fn composite_into_pass(&self, pass: &mut wgpu::RenderPass<'_>) {
        if !self.has_rendered_content {
            return;
        }
        let Some(targets) = self.targets.as_ref() else {
            return;
        };
        match self.last_render_mode {
            RenderMode::CamXRay => {
                pass.set_pipeline(&self.blit_pipeline);
                pass.set_bind_group(0, &targets.blit_bind_group, &[]);
                pass.draw(0..3, 0..1);
            }
            RenderMode::Realistic2D => {
                pass.set_pipeline(&self.realistic_blit_pipeline);
                pass.set_bind_group(0, &targets.blit_bind_group, &[]);
                pass.set_bind_group(1, &self.realistic_mat_bind_group, &[]);
                pass.draw(0..3, 0..1);
            }
            RenderMode::Diff => match self.last_diff_blit_mode {
                DiffBlitMode::DirectDiffShader => {
                    pass.set_pipeline(&self.diff_blit_pipeline);
                    pass.set_bind_group(0, &targets.blit_bind_group, &[]);
                    pass.set_bind_group(1, &self.diff_style_overlay_bind_group, &[]);
                    pass.draw(0..3, 0..1);
                }
                DiffBlitMode::AccumBlit => {
                    pass.set_pipeline(&self.blit_pipeline);
                    pass.set_bind_group(0, &targets.diff_accum_blit_bind_group, &[]);
                    pass.draw(0..3, 0..1);
                }
            },
        }
    }

    /// Prepare a Diff Mode frame and blit into `target_view` (used by headless golden tests).
    #[allow(clippy::too_many_arguments)]
    pub fn render_diff_to_view(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        target_view: &wgpu::TextureView,
        clear_color: wgpu::Color,
        camera: &Camera2D,
        board_old: &Board,
        board_new: &Board,
        alignment_nm: PointNm,
        items: &[DiffRenderItem],
        style: DiffStyle,
    ) {
        self.prepare_diff_frame(
            device,
            queue,
            encoder,
            camera,
            board_old,
            board_new,
            alignment_nm,
            items,
            style,
            true,
        );
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("pcb_diff_final_blit_pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(clear_color),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        self.composite_into_pass(&mut pass);
    }

    /// Convenience method: prepare the frame and blit into `target_view` in one call.
    #[allow(clippy::too_many_arguments)]
    pub fn render_to_view(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        target_view: &wgpu::TextureView,
        clear_color: wgpu::Color,
        camera: &Camera2D,
        board: &Board,
    ) {
        self.render_to_view_with_mode(
            device,
            queue,
            encoder,
            target_view,
            clear_color,
            camera,
            board,
            RenderMode::CamXRay,
            RealisticStyle::default(),
        );
    }

    /// Prepare a frame in the requested [`RenderMode`] and blit into `target_view`.
    #[allow(clippy::too_many_arguments)]
    pub fn render_to_view_with_mode(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        target_view: &wgpu::TextureView,
        clear_color: wgpu::Color,
        camera: &Camera2D,
        board: &Board,
        render_mode: RenderMode,
        realistic_style: RealisticStyle,
    ) {
        self.prepare_frame_with_mode(
            device,
            queue,
            encoder,
            camera,
            board,
            None,
            true,
            render_mode,
            realistic_style,
        );
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("pcb_blit_pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(clear_color),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        self.composite_into_pass(&mut pass);
    }
}
