//! GPU Gerber Revision Diff rendering pass:
//! - Single-pair fast path: 1-pass `Stencil8` `(R=Old, G=New)` + uniform-only `diff.wgsl` blit (`< 0.1 ms` toggles).
//! - Multi-pair / mixed reference path: per-pair exact `(R=Old, G=New)` compositing + colored `CamXRay` reference layers.

use pcb_ir::{Board, FilePolarity, Layer, LayerDisplay, LayerRole, PointNm, Polarity};

use crate::camera::Camera2D;
use crate::diff::{DiffRenderItem, DiffStyle, DiffStyleUniform, DiffViewMode};
use crate::mesh::Affine2D;
use crate::realistic::RenderMode;

use super::cam_pass::{collect_block_ops, push_aligned_uniform, scissor_from_rebased_bounds};
use super::{
    ActivePipeline, BoardRenderer, CameraUniform, DiffBlitMode, DrawTransformUniform,
    LayerGpuResources, MAX_LAYER_SLOT, PreparedLayerPlan, ProfileGpuResources, RecordedOp,
    STENCIL_PROFILE_BIT, create_block_tf_bg,
};

#[derive(Debug, Clone, PartialEq)]
pub(super) struct DiffRenderKey {
    camera: Camera2D,
    viewport_size: (u32, u32),
    board_origin_nm: PointNm,
    diff_board_origin_nm: PointNm,
    alignment_nm: PointNm,
    msaa: bool,
    single_pair_fast_path: bool,
    /// Only included when `!single_pair_fast_path` (fast path updates uniform without re-rasterizing).
    style_key: Option<DiffStyleKey>,
    items: Vec<DiffItemKey>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DiffStyleKey {
    palette: crate::diff::DiffPalette,
    show_added: bool,
    show_removed: bool,
    show_unchanged: bool,
    unchanged_opacity_bits: u32,
    blink_override: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DiffItemKey {
    old_layer: Option<usize>,
    new_layer: Option<usize>,
    /// `None` in single-pair fast path so toggling Old/New/Overlay/DiffOnly hits the cache.
    mode: Option<DiffViewMode>,
    old_color: [u8; 3],
    old_opacity_bits: u32,
    new_color: [u8; 3],
    new_opacity_bits: u32,
}

enum PreparedDiffStep {
    Pair {
        old_idx: usize,
        new_idx: usize,
        old_plan: PreparedLayerPlan,
        new_plan: PreparedLayerPlan,
        eff_mode: DiffViewMode,
    },
    Reference {
        layer_idx: usize,
        is_new: bool,
        plan: PreparedLayerPlan,
    },
}

impl BoardRenderer {
    /// Prepare a Gerber Revision Diff frame comparing `board_old` (already synced via `sync_board`)
    /// and `board_new` (synced via `sync_diff_board`).
    #[allow(clippy::too_many_arguments)]
    pub fn prepare_diff_frame(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        camera: &Camera2D,
        board_old: &Board,
        board_new: &Board,
        alignment_nm: PointNm,
        items: &[DiffRenderItem],
        style: DiffStyle,
        use_msaa: bool,
    ) {
        self.last_render_mode = RenderMode::Diff;
        let (w, h) = self.viewport_size;
        if w == 0
            || h == 0
            || self.layers.len() != board_old.layers.len()
            || self.diff_layers.len() != board_new.layers.len()
        {
            self.has_rendered_content = false;
            return;
        }

        if items.is_empty() {
            self.has_rendered_content = false;
            self.diff_rendered_key = None;
            return;
        }

        // Check if we can use the single-pair fast path (1 matched pair, zero extra reference layers).
        let single_pair_fast_path =
            items.len() == 1 && items[0].old_layer.is_some() && items[0].new_layer.is_some();

        // Always update the lightweight diff style uniforms so toggling Old/New/Overlay/DiffOnly,
        // Blink, Added/Removed/Unchanged, or Palette takes effect in < 0.1 ms.
        if single_pair_fast_path {
            let u = DiffStyleUniform::from_style(
                &style,
                items[0].effective_mode,
                self.target_format.is_srgb(),
            );
            queue.write_buffer(&self.diff_style_overlay_buffer, 0, bytemuck::bytes_of(&u));
        } else {
            // Accumulation target is linear Rgba8Unorm (not sRGB); final blit handles swapchain format.
            let u_overlay = DiffStyleUniform::from_style(&style, DiffViewMode::Overlay, false);
            let u_only = DiffStyleUniform::from_style(&style, DiffViewMode::DiffOnly, false);
            queue.write_buffer(
                &self.diff_style_overlay_buffer,
                0,
                bytemuck::bytes_of(&u_overlay),
            );
            queue.write_buffer(&self.diff_style_only_buffer, 0, bytemuck::bytes_of(&u_only));
        }

        let key = DiffRenderKey {
            camera: *camera,
            viewport_size: (w, h),
            board_origin_nm: self.board_origin_nm,
            diff_board_origin_nm: self.diff_board_origin_nm,
            alignment_nm,
            msaa: use_msaa,
            single_pair_fast_path,
            style_key: (!single_pair_fast_path).then_some(DiffStyleKey {
                palette: style.palette,
                show_added: style.show_added,
                show_removed: style.show_removed,
                show_unchanged: style.show_unchanged,
                unchanged_opacity_bits: style.unchanged_opacity.to_bits(),
                blink_override: style.blink_override,
            }),
            items: items
                .iter()
                .map(|it| DiffItemKey {
                    old_layer: it.old_layer,
                    new_layer: it.new_layer,
                    mode: (!single_pair_fast_path).then_some(it.effective_mode),
                    old_color: it.display_old.color_rgb,
                    old_opacity_bits: it.display_old.opacity.to_bits(),
                    new_color: it.display_new.color_rgb,
                    new_opacity_bits: it.display_new.opacity.to_bits(),
                })
                .collect(),
        };

        if self.targets.as_ref().is_some_and(|t| t.size == (w, h))
            && self.diff_rendered_key.as_ref() == Some(&key)
        {
            self.last_diff_blit_mode = if single_pair_fast_path {
                DiffBlitMode::DirectDiffShader
            } else {
                DiffBlitMode::AccumBlit
            };
            self.has_rendered_content = true;
            return;
        }

        self.ensure_targets(device, w, h);

        // Update shared camera uniform anchored at board_old's origin
        let center_f32 = camera.rebased_center_f32(self.board_origin_nm);
        let half_w_nm = (w as f64) * 0.5 * camera.nm_per_pixel;
        let half_h_nm = (h as f64) * 0.5 * camera.nm_per_pixel;
        let cam_uniform = CameraUniform {
            center_nm: center_f32,
            inv_half_extent_nm: [
                if camera.flipped_x {
                    (-1.0 / half_w_nm) as f32
                } else {
                    (1.0 / half_w_nm) as f32
                },
                (1.0 / half_h_nm) as f32,
            ],
            nm_per_pixel: camera.nm_per_pixel as f32,
            _pad: [0.0; 3],
        };
        queue.write_buffer(&self.camera_buffer, 0, bytemuck::bytes_of(&cam_uniform));

        // Shift applied to New board's rebased coordinates so p_new lands at (p_new + alignment_nm) in Old's frame
        let new_shift_nm = PointNm::new(
            self.diff_board_origin_nm
                .x
                .saturating_add(alignment_nm.x)
                .saturating_sub(self.board_origin_nm.x),
            self.diff_board_origin_nm
                .y
                .saturating_add(alignment_nm.y)
                .saturating_sub(self.board_origin_nm.y),
        );

        let view_min = [
            (center_f32[0] as f64 - half_w_nm) as f32,
            (center_f32[1] as f64 - half_h_nm) as f32,
        ];
        let view_max = [
            (center_f32[0] as f64 + half_w_nm) as f32,
            (center_f32[1] as f64 + half_h_nm) as f32,
        ];

        // Phase 1: Plan ALL draw ops and build ONE combined uniform buffer for the entire frame
        // so `queue.write_buffer` is called exactly once (never overwritten mid-encoder).
        let align = self.uniform_align as usize;
        let mut uniform_bytes: Vec<u8> = Vec::with_capacity(align * (items.len().max(1) * 8));

        let identity_old_off =
            push_aligned_uniform(&mut uniform_bytes, align, &DrawTransformUniform::IDENTITY);
        let identity_new_off = push_aligned_uniform(
            &mut uniform_bytes,
            align,
            &DrawTransformUniform {
                translate: [new_shift_nm.x as f32, new_shift_nm.y as f32],
                ..DrawTransformUniform::IDENTITY
            },
        );

        let mut steps: Vec<PreparedDiffStep> = Vec::with_capacity(items.len());
        if single_pair_fast_path {
            let old_idx = items[0].old_layer.unwrap();
            let new_idx = items[0].new_layer.unwrap();
            let old_plan = build_single_layer_plan(
                &self.layers[old_idx],
                &board_old.layers[old_idx],
                old_idx,
                self.profile_gpu.is_some(),
                [1.0, 0.0, 0.0, 0.0],
                PointNm::ZERO,
                self.board_origin_nm,
                view_min,
                view_max,
                center_f32,
                camera,
                w,
                h,
                align,
                &mut uniform_bytes,
            );
            let new_plan = build_single_layer_plan(
                &self.diff_layers[new_idx],
                &board_new.layers[new_idx],
                new_idx,
                self.diff_profile_gpu.is_some(),
                [0.0, 1.0, 0.0, 0.0],
                new_shift_nm,
                self.diff_board_origin_nm,
                view_min,
                view_max,
                center_f32,
                camera,
                w,
                h,
                align,
                &mut uniform_bytes,
            );
            steps.push(PreparedDiffStep::Pair {
                old_idx,
                new_idx,
                old_plan,
                new_plan,
                eff_mode: items[0].effective_mode,
            });
        } else {
            // Composite back-to-front (reverse stackup order so top copper/silk sits above bottom)
            for item in items.iter().rev() {
                let eff_mode = match style.blink_override {
                    Some(false) => DiffViewMode::Old,
                    Some(true) => DiffViewMode::New,
                    None => item.effective_mode,
                };

                match (item.old_layer, item.new_layer, eff_mode) {
                    (
                        Some(old_idx),
                        Some(new_idx),
                        DiffViewMode::Overlay | DiffViewMode::DiffOnly,
                    ) => {
                        let old_plan = build_single_layer_plan(
                            &self.layers[old_idx],
                            &board_old.layers[old_idx],
                            old_idx,
                            self.profile_gpu.is_some(),
                            [1.0, 0.0, 0.0, 0.0],
                            PointNm::ZERO,
                            self.board_origin_nm,
                            view_min,
                            view_max,
                            center_f32,
                            camera,
                            w,
                            h,
                            align,
                            &mut uniform_bytes,
                        );
                        let new_plan = build_single_layer_plan(
                            &self.diff_layers[new_idx],
                            &board_new.layers[new_idx],
                            new_idx,
                            self.diff_profile_gpu.is_some(),
                            [0.0, 1.0, 0.0, 0.0],
                            new_shift_nm,
                            self.diff_board_origin_nm,
                            view_min,
                            view_max,
                            center_f32,
                            camera,
                            w,
                            h,
                            align,
                            &mut uniform_bytes,
                        );
                        steps.push(PreparedDiffStep::Pair {
                            old_idx,
                            new_idx,
                            old_plan,
                            new_plan,
                            eff_mode,
                        });
                    }
                    (Some(old_idx), _, DiffViewMode::Old) | (Some(old_idx), None, _) => {
                        let color_premul = premul_color(item.display_old);
                        let plan = build_single_layer_plan(
                            &self.layers[old_idx],
                            &board_old.layers[old_idx],
                            old_idx,
                            self.profile_gpu.is_some(),
                            color_premul,
                            PointNm::ZERO,
                            self.board_origin_nm,
                            view_min,
                            view_max,
                            center_f32,
                            camera,
                            w,
                            h,
                            align,
                            &mut uniform_bytes,
                        );
                        steps.push(PreparedDiffStep::Reference {
                            layer_idx: old_idx,
                            is_new: false,
                            plan,
                        });
                    }
                    (_, Some(new_idx), DiffViewMode::New) | (None, Some(new_idx), _) => {
                        let color_premul = premul_color(item.display_new);
                        let plan = build_single_layer_plan(
                            &self.diff_layers[new_idx],
                            &board_new.layers[new_idx],
                            new_idx,
                            self.diff_profile_gpu.is_some(),
                            color_premul,
                            new_shift_nm,
                            self.diff_board_origin_nm,
                            view_min,
                            view_max,
                            center_f32,
                            camera,
                            w,
                            h,
                            align,
                            &mut uniform_bytes,
                        );
                        steps.push(PreparedDiffStep::Reference {
                            layer_idx: new_idx,
                            is_new: true,
                            plan,
                        });
                    }
                    (None, None, _) => {}
                }
            }
        }

        // Single upload of all dynamic transforms for the entire frame
        self.upload_uniform_bytes(device, queue, &uniform_bytes);

        // Phase 2: Encode GPU render passes
        if single_pair_fast_path {
            if let Some(PreparedDiffStep::Pair {
                old_idx,
                new_idx,
                old_plan,
                new_plan,
                ..
            }) = steps.first()
            {
                self.encode_single_pair_rg(
                    encoder,
                    *old_idx,
                    *new_idx,
                    old_plan,
                    new_plan,
                    identity_old_off,
                    identity_new_off,
                    use_msaa,
                );
            }
            self.last_diff_blit_mode = DiffBlitMode::DirectDiffShader;
        } else {
            // Clear accumulation target
            {
                let targets = self.targets.as_ref().unwrap();
                let _clear_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("pcb_diff_accum_clear"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &targets.diff_accum_view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
            }

            for step in &steps {
                match step {
                    PreparedDiffStep::Pair {
                        old_idx,
                        new_idx,
                        old_plan,
                        new_plan,
                        eff_mode,
                    } => {
                        self.encode_single_pair_rg(
                            encoder,
                            *old_idx,
                            *new_idx,
                            old_plan,
                            new_plan,
                            identity_old_off,
                            identity_new_off,
                            use_msaa,
                        );
                        let targets = self.targets.as_ref().unwrap();
                        let style_bg = if *eff_mode == DiffViewMode::DiffOnly {
                            &self.diff_style_only_bind_group
                        } else {
                            &self.diff_style_overlay_bind_group
                        };
                        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                            label: Some("pcb_diff_accum_pair"),
                            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                                view: &targets.diff_accum_view,
                                depth_slice: None,
                                resolve_target: None,
                                ops: wgpu::Operations {
                                    load: wgpu::LoadOp::Load,
                                    store: wgpu::StoreOp::Store,
                                },
                            })],
                            depth_stencil_attachment: None,
                            timestamp_writes: None,
                            occlusion_query_set: None,
                            multiview_mask: None,
                        });
                        pass.set_pipeline(&self.diff_accum_pipeline);
                        pass.set_bind_group(0, &targets.blit_bind_group, &[]);
                        pass.set_bind_group(1, style_bg, &[]);
                        pass.draw(0..3, 0..1);
                    }
                    PreparedDiffStep::Reference {
                        layer_idx,
                        is_new,
                        plan,
                    } => {
                        self.encode_single_reference_layer(
                            encoder,
                            *layer_idx,
                            *is_new,
                            plan,
                            if *is_new {
                                identity_new_off
                            } else {
                                identity_old_off
                            },
                            use_msaa,
                        );
                        self.blit_resolved_to_diff_accum(encoder);
                    }
                }
            }

