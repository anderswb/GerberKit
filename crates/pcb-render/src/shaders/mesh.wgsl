// Transformed triangulated mesh & fullscreen stencil/fill pipelines
// (regions, BoardProfile, instanced %AM% macros, and negative/profile fullscreen ops).

struct CameraUniform {
    center_nm: vec2<f32>,
    inv_half_extent_nm: vec2<f32>,
    nm_per_pixel: f32,
    _pad0: f32,
    _pad1: f32,
    _pad2: f32,
};

struct DrawTransformUniform {
    m0: vec2<f32>,
    m1: vec2<f32>,
    translate: vec2<f32>,
    inv_scale: f32,
    _pad: f32,
    color_premul: vec4<f32>,
};

@group(0) @binding(0) var<uniform> camera: CameraUniform;
@group(1) @binding(0) var<uniform> block_tf: DrawTransformUniform;

struct VertexInput {
    @location(0) pos: vec2<f32>,
};

struct MeshInstanceInput {
    @location(1) inst_m0: vec2<f32>,
    @location(2) inst_m1: vec2<f32>,
    @location(3) inst_translate: vec2<f32>,
};

@vertex
fn vs_main(v: VertexInput, inst: MeshInstanceInput) -> @builtin(position) vec4<f32> {
    let local_pos = inst.inst_m0 * v.pos.x + inst.inst_m1 * v.pos.y + inst.inst_translate;
    let world_pos = block_tf.m0 * local_pos.x + block_tf.m1 * local_pos.y + block_tf.translate;
    let ndc = (world_pos - camera.center_nm) * camera.inv_half_extent_nm;
    return vec4<f32>(ndc, 0.0, 1.0);
}

@vertex
fn vs_fullscreen(@builtin(vertex_index) vid: u32) -> @builtin(position) vec4<f32> {
    var pos = vec2<f32>(-1.0, -1.0);
    switch vid {
        case 0u: { pos = vec2<f32>(-1.0, -1.0); }
        case 1u: { pos = vec2<f32>(3.0, -1.0); }
        default: { pos = vec2<f32>(-1.0, 3.0); }
    }
    return vec4<f32>(pos, 0.0, 1.0);
}

@fragment
fn fs_paint() -> @location(0) vec4<f32> {
    return block_tf.color_premul;
}

@fragment
fn fs_mask() -> @location(0) vec4<f32> {
    return vec4<f32>(0.0);
}
