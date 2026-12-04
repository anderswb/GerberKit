// Transformed triangulated mesh pipeline (regions, BoardProfile, and instanced %AM% macros).

struct CameraUniform {
    center_nm: vec2<f32>,
    inv_half_extent_nm: vec2<f32>,
    nm_per_pixel: f32,
    _pad0: f32,
    _pad1: f32,
    _pad2: f32,
};

struct BlockTransformUniform {
    m0: vec2<f32>,
    m1: vec2<f32>,
    translate: vec2<f32>,
    inv_scale: f32,
    _pad: f32,
};

@group(0) @binding(0) var<uniform> camera: CameraUniform;
@group(1) @binding(0) var<uniform> block_tf: BlockTransformUniform;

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

@fragment
fn fs_dark() -> @location(0) vec4<f32> {
    return vec4<f32>(1.0, 0.0, 0.0, 1.0);
}

@fragment
fn fs_clear() -> @location(0) vec4<f32> {
    return vec4<f32>(0.0, 0.0, 0.0, 1.0);
}
