// Gerber Revision Diff composite shader.
//
// Reads the single-pass 4x-MSAA-resolved coverage texture:
//   R = Old (Rev A) coverage [0..1]
//   G = New (Rev B) coverage [0..1]
//
// Outputs premultiplied RGBA for PREMULTIPLIED_ALPHA_BLENDING onto either the
// swapchain (single-pair fast path) or the multi-pair accumulation target.

@group(0) @binding(0) var resolved_tex: texture_2d<f32>;

struct DiffStyleUniform {
    added_color: vec4<f32>,
    removed_color: vec4<f32>,
    unchanged_color: vec4<f32>,
    // x = unchanged_opacity (0 in DiffOnly), y = show_added, z = show_removed,
    // w = mode_code (0 = Overlay/DiffOnly, 1 = Old only, 2 = New only)
    params: vec4<f32>,
};

@group(1) @binding(0) var<uniform> style: DiffStyleUniform;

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
    let dims = vec2<i32>(textureDimensions(resolved_tex));
    let max_coord = dims - vec2<i32>(1);
    let coord = clamp(vec2<i32>(in.uv * vec2<f32>(dims)), vec2<i32>(0), max_coord);

    let cov = textureLoad(resolved_tex, coord, 0);
    let a = cov.r;
    let b = cov.g;
    let mode_code = style.params.w;

    // Mode 1: Old only (blink / peek)
    if mode_code > 0.5 && mode_code < 1.5 {
        let alpha = a * 0.9;
        return vec4<f32>(style.removed_color.rgb * alpha, alpha);
    }
    // Mode 2: New only (blink / peek)
    if mode_code >= 1.5 {
        let alpha = b * 0.9;
        return vec4<f32>(style.added_color.rgb * alpha, alpha);
    }

    // Mode 0: Overlay or DiffOnly (when style.params.x == 0.0)
    let unchanged = min(a, b);
    let removed = max(a - b, 0.0);
    let added = max(b - a, 0.0);

    let u_a = unchanged * style.params.x;
    let r_a = removed * style.params.z;
    let g_a = added * style.params.y;

    // Porter-Duff source-over accumulation (premultiplied): unchanged -> removed -> added
    var out_rgb = style.unchanged_color.rgb * u_a;
    var out_a = u_a;

    out_rgb = style.removed_color.rgb * r_a + out_rgb * (1.0 - r_a);
    out_a = r_a + out_a * (1.0 - r_a);

    out_rgb = style.added_color.rgb * g_a + out_rgb * (1.0 - g_a);
    out_a = g_a + out_a * (1.0 - g_a);

    return vec4<f32>(out_rgb, out_a);
}
