use wgpu::util::DeviceExt;

use super::*;

impl BoardRenderer {
    pub(super) fn ensure_targets(&mut self, device: &wgpu::Device, width: u32, height: u32) {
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

pub(super) fn upload_layer_gpu(device: &wgpu::Device, data: LayerGpuData) -> LayerGpuResources {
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

pub(super) fn upload_profile_gpu(
    device: &wgpu::Device,
    pg: &ProfileGpuData,
) -> ProfileGpuResources {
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

pub(super) fn create_block_tf_bg(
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