            self.last_diff_blit_mode = DiffBlitMode::AccumBlit;
        }

        self.has_rendered_content = true;
        self.rendered_key = None;
        self.diff_rendered_key = Some(key);
    }

    fn blit_resolved_to_diff_accum(&self, encoder: &mut wgpu::CommandEncoder) {
        let targets = self.targets.as_ref().unwrap();
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("pcb_diff_accum_ref_blit"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &targets.diff_accum_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&self.diff_ref_accum_pipeline);
        pass.set_bind_group(0, &targets.blit_bind_group, &[]);
        pass.draw(0..3, 0..1);
    }

    /// Encode a matched `(old_idx, new_idx)` pair into `resolved_color` (`R=Old`, `G=New`)
    /// in a single `Stencil8` pass using additive channel packing.
    #[allow(clippy::too_many_arguments)]
    fn encode_single_pair_rg(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        old_idx: usize,
        new_idx: usize,
        old_plan: &PreparedLayerPlan,
        new_plan: &PreparedLayerPlan,
        identity_old_off: u32,
        identity_new_off: u32,
        use_msaa: bool,
    ) {
        let (w, h) = self.viewport_size;
        let targets = self.targets.as_ref().unwrap();
        let pipelines = if use_msaa {
            &self.pipelines_4x
        } else {
            &self.pipelines_1x
        };
        let (color_view, resolve_target, stencil_view) = if use_msaa {
            (
                &targets.msaa_color_view,
                Some(&targets.resolved_color_view),
                &targets.msaa_stencil_view,
            )
        } else {
            (&targets.resolved_color_view, None, &targets.stencil_1x_view)
        };

        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("pcb_diff_pair_rg_pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: color_view,
                depth_slice: None,
                resolve_target,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: if use_msaa {
                        wgpu::StoreOp::Discard
                    } else {
                        wgpu::StoreOp::Store
                    },
                },
            })],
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
        let mut active_pipe: Option<ActivePipeline> = None;

        // Pass 1: Old layer -> R channel (slot 1)
        if old_plan.clip_to_profile
            && let Some(pg) = self.profile_gpu.as_ref()
        {
            stamp_profile(
                &mut pass,
                pipelines,
                pg,
                &self.block_tf_bind_group,
                identity_old_off,
                w,
                h,
                &mut active_pipe,
            );
        }
        draw_layer_plan(
            &mut pass,
            pipelines,
            &self.layers[old_idx],
            old_plan,
            1,
            true,
            &self.block_tf_bind_group,
            &self.identity_mesh_instance_buffer,
            w,
            h,
            &mut active_pipe,
        );

        // Pass 2: New layer -> G channel (slot 2)
        if new_plan.clip_to_profile
            && let Some(pg) = self.diff_profile_gpu.as_ref()
        {
            pass.set_scissor_rect(0, 0, w, h);
            pass.set_pipeline(&pipelines.stencil_reset);
            active_pipe = Some(ActivePipeline::StencilReset);
            pass.set_stencil_reference(0);
            pass.set_bind_group(1, &self.block_tf_bind_group, &[identity_old_off]);
            pass.draw(0..3, 0..1);

            stamp_profile(
                &mut pass,
                pipelines,
                pg,
                &self.block_tf_bind_group,
                identity_new_off,
                w,
                h,
                &mut active_pipe,
            );
        }
        draw_layer_plan(
            &mut pass,
            pipelines,
            &self.diff_layers[new_idx],
            new_plan,
            2,
            true,
            &self.block_tf_bind_group,
            &self.identity_mesh_instance_buffer,
            w,
            h,
            &mut active_pipe,
        );
    }

    /// Encode a single reference layer (Old or New) with its natural RGB/opacity into `resolved_color`.
    #[allow(clippy::too_many_arguments)]
    fn encode_single_reference_layer(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        layer_idx: usize,
        is_new: bool,
        plan: &PreparedLayerPlan,
        identity_off: u32,
        use_msaa: bool,
    ) {
        let (w, h) = self.viewport_size;
        let targets = self.targets.as_ref().unwrap();
        let pipelines = if use_msaa {
            &self.pipelines_4x
        } else {
            &self.pipelines_1x
        };
        let (color_view, resolve_target, stencil_view) = if use_msaa {
            (
                &targets.msaa_color_view,
                Some(&targets.resolved_color_view),
                &targets.msaa_stencil_view,
            )
        } else {
            (&targets.resolved_color_view, None, &targets.stencil_1x_view)
        };

        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("pcb_diff_ref_layer_pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: color_view,
                depth_slice: None,
                resolve_target,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: if use_msaa {
                        wgpu::StoreOp::Discard
                    } else {
                        wgpu::StoreOp::Store
                    },
                },
            })],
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
        let mut active_pipe: Option<ActivePipeline> = None;

        let profile_ref = if is_new {
            self.diff_profile_gpu.as_ref()
        } else {
            self.profile_gpu.as_ref()
        };
        if plan.clip_to_profile
            && let Some(pg) = profile_ref
        {
            stamp_profile(
                &mut pass,
                pipelines,
                pg,
                &self.block_tf_bind_group,
                identity_off,
                w,
                h,
                &mut active_pipe,
            );
        }

        let gpu_layer = if is_new {
            &self.diff_layers[layer_idx]
        } else {
            &self.layers[layer_idx]
        };
        draw_layer_plan(
            &mut pass,
            pipelines,
            gpu_layer,
            plan,
            1,
            false,
            &self.block_tf_bind_group,
            &self.identity_mesh_instance_buffer,
            w,
            h,
            &mut active_pipe,
        );
    }

    fn upload_uniform_bytes(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        uniform_bytes: &[u8],
    ) {
        if (uniform_bytes.len() as u64) > self.block_tf_capacity {
            let new_cap = (uniform_bytes.len() as u64).next_power_of_two();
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
        queue.write_buffer(&self.block_tf_buffer, 0, uniform_bytes);
    }
}

