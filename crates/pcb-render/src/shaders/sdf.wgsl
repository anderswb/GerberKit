// Instanced analytic SDF pipeline (per-sample 4x MSAA into Rgba8Unorm + Stencil).
// Note: Uses `@interpolate(perspective, sample)` instead of `@builtin(sample_mask)` because
// Intel Windows Vulkan drivers (e.g. Iris Xe 101.7088) crash inside vkCreateGraphicsPipelines
// when compiling Naga-emitted SPIR-V `SampleMask` outputs.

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

const SDF_CIRCLE: u32 = 0u;
const SDF_RECT: u32 = 1u;
const SDF_OBROUND: u32 = 2u;
const SDF_POLYGON: u32 = 3u;
const SDF_CAPSULE: u32 = 4u;
const SDF_ARC: u32 = 5u;

const FLAG_COSMETIC_HAIRLINE: u32 = 2u;
const PI: f32 = 3.141592653589793;
const TAU: f32 = 6.283185307179586;

struct InstanceInput {
    @location(0) kind: u32,
    @location(1) flags: u32,
    @location(2) p0: vec2<f32>,
    @location(3) p1: vec2<f32>,
    @location(4) params: vec4<f32>,
};

struct VertexOutput {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) @interpolate(perspective, sample) local_pos: vec2<f32>,
    @location(1) @interpolate(flat) kind: u32,
    @location(2) @interpolate(flat) flags: u32,
    @location(3) @interpolate(flat) p0: vec2<f32>,
    @location(4) @interpolate(flat) p1: vec2<f32>,
    @location(5) @interpolate(flat) params: vec4<f32>,
    @location(6) @interpolate(flat) local_nm_per_px: f32,
};

@vertex
fn vs_main(@builtin(vertex_index) vid: u32, inst: InstanceInput) -> VertexOutput {
    let local_nm_per_px = camera.nm_per_pixel * block_tf.inv_scale;
    // 0.75 px pad covers all 4x MSAA sample offsets (+-0.5 px) without excessive overdraw on small features.
    let pad = 0.75 * local_nm_per_px;
    let is_cosmetic = (inst.flags & FLAG_COSMETIC_HAIRLINE) != 0u;

    var uv = vec2<f32>(0.0, 0.0);
    switch vid {
        case 0u: { uv = vec2<f32>(0.0, 0.0); }
        case 1u: { uv = vec2<f32>(1.0, 0.0); }
        case 2u: { uv = vec2<f32>(1.0, 1.0); }
        case 3u: { uv = vec2<f32>(0.0, 0.0); }
        case 4u: { uv = vec2<f32>(1.0, 1.0); }
        default: { uv = vec2<f32>(0.0, 1.0); }
    }

    var local_pos = inst.p0;

    switch inst.kind {
        case SDF_CIRCLE: {
            var r = inst.params.x;
            if is_cosmetic {
                r = max(r, 1.5 * local_nm_per_px);
            }
            let ext = vec2<f32>(r + pad);
            local_pos = mix(inst.p0 - ext, inst.p0 + ext, uv);
        }
        case SDF_RECT, SDF_OBROUND: {
            // Oriented bounding quad rotated by `rot` to avoid overdraw on 45° pads.
            let hw = inst.params.x + pad;
            let hh = inst.params.y + pad;
            let rot = inst.params.w;
            let c = cos(rot);
            let s = sin(rot);
            let q = vec2<f32>(mix(-hw, hw, uv.x), mix(-hh, hh, uv.y));
            local_pos = inst.p0 + vec2<f32>(q.x * c - q.y * s, q.x * s + q.y * c);
        }
        case SDF_POLYGON: {
            let r = inst.params.x;
            let ext = vec2<f32>(r + pad);
            local_pos = mix(inst.p0 - ext, inst.p0 + ext, uv);
        }
        case SDF_CAPSULE: {
            // Tight oriented bounding quad along the trace segment to eliminate diagonal overdraw.
            var hw = inst.params.x;
            if is_cosmetic {
                hw = max(hw, 0.75 * local_nm_per_px);
            }
            let r = hw + pad;
            let delta = inst.p1 - inst.p0;
            let len = length(delta);
            if len < 1e-4 {
                let ext = vec2<f32>(r);
                local_pos = mix(inst.p0 - ext, inst.p0 + ext, uv);
            } else {
                let dir = delta / len;
                let perp = vec2<f32>(-dir.y, dir.x);
                let along = mix(-r, len + r, uv.x);
                let across = mix(-r, r, uv.y);
                local_pos = inst.p0 + dir * along + perp * across;
            }
        }
        case SDF_ARC: {
            // Tight oriented bounding quad around the circular arc wedge.
            let r = inst.p1.x;
            var hw = inst.p1.y;
            if is_cosmetic {
                hw = max(hw, 0.75 * local_nm_per_px);
            }
            let cos_mid = inst.params.x;
            let sin_mid = inst.params.y;
            let cos_hs = inst.params.z;
            let sin_hs = inst.params.w;
            let m = hw + pad;
            let x_min = r * cos_hs - m;
            let x_max = r + m;
            let y_ext = select(r * sin_hs, r, cos_hs < 0.0) + m;
            let lx = mix(x_min, x_max, uv.x);
            let ly = mix(-y_ext, y_ext, uv.y);
            local_pos = inst.p0 + vec2<f32>(lx * cos_mid - ly * sin_mid, lx * sin_mid + ly * cos_mid);
        }
        default: {
            local_pos = inst.p0;
        }
    }

    let world_pos = block_tf.m0 * local_pos.x + block_tf.m1 * local_pos.y + block_tf.translate;
    let ndc = (world_pos - camera.center_nm) * camera.inv_half_extent_nm;

    var out: VertexOutput;
    out.clip_pos = vec4<f32>(ndc, 0.0, 1.0);
    out.local_pos = local_pos;
    out.kind = inst.kind;
    out.flags = inst.flags;
    out.p0 = inst.p0;
    out.p1 = inst.p1;
    out.params = inst.params;
    out.local_nm_per_px = local_nm_per_px;
    return out;
}

