//! Single-pass reverse-order `Stencil8` renderer (`1x` interactive / `4x` MSAA settled) and cached `Rgba8Unorm` blitter.

use std::mem::size_of;

use bytemuck::{Pod, Zeroable};
use pcb_ir::{
    Board, CopperSide, FilePolarity, Layer, LayerDisplay, LayerRole, LayerSpan, PointNm, Polarity,
    Side,
};
use wgpu::util::DeviceExt;

use crate::camera::Camera2D;
use crate::mesh::{
    Affine2D, DrawItem, LayerGpuData, MeshInstance, MeshVertex, ProfileGpuData, SdfInstance,
    build_all_layers_gpu_data, build_layer_gpu_data, build_profile_gpu_data,
};
use crate::realistic::{RealisticMaterialUniform, RealisticStyle, RenderMode};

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
    size: (u32, u32),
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

    // Final 1x fullscreen blit into swapchain/headless target_format (X-Ray & Realistic 2D)
    blit_pipeline: wgpu::RenderPipeline,
    realistic_blit_pipeline: wgpu::RenderPipeline,

    // Shared bind group layouts
    block_tf_bgl: wgpu::BindGroupLayout,
    blit_bgl: wgpu::BindGroupLayout,

    // Camera uniform
    camera_buffer: wgpu::Buffer,
    camera_bind_group: wgpu::BindGroup,

    // Realistic 2D PCB material uniform
    realistic_mat_buffer: wgpu::Buffer,
    realistic_mat_bind_group: wgpu::BindGroup,
    last_render_mode: RenderMode,
    last_realistic_has_mask: bool,

    // Dynamic uniform buffer for DrawTransformUniform
    block_tf_buffer: wgpu::Buffer,
    block_tf_capacity: u64,
    block_tf_bind_group: wgpu::BindGroup,

    // 3 viewport-sized textures (msaa_color, msaa_depth_stencil, resolved_color)
    targets: Option<FrameTargets>,
    rendered_key: Option<RenderKey>,
    has_rendered_content: bool,

    // Board-specific resources
    board_origin_nm: PointNm,
    layers: Vec<LayerGpuResources>,
    profile_gpu: Option<ProfileGpuResources>,
    identity_mesh_instance_buffer: wgpu::Buffer,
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
                        size_of::<DrawTransformUniform>() as u64,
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
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/sdf.wgsl").into()),
        });
        let mesh_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("pcb_mesh_wgsl"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/mesh.wgsl").into()),
        });
        let blit_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("pcb_composite_wgsl"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/composite.wgsl").into()),
        });
        let realistic_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("pcb_realistic_wgsl"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/realistic.wgsl").into()),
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
                        size_of::<RealisticMaterialUniform>() as u64,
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
            block_tf_bgl,
            blit_bgl,
            camera_buffer,
            camera_bind_group,
            realistic_mat_buffer,
            realistic_mat_bind_group,
            last_render_mode: RenderMode::CamXRay,
            last_realistic_has_mask: false,
            block_tf_buffer,
            block_tf_capacity,
            block_tf_bind_group,
            targets: None,
            rendered_key: None,
            has_rendered_content: false,
            board_origin_nm: PointNm::ZERO,
            layers: Vec::new(),
            profile_gpu: None,
            identity_mesh_instance_buffer,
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
        self.rendered_key = None;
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

    /// Render all visible layers into the cached `4x` MSAA resolved `Rgba8Unorm` target.
    pub fn prepare_frame(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        camera: &Camera2D,
        board: &Board,
    ) {
        self.prepare_frame_with_options(device, queue, encoder, camera, board, None, true);
    }

    /// Like [`Self::prepare_frame`], with optional per-layer [`LayerDisplay`] overrides and
    /// `use_msaa` switch (`false` for fast `1x` interactive pan/zoom, `true` for crisp `4x` MSAA).
    #[allow(clippy::too_many_arguments)]
    pub fn prepare_frame_with_options(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        camera: &Camera2D,
        board: &Board,
        display_overrides: Option<&[LayerDisplay]>,
        use_msaa: bool,
    ) {
        self.prepare_frame_with_mode(
            device,
            queue,
            encoder,
            camera,
            board,
            display_overrides,
            use_msaa,
            RenderMode::CamXRay,
            RealisticStyle::default(),
        );
    }

    /// Prepare a frame in either [`RenderMode::CamXRay`] or [`RenderMode::Realistic2D`].
    #[allow(clippy::too_many_arguments)]
    pub fn prepare_frame_with_mode(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        camera: &Camera2D,
        board: &Board,
        display_overrides: Option<&[LayerDisplay]>,
        use_msaa: bool,
        render_mode: RenderMode,
        realistic_style: RealisticStyle,
    ) {
        self.last_render_mode = render_mode;
        if render_mode == RenderMode::Realistic2D {
            self.prepare_realistic_frame(
                device,
                queue,
                encoder,
                camera,
                board,
                display_overrides,
                use_msaa,
                realistic_style,
            );
            return;
        }

        let (w, h) = self.viewport_size;
        if w == 0 || h == 0 || self.layers.len() != board.layers.len() {
            self.has_rendered_content = false;
            return;
        }

        let display_for = |idx: usize, layer: &Layer| -> LayerDisplay {
            display_overrides
                .and_then(|s| s.get(idx).copied())
                .unwrap_or(layer.display)
        };

        // Build RenderKey over visible layers in back-to-front order so static frames do 0 GPU work.
        let mut visible_keys = Vec::with_capacity(board.layers.len());
        for (idx, layer) in board.layers.iter().enumerate().rev() {
            let disp = display_for(idx, layer);
            let opacity = disp.opacity.clamp(0.0, 1.0);
            if !disp.visible || opacity <= 0.0 {
                continue;
            }
            visible_keys.push(VisibleLayerKey {
                layer_idx: idx,
                color_rgb: disp.color_rgb,
                opacity_bits: opacity.to_bits(),
                render_mask_film: disp.render_mask_film,
                image_polarity: layer.image_polarity,
                file_polarity: layer.file_polarity,
            });
        }

        let render_key = RenderKey {
            camera: *camera,
            viewport_size: (w, h),
            board_origin_nm: self.board_origin_nm,
            has_profile: self.profile_gpu.is_some(),
            msaa: use_msaa,
            render_mode: RenderMode::CamXRay,
            visible_layers: visible_keys,
        };

        if self.targets.as_ref().is_some_and(|t| t.size == (w, h))
            && self.rendered_key.as_ref() == Some(&render_key)
        {
            return;
        }

        if render_key.visible_layers.is_empty() {
            self.has_rendered_content = false;
            self.rendered_key = Some(render_key);
            return;
        }

        self.ensure_targets(device, w, h);

        // Update camera uniform
        let center_f32 = camera.rebased_center_f32(self.board_origin_nm);
        let half_w_nm = (w as f64) * 0.5 * camera.nm_per_pixel;
        let half_h_nm = (h as f64) * 0.5 * camera.nm_per_pixel;
        let flip_sign = if camera.flipped_x { -1.0 } else { 1.0 };
        let cam_uniform = CameraUniform {
            center_nm: center_f32,
            inv_half_extent_nm: [
                (flip_sign / half_w_nm.max(1.0)) as f32,
                (1.0 / half_h_nm.max(1.0)) as f32,
            ],
            nm_per_pixel: camera.nm_per_pixel as f32,
            _pad: [0.0; 3],
        };
        queue.write_buffer(&self.camera_buffer, 0, bytemuck::bytes_of(&cam_uniform));

        let margin = (4.0 * camera.nm_per_pixel) as f32;
        let view_min = [
            center_f32[0] - (half_w_nm as f32) - margin,
            center_f32[1] - (half_h_nm as f32) - margin,
        ];
        let view_max = [
            center_f32[0] + (half_w_nm as f32) + margin,
            center_f32[1] + (half_h_nm as f32) + margin,
        ];

        // Pack all dynamic DrawTransformUniform entries in one contiguous upload buffer.
        let align = self.uniform_align as usize;
        let mut tf_bytes: Vec<u8> =
            Vec::with_capacity(align * (render_key.visible_layers.len() + 4));
        let neutral_tf_offset =
            push_aligned_uniform(&mut tf_bytes, align, &DrawTransformUniform::IDENTITY);

        let mut any_needs_profile = false;
        let mut layer_plans: Vec<PreparedLayerPlan> =
            Vec::with_capacity(render_key.visible_layers.len());

        for vk in &render_key.visible_layers {
            let idx = vk.layer_idx;
            let layer = &board.layers[idx];
            let raw_invert = layer.image_polarity == Polarity::Clear;
            let semantic_invert = layer_needs_semantic_invert(layer, vk.render_mask_film);
            let clip_to_profile = semantic_invert && self.profile_gpu.is_some();
            let effective_invert = raw_invert ^ semantic_invert;

            let scissor = if clip_to_profile {
                let pg = self.profile_gpu.as_ref().expect("profile checked");
                match scissor_from_rebased_bounds(pg.bounds.0, pg.bounds.1, center_f32, camera, w, h)
                {
                    Some(sc) => sc,
                    None => continue,
                }
            } else if effective_invert {
                (0, 0, w, h)
            } else {
                match self.layers[idx].data.top_level.bounds {
                    Some((bmin, bmax)) => {
                        match scissor_from_rebased_bounds(bmin, bmax, center_f32, camera, w, h) {
                            Some(sc) => sc,
                            None => continue,
                        }
                    }
                    None => continue,
                }
            };

            let [r, g, b] = vk.color_rgb;
            let a = f32::from_bits(vk.opacity_bits);
            let color_premul = [
                (r as f32 / 255.0) * a,
                (g as f32 / 255.0) * a,
                (b as f32 / 255.0) * a,
                a,
            ];

            let layer_tf_offset = push_aligned_uniform(
                &mut tf_bytes,
                align,
                &DrawTransformUniform::identity_with_color(color_premul),
            );

            let mut ops = Vec::new();
            collect_block_ops(
                &self.layers[idx].data,
                None,
                Affine2D::IDENTITY,
                false,
                layer_tf_offset,
                color_premul,
                self.board_origin_nm,
                view_min,
                view_max,
                align,
                &mut tf_bytes,
                &mut ops,
                0,
            );

            if !effective_invert && ops.is_empty() {
                continue;
            }
            if clip_to_profile {
                any_needs_profile = true;
            }

            layer_plans.push(PreparedLayerPlan {
                layer_idx: idx,
                layer_tf_offset,
                clip_to_profile,
                effective_invert,
                scissor,
                ops,
            });
        }

        if (tf_bytes.len() as u64) > self.block_tf_capacity {
            let new_cap = (tf_bytes.len() as u64).next_power_of_two();
            self.block_tf_buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("pcb_block_tf_uniform"),
                size: new_cap,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.block_tf_capacity = new_cap;
            self.block_tf_bind_group =
                create_block_tf_bg(device, &self.block_tf_bgl, &self.block_tf_buffer);
        }
        queue.write_buffer(&self.block_tf_buffer, 0, &tf_bytes);

        let targets = self.targets.as_ref().expect("frame targets allocated");
        let pipes = if use_msaa {
            &self.pipelines_4x
        } else {
            &self.pipelines_1x
        };
        let color_attachment = if use_msaa {
            wgpu::RenderPassColorAttachment {
                view: &targets.msaa_color_view,
                depth_slice: None,
                resolve_target: Some(&targets.resolved_color_view),
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Discard,
                },
            }
        } else {
            wgpu::RenderPassColorAttachment {
                view: &targets.resolved_color_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            }
        };
        let stencil_view = if use_msaa {
            &targets.msaa_stencil_view
        } else {
            &targets.stencil_1x_view
        };
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("pcb_single_pass_stencil"),
                color_attachments: &[Some(color_attachment)],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: stencil_view,
                    depth_ops: None,
                    stencil_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(0),
                        store: wgpu::StoreOp::Discard,
                    }),
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });

            pass.set_bind_group(0, &self.camera_bind_group, &[]);

            let mut active_pipeline: Option<ActivePipeline> = None;
            let mut active_tf_offset: Option<u32> = None;
            let mut bound_sdf_layer: Option<usize> = None;
            let mut bound_mesh_layer: Option<usize> = None;

            // 1. Stamp BoardProfile into stencil bit 7 (0x80) once if any visible layer needs it.
            if any_needs_profile && let Some(pg) = self.profile_gpu.as_ref() {
                pass.set_scissor_rect(0, 0, w, h);
                pass.set_stencil_reference(STENCIL_PROFILE_BIT);
                pass.set_pipeline(&pipes.profile_stamp);
                active_pipeline = Some(ActivePipeline::ProfileStamp);
                pass.set_bind_group(1, &self.block_tf_bind_group, &[neutral_tf_offset]);
                active_tf_offset = Some(neutral_tf_offset);
                pass.set_vertex_buffer(0, pg.vertex_buffer.slice(..));
                pass.set_vertex_buffer(1, self.identity_mesh_instance_buffer.slice(..));
                pass.set_index_buffer(pg.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..pg.index_count, 0, 0..1);
                bound_sdf_layer = None;
                bound_mesh_layer = None;
            }

            // 2. Render all visible layers back-to-front in reverse draw order inside this single pass.
            let mut layer_slot: u32 = 0;
            for plan in layer_plans {
                layer_slot += 1;
                if layer_slot > MAX_LAYER_SLOT {
                    // Reset bits 0..6 across the full viewport while preserving bit 7 (BoardProfile).
                    pass.set_scissor_rect(0, 0, w, h);
                    pass.set_pipeline(&pipes.stencil_reset);
                    active_pipeline = Some(ActivePipeline::StencilReset);
                    if active_tf_offset != Some(neutral_tf_offset) {
                        pass.set_bind_group(1, &self.block_tf_bind_group, &[neutral_tf_offset]);
                        active_tf_offset = Some(neutral_tf_offset);
                    }
                    pass.draw(0..3, 0..1);
                    layer_slot = 1;
                }

                let (sx, sy, sw, sh) = plan.scissor;
                pass.set_scissor_rect(sx, sy, sw, sh);
                pass.set_stencil_reference(layer_slot);

                if plan.clip_to_profile {
                    if active_pipeline != Some(ActivePipeline::OutsideProfileLock) {
                        pass.set_pipeline(&pipes.outside_profile_lock);
                        active_pipeline = Some(ActivePipeline::OutsideProfileLock);
                    }
                    if active_tf_offset != Some(neutral_tf_offset) {
                        pass.set_bind_group(1, &self.block_tf_bind_group, &[neutral_tf_offset]);
                        active_tf_offset = Some(neutral_tf_offset);
                    }
                    pass.draw(0..3, 0..1);
                }

                let layer_res = &self.layers[plan.layer_idx];
                for op in plan.ops {
                    match op {
                        RecordedOp::Sdf {
                            polarity,
                            tf_offset,
                            start,
                            count,
                        } => {
                            let Some(sdf_buf) = layer_res.sdf_buffer.as_ref() else {
                                continue;
                            };
                            let is_paint = (polarity == Polarity::Dark) ^ plan.effective_invert;
                            let want = if is_paint {
                                ActivePipeline::SdfPaint
                            } else {
                                ActivePipeline::SdfMask
                            };
                            if active_pipeline != Some(want) {
                                pass.set_pipeline(match want {
                                    ActivePipeline::SdfPaint => &pipes.sdf_paint,
                                    ActivePipeline::SdfMask => &pipes.sdf_mask,
                                    _ => unreachable!(),
                                });
                                active_pipeline = Some(want);
                            }
                            if bound_sdf_layer != Some(plan.layer_idx) {
                                pass.set_vertex_buffer(0, sdf_buf.slice(..));
                                bound_sdf_layer = Some(plan.layer_idx);
                                bound_mesh_layer = None;
                            }
                            if active_tf_offset != Some(tf_offset) {
                                pass.set_bind_group(1, &self.block_tf_bind_group, &[tf_offset]);
                                active_tf_offset = Some(tf_offset);
                            }
                            pass.draw(0..6, start..(start + count));
                        }
                        RecordedOp::Mesh {
                            polarity,
                            tf_offset,
                            index_start,
                            index_count,
                            instance_start,
                            instance_count,
                        } => {
                            let (Some(vb), Some(ib), Some(inst_b)) = (
                                layer_res.mesh_vertex_buffer.as_ref(),
                                layer_res.mesh_index_buffer.as_ref(),
                                layer_res.mesh_instance_buffer.as_ref(),
                            ) else {
                                continue;
                            };
                            let is_paint = (polarity == Polarity::Dark) ^ plan.effective_invert;
                            let want = if is_paint {
                                ActivePipeline::MeshPaint
                            } else {
                                ActivePipeline::MeshMask
                            };
                            if active_pipeline != Some(want) {
                                pass.set_pipeline(match want {
                                    ActivePipeline::MeshPaint => &pipes.mesh_paint,
                                    ActivePipeline::MeshMask => &pipes.mesh_mask,
                                    _ => unreachable!(),
                                });
                                active_pipeline = Some(want);
                            }
                            if bound_mesh_layer != Some(plan.layer_idx) {
                                pass.set_vertex_buffer(0, vb.slice(..));
                                pass.set_vertex_buffer(1, inst_b.slice(..));
                                pass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
                                bound_mesh_layer = Some(plan.layer_idx);
                                bound_sdf_layer = None;
                            }
                            if active_tf_offset != Some(tf_offset) {
                                pass.set_bind_group(1, &self.block_tf_bind_group, &[tf_offset]);
                                active_tf_offset = Some(tf_offset);
                            }
                            pass.draw_indexed(
                                index_start..(index_start + index_count),
                                0,
                                instance_start..(instance_start + instance_count),
                            );
                        }
                    }
                }

                if plan.effective_invert {
                    if active_pipeline != Some(ActivePipeline::FullscreenPaint) {
                        pass.set_pipeline(&pipes.fullscreen_paint);
                        active_pipeline = Some(ActivePipeline::FullscreenPaint);
                    }
                    if active_tf_offset != Some(plan.layer_tf_offset) {
                        pass.set_bind_group(
                            1,
                            &self.block_tf_bind_group,
                            &[plan.layer_tf_offset],
                        );
                        active_tf_offset = Some(plan.layer_tf_offset);
                    }
                    pass.draw(0..3, 0..1);
                }
            }
        }

        self.has_rendered_content = true;
        self.rendered_key = Some(render_key);
    }

    /// Channel-packed single-pass `Stencil8` renderer for Realistic 2D PCB Preview.
    ///
    /// Packs 4 physical coverage channels into `resolved_color` (`Rgba8Unorm`) in one pass:
    /// - `R` = outer copper coverage on the viewed side
    /// - `G` = solder mask opening coverage on the viewed side (`1.0` = exposed)
    /// - `B` = silkscreen coverage on the viewed side
    /// - `A` = board substrate (`BoardProfile` or `board.bbox`) minus piercing drills/routs
    #[allow(clippy::too_many_arguments)]
    fn prepare_realistic_frame(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        camera: &Camera2D,
        board: &Board,
        display_overrides: Option<&[LayerDisplay]>,
        use_msaa: bool,
        realistic_style: RealisticStyle,
    ) {
        let (w, h) = self.viewport_size;
        if w == 0 || h == 0 || self.layers.len() != board.layers.len() {
            self.has_rendered_content = false;
            return;
        }

        let viewed_side = if camera.flipped_x {
            Side::Bottom
        } else {
            Side::Top
        };
        let viewed_copper = match viewed_side {
            Side::Top => CopperSide::Top,
            Side::Bottom => CopperSide::Bottom,
        };
        let max_copper_idx = board
            .layers
            .iter()
            .filter_map(|l| match l.role {
                LayerRole::Copper { index, .. } => Some(index),
                _ => None,
            })
            .max()
            .or_else(|| board.specs.as_ref().and_then(|s| s.copper_layer_count))
            .unwrap_or(2);

        let display_for = |idx: usize, layer: &Layer| -> LayerDisplay {
            display_overrides
                .and_then(|s| s.get(idx).copied())
                .unwrap_or(layer.display)
        };

        // Classify visible participating layers for the viewed side
        #[derive(Clone, Copy, PartialEq, Eq)]
        enum RealisticChannel {
            Copper,
            MaskOpening,
            Silkscreen,
            DrillPunch,
        }

        let mut participating: Vec<(usize, RealisticChannel)> = Vec::new();
        let mut visible_keys: Vec<VisibleLayerKey> = Vec::new();
        let mut has_mask_layer = false;

        for (idx, layer) in board.layers.iter().enumerate() {
            let disp = display_for(idx, layer);
            if !disp.visible {
                continue;
            }
            let channel = match layer.role {
                LayerRole::Copper { side, .. } if side == viewed_copper => {
                    Some(RealisticChannel::Copper)
                }
                LayerRole::SolderMask { side, .. } if side == viewed_side => {
                    has_mask_layer = true;
                    Some(RealisticChannel::MaskOpening)
                }
                LayerRole::Silkscreen { side, .. } if side == viewed_side => {
                    Some(RealisticChannel::Silkscreen)
                }
                LayerRole::Drill { span, .. }
                    if drill_pierces_side(span, viewed_side, max_copper_idx) =>
                {
                    Some(RealisticChannel::DrillPunch)
                }
                _ => None,
            };
            if let Some(ch) = channel {
                participating.push((idx, ch));
                visible_keys.push(VisibleLayerKey {
                    layer_idx: idx,
                    color_rgb: [0, 0, 0],
                    opacity_bits: 0,
                    render_mask_film: false,
                    image_polarity: layer.image_polarity,
                    file_polarity: layer.file_polarity,
                });
            }
        }

        // Always update the lightweight material uniform so changing mask/finish/silk colors
        // takes effect instantaneously even on a cached geometry frame.
        self.last_realistic_has_mask = has_mask_layer;
        let mat_uniform = RealisticMaterialUniform::from_style(
            &realistic_style,
            board.specs.as_ref(),
            has_mask_layer,
            self.target_format.is_srgb(),
        );
        queue.write_buffer(
            &self.realistic_mat_buffer,
            0,
            bytemuck::bytes_of(&mat_uniform),
        );

        let render_key = RenderKey {
            camera: *camera,
            viewport_size: (w, h),
            board_origin_nm: self.board_origin_nm,
            has_profile: self.profile_gpu.is_some(),
            msaa: use_msaa,
            render_mode: RenderMode::Realistic2D,
            visible_layers: visible_keys,
        };

        if self.targets.as_ref().is_some_and(|t| t.size == (w, h))
            && self.rendered_key.as_ref() == Some(&render_key)
        {
            return;
        }

        if self.profile_gpu.is_none() && board.bbox.is_none() && participating.is_empty() {
            self.has_rendered_content = false;
            self.rendered_key = Some(render_key);
            return;
        }

        self.ensure_targets(device, w, h);

        // Update camera uniform
        let center_f32 = camera.rebased_center_f32(self.board_origin_nm);
        let half_w_nm = (w as f64) * 0.5 * camera.nm_per_pixel;
        let half_h_nm = (h as f64) * 0.5 * camera.nm_per_pixel;
        let flip_sign = if camera.flipped_x { -1.0 } else { 1.0 };
        let cam_uniform = CameraUniform {
            center_nm: center_f32,
            inv_half_extent_nm: [
                (flip_sign / half_w_nm.max(1.0)) as f32,
                (1.0 / half_h_nm.max(1.0)) as f32,
            ],
            nm_per_pixel: camera.nm_per_pixel as f32,
            _pad: [0.0; 3],
        };
        queue.write_buffer(&self.camera_buffer, 0, bytemuck::bytes_of(&cam_uniform));

        let margin = (4.0 * camera.nm_per_pixel) as f32;
        let view_min = [
            center_f32[0] - (half_w_nm as f32) - margin,
            center_f32[1] - (half_h_nm as f32) - margin,
        ];
        let view_max = [
            center_f32[0] + (half_w_nm as f32) + margin,
            center_f32[1] + (half_h_nm as f32) + margin,
        ];

        let align = self.uniform_align as usize;
        let mut tf_bytes: Vec<u8> = Vec::with_capacity(align * (participating.len() + 6));
        let neutral_tf_offset =
            push_aligned_uniform(&mut tf_bytes, align, &DrawTransformUniform::IDENTITY);
        let alpha_tf_offset = push_aligned_uniform(
            &mut tf_bytes,
            align,
            &DrawTransformUniform::identity_with_color([0.0, 0.0, 0.0, 1.0]),
        );

        let mut any_needs_profile = false;
        let mut color_plans: Vec<PreparedLayerPlan> = Vec::new();
        let mut drill_plans: Vec<PreparedLayerPlan> = Vec::new();

        for (idx, ch) in participating {
            let layer = &board.layers[idx];
            match ch {
                RealisticChannel::Copper
                | RealisticChannel::MaskOpening
                | RealisticChannel::Silkscreen => {
                    let raw_invert = layer.image_polarity == Polarity::Clear;
                    let semantic_invert = match ch {
                        RealisticChannel::Copper => layer.file_polarity == FilePolarity::Negative,
                        // Respect solder mask file polarity:
                        // - Negative (standard openings): drawn = opening -> resist is inverted (clipped to PCB border)
                        // - Positive (resist film): drawn = resist -> openings are inverted (clipped to PCB border)
                        RealisticChannel::MaskOpening => {
                            layer.file_polarity == FilePolarity::Positive
                        }
                        RealisticChannel::Silkscreen => false,
                        RealisticChannel::DrillPunch => false,
                    };
                    let clip_to_profile = semantic_invert && self.profile_gpu.is_some();
                    let effective_invert = raw_invert ^ semantic_invert;

                    let scissor = if clip_to_profile {
                        let pg = self.profile_gpu.as_ref().expect("profile checked");
                        match scissor_from_rebased_bounds(
                            pg.bounds.0,
                            pg.bounds.1,
                            center_f32,
                            camera,
                            w,
                            h,
                        ) {
                            Some(sc) => sc,
                            None => continue,
                        }
                    } else if effective_invert {
                        (0, 0, w, h)
                    } else {
                        match self.layers[idx].data.top_level.bounds {
                            Some((bmin, bmax)) => match scissor_from_rebased_bounds(
                                bmin, bmax, center_f32, camera, w, h,
                            ) {
                                Some(sc) => sc,
                                None => continue,
                            },
                            None => continue,
                        }
                    };

                    let color_mask = match ch {
                        RealisticChannel::Copper => [1.0, 0.0, 0.0, 0.0],
                        RealisticChannel::MaskOpening => [0.0, 1.0, 0.0, 0.0],
                        RealisticChannel::Silkscreen => [0.0, 0.0, 1.0, 0.0],
                        RealisticChannel::DrillPunch => unreachable!(),
                    };

                    let layer_tf_offset = push_aligned_uniform(
                        &mut tf_bytes,
                        align,
                        &DrawTransformUniform::identity_with_color(color_mask),
                    );

                    let mut ops = Vec::new();
                    collect_block_ops(
                        &self.layers[idx].data,
                        None,
                        Affine2D::IDENTITY,
                        false,
                        layer_tf_offset,
                        color_mask,
                        self.board_origin_nm,
                        view_min,
                        view_max,
                        align,
                        &mut tf_bytes,
                        &mut ops,
                        0,
                    );

                    if !effective_invert && ops.is_empty() {
                        continue;
                    }
                    if clip_to_profile {
                        any_needs_profile = true;
                    }
                    color_plans.push(PreparedLayerPlan {
                        layer_idx: idx,
                        layer_tf_offset,
                        clip_to_profile,
                        effective_invert,
                        scissor,
                        ops,
                    });
                }
                RealisticChannel::DrillPunch => {
                    let Some((bmin, bmax)) = self.layers[idx].data.top_level.bounds else {
                        continue;
                    };
                    let Some(scissor) =
                        scissor_from_rebased_bounds(bmin, bmax, center_f32, camera, w, h)
                    else {
                        continue;
                    };
                    let mut ops = Vec::new();
                    collect_block_ops(
                        &self.layers[idx].data,
                        None,
                        Affine2D::IDENTITY,
                        false,
                        neutral_tf_offset,
                        [0.0, 0.0, 0.0, 0.0],
                        self.board_origin_nm,
                        view_min,
                        view_max,
                        align,
                        &mut tf_bytes,
                        &mut ops,
                        0,
                    );
                    if !ops.is_empty() {
                        drill_plans.push(PreparedLayerPlan {
                            layer_idx: idx,
                            layer_tf_offset: neutral_tf_offset,
                            clip_to_profile: false,
                            effective_invert: false,
                            scissor,
                            ops,
                        });
                    }
                }
            }
        }

        // Compute substrate scissor (BoardProfile or fallback board.bbox)
        let substrate_scissor = if let Some(pg) = self.profile_gpu.as_ref() {
            scissor_from_rebased_bounds(pg.bounds.0, pg.bounds.1, center_f32, camera, w, h)
        } else if let Some(bb) = board.bbox {
            let bmin = [
                (bb.min.x - self.board_origin_nm.x) as f32,
                (bb.min.y - self.board_origin_nm.y) as f32,
            ];
            let bmax = [
                (bb.max.x - self.board_origin_nm.x) as f32,
                (bb.max.y - self.board_origin_nm.y) as f32,
            ];
            scissor_from_rebased_bounds(bmin, bmax, center_f32, camera, w, h)
        } else {
            None
        };

        if (tf_bytes.len() as u64) > self.block_tf_capacity {
            let new_cap = (tf_bytes.len() as u64).next_power_of_two();
            self.block_tf_buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("pcb_block_tf_uniform"),
                size: new_cap,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.block_tf_capacity = new_cap;
            self.block_tf_bind_group =
                create_block_tf_bg(device, &self.block_tf_bgl, &self.block_tf_buffer);
        }
        queue.write_buffer(&self.block_tf_buffer, 0, &tf_bytes);

        let targets = self.targets.as_ref().expect("frame targets allocated");
        let pipes = if use_msaa {
            &self.pipelines_4x
        } else {
            &self.pipelines_1x
        };
        let color_attachment = if use_msaa {
            wgpu::RenderPassColorAttachment {
                view: &targets.msaa_color_view,
                depth_slice: None,
                resolve_target: Some(&targets.resolved_color_view),
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Discard,
                },
            }
        } else {
            wgpu::RenderPassColorAttachment {
                view: &targets.resolved_color_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            }
        };
        let stencil_view = if use_msaa {
            &targets.msaa_stencil_view
        } else {
            &targets.stencil_1x_view
        };

        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("pcb_realistic_channel_pack"),
                color_attachments: &[Some(color_attachment)],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: stencil_view,
                    depth_ops: None,
                    stencil_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(0),
                        store: wgpu::StoreOp::Discard,
                    }),
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });

            pass.set_bind_group(0, &self.camera_bind_group, &[]);

            let mut active_pipeline: Option<ActivePipeline> = None;
            let mut active_tf_offset: Option<u32> = None;
            let mut bound_sdf_layer: Option<usize> = None;
            let mut bound_mesh_layer: Option<usize> = None;

            if any_needs_profile && let Some(pg) = self.profile_gpu.as_ref() {
                pass.set_scissor_rect(0, 0, w, h);
                pass.set_stencil_reference(STENCIL_PROFILE_BIT);
                pass.set_pipeline(&pipes.profile_stamp);
                active_pipeline = Some(ActivePipeline::ProfileStamp);
                pass.set_bind_group(1, &self.block_tf_bind_group, &[neutral_tf_offset]);
                active_tf_offset = Some(neutral_tf_offset);
                pass.set_vertex_buffer(0, pg.vertex_buffer.slice(..));
                pass.set_vertex_buffer(1, self.identity_mesh_instance_buffer.slice(..));
                pass.set_index_buffer(pg.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..pg.index_count, 0, 0..1);
                bound_sdf_layer = None;
                bound_mesh_layer = None;
            }

            // 1. Pack Copper (R), Mask Opening (G), and Silkscreen (B)
            let mut layer_slot: u32 = 0;
            for plan in color_plans {
                layer_slot += 1;
                if layer_slot > MAX_LAYER_SLOT {
                    pass.set_scissor_rect(0, 0, w, h);
                    pass.set_pipeline(&pipes.stencil_reset);
                    active_pipeline = Some(ActivePipeline::StencilReset);
                    if active_tf_offset != Some(neutral_tf_offset) {
                        pass.set_bind_group(1, &self.block_tf_bind_group, &[neutral_tf_offset]);
                        active_tf_offset = Some(neutral_tf_offset);
                    }
                    pass.draw(0..3, 0..1);
                    layer_slot = 1;
                }

                let (sx, sy, sw, sh) = plan.scissor;
                pass.set_scissor_rect(sx, sy, sw, sh);
                pass.set_stencil_reference(layer_slot);

                if plan.clip_to_profile {
                    if active_pipeline != Some(ActivePipeline::OutsideProfileLock) {
                        pass.set_pipeline(&pipes.outside_profile_lock);
                        active_pipeline = Some(ActivePipeline::OutsideProfileLock);
                    }
                    if active_tf_offset != Some(neutral_tf_offset) {
                        pass.set_bind_group(1, &self.block_tf_bind_group, &[neutral_tf_offset]);
                        active_tf_offset = Some(neutral_tf_offset);
                    }
                    pass.draw(0..3, 0..1);
                }

                let layer_res = &self.layers[plan.layer_idx];
                for op in plan.ops {
                    match op {
                        RecordedOp::Sdf {
                            polarity,
                            tf_offset,
                            start,
                            count,
                        } => {
                            let Some(sdf_buf) = layer_res.sdf_buffer.as_ref() else {
                                continue;
                            };
                            let is_paint = (polarity == Polarity::Dark) ^ plan.effective_invert;
                            let want = if is_paint {
                                ActivePipeline::SdfAdd
                            } else {
                                ActivePipeline::SdfMask
                            };
                            if active_pipeline != Some(want) {
                                pass.set_pipeline(match want {
                                    ActivePipeline::SdfAdd => &pipes.sdf_add,
                                    ActivePipeline::SdfMask => &pipes.sdf_mask,
                                    _ => unreachable!(),
                                });
                                active_pipeline = Some(want);
                            }
                            if bound_sdf_layer != Some(plan.layer_idx) {
                                pass.set_vertex_buffer(0, sdf_buf.slice(..));
                                bound_sdf_layer = Some(plan.layer_idx);
                                bound_mesh_layer = None;
                            }
                            if active_tf_offset != Some(tf_offset) {
                                pass.set_bind_group(1, &self.block_tf_bind_group, &[tf_offset]);
                                active_tf_offset = Some(tf_offset);
                            }
                            pass.draw(0..6, start..(start + count));
                        }
                        RecordedOp::Mesh {
                            polarity,
                            tf_offset,
                            index_start,
                            index_count,
                            instance_start,
                            instance_count,
                        } => {
                            let (Some(vb), Some(ib), Some(inst_b)) = (
                                layer_res.mesh_vertex_buffer.as_ref(),
                                layer_res.mesh_index_buffer.as_ref(),
                                layer_res.mesh_instance_buffer.as_ref(),
                            ) else {
                                continue;
                            };
                            let is_paint = (polarity == Polarity::Dark) ^ plan.effective_invert;
                            let want = if is_paint {
                                ActivePipeline::MeshAdd
                            } else {
                                ActivePipeline::MeshMask
                            };
                            if active_pipeline != Some(want) {
                                pass.set_pipeline(match want {
                                    ActivePipeline::MeshAdd => &pipes.mesh_add,
                                    ActivePipeline::MeshMask => &pipes.mesh_mask,
                                    _ => unreachable!(),
                                });
                                active_pipeline = Some(want);
                            }
                            if bound_mesh_layer != Some(plan.layer_idx) {
                                pass.set_vertex_buffer(0, vb.slice(..));
                                pass.set_vertex_buffer(1, inst_b.slice(..));
                                pass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
                                bound_mesh_layer = Some(plan.layer_idx);
                                bound_sdf_layer = None;
                            }
                            if active_tf_offset != Some(tf_offset) {
                                pass.set_bind_group(1, &self.block_tf_bind_group, &[tf_offset]);
                                active_tf_offset = Some(tf_offset);
                            }
                            pass.draw_indexed(
                                index_start..(index_start + index_count),
                                0,
                                instance_start..(instance_start + instance_count),
                            );
                        }
                    }
                }

                if plan.effective_invert {
                    if active_pipeline != Some(ActivePipeline::FullscreenAdd) {
                        pass.set_pipeline(&pipes.fullscreen_add);
                        active_pipeline = Some(ActivePipeline::FullscreenAdd);
                    }
                    if active_tf_offset != Some(plan.layer_tf_offset) {
                        pass.set_bind_group(
                            1,
                            &self.block_tf_bind_group,
                            &[plan.layer_tf_offset],
                        );
                        active_tf_offset = Some(plan.layer_tf_offset);
                    }
                    pass.draw(0..3, 0..1);
                }
            }

            // 2. Pack Substrate (A): punch piercing drills into stencil, then paint BoardProfile / bbox
            if let Some((sub_x, sub_y, sub_w, sub_h)) = substrate_scissor {
                layer_slot += 1;
                if layer_slot > MAX_LAYER_SLOT {
                    pass.set_scissor_rect(0, 0, w, h);
                    pass.set_pipeline(&pipes.stencil_reset);
                    active_pipeline = Some(ActivePipeline::StencilReset);
                    if active_tf_offset != Some(neutral_tf_offset) {
                        pass.set_bind_group(1, &self.block_tf_bind_group, &[neutral_tf_offset]);
                        active_tf_offset = Some(neutral_tf_offset);
                    }
                    pass.draw(0..3, 0..1);
                    layer_slot = 1;
                }
                pass.set_stencil_reference(layer_slot);

                // Stamp piercing drills & rout slots into substrate_slot (stencil-only mask)
                for dplan in drill_plans {
                    let (dx, dy, dw, dh) = dplan.scissor;
                    pass.set_scissor_rect(dx, dy, dw, dh);
                    let layer_res = &self.layers[dplan.layer_idx];
                    for op in dplan.ops {
                        match op {
                            RecordedOp::Sdf {
                                polarity: Polarity::Dark,
                                tf_offset,
                                start,
                                count,
                            } => {
                                let Some(sdf_buf) = layer_res.sdf_buffer.as_ref() else {
                                    continue;
                                };
                                if active_pipeline != Some(ActivePipeline::SdfMask) {
                                    pass.set_pipeline(&pipes.sdf_mask);
                                    active_pipeline = Some(ActivePipeline::SdfMask);
                                }
                                if bound_sdf_layer != Some(dplan.layer_idx) {
                                    pass.set_vertex_buffer(0, sdf_buf.slice(..));
                                    bound_sdf_layer = Some(dplan.layer_idx);
                                    bound_mesh_layer = None;
                                }
                                if active_tf_offset != Some(tf_offset) {
                                    pass.set_bind_group(
                                        1,
                                        &self.block_tf_bind_group,
                                        &[tf_offset],
                                    );
                                    active_tf_offset = Some(tf_offset);
                                }
                                pass.draw(0..6, start..(start + count));
                            }
                            RecordedOp::Mesh {
                                polarity: Polarity::Dark,
                                tf_offset,
                                index_start,
                                index_count,
                                instance_start,
                                instance_count,
                            } => {
                                let (Some(vb), Some(ib), Some(inst_b)) = (
                                    layer_res.mesh_vertex_buffer.as_ref(),
                                    layer_res.mesh_index_buffer.as_ref(),
                                    layer_res.mesh_instance_buffer.as_ref(),
                                ) else {
                                    continue;
                                };
                                if active_pipeline != Some(ActivePipeline::MeshMask) {
                                    pass.set_pipeline(&pipes.mesh_mask);
                                    active_pipeline = Some(ActivePipeline::MeshMask);
                                }
                                if bound_mesh_layer != Some(dplan.layer_idx) {
                                    pass.set_vertex_buffer(0, vb.slice(..));
                                    pass.set_vertex_buffer(1, inst_b.slice(..));
                                    pass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
                                    bound_mesh_layer = Some(dplan.layer_idx);
                                    bound_sdf_layer = None;
                                }
                                if active_tf_offset != Some(tf_offset) {
                                    pass.set_bind_group(
                                        1,
                                        &self.block_tf_bind_group,
                                        &[tf_offset],
                                    );
                                    active_tf_offset = Some(tf_offset);
                                }
                                pass.draw_indexed(
                                    index_start..(index_start + index_count),
                                    0,
                                    instance_start..(instance_start + instance_count),
                                );
                            }
                            _ => {}
                        }
                    }
                }

                // Paint FR4 board substrate into A channel where stencil != substrate_slot
                pass.set_scissor_rect(sub_x, sub_y, sub_w, sub_h);
                if let Some(pg) = self.profile_gpu.as_ref() {
                    pass.set_pipeline(&pipes.mesh_add);
                    pass.set_bind_group(1, &self.block_tf_bind_group, &[alpha_tf_offset]);
                    pass.set_vertex_buffer(0, pg.vertex_buffer.slice(..));
                    pass.set_vertex_buffer(1, self.identity_mesh_instance_buffer.slice(..));
                    pass.set_index_buffer(pg.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
                    pass.draw_indexed(0..pg.index_count, 0, 0..1);
                } else {
                    pass.set_pipeline(&pipes.fullscreen_add);
                    pass.set_bind_group(1, &self.block_tf_bind_group, &[alpha_tf_offset]);
                    pass.draw(0..3, 0..1);
                }
            }
        }

        self.has_rendered_content = true;
        self.rendered_key = Some(render_key);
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
        }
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
        if self.targets.as_ref().is_some_and(|t| t.size == (width, height)) {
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
            size: (width, height),
        });
        self.rendered_key = None;
    }
}

