// Fullscreen 1:1 blit of the single-pass resolved 4x MSAA RGBA8 color texture.

@group(0) @binding(0) var resolved_tex: texture_2d<f32>;

struct VertexOutput {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vid: u32) -> VertexOutput {
    var pos = vec2<f32>(-1.0, -1.0);
    switch vid {
        case 0u: { pos = vec2<f32>(-1.0, -1.0); }
        case 1u: { pos = vec2<f32>(3.0, -1.0); }
        default: { pos = vec2<f32>(-1.0, 3.0); }
    }
    var out: VertexOutput;
    out.clip_pos = vec4<f32>(pos, 0.0, 1.0);
    out.uv = vec2<f32>(0.5 * (pos.x + 1.0), 0.5 * (1.0 - pos.y));
    return out;
}

@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
    let dims = textureDimensions(resolved_tex);
    let coord = clamp(
        vec2<i32>(in.uv * vec2<f32>(dims)),
        vec2<i32>(0),
        vec2<i32>(dims) - vec2<i32>(1),
    );
    return textureLoad(resolved_tex, coord, 0);
}