#[inline]
fn premul_color(disp: LayerDisplay) -> [f32; 4] {
    let alpha = disp.opacity.clamp(0.0, 1.0);
    [
        (disp.color_rgb[0] as f32 / 255.0) * alpha,
        (disp.color_rgb[1] as f32 / 255.0) * alpha,
        (disp.color_rgb[2] as f32 / 255.0) * alpha,
        alpha,
    ]
}

#[allow(clippy::too_many_arguments)]
fn build_single_layer_plan(
    gpu_res: &LayerGpuResources,
    layer: &Layer,
    layer_idx: usize,
    has_profile: bool,
    color_premul: [f32; 4],
    shift_nm: PointNm,
    board_origin_nm: PointNm,
    view_min: [f32; 2],
    view_max: [f32; 2],
    center_f32: [f32; 2],
    camera: &Camera2D,
    w: u32,
    h: u32,
    align: usize,
    uniform_bytes: &mut Vec<u8>,
) -> PreparedLayerPlan {
    let is_neg_copper = matches!(layer.role, LayerRole::Copper { .. })
        && layer.file_polarity == FilePolarity::Negative;
    let is_ip_neg = layer.image_polarity == Polarity::Clear;
    let effective_invert = is_ip_neg ^ is_neg_copper;
    let clip_to_profile = effective_invert && has_profile;

    let root_affine = Affine2D {
        m0: [1.0, 0.0],
        m1: [0.0, 1.0],
        t: [
            (board_origin_nm.x + shift_nm.x) as f64,
            (board_origin_nm.y + shift_nm.y) as f64,
        ],
        scale: 1.0,
    };

    let layer_tf_offset = push_aligned_uniform(
        uniform_bytes,
        align,
        &DrawTransformUniform {
            translate: [shift_nm.x as f32, shift_nm.y as f32],
            color_premul,
            ..DrawTransformUniform::IDENTITY
        },
    );

    // Shift view frustum into the layer's local rebased space for culling
    let local_view_min = [
        view_min[0] - shift_nm.x as f32,
        view_min[1] - shift_nm.y as f32,
    ];
    let local_view_max = [
        view_max[0] - shift_nm.x as f32,
        view_max[1] - shift_nm.y as f32,
    ];

    let mut ops = Vec::new();
    collect_block_ops(
        &gpu_res.data,
        None,
        root_affine,
        false,
        layer_tf_offset,
        color_premul,
        board_origin_nm,
        local_view_min,
        local_view_max,
        align,
        uniform_bytes,
        &mut ops,
        0,
    );

    let scissor = if effective_invert {
        (0, 0, w, h)
    } else if let Some((bmin, bmax)) = gpu_res.data.top_level.bounds {
        let sbmin = [bmin[0] + shift_nm.x as f32, bmin[1] + shift_nm.y as f32];
        let sbmax = [bmax[0] + shift_nm.x as f32, bmax[1] + shift_nm.y as f32];
        scissor_from_rebased_bounds(sbmin, sbmax, center_f32, camera, w, h).unwrap_or((0, 0, 0, 0))
    } else {
        (0, 0, 0, 0)
    };

    PreparedLayerPlan {
        layer_idx,
        layer_tf_offset,
        clip_to_profile,
        effective_invert,
        scissor,
        ops,
    }
}