#[allow(clippy::too_many_arguments)]
fn collect_block_ops(
    data: &LayerGpuData,
    block_idx: Option<usize>,
    parent_affine: Affine2D,
    invert_polarity: bool,
    current_tf_offset: u32,
    color_premul: [f32; 4],
    board_origin_nm: PointNm,
    view_min: [f32; 2],
    view_max: [f32; 2],
    align: usize,
    tf_bytes: &mut Vec<u8>,
    ops: &mut Vec<RecordedOp>,
    depth: usize,
) {
    if depth > MAX_BLOCK_RECURSION_DEPTH {
        return;
    }

    let block = match block_idx {
        Some(idx) => match data.blocks.get(idx) {
            Some(b) => b,
            None => return,
        },
        None => &data.top_level,
    };

    // Emit in REVERSE painter's order so the topmost primitive claims stencil first.
    for item in block.items.iter().rev() {
        match *item {
            DrawItem::SdfRun(run) => {
                if !run_visible_in_view(
                    block_idx.is_some(),
                    parent_affine,
                    run.bounds_min,
                    run.bounds_max,
                    board_origin_nm,
                    view_min,
                    view_max,
                ) {
                    continue;
                }
                let polarity = if invert_polarity {
                    run.polarity.toggled()
                } else {
                    run.polarity
                };
                push_coalesced_sdf_op(ops, polarity, current_tf_offset, run.start, run.count);
            }
            DrawItem::MeshRun {
                polarity,
                index_start,
                index_count,
                instance_start,
                instance_count,
                bounds_min,
                bounds_max,
            } => {
                if !run_visible_in_view(
                    block_idx.is_some(),
                    parent_affine,
                    bounds_min,
                    bounds_max,
                    board_origin_nm,
                    view_min,
                    view_max,
                ) {
                    continue;
                }
                let eff_pol = if invert_polarity {
                    polarity.toggled()
                } else {
                    polarity
                };
                push_coalesced_mesh_op(
                    ops,
                    eff_pol,
                    current_tf_offset,
                    index_start,
                    index_count,
                    instance_start,
                    instance_count,
                );
            }
            DrawItem::BlockCall {
                block_id,
                offset_nm,
                transform,
                invert_polarity: call_invert,
            } => {
                let Some(child_block) = data.blocks.get(block_id.0 as usize) else {
                    continue;
                };
                let child_local = Affine2D::from_aperture_transform(transform, offset_nm);
                let child_world = if block_idx.is_none() {
                    child_local
                } else {
                    parent_affine.compose(child_local)
                };

                if let Some((bmin, bmax)) = child_block.bounds {
                    let (wmin, wmax) =
                        child_world.transform_bounds_rebased(bmin, bmax, board_origin_nm);
                    if !aabb_intersects(wmin, wmax, view_min, view_max) {
                        continue;
                    }
                }

                let tf_u = DrawTransformUniform::from_affine_rebased(
                    child_world,
                    board_origin_nm,
                    color_premul,
                );
                let child_tf_offset = push_aligned_uniform(tf_bytes, align, &tf_u);
                collect_block_ops(
                    data,
                    Some(block_id.0 as usize),
                    child_world,
                    invert_polarity ^ call_invert,
                    child_tf_offset,
                    color_premul,
                    board_origin_nm,
                    view_min,
                    view_max,
                    align,
                    tf_bytes,
                    ops,
                    depth + 1,
                );
            }
        }
    }
}

