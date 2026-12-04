// Realistic 2D PCB Preview composite shader.
//
// Reads the single-pass 4x-MSAA-resolved channel-packed coverage texture:
//   R = outer copper coverage (viewed side)
//   G = solder mask opening coverage (1.0 = exposed opening, 0.0 = coated by resist)
//   B = silkscreen coverage (viewed side)
//   A = board substrate coverage (1.0 inside BoardProfile minus punched drills/routs)

@group(0) @binding(0) var resolved_tex: texture_2d<f32>;

struct RealisticMaterial {
    fr4_color: vec4<f32>,
    mask_fr4_color: vec4<f32>,
    mask_copper_color: vec4<f32>,
    finish_color: vec4<f32>,
    silk_color: vec4<f32>,
    // x = mask_enabled, y = copper_relief_strength, z = edge_rim_strength, w = unused
    params: vec4<f32>,
};

@group(1) @binding(0) var<uniform> mat: RealisticMaterial;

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

    let c = textureLoad(resolved_tex, coord, 0);
    let substrate = c.a;
    if substrate <= 0.001 {
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }

    let copper = c.r;
    let mask_open = c.g;
    let silk_raw = c.b;
    let mask_enabled = mat.params.x;

    // 4-neighbor gradient sampling for subtle 2.5D copper relief & board/hole bevels
    let c_l = textureLoad(resolved_tex, clamp(coord + vec2<i32>(-1, 0), vec2<i32>(0), max_coord), 0);
    let c_r = textureLoad(resolved_tex, clamp(coord + vec2<i32>( 1, 0), vec2<i32>(0), max_coord), 0);
    let c_u = textureLoad(resolved_tex, clamp(coord + vec2<i32>( 0,-1), vec2<i32>(0), max_coord), 0);
    let c_d = textureLoad(resolved_tex, clamp(coord + vec2<i32>( 0, 1), vec2<i32>(0), max_coord), 0);

    // Directional top-left key light (-0.707, -0.707)
    let cu_grad = (c_l.r - c_r.r) + (c_u.r - c_d.r);
    let sub_grad = (c_l.a - c_r.a) + (c_u.a - c_d.a);
    let mask_grad = (c_l.g - c_r.g) + (c_u.g - c_d.g);

    // 1. Bare board (no solder mask): FR4 substrate + exposed copper/finish
    let bare_color = mix(mat.fr4_color.rgb, mat.finish_color.rgb, copper);

    // 2. Masked board: translucent solder mask over FR4 vs copper
    let masked_color = mix(mat.mask_fr4_color.rgb, mat.mask_copper_color.rgb, copper);

    // Effective resist film coverage: 0 where mask is opened (or mask layer disabled)
    let resist = (1.0 - mask_open) * mask_enabled;
    var rgb = mix(bare_color, masked_color, resist);

    // Subtle 2.5D trace relief shading under resist and along exposed pad edges
    let relief = cu_grad * mat.params.y;
    rgb = rgb * (1.0 + relief);

    // Subtle solder mask dam edge highlight around exposed pads
    rgb = rgb + vec3<f32>(mask_grad * 0.035 * mask_enabled);

    // 3. Silkscreen clipped to solder mask (real fabs clip legend off exposed pads)
    let silk = silk_raw * mix(1.0, resist, mask_enabled);
    rgb = mix(rgb, mat.silk_color.rgb, silk * 0.96);

    // 4. Subtle FR4 edge / drill hole wall rim darkening
    let rim = sub_grad * mat.params.z;
    rgb = clamp(rgb * (1.0 - rim), vec3<f32>(0.0), vec3<f32>(1.0));

    // Premultiplied alpha output for PREMULTIPLIED_ALPHA_BLENDING onto viewport
    return vec4<f32>(rgb * substrate, substrate);
}
