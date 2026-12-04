// Single-pass multi-layer fullscreen compositor sampling a 1x R8Unorm Texture2DArray.
// Composes all visible layers back-to-front in registers and writes the framebuffer ONCE.

struct CompositeHeader {
    layer_count: u32,
    _pad0: u32,
    _pad1: u32,
    _pad2: u32,
};

struct CompositeLayer {
    color_rgba: vec4<f32>,
    slice_index: u32,
    /// bit 0: invert raw image polarity (%IPNEG*%)
    /// bit 1: invert semantic polarity (negative copper plane or solder mask film)
    /// bit 2: clip semantic-inverted coverage to BoardProfile mask
    flags: u32,
    _pad0: u32,
    _pad1: u32,
};

@group(0) @binding(0) var<uniform> header: CompositeHeader;
@group(0) @binding(1) var<storage, read> layers: array<CompositeLayer>;
@group(0) @binding(2) var layer_array: texture_2d_array<f32>;
@group(0) @binding(3) var profile_tex: texture_2d<f32>;
@group(0) @binding(4) var tex_sampler: sampler;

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
    let count = header.layer_count;
    if count == 0u {
        discard;
    }

    let profile_cov = textureSample(profile_tex, tex_sampler, in.uv).r;

    var acc_rgb = vec3<f32>(0.0, 0.0, 0.0);
    var acc_a = 0.0;

    for (var i = 0u; i < count; i = i + 1u) {
        let entry = layers[i];
        var cov = textureSample(layer_array, tex_sampler, in.uv, i32(entry.slice_index)).r;

        if (entry.flags & 1u) != 0u {
            cov = 1.0 - cov;
        }
        if (entry.flags & 2u) != 0u {
            cov = 1.0 - cov;
            if (entry.flags & 4u) != 0u {
                cov = cov * profile_cov;
            }
        }

        let a = clamp(cov, 0.0, 1.0) * entry.color_rgba.a;
        acc_rgb = entry.color_rgba.rgb * a + acc_rgb * (1.0 - a);
        acc_a = a + acc_a * (1.0 - a);
    }

    return vec4<f32>(acc_rgb, acc_a);
}