#[inline]
fn run_visible_in_view(
    in_block: bool,
    parent_affine: Affine2D,
    bounds_min: [f32; 2],
    bounds_max: [f32; 2],
    board_origin_nm: PointNm,
    view_min: [f32; 2],
    view_max: [f32; 2],
) -> bool {
    if in_block {
        let (wmin, wmax) =
            parent_affine.transform_bounds_rebased(bounds_min, bounds_max, board_origin_nm);
        aabb_intersects(wmin, wmax, view_min, view_max)
    } else {
        aabb_intersects(bounds_min, bounds_max, view_min, view_max)
    }
}

#[inline]
fn push_coalesced_sdf_op(
    ops: &mut Vec<RecordedOp>,
    polarity: Polarity,
    tf_offset: u32,
    start: u32,
    count: u32,
) {
    if let Some(RecordedOp::Sdf {
        polarity: p,
        tf_offset: t,
        start: s,
        count: c,
    }) = ops.last_mut()
        && *p == polarity
        && *t == tf_offset
    {
        if start + count == *s {
            *s = start;
            *c += count;
            return;
        }
        if *s + *c == start {
            *c += count;
            return;
        }
    }
    ops.push(RecordedOp::Sdf {
        polarity,
        tf_offset,
        start,
        count,
    });
}

