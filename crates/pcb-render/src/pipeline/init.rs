use std::mem::size_of;

use wgpu::util::DeviceExt;

use super::*;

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
}
