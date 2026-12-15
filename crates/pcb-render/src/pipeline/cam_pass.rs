//! Standard CAM X-Ray single-pass reverse-order `Stencil8` frame preparation and spatial culling.

use bytemuck::Pod;
use pcb_ir::{Board, FilePolarity, Layer, LayerDisplay, LayerRole, PointNm, Polarity};

use crate::camera::Camera2D;
use crate::mesh::{Affine2D, DrawItem, LayerGpuData};
use crate::net_highlight::{
    NET_HIGHLIGHT_DIM_FACTOR, NET_HIGHLIGHT_HIDDEN_ALPHA, NET_HIGHLIGHT_VIA_ACCENT,
};
use crate::realistic::{RealisticStyle, RenderMode};

use super::{
    ActivePipeline, BoardRenderer, CameraUniform, DrawTransformUniform, MAX_BLOCK_RECURSION_DEPTH,
    MAX_LAYER_SLOT, PreparedLayerPlan, RecordedOp, RenderKey, STENCIL_PROFILE_BIT, VisibleLayerKey,
    create_block_tf_bg,
};

impl BoardRenderer {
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
                inverted: disp.inverted,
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
            net_highlight: self.net_highlight.as_ref().map(|h| {
                let vis = board
                    .layers
                    .iter()
                    .enumerate()
                    .map(|(i, l)| {
                        let disp = display_for(i, l);
                        (!disp.visible).then_some(disp.color_rgb)
                    })
                    .collect();
                (h.generation, vis)
            }),
        };
        let dim_factor = if render_key.net_highlight.is_some() {
            NET_HIGHLIGHT_DIM_FACTOR
        } else {
            1.0
        };

        if self.targets.as_ref().is_some_and(|t| t.size == (w, h))
            && self.rendered_key.as_ref() == Some(&render_key)
        {
            return;
        }

        if render_key.visible_layers.is_empty() && render_key.net_highlight.is_none() {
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
            let user_invert = vk.inverted;
            let clip_to_profile = (semantic_invert || user_invert) && self.profile_gpu.is_some();
            let effective_invert = raw_invert ^ semantic_invert ^ user_invert;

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
                if user_invert && !semantic_invert && !raw_invert {
                    match self.layers[idx].data.top_level.bounds {
                        Some((bmin, bmax)) => {
                            match scissor_from_rebased_bounds(bmin, bmax, center_f32, camera, w, h)
                            {
                                Some(sc) => sc,
                                None => continue,
                            }
                        }
                        None => (0, 0, w, h),
                    }
                } else {
                    (0, 0, w, h)
                }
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
            let a = f32::from_bits(vk.opacity_bits) * dim_factor;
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

        // Highlight draws: (tf_offset, index_start, index_count), back-to-front, bridges last.
        let mut highlight_draws: Vec<(u32, u32, u32)> = Vec::new();
        if let Some(hl) = self.net_highlight.as_ref() {
            let mut push = |rgb: [f32; 3], a: f32, start: u32, count: u32, tf: &mut Vec<u8>| {
                let color = [rgb[0] * a, rgb[1] * a, rgb[2] * a, a];
                let off = push_aligned_uniform(
                    tf,
                    align,
                    &DrawTransformUniform::identity_with_color(color),
                );
                highlight_draws.push((off, start, count));
            };
            for g in hl.groups.iter().rev() {
                let Some(layer_idx) = g.layer_idx else {
                    continue;
                };
                let Some(layer) = board.layers.get(layer_idx) else {
                    continue;
                };
                let disp = display_for(layer_idx, layer);
                let a = if disp.visible {
                    1.0
                } else {
                    NET_HIGHLIGHT_HIDDEN_ALPHA
                };
                let [r, g8, b] = disp.color_rgb;
                let rgb = [r as f32 / 255.0, g8 as f32 / 255.0, b as f32 / 255.0];
                push(rgb, a, g.index_start, g.index_count, &mut tf_bytes);
            }
            for g in hl.groups.iter().filter(|g| g.layer_idx.is_none()) {
                push(
                    NET_HIGHLIGHT_VIA_ACCENT,
                    1.0,
                    g.index_start,
                    g.index_count,
                    &mut tf_bytes,
                );
            }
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
                        pass.set_bind_group(1, &self.block_tf_bind_group, &[plan.layer_tf_offset]);
                        active_tf_offset = Some(plan.layer_tf_offset);
                    }
                    pass.draw(0..3, 0..1);
                }
            }

            // 3. Crisp single-net highlight on top of the dimmed board (one stencil slot per group).
            if let Some(hl) = self.net_highlight.as_ref()
                && !highlight_draws.is_empty()
            {
                pass.set_scissor_rect(0, 0, w, h);
                pass.set_vertex_buffer(0, hl.vertex_buffer.slice(..));
                pass.set_vertex_buffer(1, self.identity_mesh_instance_buffer.slice(..));
                pass.set_index_buffer(hl.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
                for (tf_offset, start, count) in highlight_draws {
                    layer_slot += 1;
                    if layer_slot > MAX_LAYER_SLOT {
                        pass.set_pipeline(&pipes.stencil_reset);
                        pass.set_bind_group(1, &self.block_tf_bind_group, &[neutral_tf_offset]);
                        pass.draw(0..3, 0..1);
                        layer_slot = 1;
                    }
                    pass.set_stencil_reference(layer_slot);
                    pass.set_pipeline(&pipes.mesh_paint);
                    pass.set_bind_group(1, &self.block_tf_bind_group, &[tf_offset]);
                    pass.draw_indexed(start..(start + count), 0, 0..1);
                }
            }
        }

        self.has_rendered_content = true;
        self.rendered_key = Some(render_key);
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn collect_block_ops(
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

pub(super) fn scissor_from_rebased_bounds(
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

pub(super) fn push_aligned_uniform<T: Pod>(buf: &mut Vec<u8>, align: usize, value: &T) -> u32 {
    let offset = buf.len() as u32;
    let bytes = bytemuck::bytes_of(value);
    buf.extend_from_slice(bytes);
    let rem = buf.len() % align;
    if rem != 0 {
        buf.resize(buf.len() + (align - rem), 0);
    }
    offset
}