#[inline]
fn push_coalesced_mesh_op(
    ops: &mut Vec<RecordedOp>,
    polarity: Polarity,
    tf_offset: u32,
    index_start: u32,
    index_count: u32,
    instance_start: u32,
    instance_count: u32,
) {
    if let Some(RecordedOp::Mesh {
        polarity: p,
        tf_offset: t,
        index_start: is,
        index_count: ic,
        instance_start: ins,
        instance_count: inc,
    }) = ops.last_mut()
        && *p == polarity
        && *t == tf_offset
    {
        // Coalesce contiguous direct-region mesh runs (identity instance 0, count 1).
        if *ins == 0 && *inc == 1 && instance_start == 0 && instance_count == 1 {
            if index_start + index_count == *is {
                *is = index_start;
                *ic += index_count;
                return;
            }
            if *is + *ic == index_start {
                *ic += index_count;
                return;
            }
        }
        // Coalesce contiguous instanced macro chunks sharing the same index slice.
        if *is == index_start && *ic == index_count {
            if instance_start + instance_count == *ins {
                *ins = instance_start;
                *inc += instance_count;
                return;
            }
            if *ins + *inc == instance_start {
                *inc += instance_count;
                return;
            }
        }
    }
    ops.push(RecordedOp::Mesh {
        polarity,
        tf_offset,
        index_start,
        index_count,
        instance_start,
        instance_count,
    });
}