fn eval_sdf_at(pos: vec2<f32>, in: VertexOutput) -> f32 {
    let is_cosmetic = (in.flags & FLAG_COSMETIC_HAIRLINE) != 0u;
    var d: f32 = 1.0;

    switch in.kind {
        case SDF_CIRCLE: {
            var r = in.params.x;
            if is_cosmetic {
                r = max(r, 1.5 * in.local_nm_per_px);
            }
            let dist = length(pos - in.p0);
            d = dist - r;
            let hole_r = in.params.z;
            if hole_r > 0.0 {
                d = max(d, hole_r - dist);
            }
        }
        case SDF_RECT: {
            let q = pos - in.p0;
            let c = cos(in.params.w);
            let s = sin(in.params.w);
            let rq = vec2<f32>(q.x * c + q.y * s, -q.x * s + q.y * c);
            let b = abs(rq) - in.params.xy;
            d = length(max(b, vec2<f32>(0.0))) + min(max(b.x, b.y), 0.0);
            let hole_r = in.params.z;
            if hole_r > 0.0 {
                d = max(d, hole_r - length(q));
            }
        }
        case SDF_OBROUND: {
            let q = pos - in.p0;
            let c = cos(in.params.w);
            let s = sin(in.params.w);
            let rq = vec2<f32>(q.x * c + q.y * s, -q.x * s + q.y * c);
            let r = min(in.params.x, in.params.y);
            let ext = max(in.params.xy - vec2<f32>(r), vec2<f32>(0.0));
            let b = abs(rq) - ext;
            d = length(max(b, vec2<f32>(0.0))) - r;
            let hole_r = in.params.z;
            if hole_r > 0.0 {
                d = max(d, hole_r - length(q));
            }
        }
        case SDF_POLYGON: {
            let q = pos - in.p0;
            let len_q = length(q);
            let outer_r = in.params.x;
            let n = max(in.p1.x, 3.0);
            let an = TAU / n;
            let bn = PI / n;
            let apothem = outer_r * cos(bn);
            if len_q < 1e-5 {
                d = -apothem;
            } else {
                let c = cos(in.params.w);
                let s = sin(in.params.w);
                let rq = vec2<f32>(q.x * c + q.y * s, -q.x * s + q.y * c);
                let ang = atan2(rq.y, rq.x) - bn;
                let local_ang = ang - an * round(ang / an);
                d = len_q * cos(local_ang) - apothem;
            }
            let hole_r = in.params.z;
            if hole_r > 0.0 {
                d = max(d, hole_r - len_q);
            }
        }
        case SDF_CAPSULE: {
            var hw = in.params.x;
            if is_cosmetic {
                hw = max(hw, 0.75 * in.local_nm_per_px);
            }
            let pa = pos - in.p0;
            let ba = in.p1 - in.p0;
            let ba_dot = dot(ba, ba);
            let h = select(clamp(dot(pa, ba) / ba_dot, 0.0, 1.0), 0.0, ba_dot < 1e-6);
            d = length(pa - ba * h) - hw;
        }
        case SDF_ARC: {
            let r = in.p1.x;
            var hw = in.p1.y;
            if is_cosmetic {
                hw = max(hw, 0.75 * in.local_nm_per_px);
            }
            let q = pos - in.p0;
            let cos_mid = in.params.x;
            let sin_mid = in.params.y;
            let sc = vec2<f32>(in.params.z, in.params.w);
            let lx = q.x * cos_mid + q.y * sin_mid;
            let ly = abs(-q.x * sin_mid + q.y * cos_mid);
            let p_rot = vec2<f32>(lx, ly);
            if ly * sc.x <= lx * sc.y {
                d = abs(length(p_rot) - r) - hw;
            } else {
                d = length(p_rot - r * sc) - hw;
            }
        }
        default: {
            d = 1.0;
        }
    }

    return d;
}

@fragment
fn fs_paint(in: VertexOutput) -> @location(0) vec4<f32> {
    if eval_sdf_at(in.local_pos, in) > 0.0 {
        discard;
    }
    return block_tf.color_premul;
}

@fragment
fn fs_mask(in: VertexOutput) -> @location(0) vec4<f32> {
    if eval_sdf_at(in.local_pos, in) > 0.0 {
        discard;
    }
    return vec4<f32>(0.0);
}
