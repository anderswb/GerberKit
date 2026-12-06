//! Realistic 2D PCB Preview single-pass channel-packed (`R`=copper, `G`=mask, `B`=silk, `A`=substrate) renderer.

use pcb_ir::{
    Board, CopperSide, FilePolarity, Layer, LayerDisplay, LayerRole, LayerSpan, Polarity, Side,
};

use crate::camera::Camera2D;
use crate::mesh::Affine2D;
use crate::realistic::{RealisticMaterialUniform, RealisticStyle, RenderMode};

use super::cam_pass::{collect_block_ops, push_aligned_uniform, scissor_from_rebased_bounds};
use super::{
    ActivePipeline, BoardRenderer, CameraUniform, DrawTransformUniform, MAX_LAYER_SLOT,
    PreparedLayerPlan, RecordedOp, RenderKey, STENCIL_PROFILE_BIT,
    VisibleLayerKey, create_block_tf_bg,
};

impl BoardRenderer {
    /// Channel-packed single-pass `Stencil8` renderer for Realistic 2D PCB Preview.
    ///
    /// Packs 4 physical coverage channels into `resolved_color` (`Rgba8Unorm`) in one pass:
    /// - `R` = outer copper coverage on the viewed side
    /// - `G` = solder mask opening coverage on the viewed side (`1.0` = exposed)
    /// - `B` = silkscreen coverage on the viewed side
    /// - `A` = board substrate (`BoardProfile` or `board.bbox`) minus piercing drills/routs
    #[allow(clippy::too_many_arguments)]
    pub(super) fn prepare_realistic_frame(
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
