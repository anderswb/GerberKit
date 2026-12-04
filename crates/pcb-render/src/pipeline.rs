//! Unified single-pass `4x` MSAA / interactive `1x` `R8Unorm` layer renderer
//! and single-pass `Texture2DArray` fullscreen compositor.

use std::mem::size_of;

use bytemuck::{Pod, Zeroable};
use pcb_ir::{Board, FilePolarity, Layer, LayerDisplay, LayerRole, PointNm, Polarity};
use wgpu::util::DeviceExt;

use crate::camera::Camera2D;
use crate::mesh::{
    Affine2D, DrawItem, LayerGpuData, MeshInstance, MeshVertex, ProfileGpuData, SdfInstance,
    build_all_layers_gpu_data, build_layer_gpu_data, build_profile_gpu_data,
};

const MSAA_SAMPLE_COUNT: u32 = 4;
const MAX_BLOCK_RECURSION_DEPTH: usize = 32;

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
struct BlockTransformUniform {
    m0: [f32; 2],
    m1: [f32; 2],
    translate: [f32; 2],
    inv_scale: f32,
    _pad: f32,
}

impl BlockTransformUniform {
    const IDENTITY: Self = Self {
        m0: [1.0, 0.0],
        m1: [0.0, 1.0],
        translate: [0.0, 0.0],
        inv_scale: 1.0,
        _pad: 0.0,
    };