fn scissor_from_rebased_bounds(
    bmin: [f32; 2],
    bmax: [f32; 2],
    center_f32: [f32; 2],
    camera: &Camera2D,
    viewport_w: u32,
    viewport_h: u32,
) -> Option<(u32, u32, u32, u32)> {
    let inv_nm_per_px = 1.0 / camera.nm_per_pixel.max(1e-9);
    let mut dx0 = (bmin[0] as f64 - center_f32[0] as f64) * inv_nm_per_px;
    let mut dx1 = (bmax[0] as f64 - center_f32[0] as f64) * inv_nm_per_px;
    if camera.flipped_x {
        dx0 = -dx0;
        dx1 = -dx1;
    }
    let dy0 = (bmin[1] as f64 - center_f32[1] as f64) * inv_nm_per_px;
    let dy1 = (bmax[1] as f64 - center_f32[1] as f64) * inv_nm_per_px;

    let margin = 4.0;
    let px_min = (viewport_w as f64 * 0.5 + dx0.min(dx1)).floor() - margin;
    let px_max = (viewport_w as f64 * 0.5 + dx0.max(dx1)).ceil() + margin;
    let py_min = (viewport_h as f64 * 0.5 - dy1).floor() - margin;
    let py_max = (viewport_h as f64 * 0.5 - dy0).ceil() + margin;

    let x0 = px_min.clamp(0.0, viewport_w as f64) as u32;
    let x1 = px_max.clamp(0.0, viewport_w as f64) as u32;
    let y0 = py_min.clamp(0.0, viewport_h as f64) as u32;
    let y1 = py_max.clamp(0.0, viewport_h as f64) as u32;

    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    Some((x0, y0, x1 - x0, y1 - y0))
}