#[allow(clippy::too_many_arguments)]
fn stamp_profile<'a>(
    pass: &mut wgpu::RenderPass<'a>,
    pipelines: &'a super::StencilPipelines,
    pg: &'a ProfileGpuResources,
    block_tf_bg: &'a wgpu::BindGroup,
    tf_offset: u32,
    w: u32,
    h: u32,
    active_pipe: &mut Option<ActivePipeline>,
) {
    pass.set_scissor_rect(0, 0, w, h);
    pass.set_pipeline(&pipelines.profile_stamp);
    *active_pipe = Some(ActivePipeline::ProfileStamp);
    pass.set_stencil_reference(STENCIL_PROFILE_BIT);
    pass.set_bind_group(1, block_tf_bg, &[tf_offset]);
    pass.set_vertex_buffer(0, pg.vertex_buffer.slice(..));
    pass.set_index_buffer(pg.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
    pass.draw_indexed(0..pg.index_count, 0, 0..1);
}

#[allow(clippy::too_many_arguments)]
fn draw_layer_plan<'a>(
    pass: &mut wgpu::RenderPass<'a>,
    pipelines: &'a super::StencilPipelines,
    gpu_layer: &'a LayerGpuResources,
    plan: &PreparedLayerPlan,
    slot: u32,
    additive: bool,
    block_tf_bg: &'a wgpu::BindGroup,
    identity_mesh_instance_buffer: &'a wgpu::Buffer,
    w: u32,
    h: u32,
    active_pipe: &mut Option<ActivePipeline>,
) {
    let slot = slot.clamp(1, MAX_LAYER_SLOT);
    let (sx, sy, sw, sh) = plan.scissor;
    if sw == 0 || sh == 0 {
        return;
    }

    if plan.clip_to_profile {
        pass.set_scissor_rect(0, 0, w, h);
        pass.set_pipeline(&pipelines.outside_profile_lock);
        *active_pipe = Some(ActivePipeline::OutsideProfileLock);
        pass.set_stencil_reference(slot);
        pass.set_bind_group(1, block_tf_bg, &[plan.layer_tf_offset]);
        pass.draw(0..3, 0..1);
    }

    pass.set_scissor_rect(sx, sy, sw, sh);
    pass.set_stencil_reference(slot);

    // Slot 0 is shared between SDF instance buffer and Mesh vertex buffer, so binding
    // one MUST invalidate the other!
    let mut bound_sdf = false;
    let mut bound_mesh = false;

    for op in &plan.ops {
        let is_dark = match op {
            RecordedOp::Sdf { polarity, .. } | RecordedOp::Mesh { polarity, .. } => {
                let effective = if plan.effective_invert {
                    polarity.toggled()
                } else {
                    *polarity
                };
                effective == Polarity::Dark
            }
        };

        match *op {
            RecordedOp::Sdf {
                tf_offset,
                start,
                count,
                ..
            } => {
                let Some(sdf_buf) = gpu_layer.sdf_buffer.as_ref() else {
                    continue;
                };
                let wanted = if is_dark {
                    if additive {
                        ActivePipeline::SdfAdd
                    } else {
                        ActivePipeline::SdfPaint
                    }
                } else {
                    ActivePipeline::SdfMask
                };
                if *active_pipe != Some(wanted) {
                    pass.set_pipeline(match wanted {
                        ActivePipeline::SdfAdd => &pipelines.sdf_add,
                        ActivePipeline::SdfPaint => &pipelines.sdf_paint,
                        _ => &pipelines.sdf_mask,
                    });
                    *active_pipe = Some(wanted);
                }
                if !bound_sdf {
                    pass.set_vertex_buffer(0, sdf_buf.slice(..));
                    bound_sdf = true;
                    bound_mesh = false;
                }
                pass.set_bind_group(1, block_tf_bg, &[tf_offset]);
                pass.draw(0..6, start..(start + count));
            }
            RecordedOp::Mesh {
                tf_offset,
                index_start,
                index_count,
                instance_start,
                instance_count,
                ..
            } => {
                let (Some(vb), Some(ib)) = (
                    gpu_layer.mesh_vertex_buffer.as_ref(),
                    gpu_layer.mesh_index_buffer.as_ref(),
                ) else {
                    continue;
                };
                let wanted = if is_dark {
                    if additive {
                        ActivePipeline::MeshAdd
                    } else {
                        ActivePipeline::MeshPaint
                    }
                } else {
                    ActivePipeline::MeshMask
                };
                if *active_pipe != Some(wanted) {
                    pass.set_pipeline(match wanted {
                        ActivePipeline::MeshAdd => &pipelines.mesh_add,
                        ActivePipeline::MeshPaint => &pipelines.mesh_paint,
                        _ => &pipelines.mesh_mask,
                    });
                    *active_pipe = Some(wanted);
                }
                if !bound_mesh {
                    pass.set_vertex_buffer(0, vb.slice(..));
                    let inst_buf = gpu_layer
                        .mesh_instance_buffer
                        .as_ref()
                        .unwrap_or(identity_mesh_instance_buffer);
                    pass.set_vertex_buffer(1, inst_buf.slice(..));
                    pass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
                    bound_mesh = true;
                    bound_sdf = false;
                }
                pass.set_bind_group(1, block_tf_bg, &[tf_offset]);
                pass.draw_indexed(
                    index_start..(index_start + index_count),
                    0,
                    instance_start..(instance_start + instance_count),
                );
            }
        }
    }

    if plan.effective_invert {
        pass.set_scissor_rect(0, 0, w, h);
        let wanted = if additive {
            ActivePipeline::FullscreenAdd
        } else {
            ActivePipeline::FullscreenPaint
        };
        if *active_pipe != Some(wanted) {
            pass.set_pipeline(if additive {
                &pipelines.fullscreen_add
            } else {
                &pipelines.fullscreen_paint
            });
            *active_pipe = Some(wanted);
        }
        pass.set_bind_group(1, block_tf_bg, &[plan.layer_tf_offset]);
        pass.draw(0..3, 0..1);
    }
}