    fn from_affine_rebased(affine: Affine2D, origin_nm: PointNm) -> Self {
        Self {
            m0: [affine.m0[0] as f32, affine.m0[1] as f32],
            m1: [affine.m1[0] as f32, affine.m1[1] as f32],
            translate: [
                (affine.t[0] - origin_nm.x as f64) as f32,
                (affine.t[1] - origin_nm.y as f64) as f32,
            ],
            inv_scale: (1.0 / affine.scale.max(1e-9)) as f32,
            _pad: 0.0,
        }
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct CompositeHeader {
    layer_count: u32,
    _pad: [u32; 3],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct CompositeLayerEntry {
    color_rgba: [f32; 4],
    slice_index: u32,
    flags: u32,
    _pad: [u32; 2],
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct RenderKey {
    camera: Camera2D,
    viewport_size: (u32, u32),
    board_origin_nm: PointNm,
    msaa: bool,
}

struct LayerGpuResources {
    data: LayerGpuData,
    sdf_buffer: Option<wgpu::Buffer>,
    mesh_vertex_buffer: Option<wgpu::Buffer>,
    mesh_index_buffer: Option<wgpu::Buffer>,
    mesh_instance_buffer: Option<wgpu::Buffer>,
    /// Assigned slice inside `layer_array` (lazily allocated when visible).
    slice_index: Option<u32>,
    rendered_key: Option<RenderKey>,
}

struct LayerArrayAtlas {
    _texture: wgpu::Texture,
    array_view: wgpu::TextureView,
    slice_views: Vec<wgpu::TextureView>,
    size: (u32, u32),
    capacity: u32,
}

struct ProfileGpuResources {
    vertex_buffer: wgpu::Buffer,
    index_buffer: wgpu::Buffer,
    index_count: u32,
}

struct ProfileTarget {
    _texture: wgpu::Texture,
    view: wgpu::TextureView,
    size: (u32, u32),
    rendered_key: Option<RenderKey>,
}

/// Recorded draw op for a single dirty layer during `prepare_frame`.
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActivePipeline {
    SdfDark,
    SdfClear,
    MeshDark,
    MeshClear,
}

/// Persistent `wgpu` renderer state managing shared transient `4x` MSAA memory,
/// a `1x R8Unorm` `Texture2DArray` layer atlas, and a single-pass fullscreen compositor.
pub struct BoardRenderer {
    pub viewport_size: (u32, u32),
    target_format: wgpu::TextureFormat,
    uniform_align: u32,

    // 4x MSAA pipelines (settled crisp quality & headless golden renders)
    sdf_dark_4x: wgpu::RenderPipeline,
    sdf_clear_4x: wgpu::RenderPipeline,
    mesh_dark_4x: wgpu::RenderPipeline,
    mesh_clear_4x: wgpu::RenderPipeline,

    // 1x non-MSAA pipelines (blazing-fast interactive pan/zoom)
    sdf_dark_1x: wgpu::RenderPipeline,
    sdf_clear_1x: wgpu::RenderPipeline,
    mesh_dark_1x: wgpu::RenderPipeline,
    mesh_clear_1x: wgpu::RenderPipeline,

    // Single-pass multi-layer compositor
    composite_pipeline: wgpu::RenderPipeline,

    // Shared bind group layouts
    block_tf_bgl: wgpu::BindGroupLayout,
    composite_bgl: wgpu::BindGroupLayout,

    // Camera uniform
    camera_buffer: wgpu::Buffer,
    camera_bind_group: wgpu::BindGroup,

    // Dynamic uniform buffer for BlockTransformUniform
    block_tf_buffer: wgpu::Buffer,
    block_tf_capacity: u64,
    block_tf_bind_group: wgpu::BindGroup,

    // Single-pass composite buffers & bind group
    composite_header_buffer: wgpu::Buffer,
    composite_layers_buffer: wgpu::Buffer,
    composite_layers_capacity: u64,
    composite_sampler: wgpu::Sampler,
    composite_bind_group: Option<wgpu::BindGroup>,
    composite_layer_count: u32,

    // 1x1 white fallback texture when BoardProfile is absent
    _fallback_white_tex: wgpu::Texture,
    fallback_white_view: wgpu::TextureView,

    // Shared transient 4x MSAA R8Unorm texture
    msaa_texture: Option<wgpu::Texture>,
    msaa_view: Option<wgpu::TextureView>,
    msaa_size: (u32, u32),

    // Per-layer 1x R8Unorm Texture2DArray atlas
    layer_atlas: Option<LayerArrayAtlas>,
    next_free_slice: u32,

    // Board-specific resources
    board_origin_nm: PointNm,
    layers: Vec<LayerGpuResources>,
    profile_gpu: Option<ProfileGpuResources>,
    profile_target: Option<ProfileTarget>,
    identity_mesh_instance_buffer: wgpu::Buffer,
}

impl BoardRenderer {
    /// Create a new `BoardRenderer` targeting `target_format` (e.g. `Rgba8UnormSrgb` or `Rgba8Unorm`).
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target_format: wgpu::TextureFormat,
    ) -> Self {
        let uniform_align = device.limits().min_uniform_buffer_offset_alignment.max(32);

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
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: true,
                    min_binding_size: wgpu::BufferSize::new(
                        size_of::<BlockTransformUniform>() as u64,
                    ),
                },
                count: None,
            }],
        });

        let composite_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("pcb_composite_bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(size_of::<CompositeHeader>() as u64),
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(
                            size_of::<CompositeLayerEntry>() as u64,
                        ),
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2Array,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        let sdf_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("pcb_sdf_wgsl"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/sdf.wgsl").into()),
        });
        let mesh_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("pcb_mesh_wgsl"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/mesh.wgsl").into()),
        });
        let composite_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("pcb_composite_wgsl"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/composite.wgsl").into()),
        });

        let geom_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("pcb_geom_pipeline_layout"),
            bind_group_layouts: &[Some(&camera_bgl), Some(&block_tf_bgl)],
            immediate_size: 0,
        });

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

        let make_sdf_pipeline = |label: &str, fs_entry: &str, sample_count: u32| {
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
                    targets: &[Some(wgpu::ColorTargetState {
                        format: wgpu::TextureFormat::R8Unorm,
                        blend: None,
                        write_mask: wgpu::ColorWrites::RED,
                    })],
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                }),
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    cull_mode: None,
                    ..Default::default()
                },
                depth_stencil: None,
                multisample: wgpu::MultisampleState {
                    count: sample_count,
                    mask: !0,
                    alpha_to_coverage_enabled: false,
                },
                multiview_mask: None,
                cache: None,
            })
        };

        let sdf_dark_4x = make_sdf_pipeline("pcb_sdf_dark_4x", "fs_dark", MSAA_SAMPLE_COUNT);
        let sdf_clear_4x = make_sdf_pipeline("pcb_sdf_clear_4x", "fs_clear", MSAA_SAMPLE_COUNT);
        let sdf_dark_1x = make_sdf_pipeline("pcb_sdf_dark_1x", "fs_dark", 1);
        let sdf_clear_1x = make_sdf_pipeline("pcb_sdf_clear_1x", "fs_clear", 1);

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

        let make_mesh_pipeline = |label: &str, fs_entry: &str, sample_count: u32| {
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
                    targets: &[Some(wgpu::ColorTargetState {
                        format: wgpu::TextureFormat::R8Unorm,
                        blend: None,
                        write_mask: wgpu::ColorWrites::RED,
                    })],
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                }),
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    cull_mode: None,
                    ..Default::default()
                },
                depth_stencil: None,
                multisample: wgpu::MultisampleState {
                    count: sample_count,
                    mask: !0,
                    alpha_to_coverage_enabled: false,
                },
                multiview_mask: None,
                cache: None,
            })
        };

        let mesh_dark_4x = make_mesh_pipeline("pcb_mesh_dark_4x", "fs_dark", MSAA_SAMPLE_COUNT);
        let mesh_clear_4x = make_mesh_pipeline("pcb_mesh_clear_4x", "fs_clear", MSAA_SAMPLE_COUNT);
        let mesh_dark_1x = make_mesh_pipeline("pcb_mesh_dark_1x", "fs_dark", 1);
        let mesh_clear_1x = make_mesh_pipeline("pcb_mesh_clear_1x", "fs_clear", 1);

        let composite_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("pcb_composite_pipeline_layout"),
                bind_group_layouts: &[Some(&composite_bgl)],
                immediate_size: 0,
            });

        let composite_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("pcb_composite_pipeline"),
            layout: Some(&composite_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &composite_shader,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &composite_shader,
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

        let composite_header_buffer =
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("pcb_composite_header"),
                contents: bytemuck::bytes_of(&CompositeHeader::zeroed()),
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            });
        let composite_layers_capacity = (size_of::<CompositeLayerEntry>() as u64) * 64;
        let composite_layers_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("pcb_composite_layers"),
            size: composite_layers_capacity,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let composite_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("pcb_composite_sampler"),
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Nearest,
            ..Default::default()
        });

        let fallback_white_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("pcb_fallback_white_r8"),
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &fallback_white_tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &[255u8],
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(1),
                rows_per_image: Some(1),
            },
            wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
        );
        let fallback_white_view =
            fallback_white_tex.create_view(&wgpu::TextureViewDescriptor::default());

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
            sdf_dark_4x,
            sdf_clear_4x,
            mesh_dark_4x,
            mesh_clear_4x,
            sdf_dark_1x,
            sdf_clear_1x,
            mesh_dark_1x,
            mesh_clear_1x,
            composite_pipeline,
            block_tf_bgl,
            composite_bgl,
            camera_buffer,
            camera_bind_group,
            block_tf_buffer,
            block_tf_capacity,
            block_tf_bind_group,
            composite_header_buffer,
            composite_layers_buffer,
            composite_layers_capacity,
            composite_sampler,
            composite_bind_group: None,
            composite_layer_count: 0,
            _fallback_white_tex: fallback_white_tex,
            fallback_white_view,
            msaa_texture: None,
            msaa_view: None,
            msaa_size: (0, 0),
            layer_atlas: None,
            next_free_slice: 0,
            board_origin_nm: PointNm::ZERO,
            layers: Vec::new(),
            profile_gpu: None,
            profile_target: None,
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
        self.next_free_slice = 0;
        self.composite_bind_group = None;

        self.profile_gpu = board
            .profile
            .as_ref()
            .and_then(|p| build_profile_gpu_data(p, board.board_origin_nm))
            .map(|pg| upload_profile_gpu(device, &pg));
        self.profile_target = None;
    }

    /// Re-upload a single layer (e.g. after live Excellon format override) without rebuilding others.
    pub fn sync_layer(&mut self, device: &wgpu::Device, board: &Board, layer_index: usize) {
        let Some(layer) = board.layers.get(layer_index) else {
            return;
        };
        let prev_slice = self.layers.get(layer_index).and_then(|l| l.slice_index);
        let data = build_layer_gpu_data(layer, self.board_origin_nm);
        let mut res = upload_layer_gpu(device, data);
        res.slice_index = prev_slice;
        if layer_index < self.layers.len() {
            self.layers[layer_index] = res;
        }
    }

    /// Update viewport dimensions; lazily invalidates per-layer `1x R8Unorm` atlas on resize.
    pub fn resize(&mut self, width: u32, height: u32) {
        let new_size = (width.max(1), height.max(1));
        if self.viewport_size != new_size {
            self.viewport_size = new_size;
        }
    }

    /// Render any visible dirty layers at `4x` MSAA and prepare the single-pass compositor.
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
        let (w, h) = self.viewport_size;
        if w == 0 || h == 0 || self.layers.len() != board.layers.len() {
            self.composite_layer_count = 0;
            return;
        }

        let display_for = |idx: usize, layer: &Layer| -> LayerDisplay {
            display_overrides
                .and_then(|s| s.get(idx).copied())
                .unwrap_or(layer.display)
        };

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

        let render_key = RenderKey {
            camera: *camera,
            viewport_size: (w, h),
            board_origin_nm: self.board_origin_nm,
            msaa: use_msaa,
        };

        // Assign lazy atlas slices to any newly visible layers
        for (idx, layer) in board.layers.iter().enumerate() {
            if display_for(idx, layer).visible && self.layers[idx].slice_index.is_none() {
                self.layers[idx].slice_index = Some(self.next_free_slice);
                self.next_free_slice += 1;
            }
        }

        let needed_slices = self.next_free_slice.max(1);
        let mut atlas_recreated = false;
        if self
            .layer_atlas
            .as_ref()
            .is_none_or(|a| a.size != (w, h) || a.capacity < needed_slices)
        {
            let cap = needed_slices.next_power_of_two().max(4);
            self.layer_atlas = Some(create_layer_atlas(device, w, h, cap));
            for l in &mut self.layers {
                l.rendered_key = None;
            }
            atlas_recreated = true;
        }

        // Determine if any visible layer needs the BoardProfile mask
        let any_needs_profile = self.profile_gpu.is_some()
            && board.layers.iter().enumerate().any(|(idx, l)| {
                let d = display_for(idx, l);
                d.visible && layer_needs_semantic_invert(l, d.render_mask_film)
            });

        let profile_dirty = any_needs_profile
            && self
                .profile_target
                .as_ref()
                .is_none_or(|pt| pt.size != (w, h) || pt.rendered_key != Some(render_key));

        let dirty_layers: Vec<usize> = board
            .layers
            .iter()
            .enumerate()
            .filter_map(|(idx, layer)| {
                if !display_for(idx, layer).visible {
                    return None;
                }
                let dirty = self.layers[idx].rendered_key != Some(render_key);
                dirty.then_some(idx)
            })
            .collect();

        let mut profile_recreated = false;
        if profile_dirty || !dirty_layers.is_empty() {
            if use_msaa {
                self.ensure_msaa_target(device, w, h);
            }

            let align = self.uniform_align as usize;
            let mut tf_bytes: Vec<u8> = Vec::with_capacity(align * 8);
            let identity_tf_offset = push_aligned_uniform(
                &mut tf_bytes,
                align,
                &BlockTransformUniform::IDENTITY,
            );

            let margin = (4.0 * camera.nm_per_pixel) as f32;
            let view_min = [
                center_f32[0] - (half_w_nm as f32) - margin,
                center_f32[1] - (half_h_nm as f32) - margin,
            ];
            let view_max = [
                center_f32[0] + (half_w_nm as f32) + margin,
                center_f32[1] + (half_h_nm as f32) + margin,
            ];

            let mut recorded_layers: Vec<(usize, Vec<RecordedOp>)> =
                Vec::with_capacity(dirty_layers.len());
            for &idx in &dirty_layers {
                let mut ops = Vec::new();
                collect_block_ops(
                    &self.layers[idx].data,
                    None,
                    Affine2D::IDENTITY,
                    false,
                    identity_tf_offset,
                    self.board_origin_nm,
                    view_min,
                    view_max,
                    align,
                    &mut tf_bytes,
                    &mut ops,
                    0,
                );
                recorded_layers.push((idx, ops));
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

            let (sdf_dark, sdf_clear, mesh_dark, mesh_clear) = if use_msaa {
                (
                    &self.sdf_dark_4x,
                    &self.sdf_clear_4x,
                    &self.mesh_dark_4x,
                    &self.mesh_clear_4x,
                )
            } else {
                (
                    &self.sdf_dark_1x,
                    &self.sdf_clear_1x,
                    &self.mesh_dark_1x,
                    &self.mesh_clear_1x,
                )
            };

            // 1. Render BoardProfile mask if dirty
            if profile_dirty {
                if self.profile_target.as_ref().is_none_or(|pt| pt.size != (w, h)) {
                    let tex = create_r8_target_texture(device, "pcb_profile_mask_1x", w, h);
                    let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
                    self.profile_target = Some(ProfileTarget {
                        _texture: tex,
                        view,
                        size: (w, h),
                        rendered_key: None,
                    });
                    profile_recreated = true;
                }

                if let (Some(pg), Some(pt)) =
                    (self.profile_gpu.as_ref(), self.profile_target.as_mut())
                {
                    let attachment = if use_msaa {
                        wgpu::RenderPassColorAttachment {
                            view: self.msaa_view.as_ref().expect("msaa allocated"),
                            depth_slice: None,
                            resolve_target: Some(&pt.view),
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                                store: wgpu::StoreOp::Discard,
                            },
                        }
                    } else {
                        wgpu::RenderPassColorAttachment {
                            view: &pt.view,
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                                store: wgpu::StoreOp::Store,
                            },
                        }
                    };
                    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("pcb_profile_mask_pass"),
                        color_attachments: &[Some(attachment)],
                        depth_stencil_attachment: None,
                        timestamp_writes: None,
                        occlusion_query_set: None,
                        multiview_mask: None,
                    });
                    pass.set_pipeline(mesh_dark);
                    pass.set_bind_group(0, &self.camera_bind_group, &[]);
                    pass.set_bind_group(1, &self.block_tf_bind_group, &[identity_tf_offset]);
                    pass.set_vertex_buffer(0, pg.vertex_buffer.slice(..));
                    pass.set_vertex_buffer(1, self.identity_mesh_instance_buffer.slice(..));
                    pass.set_index_buffer(pg.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
                    pass.draw_indexed(0..pg.index_count, 0, 0..1);
                    pt.rendered_key = Some(render_key);
                }
            }

            // 2. Render each visible dirty layer into its atlas slice
            let atlas = self.layer_atlas.as_ref().expect("layer atlas allocated");
            for (idx, ops) in recorded_layers {
                let layer_res = &mut self.layers[idx];
                let Some(slice_idx) = layer_res.slice_index else {
                    continue;
                };
                let slice_view = &atlas.slice_views[slice_idx as usize];

                let attachment = if use_msaa {
                    wgpu::RenderPassColorAttachment {
                        view: self.msaa_view.as_ref().expect("msaa allocated"),
                        depth_slice: None,
                        resolve_target: Some(slice_view),
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                            store: wgpu::StoreOp::Discard,
                        },
                    }
                } else {
                    wgpu::RenderPassColorAttachment {
                        view: slice_view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                            store: wgpu::StoreOp::Store,
                        },
                    }
                };

                {
                    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("pcb_layer_pass"),
                        color_attachments: &[Some(attachment)],
                        depth_stencil_attachment: None,
                        timestamp_writes: None,
                        occlusion_query_set: None,
                        multiview_mask: None,
                    });

                    let mut active_pipeline: Option<ActivePipeline> = None;
                    let mut active_tf_offset: Option<u32> = None;
                    let mut bound_camera = false;

                    for op in ops {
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
                                let want = match polarity {
                                    Polarity::Dark => ActivePipeline::SdfDark,
                                    Polarity::Clear => ActivePipeline::SdfClear,
                                };
                                if active_pipeline != Some(want) {
                                    pass.set_pipeline(match want {
                                        ActivePipeline::SdfDark => sdf_dark,
                                        ActivePipeline::SdfClear => sdf_clear,
                                        _ => unreachable!(),
                                    });
                                    active_pipeline = Some(want);
                                    if !bound_camera {
                                        pass.set_bind_group(0, &self.camera_bind_group, &[]);
                                        bound_camera = true;
                                    }
                                    pass.set_vertex_buffer(0, sdf_buf.slice(..));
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
                                let want = match polarity {
                                    Polarity::Dark => ActivePipeline::MeshDark,
                                    Polarity::Clear => ActivePipeline::MeshClear,
                                };
                                if active_pipeline != Some(want) {
                                    pass.set_pipeline(match want {
                                        ActivePipeline::MeshDark => mesh_dark,
                                        ActivePipeline::MeshClear => mesh_clear,
                                        _ => unreachable!(),
                                    });
                                    active_pipeline = Some(want);
                                    if !bound_camera {
                                        pass.set_bind_group(0, &self.camera_bind_group, &[]);
                                        bound_camera = true;
                                    }
                                    pass.set_vertex_buffer(0, vb.slice(..));
                                    pass.set_vertex_buffer(1, inst_b.slice(..));
                                    pass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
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
                }
                layer_res.rendered_key = Some(render_key);
            }
        }

        // 3. Upload single-pass composite layer table (back-to-front)
        let has_profile = self.profile_target.is_some();
        let mut entries: Vec<CompositeLayerEntry> = Vec::with_capacity(board.layers.len());
        for (idx, layer) in board.layers.iter().enumerate().rev() {
            let disp = display_for(idx, layer);
            let Some(slice_index) = self.layers[idx].slice_index else {
                continue;
            };
            if !disp.visible {
                continue;
            }
            let mut flags = 0u32;
            if layer.image_polarity == Polarity::Clear {
                flags |= 1;
            }
            if layer_needs_semantic_invert(layer, disp.render_mask_film) {
                flags |= 2;
                if has_profile {
                    flags |= 4;
                }
            }
            let [r, g, b] = disp.color_rgb;
            entries.push(CompositeLayerEntry {
                color_rgba: [
                    (r as f32) / 255.0,
                    (g as f32) / 255.0,
                    (b as f32) / 255.0,
                    disp.opacity.clamp(0.0, 1.0),
                ],
                slice_index,
                flags,
                _pad: [0; 2],
            });
        }

        self.composite_layer_count = entries.len() as u32;
        let header = CompositeHeader {
            layer_count: self.composite_layer_count,
            _pad: [0; 3],
        };
        queue.write_buffer(&self.composite_header_buffer, 0, bytemuck::bytes_of(&header));

        let mut layers_buf_recreated = false;
        if !entries.is_empty() {
            let bytes: &[u8] = bytemuck::cast_slice(&entries);
            if (bytes.len() as u64) > self.composite_layers_capacity {
                let new_cap = (bytes.len() as u64).next_power_of_two();
                self.composite_layers_buffer = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("pcb_composite_layers"),
                    size: new_cap,
                    usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                self.composite_layers_capacity = new_cap;
                layers_buf_recreated = true;
            }
            queue.write_buffer(&self.composite_layers_buffer, 0, bytes);
        }

        if (self.composite_bind_group.is_none()
            || atlas_recreated
            || profile_recreated
            || layers_buf_recreated)
            && let Some(atlas) = self.layer_atlas.as_ref()
        {
            let profile_view = self
                .profile_target
                .as_ref()
                .map_or(&self.fallback_white_view, |pt| &pt.view);
            self.composite_bind_group = Some(device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("pcb_composite_bg"),
                layout: &self.composite_bgl,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: self.composite_header_buffer.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: self.composite_layers_buffer.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::TextureView(&atlas.array_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: wgpu::BindingResource::TextureView(profile_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: wgpu::BindingResource::Sampler(&self.composite_sampler),
                    },
                ],
            }));
        }
    }

    /// Composite all prepared visible layers into an active `wgpu::RenderPass` in ONE draw call.
    pub fn composite_into_pass(&self, pass: &mut wgpu::RenderPass<'_>) {
        if self.composite_layer_count == 0 {
            return;
        }
        let Some(bg) = self.composite_bind_group.as_ref() else {
            return;
        };
        pass.set_pipeline(&self.composite_pipeline);
        pass.set_bind_group(0, bg, &[]);
        pass.draw(0..3, 0..1);
    }

    /// Convenience method: prepare dirty layers and composite into `target_view` in one call.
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
        self.prepare_frame(device, queue, encoder, camera, board);
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("pcb_composite_pass"),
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

    fn ensure_msaa_target(&mut self, device: &wgpu::Device, width: u32, height: u32) {
        if self.msaa_size == (width, height) && self.msaa_view.is_some() {
            return;
        }
        let tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("pcb_shared_msaa_4x_r8"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: MSAA_SAMPLE_COUNT,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
        self.msaa_texture = Some(tex);
        self.msaa_view = Some(view);
        self.msaa_size = (width, height);
    }
}

