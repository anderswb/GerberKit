//! Single-pass reverse-order `Stencil8` renderer (`1x` interactive / `4x` MSAA settled) and cached `Rgba8Unorm` blitter.

use std::mem::size_of;

use bytemuck::{Pod, Zeroable};
use pcb_ir::{Board, FilePolarity, PhysicalNetId, PhysicalNetlist, PointNm, Polarity};
use wgpu::util::DeviceExt;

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
mod realistic_pass;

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
    /// Create a new `BoardRenderer` targeting `target_format` (e.g. `Bgra8UnormSrgb` or `Rgba8Unorm`).
    pub fn new(
        device: &wgpu::Device,
        _queue: &wgpu::Queue,
        target_format: wgpu::TextureFormat,
    ) -> Self {
        let uniform_align = device
            .limits()
            .min_uniform_buffer_offset_alignment
            .max(size_of::<DrawTransformUniform>() as u32);

        let camera_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("pcb_camera_bgl"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: wgpu::BufferSize::new(size_of::<CameraUniform>() as u64),
                },
                count: None,
            }],
        });

        let block_tf_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("pcb_block_tf_bgl"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: true,
                    min_binding_size: wgpu::BufferSize::new(
                        size_of::<DrawTransformUniform>() as u64
                    ),
                },
                count: None,
            }],
        });

        let blit_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("pcb_blit_bgl"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            }],
        });

        let sdf_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("pcb_sdf_wgsl"),
            source: wgpu::ShaderSource::Wgsl(include_str!("../shaders/sdf.wgsl").into()),
        });
        let mesh_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("pcb_mesh_wgsl"),
            source: wgpu::ShaderSource::Wgsl(include_str!("../shaders/mesh.wgsl").into()),
        });
        let blit_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("pcb_composite_wgsl"),
            source: wgpu::ShaderSource::Wgsl(include_str!("../shaders/composite.wgsl").into()),
        });
        let realistic_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("pcb_realistic_wgsl"),
            source: wgpu::ShaderSource::Wgsl(include_str!("../shaders/realistic.wgsl").into()),
        });
        let diff_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("pcb_diff_wgsl"),
            source: wgpu::ShaderSource::Wgsl(include_str!("../shaders/diff.wgsl").into()),
        });
        let diff_style_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("pcb_diff_style_bgl"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: wgpu::BufferSize::new(size_of::<DiffStyleUniform>() as u64),
                },
                count: None,
            }],
        });
        let realistic_mat_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("pcb_realistic_mat_bgl"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: wgpu::BufferSize::new(
                        size_of::<RealisticMaterialUniform>() as u64
                    ),
                },
                count: None,
            }],
        });

        let geom_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("pcb_geom_pipeline_layout"),
            bind_group_layouts: &[Some(&camera_bgl), Some(&block_tf_bgl)],
            immediate_size: 0,
        });

        let make_depth_stencil = |compare: wgpu::CompareFunction,
                                  pass_op: wgpu::StencilOperation,
                                  read_mask: u32,
                                  write_mask: u32| {
            let face = wgpu::StencilFaceState {
                compare,
                fail_op: wgpu::StencilOperation::Keep,
                depth_fail_op: wgpu::StencilOperation::Keep,
                pass_op,
            };
            wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Stencil8,
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::Always),
                stencil: wgpu::StencilState {
                    front: face,
                    back: face,
                    read_mask,
                    write_mask,
                },
                bias: wgpu::DepthBiasState::default(),
            }
        };

        let layer_stencil = || {
            make_depth_stencil(
                wgpu::CompareFunction::NotEqual,
                wgpu::StencilOperation::Replace,
                STENCIL_LAYER_MASK,
                STENCIL_LAYER_MASK,
            )
        };

        let paint_color_target = wgpu::ColorTargetState {
            format: wgpu::TextureFormat::Rgba8Unorm,
            blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
            write_mask: wgpu::ColorWrites::ALL,
        };
        let add_color_target = wgpu::ColorTargetState {
            format: wgpu::TextureFormat::Rgba8Unorm,
            blend: Some(wgpu::BlendState {
                color: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::One,
                    dst_factor: wgpu::BlendFactor::One,
                    operation: wgpu::BlendOperation::Add,
                },
                alpha: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::One,
                    dst_factor: wgpu::BlendFactor::One,
                    operation: wgpu::BlendOperation::Add,
                },
            }),
            write_mask: wgpu::ColorWrites::ALL,
        };
        let mask_color_target = wgpu::ColorTargetState {
            format: wgpu::TextureFormat::Rgba8Unorm,
            blend: None,
            write_mask: wgpu::ColorWrites::empty(),
        };

        let sdf_instance_layout = wgpu::VertexBufferLayout {
            array_stride: size_of::<SdfInstance>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &[
                wgpu::VertexAttribute {
                    offset: 0,
                    shader_location: 0,
                    format: wgpu::VertexFormat::Uint32,
                },
                wgpu::VertexAttribute {
                    offset: 4,
                    shader_location: 1,
                    format: wgpu::VertexFormat::Uint32,
                },
                wgpu::VertexAttribute {
                    offset: 8,
                    shader_location: 2,
                    format: wgpu::VertexFormat::Float32x2,
                },
                wgpu::VertexAttribute {
                    offset: 16,
                    shader_location: 3,
                    format: wgpu::VertexFormat::Float32x2,
                },
                wgpu::VertexAttribute {
                    offset: 24,
                    shader_location: 4,
                    format: wgpu::VertexFormat::Float32x4,
                },
            ],
        };

        let mesh_vertex_layout = wgpu::VertexBufferLayout {
            array_stride: size_of::<MeshVertex>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &[wgpu::VertexAttribute {
                offset: 0,
                shader_location: 0,
                format: wgpu::VertexFormat::Float32x2,
            }],
        };

        let mesh_instance_layout = wgpu::VertexBufferLayout {
            array_stride: size_of::<MeshInstance>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &[
                wgpu::VertexAttribute {
                    offset: 0,
                    shader_location: 1,
                    format: wgpu::VertexFormat::Float32x2,
                },
                wgpu::VertexAttribute {
                    offset: 8,
                    shader_location: 2,
                    format: wgpu::VertexFormat::Float32x2,
                },
                wgpu::VertexAttribute {
                    offset: 16,
                    shader_location: 3,
                    format: wgpu::VertexFormat::Float32x2,
                },
            ],
        };

        let build_stencil_pipelines = |sample_count: u32| {
            let msaa_state = wgpu::MultisampleState {
                count: sample_count,
                mask: !0,
                alpha_to_coverage_enabled: false,
            };

            let make_sdf = |label: &str, fs_entry: &str, target: wgpu::ColorTargetState| {
                device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some(label),
                    layout: Some(&geom_pipeline_layout),
                    vertex: wgpu::VertexState {
                        module: &sdf_shader,
                        entry_point: Some("vs_main"),
                        buffers: &[Some(sdf_instance_layout.clone())],
                        compilation_options: wgpu::PipelineCompilationOptions::default(),
                    },
                    fragment: Some(wgpu::FragmentState {
                        module: &sdf_shader,
                        entry_point: Some(fs_entry),
                        targets: &[Some(target)],
                        compilation_options: wgpu::PipelineCompilationOptions::default(),
                    }),
                    primitive: wgpu::PrimitiveState {
                        topology: wgpu::PrimitiveTopology::TriangleList,
                        cull_mode: None,
                        ..Default::default()
                    },
                    depth_stencil: Some(layer_stencil()),
                    multisample: msaa_state,
                    multiview_mask: None,
                    cache: None,
                })
            };

            let make_mesh = |label: &str,
                             fs_entry: &str,
                             target: wgpu::ColorTargetState,
                             depth_stencil: wgpu::DepthStencilState| {
                device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some(label),
                    layout: Some(&geom_pipeline_layout),
                    vertex: wgpu::VertexState {
                        module: &mesh_shader,
                        entry_point: Some("vs_main"),
                        buffers: &[
                            Some(mesh_vertex_layout.clone()),
                            Some(mesh_instance_layout.clone()),
                        ],
                        compilation_options: wgpu::PipelineCompilationOptions::default(),
                    },
                    fragment: Some(wgpu::FragmentState {
                        module: &mesh_shader,
                        entry_point: Some(fs_entry),
                        targets: &[Some(target)],
                        compilation_options: wgpu::PipelineCompilationOptions::default(),
                    }),
                    primitive: wgpu::PrimitiveState {
                        topology: wgpu::PrimitiveTopology::TriangleList,
                        cull_mode: None,
                        ..Default::default()
                    },
                    depth_stencil: Some(depth_stencil),
                    multisample: msaa_state,
                    multiview_mask: None,
                    cache: None,
                })
            };

            let make_fs = |label: &str,
                           fs_entry: &str,
                           target: wgpu::ColorTargetState,
                           depth_stencil: wgpu::DepthStencilState| {
                device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some(label),
                    layout: Some(&geom_pipeline_layout),
                    vertex: wgpu::VertexState {
                        module: &mesh_shader,
                        entry_point: Some("vs_fullscreen"),
                        buffers: &[],
                        compilation_options: wgpu::PipelineCompilationOptions::default(),
                    },
                    fragment: Some(wgpu::FragmentState {
                        module: &mesh_shader,
                        entry_point: Some(fs_entry),
                        targets: &[Some(target)],
                        compilation_options: wgpu::PipelineCompilationOptions::default(),
                    }),
                    primitive: wgpu::PrimitiveState {
                        topology: wgpu::PrimitiveTopology::TriangleList,
                        cull_mode: None,
                        ..Default::default()
                    },
                    depth_stencil: Some(depth_stencil),
                    multisample: msaa_state,
                    multiview_mask: None,
                    cache: None,
                })
            };

            StencilPipelines {
                profile_stamp: make_mesh(
                    "pcb_profile_stamp",
                    "fs_mask",
                    mask_color_target.clone(),
                    make_depth_stencil(
                        wgpu::CompareFunction::Always,
                        wgpu::StencilOperation::Replace,
                        0x00,
                        STENCIL_PROFILE_BIT,
                    ),
                ),
                outside_profile_lock: make_fs(
                    "pcb_outside_profile_lock",
                    "fs_mask",
                    mask_color_target.clone(),
                    make_depth_stencil(
                        wgpu::CompareFunction::Equal,
                        wgpu::StencilOperation::Replace,
                        STENCIL_PROFILE_BIT,
                        STENCIL_LAYER_MASK,
                    ),
                ),
                fullscreen_paint: make_fs(
                    "pcb_fullscreen_paint",
                    "fs_paint",
                    paint_color_target.clone(),
                    layer_stencil(),
                ),
                fullscreen_add: make_fs(
                    "pcb_fullscreen_add",
                    "fs_paint",
                    add_color_target.clone(),
                    layer_stencil(),
                ),
                stencil_reset: make_fs(
                    "pcb_stencil_reset",
                    "fs_mask",
                    mask_color_target.clone(),
                    make_depth_stencil(
                        wgpu::CompareFunction::Always,
                        wgpu::StencilOperation::Zero,
                        0x00,
                        STENCIL_LAYER_MASK,
                    ),
                ),
                sdf_paint: make_sdf("pcb_sdf_paint", "fs_paint", paint_color_target.clone()),
                sdf_add: make_sdf("pcb_sdf_add", "fs_paint", add_color_target.clone()),
                sdf_mask: make_sdf("pcb_sdf_mask", "fs_mask", mask_color_target.clone()),
                mesh_paint: make_mesh(
                    "pcb_mesh_paint",
                    "fs_paint",
                    paint_color_target.clone(),
                    layer_stencil(),
                ),
                mesh_add: make_mesh(
                    "pcb_mesh_add",
                    "fs_paint",
                    add_color_target.clone(),
                    layer_stencil(),
                ),
                mesh_mask: make_mesh(
                    "pcb_mesh_mask",
                    "fs_mask",
                    mask_color_target.clone(),
                    layer_stencil(),
                ),
            }
        };

        let pipelines_4x = build_stencil_pipelines(MSAA_SAMPLE_COUNT);
        let pipelines_1x = build_stencil_pipelines(1);

        let blit_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("pcb_blit_pipeline_layout"),
            bind_group_layouts: &[Some(&blit_bgl)],
            immediate_size: 0,
        });
        let blit_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("pcb_blit_pipeline"),
            layout: Some(&blit_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &blit_shader,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &blit_shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target_format,
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let realistic_blit_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("pcb_realistic_blit_pipeline_layout"),
                bind_group_layouts: &[Some(&blit_bgl), Some(&realistic_mat_bgl)],
                immediate_size: 0,
            });
        let realistic_blit_pipeline =
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("pcb_realistic_blit_pipeline"),
                layout: Some(&realistic_blit_layout),
                vertex: wgpu::VertexState {
                    module: &realistic_shader,
                    entry_point: Some("vs_main"),
                    buffers: &[],
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &realistic_shader,
                    entry_point: Some("fs_main"),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: target_format,
                        blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                }),
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    cull_mode: None,
                    ..Default::default()
                },
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            });

        let realistic_mat_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("pcb_realistic_mat_uniform"),
            contents: bytemuck::bytes_of(&RealisticMaterialUniform::zeroed()),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let realistic_mat_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("pcb_realistic_mat_bg"),
            layout: &realistic_mat_bgl,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: realistic_mat_buffer.as_entire_binding(),
            }],
        });

        let diff_blit_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("pcb_diff_blit_pipeline_layout"),
            bind_group_layouts: &[Some(&blit_bgl), Some(&diff_style_bgl)],
            immediate_size: 0,
        });
        let diff_blit_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("pcb_diff_blit_pipeline"),
            layout: Some(&diff_blit_layout),
            vertex: wgpu::VertexState {
                module: &diff_shader,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &diff_shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target_format,
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let diff_accum_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("pcb_diff_accum_pipeline"),
            layout: Some(&diff_blit_layout),
            vertex: wgpu::VertexState {
                module: &diff_shader,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &diff_shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let diff_ref_accum_pipeline =
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("pcb_diff_ref_accum_pipeline"),
                layout: Some(&blit_pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &blit_shader,
                    entry_point: Some("vs_main"),
                    buffers: &[],
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &blit_shader,
                    entry_point: Some("fs_main"),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: wgpu::TextureFormat::Rgba8Unorm,
                        blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                }),
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    cull_mode: None,
                    ..Default::default()
                },
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            });

        let diff_style_overlay_buffer =
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("pcb_diff_style_overlay_uniform"),
                contents: bytemuck::bytes_of(&DiffStyleUniform::zeroed()),
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            });
        let diff_style_overlay_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("pcb_diff_style_overlay_bg"),
            layout: &diff_style_bgl,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: diff_style_overlay_buffer.as_entire_binding(),
            }],
        });

        let diff_style_only_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("pcb_diff_style_only_uniform"),
            contents: bytemuck::bytes_of(&DiffStyleUniform::zeroed()),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let diff_style_only_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("pcb_diff_style_only_bg"),
            layout: &diff_style_bgl,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: diff_style_only_buffer.as_entire_binding(),
            }],
        });

        let camera_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("pcb_camera_uniform"),
            contents: bytemuck::bytes_of(&CameraUniform::zeroed()),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let camera_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("pcb_camera_bg"),
            layout: &camera_bgl,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: camera_buffer.as_entire_binding(),
            }],
        });

        let block_tf_capacity = (uniform_align as u64) * 64;
        let block_tf_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("pcb_block_tf_uniform"),
            size: block_tf_capacity,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let block_tf_bind_group = create_block_tf_bg(device, &block_tf_bgl, &block_tf_buffer);

        let identity_mesh_instance_buffer =
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("pcb_identity_mesh_instance"),
                contents: bytemuck::bytes_of(&MeshInstance::IDENTITY),
                usage: wgpu::BufferUsages::VERTEX,
            });

        Self {
            viewport_size: (1, 1),
            target_format,
            uniform_align,
            pipelines_4x,
            pipelines_1x,
            blit_pipeline,
            realistic_blit_pipeline,
            diff_blit_pipeline,
            diff_accum_pipeline,
            diff_ref_accum_pipeline,
            block_tf_bgl,
            blit_bgl,
            camera_buffer,
            camera_bind_group,
            realistic_mat_buffer,
            realistic_mat_bind_group,
            diff_style_overlay_buffer,
            diff_style_overlay_bind_group,
            diff_style_only_buffer,
            diff_style_only_bind_group,
            last_render_mode: RenderMode::CamXRay,
            last_diff_blit_mode: DiffBlitMode::DirectDiffShader,
            block_tf_buffer,
            block_tf_capacity,
            block_tf_bind_group,
            targets: None,
            rendered_key: None,
            diff_rendered_key: None,
            has_rendered_content: false,
            board_origin_nm: PointNm::ZERO,
            layers: Vec::new(),
            profile_gpu: None,
            diff_board_origin_nm: PointNm::ZERO,
            diff_layers: Vec::new(),
            diff_profile_gpu: None,
            identity_mesh_instance_buffer,
            net_highlight: None,
            net_highlight_gen: 0,
        }
    }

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

    fn ensure_targets(&mut self, device: &wgpu::Device, width: u32, height: u32) {
        if self
            .targets
            .as_ref()
            .is_some_and(|t| t.size == (width, height))
        {
            return;
        }
        let size = wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        };
        let msaa_color = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("pcb_msaa_4x_rgba8"),
            size,
            mip_level_count: 1,
            sample_count: MSAA_SAMPLE_COUNT,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let msaa_color_view = msaa_color.create_view(&wgpu::TextureViewDescriptor::default());

        let msaa_stencil = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("pcb_msaa_4x_stencil8"),
            size,
            mip_level_count: 1,
            sample_count: MSAA_SAMPLE_COUNT,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Stencil8,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let msaa_stencil_view = msaa_stencil.create_view(&wgpu::TextureViewDescriptor::default());

        let stencil_1x = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("pcb_1x_stencil8"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Stencil8,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let stencil_1x_view = stencil_1x.create_view(&wgpu::TextureViewDescriptor::default());

        let resolved_color = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("pcb_resolved_1x_rgba8"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let resolved_color_view =
            resolved_color.create_view(&wgpu::TextureViewDescriptor::default());

        let blit_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("pcb_blit_bg"),
            layout: &self.blit_bgl,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&resolved_color_view),
            }],
        });

        let diff_accum_color = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("pcb_diff_accum_1x_rgba8"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let diff_accum_view = diff_accum_color.create_view(&wgpu::TextureViewDescriptor::default());
        let diff_accum_blit_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("pcb_diff_accum_blit_bg"),
            layout: &self.blit_bgl,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&diff_accum_view),
            }],
        });

        self.targets = Some(FrameTargets {
            _msaa_color: msaa_color,
            msaa_color_view,
            _msaa_stencil: msaa_stencil,
            msaa_stencil_view,
            _stencil_1x: stencil_1x,
            stencil_1x_view,
            _resolved_color: resolved_color,
            resolved_color_view,
            blit_bind_group,
            _diff_accum_color: diff_accum_color,
            diff_accum_view,
            diff_accum_blit_bind_group,
            size: (width, height),
        });
        self.rendered_key = None;
        self.diff_rendered_key = None;
    }
}