#[inline]
fn layer_needs_semantic_invert(layer: &Layer, render_mask_film: bool) -> bool {
    match layer.role {
        LayerRole::Copper { .. } => layer.file_polarity == FilePolarity::Negative,
        LayerRole::SolderMask { .. } => {
            layer.file_polarity == FilePolarity::Negative && render_mask_film
        }
        _ => false,
    }
}

#[inline]
fn aabb_intersects(a_min: [f32; 2], a_max: [f32; 2], b_min: [f32; 2], b_max: [f32; 2]) -> bool {
    a_max[0] >= b_min[0] && a_min[0] <= b_max[0] && a_max[1] >= b_min[1] && a_min[1] <= b_max[1]
}

fn push_aligned_uniform<T: Pod>(buf: &mut Vec<u8>, align: usize, value: &T) -> u32 {
    let offset = buf.len() as u32;
    let bytes = bytemuck::bytes_of(value);
    buf.extend_from_slice(bytes);
    let rem = buf.len() % align;
    if rem != 0 {
        buf.resize(buf.len() + (align - rem), 0);
    }
    offset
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

fn drill_pierces_side(span: LayerSpan, side: Side, max_copper_idx: u16) -> bool {
    match span {
        LayerSpan::ThroughHole => true,
        LayerSpan::Blind { from, to } | LayerSpan::Backdrill { from, to } => match side {
            Side::Top => from == 1 || to == 1,
            Side::Bottom => from == max_copper_idx || to == max_copper_idx,
        },
        LayerSpan::Buried { .. } => false,
    }
}
