//! `egui-wgpu` GPU viewport callback, coordinate transforms, grid, highlight, and ruler overlays.

mod input;
mod overlays;

use std::sync::Arc;

use pcb_ir::{Board, LayerDisplay, PhysicalNetId, PhysicalNetlist, PointNm};
use pcb_render::{BoardRenderer, Camera2D, DiffRenderItem, DiffStyle, RealisticStyle, RenderMode};

#[allow(unused_imports)]
pub use input::{screen_to_world, world_bbox_to_screen_rect, world_to_screen};
#[allow(unused_imports)]
pub use overlays::{
    OutlineOverlayPreview, canvas_bg_is_dark, clear_viewport_overlay_caches,
    draw_drc_violations_overlay, paint_board_profile_overlay, paint_canvas_background,
    paint_component_refdes_overlay, paint_diff_highlight, paint_edge_gap_ruler,
    paint_feature_highlights, paint_grid, paint_netlist_overlay, paint_outline_tool_preview,
    paint_p2p_ruler, paint_preflight_marker, paint_snap_indicator, paint_vertical_gradient,
};

/// Shared GPU renderer state stored inside `egui_wgpu::CallbackResources`.
pub struct PcbGpuResource {
    pub renderer: BoardRenderer,
    pub synced_board_gen: u64,
    pub synced_layer_revs: Vec<u64>,
    pub synced_diff_board_gen: u64,
    /// `(board_gen, netlist_gen, net)` currently uploaded as the GPU net highlight.
    pub synced_net_highlight: Option<(u64, u64, PhysicalNetId)>,
}

/// Optional Diff Mode payload attached to [`BoardViewportCallback`].
pub struct DiffViewportPayload {
    pub board_new: Arc<Board>,
    pub board_new_gen: u64,
    pub alignment_nm: PointNm,
    pub items: Vec<DiffRenderItem>,
    pub style: DiffStyle,
}

/// Per-frame `egui-wgpu` paint callback rendering the active [`Board`] via [`BoardRenderer`].
pub struct BoardViewportCallback {
    pub board: Arc<Board>,
    pub board_gen: u64,
    pub layer_revs: Vec<u64>,
    pub layer_displays: Vec<LayerDisplay>,
    pub camera: Camera2D,
    pub viewport_px: (u32, u32),
    pub use_msaa: bool,
    pub render_mode: RenderMode,
    pub realistic_style: RealisticStyle,
    pub diff_payload: Option<DiffViewportPayload>,
    /// `(netlist, netlist_gen, net)` to highlight in CAM X-Ray mode.
    pub highlighted_physical_net: Option<(Arc<PhysicalNetlist>, u64, PhysicalNetId)>,
}

impl egui_wgpu::CallbackTrait for BoardViewportCallback {
    fn prepare(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        _screen_descriptor: &egui_wgpu::ScreenDescriptor,
        egui_encoder: &mut wgpu::CommandEncoder,
        callback_resources: &mut egui_wgpu::CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        let Some(res) = callback_resources.get_mut::<PcbGpuResource>() else {
            return Vec::new();
        };

        res.renderer.resize(self.viewport_px.0, self.viewport_px.1);

        if res.synced_board_gen != self.board_gen
            || res.synced_layer_revs.len() != self.layer_revs.len()
        {
            res.renderer.sync_board(device, &self.board);
            res.synced_net_highlight = None;
            res.synced_board_gen = self.board_gen;
            res.synced_layer_revs = self.layer_revs.clone();
        } else {
            for (idx, (&want, cur)) in self
                .layer_revs
                .iter()
                .zip(res.synced_layer_revs.iter_mut())
                .enumerate()
            {
                if want != *cur {
                    res.renderer.sync_layer(device, &self.board, idx);
                    *cur = want;
                }
            }
        }

        // The GPU net highlight is only drawn in CAM X-Ray; skip tessellation elsewhere.
        let highlight = self
            .highlighted_physical_net
            .as_ref()
            .filter(|_| self.render_mode == RenderMode::CamXRay);
        let want_highlight = highlight.map(|(_, gen_, id)| (self.board_gen, *gen_, *id));
        if res.synced_net_highlight != want_highlight {
            let net = highlight.map(|(nl, _, id)| (nl.as_ref(), *id));
            res.renderer
                .set_highlighted_physical_net(device, &self.board, net);
            res.synced_net_highlight = want_highlight;
        }

        if let Some(diff) = &self.diff_payload {
            if res.synced_diff_board_gen != diff.board_new_gen {
                res.renderer.sync_diff_board(device, &diff.board_new);
                res.synced_diff_board_gen = diff.board_new_gen;
            }
            res.renderer.prepare_diff_frame(
                device,
                queue,
                egui_encoder,
                &self.camera,
                &self.board,
                &diff.board_new,
                diff.alignment_nm,
                &diff.items,
                diff.style,
                self.use_msaa,
            );
        } else {
            if res.synced_diff_board_gen != 0 {
                res.renderer.clear_diff_board();
                res.synced_diff_board_gen = 0;
            }
            res.renderer.prepare_frame_with_mode(
                device,
                queue,
                egui_encoder,
                &self.camera,
                &self.board,
                Some(&self.layer_displays),
                self.use_msaa,
                self.render_mode,
                self.realistic_style,
            );
        }

        Vec::new()
    }

    fn paint(
        &self,
        _info: egui::PaintCallbackInfo,
        render_pass: &mut wgpu::RenderPass<'static>,
        callback_resources: &egui_wgpu::CallbackResources,
    ) {
        if let Some(res) = callback_resources.get::<PcbGpuResource>() {
            res.renderer.composite_into_pass(render_pass);
        }
    }
}

/// Initialize [`PcbGpuResource`] inside `eframe`'s `wgpu` render state, returning adapter info.
pub fn init_gpu_resource(cc: &eframe::CreationContext<'_>) -> Option<wgpu::AdapterInfo> {
    let Some(wgpu_state) = &cc.wgpu_render_state else {
        tracing::warn!("wgpu_render_state unavailable; GPU viewport disabled");
        return None;
    };
    let info = wgpu_state.adapter.get_info();
    let renderer = BoardRenderer::new(
        &wgpu_state.device,
        &wgpu_state.queue,
        wgpu_state.target_format,
    );
    wgpu_state
        .renderer
        .write()
        .callback_resources
        .insert(PcbGpuResource {
            renderer,
            synced_board_gen: 0,
            synced_layer_revs: Vec::new(),
            synced_diff_board_gen: 0,
            synced_net_highlight: None,
        });
    Some(info)
}