#[allow(clippy::too_many_arguments)]
fn collect_block_ops(
    data: &LayerGpuData,
    block_idx: Option<usize>,
    parent_affine: Affine2D,
    invert_polarity: bool,
    current_tf_offset: u32,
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

    for item in &block.items {
        match *item {
            DrawItem::SdfRun(run) => {
                if block_idx.is_none()
                    && !aabb_intersects(run.bounds_min, run.bounds_max, view_min, view_max)
                {
                    continue;
                }
                let polarity = if invert_polarity {
                    run.polarity.toggled()
                } else {
                    run.polarity
                };
                ops.push(RecordedOp::Sdf {
                    polarity,
                    tf_offset: current_tf_offset,
                    start: run.start,
                    count: run.count,
                });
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
                if block_idx.is_none()
                    && !aabb_intersects(bounds_min, bounds_max, view_min, view_max)
                {
                    continue;
                }
                let eff_pol = if invert_polarity {
                    polarity.toggled()
                } else {
                    polarity
                };
                ops.push(RecordedOp::Mesh {
                    polarity: eff_pol,
                    tf_offset: current_tf_offset,
                    index_start,
                    index_count,
                    instance_start,
                    instance_count,
                });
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

                let tf_u = BlockTransformUniform::from_affine_rebased(child_world, board_origin_nm);
                let child_tf_offset = push_aligned_uniform(tf_bytes, align, &tf_u);
                collect_block_ops(
                    data,
                    Some(block_id.0 as usize),
                    child_world,
                    invert_polarity ^ call_invert,
                    child_tf_offset,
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
        slice_index: None,
        rendered_key: None,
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
    }
}

fn create_layer_atlas(
    device: &wgpu::Device,
    width: u32,
    height: u32,
    capacity: u32,
) -> LayerArrayAtlas {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("pcb_layer_atlas_r8"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: capacity,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::R8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let array_view = texture.create_view(&wgpu::TextureViewDescriptor {
        label: Some("pcb_layer_atlas_array_view"),
        dimension: Some(wgpu::TextureViewDimension::D2Array),
        base_array_layer: 0,
        array_layer_count: Some(capacity),
        ..Default::default()
    });
    let slice_views = (0..capacity)
        .map(|i| {
            texture.create_view(&wgpu::TextureViewDescriptor {
                label: Some("pcb_layer_atlas_slice_view"),
                dimension: Some(wgpu::TextureViewDimension::D2),
                base_array_layer: i,
                array_layer_count: Some(1),
                ..Default::default()
            })
        })
        .collect();
    LayerArrayAtlas {
        _texture: texture,
        array_view,
        slice_views,
        size: (width, height),
        capacity,
    }
}

fn create_r8_target_texture(
    device: &wgpu::Device,
    label: &str,
    width: u32,
    height: u32,
) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::R8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    })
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
                size: wgpu::BufferSize::new(size_of::<BlockTransformUniform>() as u64),
            }),
        }],
    })
}