fn upload_layer_gpu(device: &wgpu::Device, data: LayerGpuData) -> LayerGpuResources {
    let sdf_buffer = (!data.sdf_instances.is_empty()).then(|| {
        device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("pcb_sdf_instances"),
            contents: bytemuck::cast_slice(&data.sdf_instances),
            usage: wgpu::BufferUsages::VERTEX,
        })
    });
    let mesh_vertex_buffer = (!data.mesh_vertices.is_empty()).then(|| {
        device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("pcb_mesh_vertices"),
            contents: bytemuck::cast_slice(&data.mesh_vertices),
            usage: wgpu::BufferUsages::VERTEX,
        })
    });
    let mesh_index_buffer = (!data.mesh_indices.is_empty()).then(|| {
        device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("pcb_mesh_indices"),
            contents: bytemuck::cast_slice(&data.mesh_indices),
            usage: wgpu::BufferUsages::INDEX,
        })
    });
    let mesh_instance_buffer = (!data.mesh_instances.is_empty()).then(|| {
        device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("pcb_mesh_instances"),
            contents: bytemuck::cast_slice(&data.mesh_instances),
            usage: wgpu::BufferUsages::VERTEX,
        })
    });

    LayerGpuResources {
        data,
        sdf_buffer,
        mesh_vertex_buffer,
        mesh_index_buffer,
        mesh_instance_buffer,
    }
}

fn upload_profile_gpu(device: &wgpu::Device, pg: &ProfileGpuData) -> ProfileGpuResources {
    let vertex_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("pcb_profile_vertices"),
        contents: bytemuck::cast_slice(&pg.vertices),
        usage: wgpu::BufferUsages::VERTEX,
    });
    let index_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("pcb_profile_indices"),
        contents: bytemuck::cast_slice(&pg.indices),
        usage: wgpu::BufferUsages::INDEX,
    });
    ProfileGpuResources {
        vertex_buffer,
        index_buffer,
        index_count: pg.indices.len() as u32,
        bounds: pg.bounds,
    }
}

fn create_block_tf_bg(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    buffer: &wgpu::Buffer,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("pcb_block_tf_bg"),
        layout,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                buffer,
                offset: 0,
                size: wgpu::BufferSize::new(size_of::<DrawTransformUniform>() as u64),
            }),
        }],
    })
}
